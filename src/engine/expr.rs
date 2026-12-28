//! Expressions, with SQL's third truth value.

use crate::value::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Expr {
    Col(usize),
    Lit(Value),
    Bin(Op, Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    IsNull(Box<Expr>),
}

impl Expr {
    pub fn bin(op: Op, a: Expr, b: Expr) -> Expr {
        Expr::Bin(op, Box::new(a), Box::new(b))
    }

    pub fn eval(&self, row: &[Value]) -> Value {
        match self {
            Expr::Col(i) => row[*i].clone(),
            Expr::Lit(v) => v.clone(),
            Expr::Not(e) => match e.eval(row) {
                Value::Bool(b) => Value::Bool(!b),
                _ => Value::Null,
            },
            Expr::IsNull(e) => Value::Bool(e.eval(row) == Value::Null),
            Expr::Bin(op, a, b) => {
                let a = a.eval(row);
                match (op, &a) {
                    (Op::And, Value::Bool(false)) | (Op::Or, Value::Bool(true)) => return a,
                    _ => {}
                }
                apply(*op, a, b.eval(row))
            }
        }
    }

    pub fn is_true(&self, row: &[Value]) -> bool {
        self.eval(row) == Value::Bool(true)
    }

    pub fn columns(&self, out: &mut Vec<usize>) {
        match self {
            Expr::Col(i) => out.push(*i),
            Expr::Lit(_) => {}
            Expr::Bin(_, a, b) => {
                a.columns(out);
                b.columns(out);
            }
            Expr::Not(e) | Expr::IsNull(e) => e.columns(out),
        }
    }

    /// The same expression over a row that starts `by` columns later.
    pub fn shifted(&self, by: usize) -> Expr {
        match self {
            Expr::Col(i) => Expr::Col(i - by),
            Expr::Lit(v) => Expr::Lit(v.clone()),
            Expr::Bin(op, a, b) => Expr::bin(*op, a.shifted(by), b.shifted(by)),
            Expr::Not(e) => Expr::Not(Box::new(e.shifted(by))),
            Expr::IsNull(e) => Expr::IsNull(Box::new(e.shifted(by))),
        }
    }
}

fn apply(op: Op, a: Value, b: Value) -> Value {
    use Value::*;
    match (op, a, b) {
        (Op::And, _, Bool(false)) => Bool(false),
        (Op::And, Bool(true), b) => b,
        (Op::Or, _, Bool(true)) => Bool(true),
        (Op::Or, Bool(false), b) => b,
        (_, Null, _) | (_, _, Null) => Null,
        (Op::Eq, a, b) => Bool(a == b),
        (Op::Ne, a, b) => Bool(a != b),
        (Op::Lt, a, b) => Bool(a < b),
        (Op::Le, a, b) => Bool(a <= b),
        (Op::Gt, a, b) => Bool(a > b),
        (Op::Ge, a, b) => Bool(a >= b),
        (op, Int(a), Int(b)) => {
            let r = match op {
                Op::Add => a.checked_add(b),
                Op::Sub => a.checked_sub(b),
                Op::Mul => a.checked_mul(b),
                Op::Div => a.checked_div(b),
                Op::Rem => a.checked_rem(b),
                _ => unreachable!(),
            };
            r.map_or(Null, Int)
        }
        (op, a, b) => unreachable!("the planner let {a:?} {op:?} {b:?} through"),
    }
}
