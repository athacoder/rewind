//! Random shops and random questions about them.

use crate::engine::plan::{Table, Type};
use crate::value::{Change, Rng, Row, Value};

pub const TABLES: [&str; 3] = ["customers", "products", "orders"];

pub fn tables() -> Vec<Table> {
    let t = |name: &str, cols: &[(&str, Type)]| Table {
        name: name.into(),
        columns: cols.iter().map(|(n, t)| (n.to_string(), *t)).collect(),
    };
    use Type::*;
    vec![
        t(TABLES[0], &[("id", Int), ("city", Str), ("tier", Int)]),
        t(TABLES[1], &[("id", Int), ("kind", Str), ("price", Int)]),
        t(
            TABLES[2],
            &[("id", Int), ("customer", Int), ("product", Int), ("qty", Int), ("day", Int), ("paid", Bool)],
        ),
    ]
}

fn row(rng: &mut Rng, table: usize, id: i64) -> Row {
    let maybe = |rng: &mut Rng, v: Value| if rng.chance(8) { Value::Null } else { v };
    let int = |rng: &mut Rng, lo, hi| {
        let v = rng.range(lo, hi).into();
        maybe(rng, v)
    };
    let word = |rng: &mut Rng, words: &[&str]| {
        let v = (*rng.pick(words)).into();
        maybe(rng, v)
    };
    match table {
        0 => vec![id.into(), word(rng, &["Pune", "Delhi", "Kochi"]), int(rng, 1, 3)],
        1 => vec![id.into(), word(rng, &["book", "lamp", "desk"]), int(rng, -2, 9)],
        _ => {
            let paid = Value::Bool(rng.chance(60));
            vec![id.into(), int(rng, 1, 7), int(rng, 1, 5), int(rng, 0, 4), int(rng, 1, 6), maybe(rng, paid)]
        }
    }
    .into()
}

/// One change to one table. An update is a removal and an addition that belong together.
#[derive(Clone, Debug)]
pub struct Edit {
    pub table: usize,
    pub changes: Vec<Change>,
}

/// Inserts, updates and deletes, in the order in which they happen.
pub fn edits(rng: &mut Rng, n: usize) -> Vec<Edit> {
    continued(rng, &mut vec![vec![]; TABLES.len()], n)
}

/// The same, going on from tables that already hold rows.
pub fn continued(rng: &mut Rng, live: &mut [Vec<Row>], n: usize) -> Vec<Edit> {
    let id_of = |r: &Row| if let Value::Int(id) = r[0] { id } else { unreachable!() };
    let mut next: Vec<i64> = live.iter().map(|t| 1 + t.iter().map(id_of).max().unwrap_or(0)).collect();
    let deletes = *rng.pick(&[5, 20, 35]);
    (0..n)
        .map(|_| {
            let t = *rng.pick(&[0, 1, 2, 2, 2, 2]);
            let mut changes = vec![];
            if live[t].is_empty() || !rng.chance(2 * deletes) {
                let new = row(rng, t, next[t]);
                next[t] += 1;
                live[t].push(new.clone());
                changes.push((new, 1));
            } else {
                let i = rng.below(live[t].len() as u64) as usize;
                let old = live[t].swap_remove(i);
                changes.push((old.clone(), -1));
                if rng.chance(50) {
                    let new = row(rng, t, id_of(&old));
                    live[t].push(new.clone());
                    changes.push((new, 1));
                }
            }
            Edit { table: t, changes }
        })
        .collect()
}

