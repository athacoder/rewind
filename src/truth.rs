//! The slow, plain way to answer a query: from scratch, one step at a time. It shares no code with
//! the engine's operators, only the parsed plan and the arithmetic. Those are checked with DuckDB.

use std::collections::{BTreeMap, BTreeSet};

use crate::engine::plan::{AggFn, Plan};
use crate::value::{Row, Value};

pub type Bag = BTreeMap<Row, i64>;

pub fn bag(rows: Vec<Row>) -> Bag {
    let mut out = Bag::new();
    for r in rows {
        *out.entry(r).or_default() += 1;
    }
    out
}

pub fn answer(plan: &Plan, tables: &[Vec<Row>]) -> Vec<Row> {
    match plan {
        Plan::Scan { table } => tables[*table].clone(),
        Plan::Filter { input, by } => answer(input, tables).into_iter().filter(|r| by.is_true(r)).collect(),
        Plan::Project { input, to } => {
            answer(input, tables).iter().map(|r| to.iter().map(|e| e.eval(r)).collect()).collect()
        }
        Plan::Join { a, b, a_keys, b_keys, left, b_width } => {
            let (a, b) = (answer(a, tables), answer(b, tables));
            let mut out = vec![];
            for x in &a {
                let kx: Vec<Value> = a_keys.iter().map(|k| k.eval(x)).collect();
                let mut met = false;
                for y in &b {
                    let same = b_keys.iter().zip(&kx).all(|(k, v)| *v != Value::Null && k.eval(y) == *v);
                    if same {
                        met = true;
                        out.push(x.iter().chain(y.iter()).cloned().collect());
                    }
                }
                if *left && !met {
                    let blank = vec![Value::Null; *b_width];
                    out.push(x.iter().chain(&blank).cloned().collect());
                }
            }
            out
        }
        Plan::Group { input, keys, aggs } => {
            let mut groups: BTreeMap<Vec<Value>, Vec<Row>> = BTreeMap::new();
            if keys.is_empty() {
                groups.insert(vec![], vec![]);
            }
            for r in answer(input, tables) {
                groups.entry(keys.iter().map(|k| k.eval(&r)).collect()).or_default().push(r);
            }
            let one = |(mut out, rows): (Vec<Value>, Vec<Row>)| {
                for a in aggs {
                    let vals: Vec<Value> =
                        rows.iter().map(|r| a.arg.eval(r)).filter(|v| *v != Value::Null).collect();
                    out.push(match a.f {
                        AggFn::CountAll => Value::Int(rows.len() as i64),
                        AggFn::Count => Value::Int(vals.len() as i64),
                        AggFn::CountDistinct => Value::Int(vals.iter().collect::<BTreeSet<_>>().len() as i64),
                        AggFn::Min => vals.iter().min().cloned().unwrap_or(Value::Null),
                        AggFn::Max => vals.iter().max().cloned().unwrap_or(Value::Null),
                        AggFn::Sum => vals
                            .iter()
                            .map(|v| if let Value::Int(i) = v { *i as i128 } else { unreachable!() })
                            .reduce(|a, b| a + b)
                            .map_or(Value::Null, |t| i64::try_from(t).map_or(Value::Null, Value::Int)),
                    });
                }
                out.into()
            };
            groups.into_iter().map(one).collect()
        }
    }
}
