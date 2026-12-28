//! What a reader may see, whatever goes wrong behind it.

use std::collections::BTreeMap;

use crate::engine::plan::Plan;
use crate::make::{Edit, TABLES};
use crate::node::Id;
use crate::node::reader::Answer;
use crate::truth::{Bag, answer, bag};
use crate::value::{Row, Value};

#[derive(Clone, Debug, PartialEq)]
pub enum Wrong {
    /// The result is not what the query gives on the input it says it covers.
    Result {
        id: Id,
        extra: Vec<Row>,
        missing: Vec<Row>,
    },
    /// A later answer covers less than an earlier one, or the same checkpoint changed.
    WentBack {
        from: Id,
        to: Id,
    },
    /// Nothing is broken any more, and still not all input is in the result.
    Stuck,
    Alarm(String),
    Crash(String),
}

impl Wrong {
    pub fn text(&self) -> String {
        let show = |rows: &[Row]| {
            let one = |r: &Row| r.iter().map(Value::to_string).collect::<Vec<_>>().join(", ");
            let first: Vec<_> = rows.iter().take(3).map(|r| format!("({})", one(r))).collect();
            first.join(" ") + if rows.len() > 3 { " and more" } else { "" }
        };
        match self {
            Wrong::Result { extra, missing, .. } => {
                let mut parts = vec![];
                if !extra.is_empty() {
                    parts.push(format!("shows {}", show(extra)));
                }
                if !missing.is_empty() {
                    parts.push(format!("should show {}", show(missing)));
                }
                format!("Wrong result: {}", parts.join(", "))
            }
            Wrong::WentBack { from, to } => {
                format!(
                    "A reader saw checkpoint {} and later {}{}",
                    from.n,
                    to.n,
                    if from.n == to.n { " with other data" } else { "" }
                )
            }
            Wrong::Stuck => "The result never catches up with the input".into(),
            Wrong::Alarm(t) => t.clone(),
            Wrong::Crash(t) => format!("The engine panicked: {t}"),
        }
    }
}

pub struct Judge {
    plan: Plan,
    inputs: Vec<Vec<(u64, Edit)>>,
    last: Option<(Id, Vec<u64>)>,
    known: BTreeMap<Vec<u64>, Bag>,
}

impl Judge {
    pub fn new(plan: Plan, inputs: Vec<Vec<(u64, Edit)>>) -> Self {
        Judge { plan, inputs, last: None, known: BTreeMap::new() }
    }

    pub fn covered(&self) -> bool {
        let whole = |(u, i): (&u64, &Vec<(u64, Edit)>)| *u == i.len() as u64;
        self.last.as_ref().is_some_and(|l| l.1.iter().zip(&self.inputs).all(whole))
    }

    /// The right result for a prefix of every worker's input, computed from nothing.
    pub fn truth(&mut self, upto: &[u64]) -> &Bag {
        self.known.entry(upto.to_vec()).or_insert_with(|| {
            let mut tables = vec![Bag::new(); TABLES.len()];
            for (input, n) in self.inputs.iter().zip(upto) {
                for (_, e) in &input[..*n as usize] {
                    for (row, w) in &e.changes {
                        *tables[e.table].entry(row.clone()).or_default() += w;
                    }
                }
            }
            let rows = |t: Bag| t.into_iter().flat_map(|(r, w)| vec![r; w as usize]).collect();
            bag(answer(&self.plan, &tables.into_iter().map(rows).collect::<Vec<_>>()))
        })
    }

    pub fn check(&mut self, a: &Answer) -> Result<(), Wrong> {
        if let Some((id, upto)) = &self.last {
            let less = a.upto.iter().zip(upto).any(|(new, old)| new < old);
            let same = a.id.n == id.n;
            if a.id.n < id.n || less || (same && (a.id != *id || a.upto != *upto)) {
                return Err(Wrong::WentBack { from: *id, to: a.id });
            }
        }
        self.last = Some((a.id, a.upto.clone()));
        let mut got = Bag::new();
        for (r, w) in &a.rows {
            *got.entry(r.clone()).or_default() += w;
        }
        got.retain(|_, w| *w != 0);
        let want = self.truth(&a.upto);
        if got == *want {
            return Ok(());
        }
        let more = |a: &Bag, b: &Bag| -> Vec<Row> {
            let n = |r: &Row| b.get(r).copied().unwrap_or(0);
            a.iter().filter(|(r, w)| **w > n(r)).map(|(r, _)| r.clone()).collect()
        };
        Err(Wrong::Result { id: a.id, extra: more(&got, want), missing: more(want, &got) })
    }
}
