//! Makes a failing run small enough to read.

use super::{Outcome, Setup, run};

pub struct Small {
    pub setup: Setup,
    pub outcome: Outcome,
    pub tries: u32,
}

/// Leaves out faults and edits for as long as the run still fails. `None` if it does not fail.
pub fn shrink(first: &Setup) -> Option<Small> {
    let outcome = run(first, true).ok()?;
    outcome.wrong.as_ref()?;
    let mut s = Small { setup: first.clone(), outcome, tries: 1 };
    loop {
        let before = (s.setup.faults.len(), s.setup.edits.len(), s.setup.workers);
        s.part(|s| &mut s.faults);
        s.part(|s| &mut s.edits);
        for workers in 1..s.setup.workers {
            let mut next = s.setup.clone();
            next.workers = workers;
            // Faults name machines, and some of those are gone now.
            next.faults.retain(|f| nodes(&f.what).iter().all(|n| *n <= workers));
            if s.keep(next) {
                break;
            }
        }
        if before == (s.setup.faults.len(), s.setup.edits.len(), s.setup.workers) {
            return Some(s);
        }
    }
}

fn nodes(w: &super::What) -> Vec<usize> {
    use super::What::*;
    match *w {
        Kill { node, .. } | Power { node, .. } | BadSync { node, .. } | Stall { node, .. } => vec![node],
        Drop { from, to, .. } => vec![from, to],
        Cut { a, b, .. } => vec![a, b],
        Blackout => vec![],
    }
}

impl Small {
    fn keep(&mut self, next: Setup) -> bool {
        self.tries += 1;
        match run(&next, true) {
            Ok(o) if o.wrong.is_some() => {
                (self.setup, self.outcome) = (next, o);
                true
            }
            _ => false,
        }
    }

    /// Tries without the first half, the second half, then quarters, and so on.
    fn part<T: Clone>(&mut self, list: impl Fn(&mut Setup) -> &mut Vec<T>) {
        let mut size = list(&mut self.setup).len().div_ceil(2);
        while size > 0 {
            let mut at = 0;
            while at < list(&mut self.setup).len() {
                let mut next = self.setup.clone();
                let l = list(&mut next);
                let end = (at + size).min(l.len());
                l.drain(at..end);
                next.mend();
                if !self.keep(next) {
                    at += size;
                }
            }
            size /= 2;
        }
    }
}
