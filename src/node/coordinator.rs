//! Decides when a checkpoint is taken, when it counts, and when everyone goes back to the last one.

use super::{COORDINATOR, Id, Io, Msg, Node, SharedJob, Timer, sync};
use crate::bugs::{self, Bug};
use crate::codec::{Dec, Enc, frame, unframe};
use crate::disk::Res;

const LOG: &str = "log";
const NEW: &str = "log.new";
const COMPACT_AT: usize = 24;

enum Phase {
    /// Waiting for every worker to load the last checkpoint.
    Restoring {
        ready: Vec<bool>,
        asked: u64,
    },
    Running {
        taking: Option<Taking>,
        last: u64,
    },
}

struct Taking {
    n: u64,
    done: Vec<bool>,
    since: u64,
}

pub struct Coordinator {
    job: SharedJob,
    run: u64,
    committed: Option<Id>,
    records: usize,
    heard: Vec<u64>,
    /// Restarts since the last checkpoint that counted. Each one doubles the patience, or a slow
    /// network would cause a restart, whose extra work causes the next one, and so on.
    vain: u32,
    phase: Phase,
    /// Shown to readers too early by one of the planted mistakes.
    early: Option<Id>,
}

enum Record {
    Run(u64),
    Commit(Id),
}

fn encode(r: &Record) -> Vec<u8> {
    let mut e = Enc::default();
    match r {
        Record::Run(run) => {
            e.u64(1);
            e.u64(*run);
        }
        Record::Commit(id) => {
            e.u64(2);
            e.u64(id.n);
            e.u64(id.run);
        }
    }
    frame(&e.0)
}

fn decode(body: &[u8]) -> Option<Record> {
    let mut d = Dec(body);
    match d.u64()? {
        1 => Some(Record::Run(d.u64()?)),
        2 => Some(Record::Commit(Id { n: d.u64()?, run: d.u64()? })),
        _ => None,
    }
}

impl Coordinator {
    pub fn new(job: SharedJob) -> Self {
        let w = job.workers;
        Coordinator {
            job,
            run: 0,
            committed: None,
            records: 0,
            heard: vec![0; w],
            vain: 0,
            phase: Phase::Restoring { ready: vec![false; w], asked: 0 },
            early: None,
        }
    }

    fn tell(&self, io: &mut dyn Io, msg: Msg) {
        for w in 1..=self.job.workers {
            io.send(w, msg.clone());
        }
    }

    fn record(&mut self, io: &mut dyn Io, r: Record) -> Res<()> {
        io.disk().append(LOG, &encode(&r))?;
        if !(bugs::has(Bug::NoCommitSync) && matches!(r, Record::Commit(_))) {
            sync(io, LOG)?;
        }
        self.records += 1;
        if self.records >= COMPACT_AT { self.rewrite(io) } else { Ok(()) }
    }

    /// Writes what matters into a new log and puts it in place of the old one.
    fn rewrite(&mut self, io: &mut dyn Io) -> Res<()> {
        let mut bytes = encode(&Record::Run(self.run));
        bytes.extend(self.committed.iter().flat_map(|id| encode(&Record::Commit(*id))));
        io.disk().append(NEW, &bytes)?;
        if !bugs::has(Bug::RenameFirst) {
            sync(io, NEW)?;
        }
        io.disk().rename(NEW, LOG)?;
        io.disk().sync_dir()?;
        self.records = 2;
        Ok(())
    }

    /// Everyone back to the last checkpoint that counts.
    fn go_back(&mut self, io: &mut dyn Io, why: &str) -> Res<()> {
        self.run += 1;
        self.vain += 1;
        match self.committed {
            Some(id) => io.note(format_args!("starts run {} from checkpoint {id:?}: {why}", self.run)),
            None => io.note(format_args!("starts run {} from nothing: {why}", self.run)),
        }
        if !bugs::has(Bug::ReusesNumber) {
            self.record(io, Record::Run(self.run))?;
        }
        self.early = None;
        self.phase = Phase::Restoring { ready: vec![false; self.job.workers], asked: io.now() };
        self.tell(io, Msg::Restore { run: self.run, to: self.committed });
        Ok(())
    }

    fn done(&mut self, io: &mut dyn Io, w: usize, n: u64) -> Res<()> {
        let id = Id { n, run: self.run };
        let Phase::Running { taking, last } = &mut self.phase else { return Ok(()) };
        let Some(t) = taking.as_mut().filter(|t| t.n == n) else { return Ok(()) };
        t.done[w] = true;
        if bugs::has(Bug::EarlyView) {
            self.early = Some(id);
        }
        if t.done.contains(&false) {
            return Ok(());
        }
        *last = t.since;
        *taking = None;
        self.committed = Some(id);
        self.vain = 0;
        // From here on the checkpoint counts, whatever happens next.
        self.record(io, Record::Commit(id))?;
        io.note(format_args!("checkpoint {id:?} counts"));
        self.tell(io, Msg::Commit { run: self.run, id });
        Ok(())
    }
}

