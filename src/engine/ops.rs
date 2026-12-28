//! The parts of a query that remember rows. Each takes changes in and gives changes out, and can
//! write down what it changed since it was last asked.

use std::collections::BTreeMap;

use super::expr::Expr;
use super::plan::{Agg, AggFn, Core, Step};
use crate::bugs::{self, Bug};
use crate::codec::{Dec, Enc};
use crate::value::{Change, Map, Row, Set, Value, add};

pub fn steps(steps: &[Step], batch: &mut Vec<Change>) {
    for s in steps {
        match s {
            Step::Filter(e) => batch.retain(|(r, _)| e.is_true(r)),
            Step::Project(to) => {
                batch.iter_mut().for_each(|(r, _)| *r = to.iter().map(|e| e.eval(r)).collect())
            }
        }
    }
}

pub fn key(keys: &[Expr], row: &Row) -> Row {
    keys.iter().map(|k| k.eval(row)).collect()
}

pub enum State {
    None,
    Join(Join),
    Group(Group),
}

impl State {
    /// `first` is the worker that answers for a total over no rows at all.
    pub fn new(core: &Core, first: bool) -> State {
        match core {
            Core::Scan { .. } => State::None,
            Core::Join { a_keys, b_keys, left, b_width } => State::Join(Join {
                keys: [a_keys.clone(), b_keys.clone()],
                sides: Default::default(),
                left: *left,
                blank: vec![Value::Null; *b_width],
                changed: Default::default(),
            }),
            Core::Group { keys, aggs } => {
                let mut g = Group {
                    keys: keys.clone(),
                    aggs: aggs.clone(),
                    groups: Map::default(),
                    touched: Set::default(),
                };
                if keys.is_empty() && first && !bugs::has(Bug::NoRowForEmpty) {
                    let all: Row = [].into();
                    g.groups.insert(all.clone(), g.fresh());
                    g.touched.insert(all);
                }
                State::Group(g)
            }
        }
    }

    pub fn take(&mut self, port: usize, batch: Vec<Change>, out: &mut Vec<Change>) {
        match self {
            State::None => out.extend(batch),
            State::Join(j) => j.take(port, batch, out),
            State::Group(g) => g.take(batch),
        }
    }

    /// Called at a barrier, when the input is whole: gives what was held back until now.
    pub fn flush(&mut self, out: &mut Vec<Change>) {
        if let State::Group(g) = self {
            g.flush(out);
        }
    }

    /// Writes the changes since the last call, or everything.
    pub fn save(&mut self, everything: bool, e: &mut Enc) {
        match self {
            State::None => {}
            State::Join(j) => j.save(everything, e),
            State::Group(g) => g.save(everything, e),
        }
    }

    pub fn load(&mut self, d: &mut Dec) -> Option<()> {
        match self {
            State::None => Some(()),
            State::Join(j) => j.load(d),
            State::Group(g) => g.load(d),
        }
    }
}

#[derive(Default)]
struct Bucket {
    rows: Map<Row, i64>,
    total: i64,
}

pub struct Join {
    keys: [Vec<Expr>; 2],
    sides: [Map<Row, Bucket>; 2],
    left: bool,
    blank: Vec<Value>,
    changed: [Map<Row, i64>; 2],
}

fn paste(a: &Row, b: &[Value]) -> Row {
    a.iter().chain(b).cloned().collect()
}

impl Join {
    fn take(&mut self, port: usize, batch: Vec<Change>, out: &mut Vec<Change>) {
        for (row, w) in batch {
            let k = key(&self.keys[port], &row);
            if k.contains(&Value::Null) {
                // NULL equals nothing, so the row is not kept: it can never find a match.
                if self.left && port == 0 {
                    out.push((paste(&row, &self.blank), w));
                }
                continue;
            }
            let other = self.sides[1 - port].get(&k);
            let others = other.iter().flat_map(|b| &b.rows);
            if port == 0 {
                out.extend(others.map(|(b, bw)| (paste(&row, b), w * bw)));
                if self.left && other.is_none_or(|b| b.total <= 0) {
                    out.push((paste(&row, &self.blank), w));
                }
            } else {
                let before = self.sides[1].get(&k).map_or(0, |b| b.total);
                let (had, has) = (before > 0, before + w > 0);
                for (a, aw) in others {
                    out.push((paste(a, &row), aw * w));
                    if self.left && had != has && !(had && bugs::has(Bug::LeftJoinForgets)) {
                        out.push((paste(a, &self.blank), if had { *aw } else { -aw }));
                    }
                }
            }
            add(&mut self.changed[port], &row, w);
            self.put(port, k, row, w);
        }
    }

