//! Many seeds on many cores.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;

use crate::bugs::{self, Bug};
use crate::sim::{Outcome, Setup, Style, Wrong, run};

#[derive(Default, Debug, Clone)]
pub struct Tally {
    pub runs: u64,
    pub wrong: Vec<(u64, String)>,
    pub crashes: u64,
    pub power_cuts: u64,
    pub mid_write: u64,
    pub checkpoints: u64,
    pub messages: u64,
    pub lost: u64,
    pub disk_calls: u64,
    pub simulated_micros: u64,
}

/// One run. A panic inside the engine is a failure like any other.
pub fn safely(setup: &Setup, record: bool) -> Outcome {
    match catch_unwind(AssertUnwindSafe(|| run(setup, record))) {
        Ok(Ok(o)) => o,
        Ok(Err(e)) => panic!("seed {}: {}: {e}", setup.seed, setup.sql),
        Err(p) => {
            let text = p.downcast_ref::<String>().cloned();
            let text = text.or(p.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
            Outcome { wrong: Some(Wrong::Crash(text)), ..Default::default() }
        }
    }
}

/// Keeps panics quiet: a sweep with a planted bug makes thousands.
pub fn hush() {
    std::panic::set_hook(Box::new(|_| {}));
}

/// Runs `count` seeds from `from`. With `first`, stops soon after the first failure.
pub fn sweep(style: Style, bug: Option<Bug>, from: u64, count: u64, first: bool, threads: usize) -> Tally {
    let next = AtomicU64::new(from);
    let stop = AtomicBool::new(false);
    let work = || {
        bugs::set(bug);
        let mut t = Tally::default();
        while !stop.load(Ordering::Relaxed) {
            let seed = next.fetch_add(1, Ordering::Relaxed);
            if seed >= from + count {
                break;
            }
            let o = safely(&Setup::random(seed, style), false);
            t.runs += 1;
            t.crashes += o.crashes as u64;
            t.power_cuts += o.power_cuts as u64;
            t.mid_write += o.mid_write as u64;
            t.checkpoints += o.checkpoints;
            t.messages += o.messages;
            t.lost += o.lost;
            t.disk_calls += o.disk_calls;
            t.simulated_micros += o.ended;
            if let Some(w) = o.wrong {
                t.wrong.push((seed, w.text()));
                stop.store(first, Ordering::Relaxed);
            }
        }
        t
    };
    let mut all = Tally::default();
    thread::scope(|s| {
        for h in (0..threads).map(|_| s.spawn(work)).collect::<Vec<_>>() {
            let t = h.join().unwrap();
            all.runs += t.runs;
            all.wrong.extend(t.wrong);
            all.crashes += t.crashes;
            all.power_cuts += t.power_cuts;
            all.mid_write += t.mid_write;
            all.checkpoints += t.checkpoints;
            all.messages += t.messages;
            all.lost += t.lost;
            all.disk_calls += t.disk_calls;
            all.simulated_micros += t.simulated_micros;
        }
    });
    all.wrong.sort();
    all
}
