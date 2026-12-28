//! The simulator for the page. Everything goes out as JSON text in memory that the page reads.

use std::cell::RefCell;

use serde_json::{Value as Json, json};

use crate::bugs::{self, Bug};
use crate::make::TABLES;
use crate::node::worker::owner;
use crate::sim::judge::Judge;
use crate::sim::shrink::shrink;
use crate::sim::{Outcome, Setup, Style, What, run};
use crate::truth::Bag;
use crate::value::{Row, Value};

/// More is not readable on a page anyway.
const ROWS: usize = 12;
const FLIGHTS: usize = 6000;
const EVENTS: usize = 1500;

fn cells(r: &Row) -> Json {
    r.iter()
        .map(|v| match v {
            Value::Null => Json::Null,
            Value::Bool(b) => json!(b),
            Value::Int(i) => json!(i),
            Value::Str(s) => json!(&**s),
        })
        .collect()
}

fn fault(at: u64, w: &What) -> Json {
    let ms = |m: &u64| format!("{} ms", m.div_ceil(1000));
    let name = |n: &usize| if *n == 0 { "the coordinator".into() } else { format!("worker {n}") };
    let when = |c: &u32| if *c == 0 { String::new() } else { format!(", {c} disk calls later") };
    let (node, text) = match w {
        What::Kill { node, calls } => (*node, format!("kill {}{}", name(node), when(calls))),
        What::Power { node, calls } => (*node, format!("cut the power of {}{}", name(node), when(calls))),
        What::Blackout => (0, "cut the power everywhere".into()),
        What::BadSync { node, .. } => (*node, format!("fail one sync of {}", name(node))),
        What::Drop { from, to, messages } => {
            (*from, format!("lose {messages} messages from {} to {}", name(from), name(to)))
        }
        What::Cut { a, b, micros } => (*a, format!("cut {} from {} for {}", name(a), name(b), ms(micros))),
        What::Stall { node, micros } => (*node, format!("freeze {} for {}", name(node), ms(micros))),
    };
    json!({"at": at, "node": node, "text": text})
}

pub fn story(setup: &Setup, o: &Outcome) -> Json {
    let (_, plan, columns) = setup.job().expect("it ran before");
    let mut judge = Judge::new(plan, setup.inputs());
    let table = |b: &Bag| {
        let mut rows: Vec<_> = b.iter().collect();
        rows.sort();
        json!({
            "total": rows.iter().map(|r| r.1).sum::<i64>(),
            "rows": rows.iter().take(ROWS).map(|(r, w)| json!([cells(r), w])).collect::<Json>(),
        })
    };
    let answers = o.answers.iter().map(|(at, a)| {
        let mut got = Bag::new();
        a.rows.iter().for_each(|(r, w)| *got.entry(r.clone()).or_default() += w);
        got.retain(|_, w| *w != 0);
        let want = judge.truth(&a.upto);
        let right = got == *want;
        json!({
            "at": at, "n": a.id.n, "run": a.id.run, "upto": a.upto, "right": right, "got": table(&got),
            "want": if right { Json::Null } else { table(want) },
        })
    });
    json!({
        "sql": setup.sql, "columns": columns, "workers": setup.workers, "seed": setup.seed,
        "hash": format!("{:016x}", o.hash), "ended": o.ended, "crashes": o.crashes,
        "messages": o.messages, "lost": o.lost, "wrong": o.wrong.as_ref().map(|w| w.text()),
        "answers": answers.collect::<Json>(),
        "faults": setup.faults.iter().map(|f| fault(f.at, &f.what)).collect::<Json>(),
        "edits": setup.edits.iter().map(|(at, e)| json!({
            "at": at, "table": TABLES[e.table],
            "worker": owner(&[e.changes[0].0[0].clone()].into(), setup.workers) + 1,
            "changes": e.changes.iter().map(|(r, w)| json!([w, cells(r)])).collect::<Json>(),
        })).collect::<Json>(),
        "events": o.events.iter().take(EVENTS).map(|e| json!([e.at, e.node, e.kind, e.text])).collect::<Json>(),
        "flights": o.flights.iter().take(FLIGHTS).map(|f| {
            json!([f.from, f.to, f.sent, f.arrives, f.msg.chars().take(150).collect::<String>()])
        }).collect::<Json>(),
    })
}

thread_local!(static OUT: RefCell<String> = const { RefCell::new(String::new()) });

fn give(j: Json) -> *const u8 {
    OUT.with_borrow_mut(|o| {
        *o = j.to_string();
        o.as_ptr()
    })
}

fn pick(bug: i32, style: u32) -> Style {
    bugs::set(usize::try_from(bug).ok().and_then(|b| Bug::ALL.get(b).copied()));
    Style::ALL[style as usize % Style::ALL.len()]
}

/// Bytes in the last answer.
#[unsafe(no_mangle)]
pub extern "C" fn length() -> usize {
    OUT.with_borrow(String::len)
}

/// The story of one seed. With `small`, of the smallest version of it that still fails.
#[unsafe(no_mangle)]
pub extern "C" fn tell(bug: i32, style: u32, seed: u32, small: u32) -> *const u8 {
    let setup = Setup::random(seed as u64, pick(bug, style));
    if small != 0
        && let Some(s) = shrink(&setup)
    {
        let mut j = story(&s.setup, &s.outcome);
        j["tries"] = json!(s.tries);
        j["before"] = json!([setup.faults.len(), setup.edits.len()]);
        return give(j);
    }
    give(story(&setup, &run(&setup, true).expect("made questions can be read")))
}

/// Runs seeds until one fails: `[runs, crashes, seed or null]`.
#[unsafe(no_mangle)]
pub extern "C" fn hunt(bug: i32, style: u32, from: u32, count: u32) -> *const u8 {
    let style = pick(bug, style);
    let mut crashes = 0;
    for i in 0..count {
        let o = run(&Setup::random((from + i) as u64, style), false).expect("made questions can be read");
        crashes += o.crashes;
        if o.wrong.is_some() {
            return give(json!([i + 1, crashes, from + i]));
        }
    }
    give(json!([count, crashes, null]))
}

/// One digest for many seeds, to show that a seed means the same here as anywhere else.
#[unsafe(no_mangle)]
pub extern "C" fn digest(bug: i32, style: u32, from: u32, count: u32) -> *const u8 {
    let style = pick(bug, style);
    let one = |s| run(&Setup::random(s as u64, style), false).expect("made questions can be read").hash;
    give((from..from + count).map(|s| json!(format!("{:016x}", one(s)))).collect())
}

/// The same for the native build.
pub fn digest_text(bug: i32, style: u32, from: u32, count: u32) -> String {
    digest(bug, style, from, count);
    OUT.with_borrow(String::clone)
}
