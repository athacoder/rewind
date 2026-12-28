//! A query as a tree, and the same query cut into stages that workers can share.

use super::expr::Expr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Type {
    Null,
    Bool,
    Int,
    Str,
}

#[derive(Clone, Debug)]
pub struct Table {
    pub name: String,
    pub columns: Vec<(String, Type)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AggFn {
    CountAll,
    Count,
    Sum,
    Min,
    Max,
    CountDistinct,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Agg {
    pub f: AggFn,
    /// Ignored by `CountAll`.
    pub arg: Expr,
}

#[derive(Clone, Debug)]
pub enum Plan {
    Scan {
        table: usize,
    },
    Filter {
        input: Box<Plan>,
        by: Expr,
    },
    Project {
        input: Box<Plan>,
        to: Vec<Expr>,
    },
    /// Rows match when all keys are equal. `left` keeps rows that have no match.
    Join {
        a: Box<Plan>,
        b: Box<Plan>,
        a_keys: Vec<Expr>,
        b_keys: Vec<Expr>,
        left: bool,
        b_width: usize,
    },
    /// Gives the keys, then the aggregates.
    Group {
        input: Box<Plan>,
        keys: Vec<Expr>,
        aggs: Vec<Agg>,
    },
}

#[derive(Clone, Debug)]
pub enum Step {
    Filter(Expr),
    Project(Vec<Expr>),
}

#[derive(Clone, Debug)]
pub enum Core {
    Scan { table: usize },
    Join { a_keys: Vec<Expr>, b_keys: Vec<Expr>, left: bool, b_width: usize },
    Group { keys: Vec<Expr>, aggs: Vec<Agg> },
}

/// Where a stage's rows go: to one input of a later stage, spread over the workers by key.
#[derive(Clone, Debug)]
pub struct Route {
    pub stage: usize,
    pub port: usize,
    pub keys: Vec<Expr>,
}

#[derive(Clone, Debug)]
pub struct Stage {
    pub core: Core,
    pub steps: Vec<Step>,
    /// The last stage has none: it feeds the result.
    pub to: Option<Route>,
}

impl Stage {
    pub fn ports(&self) -> usize {
        match self.core {
            Core::Scan { .. } => 0,
            Core::Join { .. } => 2,
            Core::Group { .. } => 1,
        }
    }
}

/// Stages in an order where each one comes after those that feed it.
pub fn stages(plan: &Plan) -> Vec<Stage> {
    let mut out = vec![];
    cut(plan, &mut out);
    out
}

fn cut(plan: &Plan, out: &mut Vec<Stage>) -> usize {
    let mut feed = |input: &Plan, port: usize, keys: &[Expr]| {
        let i = cut(input, out);
        (i, port, keys.to_vec())
    };
    let (core, fed) = match plan {
        Plan::Filter { input, by } => {
            let i = cut(input, out);
            out[i].steps.push(Step::Filter(by.clone()));
            return i;
        }
        Plan::Project { input, to } => {
            let i = cut(input, out);
            out[i].steps.push(Step::Project(to.clone()));
            return i;
        }
        Plan::Scan { table } => (Core::Scan { table: *table }, vec![]),
        Plan::Join { a, b, a_keys, b_keys, left, b_width } => {
            let fed = vec![feed(a, 0, a_keys), feed(b, 1, b_keys)];
            let core =
                Core::Join { a_keys: a_keys.clone(), b_keys: b_keys.clone(), left: *left, b_width: *b_width };
            (core, fed)
        }
        Plan::Group { input, keys, aggs } => {
            let fed = vec![feed(input, 0, keys)];
            (Core::Group { keys: keys.clone(), aggs: aggs.clone() }, fed)
        }
    };
    let me = out.len();
    out.push(Stage { core, steps: vec![], to: None });
    for (i, port, keys) in fed {
        out[i].to = Some(Route { stage: me, port, keys });
    }
    me
}