impl Node for Coordinator {
    fn boot(&mut self, io: &mut dyn Io) -> Res<()> {
        let files = io.disk().list()?;
        if files.iter().any(|f| f == NEW) {
            io.disk().remove(NEW)?;
        }
        if files.iter().any(|f| f == LOG) {
            let bytes = io.disk().read(LOG)?;
            let mut at = 0;
            while let Some((body, len)) = unframe(&bytes[at..]) {
                match decode(body) {
                    Some(Record::Run(run)) => self.run = self.run.max(run),
                    Some(Record::Commit(id)) => {
                        self.committed = Some(id);
                        self.run = self.run.max(id.run);
                    }
                    None => break,
                }
                at += len;
                self.records += 1;
            }
            if at < bytes.len() {
                io.note(format_args!("log ends in {} damaged bytes", bytes.len() - at));
            }
            // What was read may be only in memory: the last process can have died before its sync,
            // or because of it. Syncing again is not enough after a failed one, so write it anew.
            if bugs::has(Bug::TornTail) {
                sync(io, LOG)?;
            } else if bugs::has(Bug::SyncsAgain) {
                io.disk().truncate(LOG, at)?;
                sync(io, LOG)?;
            } else {
                self.rewrite(io)?;
            }
        } else {
            self.rewrite(io)?;
        }
        self.heard = vec![io.now(); self.job.workers];
        io.wake(self.job.timing.tick, Timer::Tick);
        self.go_back(io, "the coordinator started")
    }

    fn on(&mut self, io: &mut dyn Io, from: usize, msg: Msg) -> Res<()> {
        if let Msg::Ask { ask } = msg {
            io.send(from, Msg::Latest { ask, id: self.early.or(self.committed) });
            return Ok(());
        }
        let w = from - 1;
        self.heard[w] = io.now();
        let fenced = |run: u64| run == self.run || bugs::has(Bug::NoFence);
        match msg {
            Msg::Beat { run, reading } => {
                // A worker with an older number has restarted and knows nothing.
                if matches!(self.phase, Phase::Running { .. }) && run < self.run {
                    return self.go_back(io, &format!("worker {from} restarted"));
                }
                if matches!(self.phase, Phase::Running { .. }) && run == self.run && !reading {
                    io.send(from, Msg::Start { run });
                }
            }
            Msg::Ready { run } if run == self.run => {
                if let Phase::Restoring { ready, .. } = &mut self.phase {
                    ready[w] = true;
                    if !ready.contains(&false) {
                        self.phase = Phase::Running { taking: None, last: io.now() };
                        self.tell(io, Msg::Start { run: self.run });
                    }
                }
            }
            Msg::Done { run, n } if fenced(run) => self.done(io, w, n)?,
            Msg::Broken { run } if run == self.run => {
                self.go_back(io, &format!("worker {from} missed a message"))?;
            }
            _ => {}
        }
        Ok(())
    }

    fn timer(&mut self, io: &mut dyn Io, _: Timer) -> Res<()> {
        let now = io.now();
        let t = &self.job.timing;
        io.wake(t.tick, Timer::Tick);
        let (patience, every) = (t.patience << self.vain.min(5), t.checkpoint);
        let quiet = self.heard.iter().position(|h| now - h > patience);
        match &mut self.phase {
            Phase::Restoring { ready, asked } => {
                // Loading the same checkpoint twice does no harm, so ask again rather than start over.
                if now - *asked > t.patience {
                    *asked = now;
                    for (w, _) in ready.iter().enumerate().filter(|(_, ready)| !**ready) {
                        io.send(w + 1, Msg::Restore { run: self.run, to: self.committed });
                    }
                }
            }
            Phase::Running { .. } if quiet.is_some() => {
                self.go_back(io, &format!("worker {} is silent", quiet.unwrap() + 1))?;
            }
            Phase::Running { taking: Some(t), .. } => {
                if now - t.since > patience {
                    self.go_back(io, "a checkpoint takes too long")?;
                }
            }
            Phase::Running { taking, last } => {
                if now - *last >= every {
                    let n = self.committed.map_or(0, |c| c.n) + 1;
                    *taking = Some(Taking { n, done: vec![false; self.job.workers], since: now });
                    self.tell(io, Msg::Trigger { run: self.run, n, after: self.committed });
                }
            }
        }
        Ok(())
    }
}

const _: () = assert!(COORDINATOR == 0, "workers are numbered from 1");
