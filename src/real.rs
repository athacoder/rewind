//! The same machines on real threads, real clocks and real files, in one process.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::disk::{Disk, RealDisk};
use crate::make::Edit;
use crate::node::coordinator::Coordinator;
use crate::node::reader::{Answer, Reader};
use crate::node::worker::Worker;
use crate::node::{Io, Msg, Node, SharedJob, Timer, Timing};

pub fn timing() -> Timing {
    Timing {
        poll: 0,
        batch: 4096,
        per_checkpoint: 200_000,
        beat: 200_000,
        tick: 1_000,
        checkpoint: 0,
        patience: 5_000_000,
        whole_every: 50,
        remember: 1_000_000,
    }
}

/// One worker's input, and how much of it has arrived so far.
#[derive(Clone, Default)]
pub struct Input {
    pub edits: Arc<Vec<Edit>>,
    pub here: Arc<AtomicU64>,
}

struct Wire {
    me: usize,
    start: Instant,
    out: Vec<Sender<(usize, Msg)>>,
    timers: BinaryHeap<Reverse<(u64, u64, Kept)>>,
    order: u64,
    disk: RealDisk,
    input: Option<Input>,
}

/// Lets a timer sit in the heap without being compared.
struct Kept(Timer);
impl PartialEq for Kept {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for Kept {}
impl PartialOrd for Kept {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Kept {
    fn cmp(&self, _: &Self) -> std::cmp::Ordering {
        std::cmp::Ordering::Equal
    }
}

impl Io for Wire {
    fn now(&self) -> u64 {
        self.start.elapsed().as_micros() as u64
    }
    fn send(&mut self, to: usize, msg: Msg) {
        // The other side is gone only when everything is being shut down.
        let _ = self.out[to].send((self.me, msg));
    }
    fn wake(&mut self, after: u64, timer: Timer) {
        self.order += 1;
        self.timers.push(Reverse((self.now() + after, self.order, Kept(timer))));
    }
    fn disk(&mut self) -> &mut dyn Disk {
        &mut self.disk
    }
    fn input(&mut self, from: u64, max: usize) -> Vec<Edit> {
        let i = self.input.as_ref().expect("only workers read input");
        let end = i.here.load(Ordering::Acquire).min(from + max as u64);
        i.edits[from as usize..end.max(from) as usize].to_vec()
    }
    fn alarm(&mut self, text: String) {
        eprintln!("node {}: {text}", self.me);
        std::process::exit(3);
    }
}

pub struct Cluster {
    pub answers: Receiver<Answer>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Drop for Cluster {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.threads.drain(..).for_each(|t| drop(t.join()));
    }
}

/// Starts every machine on its own thread. Files go into `dir`, one folder for each.
pub fn start(job: &SharedJob, dir: &Path, inputs: &[Input], read_every: u64) -> std::io::Result<Cluster> {
    let nodes = job.workers + 2;
    let (out, inbox): (Vec<_>, Vec<_>) = (0..nodes).map(|_| channel()).unzip();
    let (tell, answers) = channel();
    let tell = Mutex::new(Some(tell));
    let stop = Arc::new(AtomicBool::new(false));
    let mut threads = vec![];
    for (me, inbox) in inbox.into_iter().enumerate() {
        let wire = Wire {
            me,
            start: Instant::now(),
            out: out.clone(),
            timers: BinaryHeap::new(),
            order: 0,
            disk: RealDisk::new(dir.join(format!("node{me}")))?,
            input: me.checked_sub(1).and_then(|w| inputs.get(w).cloned()),
        };
        let (job, stop) = (job.clone(), stop.clone());
        let tell = if me == nodes - 1 { tell.lock().unwrap().take() } else { None };
        threads.push(thread::spawn(move || match tell {
            Some(tell) => {
                let mut r = Reader::new(job, read_every);
                live(&mut r, wire, inbox, &stop, |r| {
                    r.answers.drain(..).for_each(|a| drop(tell.send(a)));
                });
            }
            None if me == 0 => live(&mut Coordinator::new(job), wire, inbox, &stop, |_| {}),
            None => live(&mut Worker::new(me, job), wire, inbox, &stop, |_| {}),
        }));
    }
    Ok(Cluster { answers, stop, threads })
}

fn live<N: Node>(
    node: &mut N,
    mut wire: Wire,
    inbox: Receiver<(usize, Msg)>,
    stop: &AtomicBool,
    mut after: impl FnMut(&mut N),
) {
    let mut ok = node.boot(&mut wire);
    while ok.is_ok() && !stop.load(Ordering::Relaxed) {
        let now = wire.now();
        let next = wire.timers.peek().map_or(now + 50_000, |t| t.0.0);
        // A machine that is always busy with messages must still hear its clock.
        ok = if next <= now {
            let Reverse((_, _, Kept(timer))) = wire.timers.pop().unwrap();
            let r = node.timer(&mut wire, timer);
            match inbox.try_recv() {
                Ok((from, msg)) if r.is_ok() => node.on(&mut wire, from, msg),
                _ => r,
            }
        } else {
            match inbox.try_recv() {
                Ok((from, msg)) => node.on(&mut wire, from, msg),
                // Windows ends a timed wait on a channel up to 16 ms late, but keeps short sleeps.
                Err(TryRecvError::Empty) => {
                    thread::sleep(Duration::from_micros((next - now).min(200)));
                    Ok(())
                }
                Err(TryRecvError::Disconnected) => return,
            }
        };
        after(node);
    }
    if ok.is_err() {
        // The disk failed. Going on would mean trusting it.
        std::process::exit(4);
    }
}