    fn put(&mut self, port: usize, k: Row, row: Row, w: i64) {
        let bucket = self.sides[port].entry(k.clone()).or_default();
        add(&mut bucket.rows, &row, w);
        bucket.total += w;
        if bucket.rows.is_empty() {
            self.sides[port].remove(&k);
        }
    }

    fn save(&mut self, everything: bool, e: &mut Enc) {
        for port in 0..2 {
            let changed = std::mem::take(&mut self.changed[port]);
            if everything {
                let rows = || self.sides[port].values().flat_map(|b| &b.rows);
                put_rows(rows().count(), rows(), e);
            } else {
                put_rows(changed.len(), changed.iter(), e);
            }
        }
    }

    fn load(&mut self, d: &mut Dec) -> Option<()> {
        for port in 0..2 {
            for (row, w) in get_rows(d)? {
                self.put(port, key(&self.keys[port], &row), row, w);
            }
        }
        Some(())
    }
}

pub fn put_rows<'a>(n: usize, rows: impl Iterator<Item = (&'a Row, &'a i64)>, e: &mut Enc) {
    e.u64(n as u64);
    for (row, w) in rows {
        e.row(row);
        e.i64(*w);
    }
}

pub fn get_rows(d: &mut Dec) -> Option<Vec<Change>> {
    let n = d.u64()?;
    (0..n).map(|_| Some((d.row()?, d.i64()?))).collect()
}

enum Cell {
    Count(i64),
    Sum {
        n: i64,
        total: i128,
    },
    /// All values, because the next smallest is needed when the smallest is deleted.
    Bag {
        all: BTreeMap<Value, i64>,
        changed: Map<Value, i64>,
    },
}

struct Entry {
    rows: i64,
    cells: Vec<Cell>,
    shown: Option<Row>,
}

pub struct Group {
    keys: Vec<Expr>,
    aggs: Vec<Agg>,
    groups: Map<Row, Entry>,
    touched: Set<Row>,
}

impl Group {
    fn fresh(&self) -> Entry {
        let cells = self.aggs.iter().map(|a| match a.f {
            AggFn::CountAll | AggFn::Count => Cell::Count(0),
            AggFn::Sum => Cell::Sum { n: 0, total: 0 },
            AggFn::Min | AggFn::Max | AggFn::CountDistinct => {
                Cell::Bag { all: BTreeMap::new(), changed: Map::default() }
            }
        });
        Entry { rows: 0, cells: cells.collect(), shown: None }
    }

    fn take(&mut self, batch: Vec<Change>) {
        for (row, w) in batch {
            let k = key(&self.keys, &row);
            if !self.groups.contains_key(&k) {
                self.groups.insert(k.clone(), self.fresh());
            }
            let g = self.groups.get_mut(&k).unwrap();
            g.rows += w;
            for (cell, agg) in g.cells.iter_mut().zip(&self.aggs) {
                let v = agg.arg.eval(&row);
                if v == Value::Null && agg.f != AggFn::CountAll {
                    continue;
                }
                match (cell, v) {
                    (Cell::Count(n), _) => *n += w,
                    (Cell::Sum { n, total }, Value::Int(v)) => {
                        *n += w;
                        *total += v as i128 * w as i128;
                    }
                    (Cell::Bag { all, changed }, v) => {
                        if bugs::has(Bug::MinForgets) && w < 0 && all.keys().next() == Some(&v) {
                            continue;
                        }
                        add(changed, &v, w);
                        weigh(all, v, w);
                    }
                    (Cell::Sum { .. }, v) => unreachable!("SUM of {v:?}"),
                }
            }
            self.touched.insert(k);
        }
    }

