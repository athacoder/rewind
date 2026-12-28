//! SQL text to a plan. Anything outside the supported part is refused, never skipped.

use sqlparser::ast::{
    self, BinaryOperator as B, DuplicateTreatment, FunctionArg, FunctionArgExpr, FunctionArguments,
    GroupByExpr, JoinConstraint, JoinOperator, SelectItem, SetExpr, Statement, TableFactor, UnaryOperator,
};
use sqlparser::dialect::DuckDbDialect;
use sqlparser::parser::Parser;

use super::expr::{Expr, Op};
use super::plan::{Agg, AggFn, Plan, Table, Type};
use crate::bugs::{self, Bug};
use crate::value::Value;

type Res<T> = Result<T, String>;

pub struct Query {
    pub plan: Plan,
    /// The query as written, with every condition where it stands. The checker answers this one, so
    /// that it does not share a mistake made while improving the plan.
    pub plain: Plan,
    pub columns: Vec<(String, Type)>,
}

pub fn parse(sql: &str, tables: &[Table]) -> Res<Query> {
    let mut found = Parser::parse_sql(&DuckDbDialect {}, sql).map_err(|e| e.to_string())?;
    match (found.pop(), found.is_empty()) {
        (Some(Statement::Query(q)), true) => {
            let (plan, scope) = query(&q, Cx { tables, push: true })?;
            let (plain, _) = query(&q, Cx { tables, push: false })?;
            Ok(Query { plan, plain, columns: scope.0.into_iter().map(|c| (c.name, c.ty)).collect() })
        }
        _ => Err("write one SELECT".into()),
    }
}

#[derive(Clone, Copy)]
struct Cx<'a> {
    tables: &'a [Table],
    /// Move conditions below joins.
    push: bool,
}

#[derive(Clone)]
struct Column {
    table: String,
    name: String,
    ty: Type,
}

#[derive(Clone, Default)]
struct Scope(Vec<Column>);

impl Scope {
    fn find(&self, table: Option<&str>, name: &str) -> Res<(Expr, Type)> {
        let same = |c: &Column| {
            c.name.eq_ignore_ascii_case(name) && table.is_none_or(|t| c.table.eq_ignore_ascii_case(t))
        };
        let mut hits = self.0.iter().enumerate().filter(|(_, c)| same(c));
        match (hits.next(), hits.next()) {
            (Some((i, c)), None) => Ok((Expr::Col(i), c.ty)),
            (None, _) => Err(format!("no column called {name}")),
            _ => Err(format!("{name} could mean two columns")),
        }
    }
}

/// The keys and aggregates of a grouped query, collected while its expressions are read.
struct Grouped {
    keys: Vec<(Expr, Type)>,
    aggs: Vec<Agg>,
}

