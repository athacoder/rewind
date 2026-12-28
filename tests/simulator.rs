//! The whole engine in the simulator. Four things must hold: the engine is right, a seed always
//! tells the same story, the judge notices planted mistakes, and a failing story can be made short.

use rewind::bugs::{self, Bug, Group};
use rewind::sim::{Setup, Style, run, shrink::shrink};
use rewind::sweep::{hush, sweep};

fn threads() -> usize {
    std::thread::available_parallelism().map_or(2, |n| (n.get() / 3).max(1))
}

#[test]
fn no_answer_is_ever_wrong() {
    for style in Style::ALL {
        let t = sweep(style, None, 1_000_000, 15_000, false, threads());
        assert!(t.wrong.is_empty(), "{}: {:?}", style.id(), &t.wrong[..t.wrong.len().min(3)]);
        assert!(t.checkpoints > 10 * t.runs, "{}: the engine hardly ran", style.id());
        // A quiet simulator proves nothing, so make sure that it really caused trouble.
        assert_eq!(t.crashes > t.runs / 2, style != Style::Calm, "{}: {} crashes", style.id(), t.crashes);
        assert_eq!(
            t.mid_write > t.runs / 2,
            !matches!(style, Style::Calm | Style::Restarts),
            "{}",
            style.id()
        );
        assert_eq!(t.power_cuts > t.runs / 2, matches!(style, Style::Power | Style::Disk), "{}", style.id());
        assert_eq!(
            t.lost > t.runs,
            matches!(style, Style::Network | Style::Power | Style::Disk),
            "{}",
            style.id()
        );
    }
}

#[test]
fn one_seed_one_story() {
    for style in Style::ALL {
        for seed in 0..150 {
            let s = Setup::random(seed, style);
            let (a, b) = (run(&s, true).unwrap(), run(&s, true).unwrap());
            assert!(a.events == b.events && a.flights == b.flights, "{} {seed}", style.id());
            assert_eq!(a.hash, run(&s, false).unwrap().hash, "watching must not change the story");
            assert_eq!(a.hash, b.hash);
        }
    }
}

#[test]
fn every_planted_mistake_is_noticed() {
    hush();
    for bug in Bug::ALL {
        let t = sweep(Style::Disk, Some(*bug), 0, 60_000, true, threads());
        assert!(!t.wrong.is_empty(), "{} was never noticed", bug.id());
    }
}

#[test]
fn kills_cannot_show_what_only_a_power_cut_breaks() {
    hush();
    for bug in [Bug::NoFileSync, Bug::NoFolderSync, Bug::NoCommitSync, Bug::RenameFirst] {
        assert_eq!(bug.group(), Group::Disk);
        assert!(sweep(Style::Kills, Some(bug), 0, 3000, false, threads()).wrong.is_empty(), "{}", bug.id());
        assert!(!sweep(Style::Power, Some(bug), 0, 9000, true, threads()).wrong.is_empty(), "{}", bug.id());
    }
}

#[test]
fn a_failing_story_gets_shorter_and_still_fails() {
    bugs::set(Some(Bug::NoCommitSync));
    let failing =
        (0..).map(|s| Setup::random(s, Style::Power)).filter(|s| run(s, false).unwrap().wrong.is_some());
    for setup in failing.take(10) {
        let small = shrink(&setup).unwrap();
        assert!(
            small.setup.faults.len() <= setup.faults.len() && small.setup.edits.len() <= setup.edits.len()
        );
        assert!(small.setup.faults.len() <= 3, "{:?}", small.setup.faults);
        assert_eq!(run(&small.setup, true).unwrap().events, small.outcome.events);
        assert!(small.outcome.wrong.is_some());
    }
    bugs::set(None);
    assert!(shrink(&Setup::random(1, Style::Power)).is_none(), "nothing to shrink in a run that is right");
}
