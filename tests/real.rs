//! The same machines on real threads and real files. The simulator is only worth something if it
//! behaves like this.

use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use rewind::live;
use rewind::real;
use rewind::sim::judge::Judge;
use rewind::value::Rng;

struct Dir(PathBuf);
impl Dir {
    fn new(name: &str) -> Dir {
        let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = std::fs::remove_dir_all(&d);
        Dir(d)
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn threads_and_files_give_right_answers_too() {
    for seed in 0..24 {
        let dir = Dir::new(&format!("threads{seed}"));
        let setup = live::setup(seed, 900);
        let (job, plan, _) = setup.job().unwrap();
        let mut judge = Judge::new(plan, setup.inputs());
        let inputs = live::inputs(&setup);
        let c = real::start(&job, &dir.0, &inputs, 300).unwrap();
        let start = Instant::now();
        while !judge.covered() {
            assert!(start.elapsed() < Duration::from_secs(30), "seed {seed} is stuck");
            for i in &inputs {
                let n = i.here.load(Ordering::Relaxed);
                i.here.store((n + 20).min(i.edits.len() as u64), Ordering::Release);
            }
            if let Ok(a) = c.answers.recv_timeout(Duration::from_millis(2)) {
                judge.check(&a).unwrap_or_else(|w| panic!("seed {seed}: {}", w.text()));
            }
        }
    }
}

#[test]
fn a_killed_process_goes_on_where_it_was() {
    let one = |seed: u64| {
        let dir = Dir::new(&format!("killed{seed}"));
        let setup = live::setup(seed, 1000);
        let mut judge = Judge::new(setup.job().unwrap().1, setup.inputs());
        let mut rng = Rng::new(seed);
        let (mut kills, mut answers) = (0, 0);
        while !judge.covered() {
            let mut child = Command::new(env!("CARGO_BIN_EXE_rewind"))
                .args(["serve", dir.0.to_str().unwrap(), &seed.to_string(), "1000"])
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let mut out = child.stdout.take().unwrap();
            let read = thread::spawn(move || {
                let mut bytes = vec![];
                out.read_to_end(&mut bytes).unwrap();
                bytes
            });
            // Later tries get more time, so that every run ends.
            let until = Instant::now() + Duration::from_millis(40 + rng.below(100 + 30 * kills));
            while Instant::now() < until && child.try_wait().unwrap().is_none() {
                thread::sleep(Duration::from_millis(2));
            }
            if child.try_wait().unwrap().is_none() {
                child.kill().unwrap();
                kills += 1;
            }
            let status = child.wait().unwrap();
            assert!(!matches!(status.code(), Some(3 | 4 | 101)), "seed {seed} ended itself: {status}");
            for a in live::decode(&read.join().unwrap()) {
                answers += 1;
                judge.check(&a).unwrap_or_else(|w| panic!("seed {seed}: {}", w.text()));
            }
            assert!(kills < 200, "seed {seed} makes no progress");
        }
        (kills, answers)
    };
    // On a fast computer a run can end before its kill, so more runs follow until there were enough.
    let (next, kills, answers) = (AtomicU64::new(100), AtomicU64::new(0), AtomicU64::new(0));
    thread::scope(|s| {
        for _ in 0..6 {
            s.spawn(|| {
                loop {
                    let seed = next.fetch_add(1, Ordering::Relaxed);
                    if seed >= 400 || seed >= 112 && kills.load(Ordering::Relaxed) >= 50 {
                        break;
                    }
                    let (k, a) = one(seed);
                    kills.fetch_add(k, Ordering::Relaxed);
                    answers.fetch_add(a, Ordering::Relaxed);
                }
            });
        }
    });
    let (kills, answers) = (kills.into_inner(), answers.into_inner());
    println!("{kills} kills, {answers} answers checked");
    assert!(kills >= 50 && answers >= 200, "{kills} kills, {answers} answers");
}