fn query(q: &ast::Query, cx: Cx) -> Res<(Plan, Scope)> {
    let SetExpr::Select(select) = &*q.body else { return Err("only SELECT is supported".into()) };
    if q.to_string() != q.body.to_string() {
        return Err("WITH, ORDER BY and LIMIT are not supported".into());
    }
    // Take out every part that is handled below. What is still there is not supported.
    let mut rest = (**select).clone();
    rest.projection = vec![];
    rest.from = vec![];
    rest.selection = None;
    rest.having = None;
    rest.group_by = GroupByExpr::Expressions(vec![], vec![]);
    if matches!(rest.distinct, Some(ast::Distinct::Distinct | ast::Distinct::All)) {
        rest.distinct = None;
    }
    let left = rest.to_string();
    if left.trim() != "SELECT" {
        return Err(format!("not supported: {}", left.trim_start_matches("SELECT").trim()));
    }

    let [from] = &select.from[..] else { return Err("write FROM with one table, then JOIN".into()) };
    let (mut plan, mut scope) = factor(&from.relation, cx)?;
    for j in &from.joins {
        let (b, b_scope) = factor(&j.relation, cx)?;
        let (on, left) = match &j.join_operator {
            JoinOperator::Join(JoinConstraint::On(e)) | JoinOperator::Inner(JoinConstraint::On(e)) => {
                (e, false)
            }
            JoinOperator::Left(JoinConstraint::On(e)) | JoinOperator::LeftOuter(JoinConstraint::On(e)) => {
                (e, true)
            }
            _ => return Err("only JOIN and LEFT JOIN with ON are supported".into()),
        };
        if j.global {
            return Err("GLOBAL is not supported".into());
        }
        (plan, scope) = join(plan, scope, b, b_scope, on, left, cx.push)?;
    }
    if let Some(e) = &select.selection {
        let by = boolean(bind(e, &scope, None)?, "WHERE")?;
        plan = filter(plan, by, scope.0.len(), cx.push);
    }

    let GroupByExpr::Expressions(keys, with) = &select.group_by else {
        return Err("GROUP BY ALL is not supported".into());
    };
    if !with.is_empty() {
        return Err("ROLLUP and CUBE are not supported".into());
    }
    let calls =
        select.projection.iter().map(|p| p.to_string()).chain(select.having.iter().map(|h| h.to_string()));
    let has_call = calls
        .into_iter()
        .any(|t| ["count(", "sum(", "min(", "max("].iter().any(|f| t.to_lowercase().contains(f)));
    let mut grouped = if keys.is_empty() && !has_call && select.having.is_none() {
        None
    } else {
        let mut bound = vec![];
        for k in keys {
            let k = bind(k, &scope, None)?;
            if matches!(k.0, Expr::Lit(_)) {
                return Err("GROUP BY a number or text is not supported; write the column".into());
            }
            bound.push(k);
        }
        Some(Grouped { keys: bound, aggs: vec![] })
    };

    let mut to = vec![];
    let mut names = vec![];
    for item in &select.projection {
        let (e, name) = match item {
            SelectItem::UnnamedExpr(e) => (e, None),
            SelectItem::ExprWithAlias { expr, alias } => (expr, Some(alias.value.clone())),
            SelectItem::Wildcard(o) if o.to_string().is_empty() && grouped.is_none() => {
                for (i, c) in scope.0.iter().enumerate() {
                    to.push(Expr::Col(i));
                    names.push(Column { table: String::new(), ..c.clone() });
                }
                continue;
            }
            other => return Err(format!("not supported: {other}")),
        };
        let (bound, ty) = bind(e, &scope, grouped.as_mut())?;
        let name = name.unwrap_or_else(|| match e {
            ast::Expr::Identifier(i) => i.value.clone(),
            ast::Expr::CompoundIdentifier(i) => i.last().unwrap().value.clone(),
            other => other.to_string(),
        });
        to.push(bound);
        names.push(Column { table: String::new(), name, ty });
    }
    let having = match &select.having {
        Some(h) => Some(boolean(bind(h, &scope, grouped.as_mut())?, "HAVING")?),
        None => None,
    };
    if let Some(g) = grouped {
        plan = Plan::Group {
            input: Box::new(plan),
            keys: g.keys.into_iter().map(|k| k.0).collect(),
            aggs: g.aggs,
        };
    }
    if let Some(by) = having {
        plan = Plan::Filter { input: Box::new(plan), by };
    }
    plan = Plan::Project { input: Box::new(plan), to };
    if matches!(select.distinct, Some(ast::Distinct::Distinct)) {
        let keys = (0..names.len()).map(Expr::Col).collect();
        plan = Plan::Group { input: Box::new(plan), keys, aggs: vec![] };
    }
    Ok((plan, Scope(names)))
}

fn factor(f: &TableFactor, cx: Cx) -> Res<(Plan, Scope)> {
    let (plan, columns, name) = match f {
        TableFactor::Table { name, alias, .. } => {
            let table = name.to_string();
            let i = cx.tables.iter().position(|t| t.name.eq_ignore_ascii_case(&table));
            let i = i.ok_or(format!("no table called {table}"))?;
            let columns = cx.tables[i].columns.clone();
            (Plan::Scan { table: i }, columns, alias.as_ref().map_or(table, |a| a.name.value.clone()))
        }
        TableFactor::Derived { lateral: false, subquery, alias: Some(alias), .. } => {
            let (plan, s) = query(subquery, cx)?;
            (plan, s.0.into_iter().map(|c| (c.name, c.ty)).collect(), alias.name.value.clone())
        }
        TableFactor::Derived { alias: None, .. } => return Err("give the subquery a name".into()),
        other => return Err(format!("not supported: {other}")),
    };
    // Same check as for SELECT: rebuild the text from the parts that were used.
    let text = f.to_string();
    let plain = match f {
        TableFactor::Table { name, alias, .. } => {
            let base = name.to_string();
            alias
                .as_ref()
                .map_or(base.clone(), |a| format!("{base} {}{}", if a.explicit { "AS " } else { "" }, a.name))
        }
        TableFactor::Derived { subquery, alias: Some(a), .. } => {
            format!("({subquery}) {}{}", if a.explicit { "AS " } else { "" }, a.name)
        }
        _ => unreachable!(),
    };
    if text != plain {
        return Err(format!("not supported: {text}"));
    }
    let scope = columns.into_iter().map(|(n, ty)| Column { table: name.clone(), name: n, ty }).collect();
    Ok((plan, Scope(scope)))
}

fn split(e: Expr, out: &mut Vec<Expr>) {
    match e {
        Expr::Bin(Op::And, a, b) => {
            split(*a, out);
            split(*b, out);
        }
        e => out.push(e),
    }
}