    fn flush(&mut self, out: &mut Vec<Change>) {
        for k in &self.touched {
            let g = self.groups.get_mut(k).unwrap();
            let alive = g.rows != 0 || self.keys.is_empty() || bugs::has(Bug::EmptyGroupStays);
            let now = alive.then(|| {
                let cells = g.cells.iter().zip(&self.aggs).map(|(c, a)| c.show(a.f));
                k.iter().cloned().chain(cells).collect::<Row>()
            });
            if now != g.shown {
                out.extend(g.shown.take().map(|r| (r, -1)));
                out.extend(now.clone().map(|r| (r, 1)));
                g.shown = now;
            }
        }
    }

    fn save(&mut self, everything: bool, e: &mut Enc) {
        let touched = std::mem::take(&mut self.touched);
        let mut gone = vec![];
        for k in &touched {
            if self.groups[k].shown.is_none() {
                self.groups.remove(k);
                gone.push(k);
            }
        }
        let n = if everything { self.groups.len() } else { touched.len() };
        e.u64(n as u64);
        if everything {
            for (k, g) in &mut self.groups {
                g.save(k, true, e);
            }
            return;
        }
        for k in &touched {
            match self.groups.get_mut(k) {
                Some(g) => g.save(k, false, e),
                None => {
                    e.row(k);
                    e.u64(0);
                }
            }
        }
    }

    fn load(&mut self, d: &mut Dec) -> Option<()> {
        self.touched.clear();
        for _ in 0..d.u64()? {
            let k = d.row()?;
            if d.u64()? == 0 {
                self.groups.remove(&k);
                continue;
            }
            let fresh = self.fresh();
            let g = self.groups.entry(k).or_insert(fresh);
            g.rows = d.i64()?;
            g.shown = Some(d.row()?);
            for c in &mut g.cells {
                match c {
                    Cell::Count(n) => *n = d.i64()?,
                    Cell::Sum { n, total } => (*n, *total) = (d.i64()?, d.i128()?),
                    Cell::Bag { all, .. } => {
                        for _ in 0..d.u64()? {
                            let v = d.value()?;
                            weigh(all, v, d.i64()?);
                        }
                    }
                }
            }
        }
        Some(())
    }
}

fn weigh(all: &mut BTreeMap<Value, i64>, v: Value, w: i64) {
    let n = all.entry(v.clone()).or_insert(0);
    *n += w;
    if *n == 0 {
        all.remove(&v);
    }
}

impl Entry {
    fn save(&mut self, k: &Row, everything: bool, e: &mut Enc) {
        e.row(k);
        e.u64(1);
        e.i64(self.rows);
        e.row(self.shown.as_ref().expect("only shown groups are kept"));
        for c in &mut self.cells {
            match c {
                Cell::Count(n) => e.i64(*n),
                Cell::Sum { n, total } => {
                    e.i64(*n);
                    e.i128(*total);
                }
                Cell::Bag { all, changed } => {
                    let changed = std::mem::take(changed);
                    let mut put = |n: usize, items: &mut dyn Iterator<Item = (&Value, &i64)>| {
                        e.u64(n as u64);
                        for (v, w) in items {
                            e.value(v);
                            e.i64(*w);
                        }
                    };
                    if everything {
                        put(all.len(), &mut all.iter())
                    } else {
                        put(changed.len(), &mut changed.iter())
                    }
                }
            }
        }
    }
}

impl Cell {
    fn show(&self, f: AggFn) -> Value {
        let some = |v: Option<&Value>| v.cloned().unwrap_or(Value::Null);
        match self {
            Cell::Count(n) => Value::Int(*n),
            Cell::Sum { n: 0, .. } => Value::Null,
            Cell::Sum { total, .. } => i64::try_from(*total).map_or(Value::Null, Value::Int),
            Cell::Bag { all, .. } => match f {
                AggFn::Min => some(all.keys().next()),
                AggFn::Max => some(all.keys().next_back()),
                _ => Value::Int(all.len() as i64),
            },
        }
    }
}
