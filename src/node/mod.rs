//! The machines: one coordinator and some workers. They see the world only through [`Io`], so the
//! same code runs in the simulator and on real threads and files.

pub mod coordinator;
pub mod reader;
pub mod worker;

use std::fmt;
use std::sync::Arc;

use crate::bugs::{self, Bug};
use crate::disk::{Disk, Res};
use crate::engine::plan::Stage;
use crate::make::Edit;
use crate::value::Change;

pub const COORDINATOR: usize = 0;

/// A checkpoint. After a restart the same `n` can be taken again, by a later `run`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Id {
    pub n: u64,
    /// Goes up by one each time all workers go back to a checkpoint.
    pub run: u64,
}

impl fmt::Debug for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}", self.n, self.run)
    }
}

/// One stream of rows: from a worker to one input of a stage on another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Lane {
    pub stage: usize,
    pub port: usize,
}

#[derive(Clone, Debug)]
pub enum Msg {
    // coordinator to worker
    Restore {
        run: u64,
        to: Option<Id>,
    },
    Start {
        run: u64,
    },
    /// Take a checkpoint. `after` is the last one that counts.
    Trigger {
        run: u64,
        n: u64,
        after: Option<Id>,
    },
    Commit {
        run: u64,
        id: Id,
    },
    // worker to coordinator
    /// `reading`: it has been told to start.
    Beat {
        run: u64,
        reading: bool,
    },
    Ready {
        run: u64,
    },
    Done {
        run: u64,
        n: u64,
    },
    Broken {
        run: u64,
    },
    // worker to worker
    Rows {
        run: u64,
        lane: Lane,
        seq: u64,
        rows: Vec<Change>,
    },
    /// Everything before this belongs to checkpoint `n`, everything after it does not.
    Barrier {
        run: u64,
        lane: Lane,
        seq: u64,
        n: u64,
    },
    // reader
    Ask {
        ask: u64,
    },
    Latest {
        ask: u64,
        id: Option<Id>,
    },
    Read {
        ask: u64,
        id: Id,
    },
    /// One worker's part of the result, and how much of its input the result covers.
    Part {
        ask: u64,
        id: Id,
        upto: u64,
        rows: Vec<Change>,
    },
    Gone {
        ask: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Timer {
    Beat,
    Poll { run: u64 },
    Tick,
    Ask,
}

pub trait Io {
    /// Microseconds.
    fn now(&self) -> u64;
    fn send(&mut self, to: usize, msg: Msg);
    fn wake(&mut self, after: u64, timer: Timer);
    fn disk(&mut self) -> &mut dyn Disk;
    /// This worker's share of the input, which is kept safe outside the engine, as Kafka would.
    fn input(&mut self, from: u64, max: usize) -> Vec<Edit>;
    /// Something that must never happen.
    fn alarm(&mut self, text: String);
    fn note(&mut self, _text: fmt::Arguments) {}
}

pub trait Node {
    fn boot(&mut self, io: &mut dyn Io) -> Res<()>;
    fn on(&mut self, io: &mut dyn Io, from: usize, msg: Msg) -> Res<()>;
    fn timer(&mut self, io: &mut dyn Io, timer: Timer) -> Res<()>;
}

#[derive(Clone, Debug)]
pub struct Timing {
    pub poll: u64,
    pub batch: usize,
    /// Input a worker may read for one checkpoint. This is what keeps queues short.
    pub per_checkpoint: usize,
    pub beat: u64,
    pub tick: u64,
    pub checkpoint: u64,
    /// How long to wait for an answer before going back to the last checkpoint.
    pub patience: u64,
    /// Whole copies of the state are written this often; the rest hold only changes.
    pub whole_every: usize,
    /// Older results stay readable this long. Without it, checkpoints that come faster than a
    /// reader's question travels would leave that reader without an answer for ever.
    pub remember: u64,
}

pub struct Job {
    pub stages: Vec<Stage>,
    pub workers: usize,
    pub timing: Timing,
}

pub type SharedJob = Arc<Job>;

/// A failed sync means that data is gone, and asking again may say yes without saving it.
pub fn sync(io: &mut dyn Io, name: &str) -> Res<()> {
    let r = io.disk().sync(name);
    if r.is_err() && bugs::has(Bug::RetriesSync) { io.disk().sync(name) } else { r }
}