fn all(parts: Vec<Expr>) -> Option<Expr> {
    parts.into_iter().reduce(|a, b| Expr::bin(Op::And, a, b))
}

fn join(
    a: Plan,
    a_scope: Scope,
    b: Plan,
    b_scope: Scope,
    on: &ast::Expr,
    left: bool,
    push: bool,
) -> Res<(Plan, Scope)> {
    let (aw, bw) = (a_scope.0.len(), b_scope.0.len());
    let mut scope = a_scope;
    scope.0.extend(b_scope.0);
    let mut parts = vec![];
    split(boolean(bind(on, &scope, None)?, "ON")?, &mut parts);
    let (mut a_keys, mut b_keys, mut rest) = (vec![], vec![], vec![]);
    for p in parts {
        if let Expr::Bin(Op::Eq, x, y) = &p {
            match (side(x, aw), side(y, aw)) {
                (Some(false), Some(true)) => {
                    a_keys.push((**x).clone());
                    b_keys.push(y.shifted(aw));
                    continue;
                }
                (Some(true), Some(false)) => {
                    a_keys.push((**y).clone());
                    b_keys.push(x.shifted(aw));
                    continue;
                }
                _ => {}
            }
        }
        rest.push(p);
    }
    if a_keys.is_empty() {
        return Err("ON needs an equality between the two tables".into());
    }
    if left && !rest.is_empty() {
        return Err("LEFT JOIN supports only equalities in ON".into());
    }
    let mut plan = Plan::Join { a: Box::new(a), b: Box::new(b), a_keys, b_keys, left, b_width: bw };
    if let Some(by) = all(rest) {
        plan = filter(plan, by, aw + bw, push);
    }
    Ok((plan, scope))
}

/// Does an expression use only the left columns (false) or only the right ones (true)?
fn side(e: &Expr, left_width: usize) -> Option<bool> {
    let mut cols = vec![];
    e.columns(&mut cols);
    let right = *cols.first()? >= left_width;
    cols.iter().all(|c| (*c >= left_width) == right).then_some(right)
}

/// Puts each condition as far down as it can go, so fewer rows travel and are kept.
fn filter(plan: Plan, by: Expr, width: usize, push: bool) -> Plan {
    if !push {
        return Plan::Filter { input: Box::new(plan), by };
    }
    let mut parts = vec![];
    split(by, &mut parts);
    let Plan::Join { mut a, mut b, a_keys, b_keys, left, b_width } = plan else {
        return Plan::Filter { input: Box::new(plan), by: all(parts).unwrap() };
    };
    let aw = width - b_width;
    let (mut to_a, mut to_b, mut stay) = (vec![], vec![], vec![]);
    for p in parts {
        match side(&p, aw) {
            Some(false) => to_a.push(p),
            // Under a LEFT JOIN this would turn a removed row into one without a match.
            Some(true) if !left || bugs::has(Bug::FilterUnderLeftJoin) => to_b.push(p.shifted(aw)),
            _ => stay.push(p),
        }
    }
    if let Some(e) = all(to_a) {
        a = Box::new(filter(*a, e, aw, push));
    }
    if let Some(e) = all(to_b) {
        b = Box::new(filter(*b, e, b_width, push));
    }
    let plan = Plan::Join { a, b, a_keys, b_keys, left, b_width };
    match all(stay) {
        Some(by) => Plan::Filter { input: Box::new(plan), by },
        None => plan,
    }
}

fn boolean((e, ty): (Expr, Type), place: &str) -> Res<Expr> {
    match ty {
        Type::Bool | Type::Null => Ok(e),
        _ => Err(format!("{place} needs a condition")),
    }
}