/// A question in SQL. DuckDB must read it the same way, so names are always written in full.
pub fn sql(rng: &mut Rng) -> String {
    if rng.chance(15) {
        return nested(rng);
    }
    let (from, ints, strs) = match rng.below(7) {
        0 => ("orders o", vec!["o.qty", "o.day", "o.customer", "o.product"], vec![]),
        1 => ("customers c", vec!["c.tier", "c.id"], vec!["c.city"]),
        2 => (
            "orders o JOIN customers c ON o.customer = c.id",
            vec!["o.qty", "o.day", "c.tier"],
            vec!["c.city"],
        ),
        3 => (
            "customers c LEFT JOIN orders o ON c.id = o.customer",
            vec!["c.id", "c.tier", "o.qty", "o.day"],
            vec!["c.city"],
        ),
        4 => (
            "orders o JOIN products p ON o.product = p.id LEFT JOIN customers c ON o.customer = c.id",
            vec!["o.qty", "o.day", "p.price", "c.tier"],
            vec!["p.kind", "c.city"],
        ),
        5 => (
            "products p LEFT JOIN orders o ON p.id = o.product AND p.price = o.day",
            vec!["p.price", "o.qty", "p.id"],
            vec!["p.kind"],
        ),
        _ => (
            "orders o JOIN orders q ON o.day = q.day AND o.customer = q.customer",
            vec!["o.qty", "q.qty", "o.day"],
            vec![],
        ),
    };
    let int = |rng: &mut Rng| {
        let a = *rng.pick(&ints);
        match rng.below(6) {
            0 => format!("{a} + {}", rng.pick(&ints)),
            1 => format!("{a} * {}", rng.range(-2, 3)),
            2 => format!("{a} % {}", rng.range(0, 3)),
            3 => format!("({a} - 4) // {}", rng.pick(&ints)),
            _ => a.to_string(),
        }
    };
    let cond = |rng: &mut Rng| {
        let op = *rng.pick(&["=", "<>", "<", "<=", ">", ">="]);
        match rng.below(6) {
            0 => format!("{} IS NULL", rng.pick(&ints)),
            1 => format!("{} IS NOT NULL", rng.pick(&ints)),
            2 if !strs.is_empty() => {
                format!("{} {op} '{}'", rng.pick(&strs), rng.pick(&["Pune", "Delhi", "book", "lamp"]))
            }
            3 if from.contains(" o") => "o.paid".into(),
            _ => format!("{} {op} {}", int(rng), rng.range(0, 5)),
        }
    };
    let mut wh = String::new();
    if rng.chance(55) {
        wh = format!(" WHERE {}", cond(rng));
        while rng.chance(35) {
            let not = if rng.chance(20) { "NOT " } else { "" };
            wh += &format!(" {} {not}({})", rng.pick(&["AND", "OR"]), cond(rng));
        }
    }
    if rng.chance(30) {
        let word = if rng.chance(40) { "DISTINCT " } else { "" };
        let mut cols = vec![int(rng)];
        cols.extend(strs.first().filter(|_| rng.chance(60)).map(|s| s.to_string()));
        return format!("SELECT {word}{} FROM {from}{wh}", named(&cols));
    }
    let mut keys: Vec<String> = vec![];
    if rng.chance(85) {
        keys.push(if !strs.is_empty() && rng.chance(60) { rng.pick(&strs).to_string() } else { int(rng) });
        if rng.chance(25) {
            let k = int(rng);
            if !keys.contains(&k) {
                keys.push(k);
            }
        }
    }
    let aggs: Vec<String> = (0..1 + rng.below(3)).map(|_| agg(rng, &int, &strs)).collect();
    let cols: Vec<String> = keys.iter().chain(&aggs).cloned().collect();
    let by = if keys.is_empty() { String::new() } else { format!(" GROUP BY {}", keys.join(", ")) };
    let having = if rng.chance(20) { " HAVING COUNT(*) > 1" } else { "" };
    format!("SELECT {} FROM {from}{wh}{by}{having}", named(&cols))
}

fn agg(rng: &mut Rng, int: &dyn Fn(&mut Rng) -> String, strs: &[&str]) -> String {
    let f = *rng.pick(&["COUNT(*)", "COUNT(", "SUM(", "MIN(", "MAX(", "COUNT(DISTINCT "]);
    match f {
        "COUNT(*)" => f.into(),
        "SUM(" => format!("SUM({})", int(rng)),
        _ if !strs.is_empty() && rng.chance(30) => format!("{f}{})", rng.pick(strs)),
        _ => format!("{f}{})", int(rng)),
    }
}

fn named(cols: &[String]) -> String {
    cols.iter().enumerate().map(|(i, c)| format!("{c} AS x{i}")).collect::<Vec<_>>().join(", ")
}

fn nested(rng: &mut Rng) -> String {
    match rng.below(4) {
        0 => "SELECT t.n AS x0, COUNT(*) AS x1 FROM (SELECT o.customer AS who, COUNT(*) AS n FROM orders o \
              GROUP BY o.customer) t GROUP BY t.n"
            .into(),
        1 => "SELECT c.city AS x0, t.total AS x1 FROM customers c LEFT JOIN (SELECT o.customer AS who, \
              SUM(o.qty) AS total FROM orders o GROUP BY o.customer) t ON c.id = t.who"
            .into(),
        2 => "SELECT MAX(t.n) AS x0, MIN(t.n) AS x1, COUNT(*) AS x2 FROM (SELECT p.kind AS kind, \
              COUNT(o.id) AS n FROM products p LEFT JOIN orders o ON p.id = o.product GROUP BY p.kind) t"
            .into(),
        _ => format!(
            "SELECT o.id AS x0, t.top AS x1 FROM orders o JOIN (SELECT q.day AS day, MAX(q.qty) AS top FROM \
             orders q WHERE q.qty > {} GROUP BY q.day) t ON o.day = t.day AND o.qty = t.top",
            rng.range(-1, 2)
        ),
    }
}
