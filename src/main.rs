use std::process::exit;
use std::time::Instant;

use rewind::bugs::{self, Bug};
use rewind::engine::sql;
use rewind::sim::shrink::shrink;
use rewind::sim::{Setup, Style};
use rewind::value::{Rng, Value};
use rewind::{live, make, study, sweep, truth, web};
use serde_json::{Value as Json, json};

fn cell(v: &Value) -> Json {
    match v {
        Value::Null => Json::Null,
        Value::Bool(b) => json!(b),
        Value::Int(i) => json!(i),
        Value::Str(s) => json!(&**s),
    }
}

/// Questions, tables and the plain evaluator's answers, for `checks/duckdb_agrees.py`.
fn cases(from: u64, to: u64) {
    let rows = |rows: &[rewind::value::Row]| -> Json {
        rows.iter().map(|r| r.iter().map(cell).collect::<Json>()).collect()
    };
    for seed in from..to {
        let mut rng = Rng::new(seed);
        let text = make::sql(&mut rng);
        let mut live = vec![vec![]; make::TABLES.len()];
        let n = rng.below(60) as usize;
        make::continued(&mut rng, &mut live, n);
        let q = sql::parse(&text, &make::tables()).unwrap_or_else(|e| panic!("{text}: {e}"));
        let answer = truth::answer(&q.plain, &live);
        println!(
            "{}",
            json!({"sql": text, "tables": live.iter().map(|t| rows(t)).collect::<Vec<_>>(), "answer": rows(&answer)})
        );
    }
}

fn sim(style: Style, bug: Option<Bug>, from: u64, count: u64) -> bool {
    sweep::hush();
    let start = Instant::now();
    let t = sweep::sweep(style, bug, from, count, false, threads());
    let s = start.elapsed().as_secs_f64();
    println!(
        "{} runs in {s:.1} s: {} crashes ({} in the middle of saving, {} power cuts), {} checkpoints, {} \
         messages ({} lost), {:.0} simulated minutes",
        t.runs,
        t.crashes,
        t.mid_write,
        t.power_cuts,
        t.checkpoints,
        t.messages,
        t.lost,
        t.simulated_micros as f64 / 6e7
    );
    println!("{} wrong", t.wrong.len());
    for (seed, text) in t.wrong.iter().take(8) {
        println!("  seed {seed}: {}", text.chars().take(200).collect::<String>());
    }
    t.wrong.is_empty()
}

fn threads() -> usize {
    std::thread::available_parallelism().map_or(4, |n| n.get().saturating_sub(4).max(1))
}

fn show(style: Style, bug: Option<Bug>, seed: u64, small: bool) {
    bugs::set(bug);
    let mut setup = Setup::random(seed, style);
    let mut o = sweep::safely(&setup, true);
    if small && let Some(s) = shrink(&setup) {
        println!("smaller after {} tries", s.tries);
        (setup, o) = (s.setup, s.outcome);
    }
    println!("{}\n{} workers, {} edits", setup.sql, setup.workers, setup.edits.len());
    setup.faults.iter().for_each(|f| println!("{:>8.2} ms  {:?}", f.at as f64 / 1e3, f.what));
    println!("---");
    for e in &o.events {
        let who = if e.node == 0 {
            "coordinator".into()
        } else if e.node > setup.workers {
            "reader".into()
        } else {
            format!("worker {}", e.node)
        };
        println!("{:>8.2} ms  {who:<12} {}", e.at as f64 / 1e3, e.text);
    }
    println!("{}", o.wrong.map_or("nothing wrong".into(), |w| w.text()));
}

const HELP: &str = "rewind sim [STYLE] [FROM COUNT] [--bug BUG]   run many seeds
rewind show STYLE SEED [--bug BUG] [--small]  tell the story of one
rewind study clean COUNT                      the engine as it is, COUNT runs of each style
rewind study bugs PART OF                     which kind of run notices which mistake
rewind serve DIR SEED EDITS                   a real cluster that writes its answers to stdout
rewind digest BUG STYLE FROM COUNT            digests, to compare with the browser
rewind bench DIR ORDERS WORKERS BATCHES SIZE  time real updates
rewind cases FROM TO                          questions and answers, to check with DuckDB
styles: calm, restarts, kills, network, power, disk";

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut bug = None;
    if let Some(i) = args.iter().position(|a| a == "--bug") {
        let id = args.get(i + 1).cloned().unwrap_or_default();
        bug = Bug::named(&id);
        if bug.is_none() {
            eprintln!("bugs: {}", Bug::ALL.iter().map(|b| b.id()).collect::<Vec<_>>().join(", "));
            exit(2);
        }
        args.drain(i..i + 2);
    }
    let small = args.iter().position(|a| a == "--small").map(|i| args.remove(i)).is_some();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let num = |s: &str| {
        s.parse::<u64>().unwrap_or_else(|_| {
            eprintln!("{s} is not a number");
            exit(2)
        })
    };
    let style = |s: &str| {
        Style::named(s).unwrap_or_else(|| {
            eprintln!("{HELP}");
            exit(2)
        })
    };
    match args[..] {
        ["cases", from, to] => cases(num(from), num(to)),
        ["sim"] => exit(!sim(Style::Disk, bug, 0, 20_000) as i32),
        ["sim", s] => exit(!sim(style(s), bug, 0, 20_000) as i32),
        ["sim", s, from, count] => exit(!sim(style(s), bug, num(from), num(count)) as i32),
        ["digest", bug, style, from, count] => {
            let n = |s: &str| s.parse::<i32>().unwrap();
            println!("{}", web::digest_text(n(bug), n(style) as u32, n(from) as u32, n(count) as u32));
        }
        ["study", "clean", count] => {
            sweep::hush();
            println!("{}", study::clean(num(count), threads()));
        }
        ["study", "bugs", part, of] => {
            sweep::hush();
            println!("{}", study::bugs(num(part) as usize, num(of) as usize, threads()));
        }
        ["serve", dir, seed, edits] => live::serve(dir.as_ref(), num(seed), num(edits) as usize).unwrap(),
        ["bench", dir, orders, workers, batches, batch] => {
            let (w, n) = (num(workers) as usize, num(batches) as usize);
            let r = live::bench(dir.as_ref(), num(orders) as i64, w, n, num(batch) as i64);
            println!("{}", r.unwrap());
        }
        ["show", s, seed] => show(style(s), bug, num(seed), small),
        _ => eprintln!("{HELP}"),
    }
}