fn bind(e: &ast::Expr, scope: &Scope, mut grouped: Option<&mut Grouped>) -> Res<(Expr, Type)> {
    if let Some(g) = &grouped
        && let Ok((plain, ty)) = bind(e, scope, None)
        && let Some(i) = g.keys.iter().position(|k| k.0 == plain)
    {
        return Ok((Expr::Col(i), ty));
    }
    let in_groups = grouped.is_some();
    let mut sub = |e: &ast::Expr| bind(e, scope, grouped.as_deref_mut());
    match e {
        ast::Expr::Nested(e) => sub(e),
        ast::Expr::Identifier(_) | ast::Expr::CompoundIdentifier(_) if in_groups => {
            Err(format!("{e} must be in GROUP BY or inside an aggregate"))
        }
        ast::Expr::Identifier(i) => scope.find(None, &i.value),
        ast::Expr::CompoundIdentifier(p) if p.len() == 2 => scope.find(Some(&p[0].value), &p[1].value),
        ast::Expr::Value(v) => match &v.value {
            ast::Value::Number(n, false) => {
                let n = n.parse().map_err(|_| format!("{n}: only whole numbers of 64 bits are supported"))?;
                Ok((Expr::Lit(Value::Int(n)), Type::Int))
            }
            ast::Value::SingleQuotedString(s) => Ok((Expr::Lit(s.as_str().into()), Type::Str)),
            ast::Value::Boolean(b) => Ok((Expr::Lit(Value::Bool(*b)), Type::Bool)),
            ast::Value::Null => Ok((Expr::Lit(Value::Null), Type::Null)),
            other => Err(format!("not supported: {other}")),
        },
        ast::Expr::UnaryOp { op: UnaryOperator::Not, expr } => {
            Ok((Expr::Not(Box::new(boolean(sub(expr)?, "NOT")?)), Type::Bool))
        }
        ast::Expr::UnaryOp { op: UnaryOperator::Minus, expr } => match sub(expr)? {
            (Expr::Lit(Value::Int(n)), _) => Ok((Expr::Lit(Value::Int(-n)), Type::Int)),
            (e, Type::Int | Type::Null) => Ok((Expr::bin(Op::Sub, Expr::Lit(Value::Int(0)), e), Type::Int)),
            _ => Err("minus needs a number".into()),
        },
        ast::Expr::IsNull(e) => Ok((Expr::IsNull(Box::new(sub(e)?.0)), Type::Bool)),
        ast::Expr::IsNotNull(e) => Ok((Expr::Not(Box::new(Expr::IsNull(Box::new(sub(e)?.0)))), Type::Bool)),
        ast::Expr::BinaryOp { left, op, right } => {
            let (a, ta) = sub(left)?;
            let (b, tb) = sub(right)?;
            let op = match op {
                B::Plus => Op::Add,
                B::Minus => Op::Sub,
                B::Multiply => Op::Mul,
                B::DuckIntegerDivide => Op::Div,
                B::Divide => return Err("/ gives fractions, which are not supported; use //".into()),
                B::Modulo => Op::Rem,
                B::Eq => Op::Eq,
                B::NotEq => Op::Ne,
                B::Lt => Op::Lt,
                B::LtEq => Op::Le,
                B::Gt => Op::Gt,
                B::GtEq => Op::Ge,
                B::And => Op::And,
                B::Or => Op::Or,
                other => return Err(format!("not supported: {other}")),
            };
            let is = |want| [ta, tb].iter().all(|t| *t == want || *t == Type::Null);
            let (ok, ty) = match op {
                Op::Add | Op::Sub | Op::Mul | Op::Div | Op::Rem => (is(Type::Int), Type::Int),
                Op::And | Op::Or => (is(Type::Bool), Type::Bool),
                _ => (is(ta) || is(tb), Type::Bool),
            };
            if !ok {
                return Err(format!("{e}: the two sides do not fit together"));
            }
            Ok((Expr::bin(op, a, b), ty))
        }
        ast::Expr::Function(f) => {
            let Some(g) = grouped else {
                return Err(format!("{e} cannot be used here"));
            };
            let name = f.name.to_string().to_lowercase();
            let FunctionArguments::List(list) = &f.args else { return Err(format!("not supported: {e}")) };
            let distinct = list.duplicate_treatment == Some(DuplicateTreatment::Distinct);
            let [FunctionArg::Unnamed(arg)] = &list.args[..] else {
                return Err(format!("{e}: write one argument"));
            };
            let word = if distinct { "DISTINCT " } else { "" };
            if e.to_string() != format!("{}({word}{arg})", f.name) {
                return Err(format!("not supported: {e}"));
            }
            let (arg, ty) = match arg {
                FunctionArgExpr::Wildcard => (None, Type::Null),
                FunctionArgExpr::Expr(a) => {
                    let (a, ty) = bind(a, scope, None)?;
                    (Some(a), ty)
                }
                other => return Err(format!("not supported: {other}")),
            };
            let (fun, out) = match (name.as_str(), distinct, &arg) {
                ("count", false, None) => (AggFn::CountAll, Type::Int),
                ("count", false, Some(_)) => (AggFn::Count, Type::Int),
                ("count", true, Some(_)) => (AggFn::CountDistinct, Type::Int),
                ("sum", false, Some(_)) if matches!(ty, Type::Int | Type::Null) => (AggFn::Sum, Type::Int),
                ("min", _, Some(_)) => (AggFn::Min, ty),
                ("max", _, Some(_)) => (AggFn::Max, ty),
                _ => return Err(format!("not supported: {e}")),
            };
            let agg = Agg { f: fun, arg: arg.unwrap_or(Expr::Lit(Value::Null)) };
            let i = g.aggs.iter().position(|a| *a == agg).unwrap_or_else(|| {
                g.aggs.push(agg);
                g.aggs.len() - 1
            });
            Ok((Expr::Col(g.keys.len() + i), out))
        }
        other => Err(format!("not supported: {other}")),
    }
}
