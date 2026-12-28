//! What happens in one run. All of it is written out, so that a failing run can be made smaller.

use std::sync::Arc;

use crate::engine::{plan, sql};
use crate::make::{self, Edit};
use crate::node::worker::owner;
use crate::node::{Job, SharedJob, Timing};
use crate::value::{Rng, Set};

/// Which troubles a run may meet. Each one includes those before it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Style {
    Calm,
    /// Processes are ended, but only while they wait for the next message.
    Restarts,
    /// Processes are ended at any moment, also inside a write.
    Kills,
    /// And messages are lost, links are cut, machines stall.
    Network,
    /// And power fails, so writes that were not synced are lost or torn.
    Power,
    /// And a sync reports an error, once.
    Disk,
}

impl Style {
    pub const ALL: [Style; 6] =
        [Style::Calm, Style::Restarts, Style::Kills, Style::Network, Style::Power, Style::Disk];

    pub fn id(self) -> &'static str {
        match self {
            Style::Calm => "calm",
            Style::Restarts => "restarts",
            Style::Kills => "kills",
            Style::Network => "network",
            Style::Power => "power",
            Style::Disk => "disk",
        }
    }
    pub fn named(id: &str) -> Option<Style> {
        Style::ALL.into_iter().find(|s| s.id() == id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    /// `calls`: how many more disk calls the process gets.
    Kill {
        node: usize,
        calls: u32,
    },
    Power {
        node: usize,
        calls: u32,
    },
    /// Every machine loses power at once.
    Blackout,
    BadSync {
        node: usize,
        calls: u32,
    },
    Drop {
        from: usize,
        to: usize,
        messages: u32,
    },
    Cut {
        a: usize,
        b: usize,
        micros: u64,
    },
    Stall {
        node: usize,
        micros: u64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault {
    pub at: u64,
    pub what: What,
}

#[derive(Clone)]
pub struct Setup {
    pub seed: u64,
    pub sql: String,
    pub workers: usize,
    /// When each edit reaches the input, in microseconds.
    pub edits: Vec<(u64, Edit)>,
    pub faults: Vec<Fault>,
    pub timing: Timing,
    pub read_every: u64,
    /// Usual time for a message to arrive, and how often one takes much longer.
    pub latency: u64,
    pub slow_percent: u64,
}

const SPAN: u64 = 250_000;

impl Setup {
    pub fn random(seed: u64, style: Style) -> Setup {
        let mut rng = Rng::new(seed);
        let (mut a, mut b, mut c) = (rng.fork(), rng.fork(), rng.fork());
        let workers = 1 + a.below(3) as usize;
        let n = 10 + a.below(60) as usize;
        let mut at: Vec<u64> = (0..n).map(|_| a.below(SPAN)).collect();
        at.sort();
        let edits = at.into_iter().zip(make::edits(&mut a, n)).collect();
        let timing = Timing {
            poll: 500 + b.below(3000),
            batch: 1 + b.below(6) as usize,
            per_checkpoint: 4 + b.below(40) as usize,
            beat: 5_000,
            tick: 1_000 + b.below(3000),
            checkpoint: *b.pick(&[2_000, 5_000, 15_000]),
            patience: 25_000 + b.below(20_000),
            whole_every: 1 + b.below(6) as usize,
            remember: 300_000,
        };
        Setup {
            seed,
            sql: make::sql(&mut a),
            workers,
            edits,
            faults: faults(&mut c, style, workers),
            timing,
            read_every: 3_000 + b.below(8_000),
            latency: 50 + b.below(1500),
            slow_percent: *b.pick(&[0, 2, 15]),
        }
    }

    /// Takes out removals of rows that were never added, which leaving out edits can cause.
    pub fn mend(&mut self) {
        let mut live = Set::default();
        for (_, e) in &mut self.edits {
            let t = e.table;
            e.changes.retain(
                |(r, w)| if *w > 0 { live.insert((t, r.clone())) } else { live.remove(&(t, r.clone())) },
            );
        }
        self.edits.retain(|(_, e)| !e.changes.is_empty());
    }

    pub fn job(&self) -> Result<(SharedJob, plan::Plan, Vec<String>), String> {
        let q = sql::parse(&self.sql, &make::tables())?;
        let job = Job { stages: plan::stages(&q.plan), workers: self.workers, timing: self.timing.clone() };
        Ok((Arc::new(job), q.plain, q.columns.into_iter().map(|c| c.0).collect()))
    }

    /// The input of each worker. All changes to one row go to the same one, so they stay in order.
    pub fn inputs(&self) -> Vec<Vec<(u64, Edit)>> {
        let mut out = vec![vec![]; self.workers];
        for (at, e) in &self.edits {
            let id = [e.changes[0].0[0].clone()].into();
            out[owner(&id, self.workers)].push((*at, e.clone()));
        }
        out
    }
}

fn faults(rng: &mut Rng, style: Style, workers: usize) -> Vec<Fault> {
    // Every run gets its own mix, and some kinds are left out: a run with all of them at once
    // mostly shows the loudest one.
    let mut kinds: Vec<u32> = match style {
        Style::Calm => return vec![],
        Style::Restarts | Style::Kills => vec![0],
        Style::Network => vec![0, 1, 2, 3],
        Style::Power => vec![0, 1, 2, 3, 4, 4, 5],
        Style::Disk => vec![0, 1, 2, 3, 4, 4, 5, 6, 6],
    };
    kinds.retain(|_| rng.chance(60));
    if kinds.is_empty() {
        kinds.push(0);
    }
    let count = 1 + rng.below(8);
    let mut out: Vec<Fault> = (0..count)
        .map(|_| {
            let node = rng.below(workers as u64 + 1) as usize;
            let calls = if style == Style::Restarts { 0 } else { rng.below(12) as u32 };
            let other = (node + 1 + rng.below(workers as u64) as usize) % (workers + 1);
            let what = match rng.pick(&kinds) {
                0 => What::Kill { node, calls },
                1 => What::Drop { from: node, to: other, messages: 1 + rng.below(3) as u32 },
                2 => What::Cut { a: node, b: other, micros: 1000 + rng.below(80_000) },
                3 => What::Stall { node, micros: 1000 + rng.below(100_000) },
                4 => What::Power { node, calls },
                5 => What::Blackout,
                _ => What::BadSync { node, calls: rng.below(4) as u32 },
            };
            Fault { at: 2_000 + rng.below(SPAN), what }
        })
        .collect();
    out.sort_by_key(|f| f.at);
    out
}
