//! Real runs of the engine: one that can be killed from outside, and one that is timed.

use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value as Json, json};

use crate::codec::{Dec, Enc, frame, unframe};
use crate::engine::{ops, plan, sql};
use crate::make::{self, Edit};
use crate::node::reader::Answer;
use crate::node::worker::owner;
use crate::node::{Id, Job};
use crate::real::{self, Cluster, Input};
use crate::sim::{Setup, Style};
use crate::value::{Rng, Row, Value};

/// A random question with a longer input than the simulator's, all of it from the seed.
pub fn setup(seed: u64, edits: usize) -> Setup {
    let mut s = Setup::random(seed, Style::Calm);
    s.timing = real::timing();
    s.timing.per_checkpoint = 200;
    s.timing.patience = 1_000_000;
    s.timing.whole_every = 5;
    s.edits = make::edits(&mut Rng::new(seed), edits).into_iter().map(|e| (0, e)).collect();
    s
}

pub fn inputs(setup: &Setup) -> Vec<Input> {
    let list = |i: Vec<(u64, Edit)>| Arc::new(i.into_iter().map(|e| e.1).collect());
    setup.inputs().into_iter().map(|i| Input { edits: list(i), here: Default::default() }).collect()
}

/// Runs until it is killed or has shown everything, and writes each answer to stdout.
pub fn serve(dir: &Path, seed: u64, edits: usize) -> std::io::Result<()> {
    let setup = setup(seed, edits);
    let (job, ..) = setup.job().expect("the question can be read");
    let inputs = inputs(&setup);
    let c = real::start(&job, dir, &inputs, 500)?;
    let mut last = None;
    loop {
        for i in &inputs {
            let n = i.here.load(Ordering::Relaxed);
            i.here.store((n + 7).min(i.edits.len() as u64), Ordering::Release);
        }
        let Ok(a) = c.answers.recv_timeout(Duration::from_millis(2)) else { continue };
        if last != Some(a.id) {
            last = Some(a.id);
            let mut out = std::io::stdout().lock();
            out.write_all(&encode(&a))?;
            out.flush()?;
        }
        if a.upto.iter().zip(&inputs).all(|(u, i)| *u == i.edits.len() as u64) {
            return Ok(());
        }
    }
}

fn encode(a: &Answer) -> Vec<u8> {
    let mut e = Enc::default();
    [a.id.n, a.id.run, a.upto.len() as u64].into_iter().chain(a.upto.iter().copied()).for_each(|v| e.u64(v));
    ops::put_rows(a.rows.len(), a.rows.iter().map(|(r, w)| (r, w)), &mut e);
    frame(&e.0)
}

/// Whole answers only: a process that is killed can leave half of one.
pub fn decode(mut bytes: &[u8]) -> Vec<Answer> {
    let mut out = vec![];
    while let Some((body, len)) = unframe(bytes) {
        let mut d = Dec(body);
        let mut num = || d.u64().unwrap();
        let id = Id { n: num(), run: num() };
        let upto = (0..num()).map(|_| num()).collect();
        out.push(Answer { id, upto, rows: ops::get_rows(&mut d).unwrap() });
        bytes = &bytes[len..];
    }
    out
}

pub const QUESTION: &str = "SELECT c.city AS city, COUNT(*) AS orders, SUM(o.qty) AS items FROM orders o \
                            JOIN customers c ON o.customer = c.id GROUP BY c.city";
const CITIES: i64 = 100;

fn order(rng: &mut Rng, id: i64, customers: i64) -> Row {
    let paid = Value::Bool(rng.chance(60));
    let ints = [id, rng.range(1, customers), rng.range(1, 500), rng.range(1, 9), rng.range(1, 365)];
    ints.into_iter().map(Value::from).chain([paid]).collect::<Vec<_>>().into()
}

