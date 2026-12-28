//! The clock, the network, and the life and death of processes.

use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::fmt;

use super::disk::{SimDisk, Trip};
use super::judge::{Judge, Wrong};
use super::setup::{Setup, What};
use crate::disk::Disk;
use crate::make::Edit;
use crate::node::coordinator::Coordinator;
use crate::node::reader::{Answer, Reader};
use crate::node::worker::Worker;
use crate::node::{Io, Msg, Node, SharedJob, Timer};
use crate::value::{Rng, hash_of};

/// Once all trouble is over, a run gets this long to catch up.
const SETTLE: u64 = 10_000_000;

enum Next {
    Boot { node: usize },
    Deliver { from: usize, to: usize, life: u32, msg: Msg },
    Timer { node: usize, life: u32, timer: Timer },
    Fault(usize),
    Restart { node: usize },
}

struct Due {
    at: u64,
    order: u64,
    next: Next,
}

impl PartialEq for Due {
    fn eq(&self, o: &Self) -> bool {
        (self.at, self.order) == (o.at, o.order)
    }
}
impl Eq for Due {}
impl PartialOrd for Due {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Due {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        (self.at, self.order).cmp(&(o.at, o.order))
    }
}

/// Something worth seeing on the timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct Event {
    pub at: u64,
    pub node: usize,
    pub kind: &'static str,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Flight {
    pub from: usize,
    pub to: usize,
    pub sent: u64,
    /// `None` if it was lost on the way.
    pub arrives: Option<u64>,
    pub msg: String,
}

#[derive(Clone, Debug, Default)]
pub struct Outcome {
    pub wrong: Option<Wrong>,
    /// A digest of everything that happened. Two runs of one seed must agree on it.
    pub hash: u64,
    pub ended: u64,
    pub crashes: u32,
    pub power_cuts: u32,
    /// Crashes that hit in the middle of saving something.
    pub mid_write: u32,
    pub checkpoints: u64,
    pub runs: u64,
    pub messages: u64,
    pub lost: u64,
    pub disk_calls: u64,
    pub answers: Vec<(u64, Answer)>,
    pub events: Vec<Event>,
    pub flights: Vec<Flight>,
}

/// Everything outside the nodes.
struct Outside {
    now: u64,
    order: u64,
    queue: BinaryHeap<Reverse<Due>>,
    rng: Rng,
    setup: Setup,
    inputs: Vec<Vec<(u64, Edit)>>,
    disks: Vec<SimDisk>,
    lives: Vec<u32>,
    last_on_link: Vec<u64>,
    cut_until: Vec<u64>,
    drops: Vec<u32>,
    record: bool,
    out: Outcome,
}

impl Outside {
    fn at(&mut self, at: u64, next: Next) {
        self.order += 1;
        self.queue.push(Reverse(Due { at, order: self.order, next }));
    }

    fn link(&self, from: usize, to: usize) -> usize {
        from * self.lives.len() + to
    }

    fn event(&mut self, node: usize, kind: &'static str, text: impl FnOnce() -> String) {
        if self.record {
            let text = text();
            self.out.events.push(Event { at: self.now, node, kind, text });
        }
    }

    fn mix(&mut self, v: u64) {
        self.out.hash = hash_of(&(self.out.hash, self.now, v));
    }
}

struct View<'a> {
    me: usize,
    out: &'a mut Outside,
}

