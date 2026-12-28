//! One worker, no network: the operators against the plain evaluator.

use rewind::bugs::{self, Bug};
use rewind::codec::{Dec, Enc};
use rewind::engine::ops::{self, State};
use rewind::engine::plan::{Core, stages};
use rewind::engine::sql;
use rewind::make;
use rewind::truth::{answer, bag};
use rewind::value::{Change, Map, Rng, Row, add};

/// Feeds random edits through a query, and compares after every round. Now and then all state is
/// written down and read back into a new engine. Returns the first round that is wrong.
fn run(seed: u64) -> Result<usize, String> {
    let mut rng = Rng::new(seed);
    let tables = make::tables();
    let text = make::sql(&mut rng);
    let q = sql::parse(&text, &tables).map_err(|e| format!("{text}: {e}"))?;
    let plan = stages(&q.plan);
    let fresh = || plan.iter().map(|s| State::new(&s.core, true)).collect::<Vec<_>>();
    let mut states = fresh();
    let mut saved: Vec<Vec<u8>> = vec![];
    let mut view: Map<Row, i64> = Map::default();
    let mut input = vec![vec![]; tables.len()];
    let mut biggest = 0;
    for round in 0..8 {
        let mut inbox: Vec<Vec<(usize, Vec<Change>)>> = vec![vec![]; plan.len()];
        let edits = if round == 0 { vec![] } else { make::continued(&mut rng, &mut input, 12) };
        for (i, s) in plan.iter().enumerate() {
            if let Core::Scan { table } = s.core {
                let rows = edits.iter().filter(|e| e.table == table).flat_map(|e| e.changes.clone());
                inbox[i].push((0, rows.collect()));
            }
        }
        for (i, s) in plan.iter().enumerate() {
            let mut out = vec![];
            for (port, batch) in std::mem::take(&mut inbox[i]) {
                states[i].take(port, batch, &mut out);
            }
            states[i].flush(&mut out);
            ops::steps(&s.steps, &mut out);
            match &s.to {
                Some(to) => inbox[to.stage].push((to.port, out)),
                None => out.iter().for_each(|(r, w)| {
                    add(&mut view, r, *w);
                }),
            }
        }
        let whole = rng.chance(30);
        let mut e = Enc::default();
        states.iter_mut().for_each(|s| s.save(whole, &mut e));
        if whole {
            saved.clear();
        }
        saved.push(e.0);
        if rng.chance(40) {
            states = fresh();
            for bytes in &saved {
                let mut d = Dec(bytes);
                for s in &mut states {
                    s.load(&mut d).ok_or("state could not be read back")?;
                }
                assert!(d.0.is_empty());
            }
        }
        let want = bag(answer(&q.plain, &input));
        let got = view.iter().map(|(r, w)| (r.clone(), *w)).collect();
        if want != got {
            return Err(format!("seed {seed} round {round}: {text}\nwant {want:?}\ngot  {got:?}"));
        }
        biggest = biggest.max(want.len());
    }
    Ok(biggest)
}

#[test]
fn every_round_equals_starting_over() {
    let mut full = 0;
    for seed in 0..6000 {
        full += (run(seed).unwrap_or_else(|e| panic!("{e}")) > 2) as usize;
    }
    assert!(full > 3000, "only {full} questions had an answer worth comparing");
}

#[test]
fn query_mistakes_are_caught() {
    for bug in Bug::ALL.iter().filter(|b| b.group() == bugs::Group::Query) {
        bugs::set(Some(*bug));
        let found = (0..2000).position(|s| run(s).is_err());
        bugs::set(None);
        println!("{}: seed {found:?}", bug.id());
        assert!(found.is_some(), "{} was never noticed", bug.id());
    }
}

#[test]
fn what_is_not_supported_is_refused() {
    let t = make::tables();
    for bad in [
        "SELECT o.qty / 2 FROM orders o",
        "SELECT o.id FROM orders o ORDER BY o.id",
        "SELECT o.id FROM orders o LIMIT 3",
        "SELECT o.id FROM orders o, customers c",
        "SELECT o.id FROM orders o FULL JOIN customers c ON o.id = c.id",
        "SELECT o.id FROM orders o LEFT JOIN customers c ON o.id = c.id AND c.tier = 1",
        "SELECT o.id FROM orders o JOIN customers c ON o.id < c.id",
        "SELECT o.day, o.qty FROM orders o GROUP BY o.day",
        "SELECT o.day FROM orders o WHERE COUNT(*) > 1 GROUP BY o.day",
        "SELECT SUM(DISTINCT o.qty) FROM orders o",
        "SELECT SUM(o.qty) FILTER (WHERE o.paid) FROM orders o",
        "SELECT SUM(o.qty) OVER () FROM orders o",
        "SELECT SUM(c.city) FROM customers c",
        "SELECT AVG(o.qty) FROM orders o",
        "SELECT o.qty = c.city FROM orders o JOIN customers c ON o.id = c.id",
        "SELECT o.day FROM orders o QUALIFY o.day > 1",
        "SELECT o.day FROM orders o TABLESAMPLE (10 PERCENT)",
        "SELECT DISTINCT ON (o.day) o.day FROM orders o",
        "SELECT id FROM orders o JOIN customers c ON o.id = c.id",
        "SELECT o.day, COUNT(*) FROM orders o GROUP BY 1",
        "SELECT 1.5 FROM orders o",
        "SELECT o.qty FROM orders o UNION SELECT c.id FROM customers c",
        "DELETE FROM orders",
        "SELECT o.nothing FROM orders o",
        "SELECT o.id FROM nowhere o",
    ] {
        let r = sql::parse(bad, &t);
        assert!(r.is_err(), "accepted: {bad}");
        println!("{bad}\n    {}", r.err().unwrap());
    }
}