/// Loads `orders` rows, then times `batches` small batches one after another: from the moment the
/// batch is there until a reader holds the new, saved result. Leaves the rows in `dir` for DuckDB.
pub fn bench(dir: &Path, orders: i64, workers: usize, batches: usize, batch: i64) -> std::io::Result<Json> {
    let mut rng = Rng::new(1);
    let customers = (orders / 10).max(1);
    let q = sql::parse(QUESTION, &make::tables()).unwrap();
    let job = Arc::new(Job { stages: plan::stages(&q.plan), workers, timing: real::timing() });

    let mut lists: Vec<Vec<Edit>> = vec![vec![]; workers];
    let mut give = |table: usize, changes: Vec<(Row, i64)>| {
        let id: Row = [changes[0].0[0].clone()].into();
        lists[owner(&id, workers)].push(Edit { table, changes });
        lists.iter().map(|l| l.len() as u64).collect::<Vec<_>>()
    };
    let csv = |name: &str| std::fs::File::create(dir.join(name)).map(std::io::BufWriter::new);
    let line = |r: &Row| r.iter().map(Value::to_string).collect::<Vec<_>>().join(",");
    let (mut c, mut o, mut b) = (csv("customers.csv")?, csv("orders.csv")?, csv("batches.csv")?);
    for id in 1..=customers {
        let city = format!("city{}", rng.range(1, CITIES));
        let row: Row = [id.into(), city.as_str().into(), rng.range(1, 3).into()].into();
        writeln!(c, "{}", line(&row))?;
        give(0, vec![(row, 1)]);
    }
    let mut live = vec![];
    let mut loaded = vec![];
    for id in 1..=orders {
        let row = order(&mut rng, id, customers);
        writeln!(o, "{}", line(&row))?;
        live.push(row.clone());
        loaded = give(2, vec![(row, 1)]);
    }
    // Half of a batch are new orders, a quarter are changed, and a quarter are deleted.
    let mut marks = vec![];
    let mut next = orders + 1;
    for n in 0..batches {
        let mut mark = vec![];
        for i in 0..batch {
            let mut changes = vec![];
            let mut id = next;
            if i % 2 == 0 {
                next += 1;
            } else {
                let old = live.swap_remove(rng.below(live.len() as u64) as usize);
                let Value::Int(old_id) = old[0] else { unreachable!() };
                id = old_id;
                changes.push((old, -1));
            }
            if i % 4 != 3 {
                let new = order(&mut rng, id, customers);
                live.push(new.clone());
                changes.push((new, 1));
            }
            for (r, w) in &changes {
                writeln!(b, "{n},{w},{}", line(r))?;
            }
            mark = give(2, changes);
        }
        marks.push(mark);
    }
    drop((c, o, b));

    let inputs: Vec<Input> =
        lists.into_iter().map(|l| Input { edits: Arc::new(l), here: Default::default() }).collect();
    let files = dir.join("engine");
    let cluster = real::start(&job, &files, &inputs, 200)?;
    let reach = |mark: &[u64]| -> (f64, Answer) {
        let start = Instant::now();
        inputs.iter().zip(mark).for_each(|(i, m)| i.here.store(*m, Ordering::Release));
        let a = wait(&cluster, mark);
        (start.elapsed().as_secs_f64(), a)
    };
    let (load, _) = reach(&loaded);
    thread::sleep(Duration::from_millis(300));
    let mut times = vec![];
    let mut answer = None;
    for m in &marks {
        let (t, a) = reach(m);
        times.push(t);
        answer = Some(a);
    }
    drop(cluster);
    let start = Instant::now();
    let cluster = real::start(&job, &files, &inputs, 200)?;
    wait(&cluster, marks.last().unwrap());
    let restart = start.elapsed().as_secs_f64();
    drop(cluster);

    let cell = |v: &Value| match v {
        Value::Int(i) => json!(i),
        v => json!(v.to_string()),
    };
    let rows = answer.unwrap().rows;
    assert!(rows.iter().all(|(_, w)| *w == 1));
    Ok(json!({
        "orders": orders, "workers": workers, "batch": batch, "load": load, "restart": restart, "times": times,
        "answer": rows.iter().map(|(r, _)| r.iter().map(cell).collect::<Json>()).collect::<Json>(),
    }))
}

fn wait(c: &Cluster, mark: &[u64]) -> Answer {
    loop {
        let a = c.answers.recv().expect("the engine is running");
        if a.upto.iter().zip(mark).all(|(u, m)| u >= m) {
            return a;
        }
    }
}