impl Io for View<'_> {
    fn now(&self) -> u64 {
        self.out.now
    }

    fn send(&mut self, to: usize, msg: Msg) {
        let (o, from) = (&mut *self.out, self.me);
        o.out.messages += 1;
        let link = o.link(from, to);
        // Messages to oneself and to the reader do not cross the part of the network that fails.
        let reader = o.lives.len() - 1;
        let fails = from != to && from != reader && to != reader;
        let mut lost = fails && o.cut_until[link] > o.now;
        if fails && o.drops[link] > 0 {
            o.drops[link] -= 1;
            lost = true;
        }
        let slow = if o.rng.chance(o.setup.slow_percent) { 1 + o.rng.below(20) } else { 1 };
        let wait = 10 + (o.setup.latency / 2 + o.rng.below(o.setup.latency)) * slow;
        // One link keeps its messages in order, as TCP does.
        let arrives = (o.now + wait).max(o.last_on_link[link] + 1);
        if o.record {
            let text = format!("{msg:?}");
            let arrives = (!lost).then_some(arrives);
            o.out.flights.push(Flight { from, to, sent: o.now, arrives, msg: text });
        }
        o.mix(hash_of(&(from, to, lost, arrives)));
        if lost {
            o.out.lost += 1;
            return;
        }
        o.last_on_link[link] = arrives;
        // A connection belongs to one life of the receiver. If that ends, the message is gone.
        let life = o.lives[to];
        o.at(arrives, Next::Deliver { from, to, life, msg });
    }

    fn wake(&mut self, after: u64, timer: Timer) {
        let life = self.out.lives[self.me];
        self.out.at(self.out.now + after, Next::Timer { node: self.me, life, timer });
    }

    fn disk(&mut self) -> &mut dyn Disk {
        &mut self.out.disks[self.me]
    }

    fn input(&mut self, from: u64, max: usize) -> Vec<Edit> {
        let mine = self.out.inputs[self.me - 1].get(from as usize..).unwrap_or(&[]);
        let here = mine.iter().take_while(|(at, _)| *at <= self.out.now);
        here.take(max).map(|(_, e)| e.clone()).collect()
    }

    fn alarm(&mut self, text: String) {
        self.out.event(self.me, "alarm", || text.clone());
        self.out.out.wrong.get_or_insert(Wrong::Alarm(text));
    }

    fn note(&mut self, text: fmt::Arguments) {
        self.out.event(self.me, "note", || text.to_string());
    }
}

enum Process {
    Coordinator(Coordinator),
    Worker(Box<Worker>),
    Reader(Reader),
}

impl Process {
    fn new(node: usize, job: &SharedJob, read_every: u64) -> Process {
        match node {
            0 => Process::Coordinator(Coordinator::new(job.clone())),
            n if n <= job.workers => Process::Worker(Box::new(Worker::new(n, job.clone()))),
            _ => Process::Reader(Reader::new(job.clone(), read_every)),
        }
    }
    fn node(&mut self) -> &mut dyn Node {
        match self {
            Process::Coordinator(p) => p,
            Process::Worker(p) => &mut **p,
            Process::Reader(p) => p,
        }
    }
}

