//! The numbers behind the page: does the engine hold, and which kind of run notices which mistake?

use serde_json::{Value as Json, json};

use crate::bugs::Bug;
use crate::sim::{Setup, Style, Wrong, shrink::shrink};
use crate::sweep::{Tally, sweep};

const SEEDS: u64 = 10_000;
/// "Never noticed" is a strong claim, so it gets more seeds.
const SEEDS_IF_NONE: u64 = 100_000;

pub fn clean(count: u64, threads: usize) -> Json {
    let one = |s: Style| {
        let t: Tally = sweep(s, None, 10_000_000, count, false, threads);
        eprintln!("{:<9} {} runs, {} crashes, {} wrong", s.id(), t.runs, t.crashes, t.wrong.len());
        json!({
            "style": s.id(), "runs": t.runs, "wrong": t.wrong.len(), "crashes": t.crashes,
            "midWrite": t.mid_write, "powerCuts": t.power_cuts, "checkpoints": t.checkpoints,
            "messages": t.messages, "lost": t.lost, "diskCalls": t.disk_calls,
            "simulatedMinutes": t.simulated_micros / 60_000_000,
        })
    };
    Style::ALL.map(one).into_iter().collect()
}

/// For the bugs whose place in the list is `part` modulo `of`, so that parts can be run apart.
pub fn bugs(part: usize, of: usize, threads: usize) -> Json {
    let mine = Bug::ALL.iter().enumerate().filter(|(i, _)| i % of == part);
    mine.map(|(_, b)| one_bug(*b, threads)).collect()
}

fn one_bug(b: Bug, threads: usize) -> Json {
    let cells = Style::ALL.map(|s| {
        let mut t = sweep(s, Some(b), 0, SEEDS, false, threads);
        if t.wrong.is_empty() {
            let more = sweep(s, Some(b), SEEDS, SEEDS_IF_NONE - SEEDS, false, threads);
            t.runs += more.runs;
            t.wrong = more.wrong;
        }
        (s, t)
    });
    eprintln!("{:<24}{}", b.id(), cells.each_ref().map(|c| format!("{:>8}", c.1.wrong.len())).concat());
    // The clearest story among some, from the mildest kind of run that shows the mistake.
    let (style, t) = cells.iter().find(|c| !c.1.wrong.is_empty()).expect("some run notices it");
    crate::bugs::set(Some(b));
    let small = t.wrong.iter().take(60).filter_map(|(seed, _)| {
        let first = Setup::random(*seed, *style);
        let s = shrink(&first)?;
        let o = &s.outcome;
        // A reader with a wrong result says more than a cluster that stands still.
        let kind = match o.wrong.as_ref()? {
            Wrong::Result { .. } => 0,
            Wrong::WentBack { .. } => 1,
            Wrong::Alarm(_) | Wrong::Crash(_) => 2,
            Wrong::Stuck => 3,
        };
        let empty = o.answers.is_empty() || s.setup.edits.is_empty();
        Some(((empty, kind, o.events.len() + 10 * s.setup.edits.len()), *seed, first, s))
    });
    let best = small.min_by_key(|s| (s.0, s.1));
    crate::bugs::set(None);
    let (_, seed, first, s) = best.expect("a failing seed keeps failing");
    json!({
        "id": b.id(), "group": b.group().id(), "text": b.text(),
        "found": cells.iter().map(|(s, t)| json!({
            "style": s.id(), "runs": t.runs, "wrong": t.wrong.len(), "first": t.wrong.first().map(|w| w.0),
        })).collect::<Json>(),
        "example": {
            "style": style.id(), "seed": seed, "tries": s.tries,
            "faults": [first.faults.len(), s.setup.faults.len()],
            "edits": [first.edits.len(), s.setup.edits.len()],
            "wrong": s.outcome.wrong.unwrap().text(),
        },
    })
}