/// Runs a setup to its end. With `record`, also keeps what is needed to draw it.
pub fn run(setup: &Setup, record: bool) -> Result<Outcome, String> {
    let (job, plan, _) = setup.job()?;
    let mut rng = Rng::new(setup.seed ^ 0x5EED);
    let nodes = setup.workers + 2;
    let inputs = setup.inputs();
    let mut judge = Judge::new(plan, inputs.clone());
    let mut o = Outside {
        now: 0,
        order: 0,
        queue: BinaryHeap::new(),
        disks: (0..nodes).map(|_| SimDisk::new(rng.fork())).collect(),
        rng,
        setup: setup.clone(),
        inputs,
        lives: vec![0; nodes],
        last_on_link: vec![0; nodes * nodes],
        cut_until: vec![0; nodes * nodes],
        drops: vec![0; nodes * nodes],
        record,
        out: Outcome::default(),
    };
    let mut alive: Vec<Option<Process>> = (0..nodes).map(|_| None).collect();
    let mut stalled = vec![0u64; nodes];
    for node in 0..nodes {
        o.at(node as u64 * 10, Next::Boot { node });
    }
    for (i, f) in setup.faults.iter().enumerate() {
        o.at(f.at, Next::Fault(i));
    }
    let quiet = setup.faults.iter().map(|f| f.at).chain(setup.edits.iter().map(|e| e.0)).max().unwrap_or(0);

    while let Some(Reverse(due)) = o.queue.pop() {
        o.now = due.at;
        if o.now > quiet + SETTLE {
            o.out.wrong = Some(Wrong::Stuck);
            break;
        }
        let (node, life) = match &due.next {
            Next::Boot { node } => (*node, None),
            Next::Restart { node } => (*node, None),
            Next::Deliver { to, life, .. } => (*to, Some(*life)),
            Next::Timer { node, life, .. } => (*node, Some(*life)),
            Next::Fault(i) => {
                let what = setup.faults[*i].what;
                o.mix(*i as u64);
                strike(&mut o, &mut alive, &mut stalled, what);
                continue;
            }
        };
        if life.is_some_and(|l| l != o.lives[node]) {
            continue;
        }
        if stalled[node] > o.now {
            let at = stalled[node];
            o.at(at, due.next);
            continue;
        }
        o.mix(due.order);
        let read_every = setup.read_every;
        let mut view = View { me: node, out: &mut o };
        let r =
            match due.next {
                Next::Boot { .. } | Next::Restart { .. } => {
                    let restart = matches!(due.next, Next::Restart { .. });
                    view.out.event(node, "start", || {
                        if restart { "starts again".into() } else { "starts".into() }
                    });
                    alive[node] = Some(Process::new(node, &job, read_every));
                    alive[node].as_mut().unwrap().node().boot(&mut view)
                }
                Next::Deliver { from, msg, .. } => match &mut alive[node] {
                    Some(p) => p.node().on(&mut view, from, msg),
                    None => Ok(()),
                },
                Next::Timer { timer, .. } => match &mut alive[node] {
                    Some(p) => p.node().timer(&mut view, timer),
                    None => Ok(()),
                },
                Next::Fault(_) => unreachable!(),
            };
        if std::mem::take(&mut o.disks[node].sync_failed) {
            o.event(node, "sync", || "a sync fails, and the disk drops what it should have saved".into());
        }
        if r.is_err() {
            o.out.mid_write += 1;
            let trip = o.disks[node].tripped;
            end(
                &mut o,
                &mut alive,
                node,
                trip == Some(Trip::Power),
                match trip {
                    Some(Trip::Power) => "power cut in the middle of saving",
                    Some(_) => "killed in the middle of saving",
                    None => "stops itself, because a sync failed",
                },
            );
        }
        if let Some(Process::Reader(r)) = &mut alive[nodes - 1] {
            for a in std::mem::take(&mut r.answers) {
                let verdict = judge.check(&a);
                // Maps list their rows in another order on another machine. That is not another story.
                let mut rows: Vec<_> = a.rows.iter().collect();
                rows.sort();
                o.mix(hash_of(&(a.id, &a.upto, rows)));
                o.event(nodes - 1, "answer", || format!("reads checkpoint {}", a.id.n));
                if let Err(w) = verdict {
                    o.out.wrong.get_or_insert(w);
                }
                o.out.checkpoints = o.out.checkpoints.max(a.id.n);
                o.out.runs = o.out.runs.max(a.id.run);
                if record {
                    o.out.answers.push((o.now, a));
                }
            }
        }
        if o.out.wrong.is_some() || (o.now > quiet && judge.covered()) {
            break;
        }
    }
    if let Some(w) = &o.out.wrong {
        let text = w.text();
        o.event(nodes - 1, "wrong", || text);
    }
    o.out.ended = o.now;
    o.out.disk_calls = o.disks.iter().map(|d| d.calls).sum();
    Ok(o.out)
}

fn strike(o: &mut Outside, alive: &mut [Option<Process>], stalled: &mut [u64], what: What) {
    match what {
        What::Kill { node, calls: 0 } => end(o, alive, node, false, "killed"),
        What::Power { node, calls: 0 } => end(o, alive, node, true, "power cut"),
        What::Kill { node, calls } => o.disks[node].arm(calls, Trip::Kill),
        What::Power { node, calls } => o.disks[node].arm(calls, Trip::Power),
        What::BadSync { node, calls } => o.disks[node].arm(calls, Trip::BadSync),
        What::Blackout => (0..alive.len() - 1).for_each(|n| end(o, alive, n, true, "power cut everywhere")),
        What::Drop { from, to, messages } => {
            let l = o.link(from, to);
            o.drops[l] += messages;
        }
        What::Cut { a, b, micros } => {
            for l in [o.link(a, b), o.link(b, a)] {
                o.cut_until[l] = o.cut_until[l].max(o.now + micros);
            }
            o.event(a, "cut", || format!("link to {b} is cut for {} ms", micros / 1000));
        }
        What::Stall { node, micros } => {
            stalled[node] = stalled[node].max(o.now + micros);
            o.event(node, "stall", || format!("stalls for {} ms", micros / 1000));
        }
    }
}

fn end(o: &mut Outside, alive: &mut [Option<Process>], node: usize, power: bool, why: &str) {
    // A machine that is already down can still lose power, and with it what was not synced.
    o.disks[node].after_crash(power);
    if alive[node].take().is_none() {
        return;
    }
    o.lives[node] += 1;
    o.out.crashes += 1;
    o.out.power_cuts += power as u32;
    o.event(node, if power { "power" } else { "kill" }, || why.into());
    let down = 500 + o.rng.below(60_000);
    o.at(o.now + down, Next::Restart { node });
}
