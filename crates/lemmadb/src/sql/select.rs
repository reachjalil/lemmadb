//! Queries: which table is read in which way, and what becomes of the rows.
//!
//! The engine reads tables, sorts and adds up, and its choice of an index can't change an answer. Joins, groups and
//! what it can't say, such as `a + b > 3`, are worked out here. Every step works on whole lists of rows in memory.

use super::ast::{self, Binary, Expr, From, Item, Join, JoinKind, Name, Node, Select, SetKind};
use super::bind::{Aggregate, Binder, SERIES, Source, Total, Typed, float, plain, ways};
use super::catalog::{Index, Table};
use super::eval::{Exp, Op, check_size, is_null, is_true, size};
use super::run::{Row, Work};
use super::types::{Type, numeric, to_float};
use crate::store::Limits;
use crate::{Column, Error, Value};
use lemmadb_core::lemma_core::plan;
use lemmadb_core::lemma_exec::{Pred, count_sum, min_max, sort_by, top_k};
use lemmadb_core::lemma_row::{copy_row, copy_value, encode_row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Display;
use std::sync::Arc;
use std::{iter, mem};

/// All rows are kept in memory, so a query that makes more than this many at once is refused.
const MOST_ROWS: usize = 10_000_000;

/// Up to this many times, a step asks the engine for rows that an index finds: for each row on the left of a join, or
/// for each value of an IN.
const LOOKUPS: usize = 1000;

/// A join that looks at more pairs of rows than this would keep all other sessions waiting for minutes.
const MOST_PAIRS: usize = 1_000_000_000;

/// How many bytes of memory the rows can take that the queries of a statement make, beside those that they read
const MOST_MEMORY: usize = 1 << 30;

/// How many comparisons the engine makes for each row at most. It reads a table in one step, which nobody can stop,
/// so with more of them `eval` looks at the rows afterwards.
const MOST_COMPARISONS: usize = 100;

/// PostgreSQL's limit for the columns of a query, and for what it orders and groups by
const MOST_COLUMNS: usize = 1664;

/// A query whose names and types are settled.
pub struct Query<'q> {
    select: &'q Select,
    pub columns: Vec<Column>,
    sources: Vec<Source>,
    inputs: Vec<Input<'q>>,
    conditions: Vec<Condition<'q>>,
    groups: Option<Groups>,
    having: Option<Exp>,
    /// The columns of the answer, and behind them what only ORDER BY needs
    items: Vec<Exp>,
    /// Which items decide the order, the first one first, and whether each is descending
    order: Vec<(usize, bool)>,
    limit: Option<Exp>,
    offset: Option<Exp>,
}

impl Query<'_> {
    /// The same for EXISTS, which only asks if there are rows and not what is in them. With OFFSET the items stay,
    /// since how many rows DISTINCT leaves depends on them.
    pub fn without_items(mut self) -> Self {
        if self.offset.is_none() {
            self.columns.clear();
            self.items.clear();
            self.order.clear();
        }
        self
    }
}

/// The keys of GROUP BY and the aggregates, if there is any of the two
struct Groups {
    keys: Vec<Exp>,
    /// The types of the keys. There are none for the last ones if they depend on the others.
    kinds: Vec<Type>,
    aggregates: Vec<Aggregate>,
}

struct Input<'q> {
    from: Reads<'q>,
    /// Whether it is the right side of a LEFT JOIN
    is_left: bool,
}

enum Reads<'q> {
    Table(Arc<Table>),
    /// `generate_series` with its arguments
    Series(Vec<Exp>),
    /// A subquery
    Query(Box<Query<'q>>),
    /// The queries that UNION, INTERSECT or EXCEPT puts together, and whether it has ALL
    Set(SetKind, bool, Vec<Part<'q>>),
    /// The rows of a VALUES
    Values(Vec<Vec<Exp>>),
}

/// One of the queries of a UNION or the like
struct Part<'q> {
    query: Query<'q>,
    /// What the columns of the whole are for its rows
    items: Vec<Exp>,
    /// Where its own columns are in the text
    places: Vec<usize>,
}

/// One of the conditions that AND puts together.
pub struct Condition<'q> {
    exp: Exp,
    text: &'q Expr,
    /// The last source that it needs. It is tested as soon as that one is read.
    level: usize,
    /// Whether it says what matches in a LEFT JOIN, and doesn't take rows away
    is_match: bool,
}

/// The parts of a condition that all have to be true
fn parts(expr: &Expr) -> Vec<&Expr> {
    match &expr.node {
        Node::Binary(Binary::And, left, right) => [parts(left), parts(right)].concat(),
        _ => vec![expr],
    }
}

/// The conditions in WHERE or ON
pub fn conditions<'q>(binder: &mut Binder, expr: &'q Expr, what: &str) -> Result<Vec<Condition<'q>>, Error> {
    let all = parts(expr);
    let what = if all.len() > 1 { "AND" } else { what };
    let mut found = Vec::new();
    for text in all {
        let mut exp = binder.condition(text, what)?;
        plain(&mut exp);
        let needs = |source: &Source| exp.has(&|part| matches!(part, Exp::Column(at) if *at >= source.first));
        let level = binder.sources.iter().rposition(needs).unwrap_or(0);
        found.push(Condition { exp, text, level, is_match: false });
    }
    Ok(found)
}

pub fn passes(conditions: &[&Condition], row: &[Value], limits: &Limits) -> Result<bool, Error> {
    are_true(conditions.iter().map(|condition| &condition.exp), row, limits)
}

fn are_true<'e>(exps: impl IntoIterator<Item = &'e Exp>, row: &[Value], limits: &Limits) -> Result<bool, Error> {
    limits.check()?;
    for exp in exps {
        if !is_true(&exp.eval(row, limits)?) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether an expression uses only the columns before this one
fn is_before(exp: &Exp, first: usize) -> bool {
    !exp.has(&|part| matches!(part, Exp::Column(at) if *at >= first))
}

/// Whether it uses only this one and those behind it
fn is_behind(exp: &Exp, first: usize) -> bool {
    !exp.has(&|part| matches!(part, Exp::Column(at) if *at < first))
}

// ---- Names and types

/// What FROM names, what each of them reads, and all conditions behind ON
type Tables<'q> = (Vec<Source>, Vec<Input<'q>>, Vec<Condition<'q>>);

fn tables<'q>(work: &mut Work, from: &'q [Join]) -> Result<Tables<'q>, Error> {
    let (mut sources, mut inputs, mut all) = (Vec::new(), Vec::new(), Vec::new());
    // JOIN binds more tightly than a comma, so an ON only sees the tables from the last comma on.
    let mut comma = 0;
    for (at, join) in from.iter().enumerate() {
        if at == MOST_COLUMNS {
            return Err(Error::unsupported(format!("a query of more than {MOST_COLUMNS} tables")));
        }
        if join.kind == JoinKind::Comma {
            comma = at;
        }
        let (source, input) = source(work, join, &sources)?;
        if !source.name.is_empty() && sources.iter().any(|other: &Source| other.name == source.name) {
            return Err(Error::new("42712", format!("table name \"{}\" specified more than once", source.name)));
        }
        sources.push(source);
        inputs.push(input);
        if let Some(on) = &join.on {
            let mut binder = Binder::new(&sources, work, "JOIN conditions");
            binder.hidden = comma;
            let mut found = conditions(&mut binder, on, "JOIN/ON")?;
            if join.kind == JoinKind::Left {
                found.iter_mut().for_each(|condition| (condition.level, condition.is_match) = (at, true));
            }
            all.extend(found);
        }
    }
    Ok((sources, inputs, all))
}

/// The query, and what each column of its rows is for whoever takes them. If those are an INSERT or a UNION, a literal
/// can stay `open`, since it gets its type there.
pub fn bind<'q>(work: &mut Work, select: &'q Select, open: bool) -> Result<(Query<'q>, Vec<Typed>), Error> {
    let (sources, inputs, mut all) = tables(work, &select.from)?;
    let mut binder = Binder::new(&sources, work, "");
    // DISTINCT has to compare a literal first.
    let mut outputs = outputs(&mut binder, &select.items, open && !select.distinct)?;
    if let [Input { from: Reads::Set(_, _, parts), .. }] = &inputs[..] {
        // PostgreSQL points at the first query for a column of the whole.
        outputs.iter_mut().zip(&parts[0].places).for_each(|((_, it), at)| it.at = *at);
    }
    if let Some(filter) = &select.filter {
        binder.place = "WHERE";
        all.extend(conditions(&mut binder, filter, "WHERE")?);
        binder.place = "";
    }
    let having = select.having.as_ref().map(|having| binder.condition(having, "HAVING")).transpose()?;
    let shown = outputs.len();
    let order = order(&mut binder, select, &mut outputs)?;
    binder.place = "GROUP BY";
    let keys = keys(&mut binder, &select.group, &mut outputs[..shown])?;
    let (mut keys, kinds): (Vec<Exp>, _) = keys.into_iter().map(|key| (key.exp, key.kind)).unzip();
    let columns: Vec<Column> = outputs[..shown].iter().map(|(name, it)| column(name, it.kind)).collect();
    let values = outputs[..shown].iter().enumerate().map(|(at, (_, it))| it.clone().of_query(at)).collect();
    // The limits behind a UNION don't see its columns.
    binder.hidden = if select.is_set() { 1 } else { 0 };
    let mut counts = [None, None];
    for (count, expr, what) in [(1, &select.offset, "OFFSET"), (0, &select.limit, "LIMIT")] {
        binder.place = what;
        counts[count] = expr.as_ref().map(|expr| binder.count(expr, what)).transpose()?;
    }
    let mut query = Query {
        select,
        columns,
        items: outputs.into_iter().map(|(_, it)| it.exp).collect(),
        conditions: all,
        groups: None,
        having,
        order,
        limit: counts[0].take(),
        offset: counts[1].take(),
        sources: Vec::new(),
        inputs,
    };
    let (mut aggregates, places) = (binder.aggregates, binder.places);
    if !keys.is_empty() || !aggregates.is_empty() || query.having.is_some() {
        add_dependent(&query.inputs, &sources, &mut keys);
        for exp in query.items.iter_mut().chain(&mut query.having) {
            *exp = over_groups(exp, &keys, &sources, &places)?;
        }
        keys.iter_mut().chain(aggregates.iter_mut().flat_map(|it| &mut it.args)).for_each(plain);
        query.groups = Some(Groups { keys, kinds, aggregates });
    }
    query.items.iter_mut().chain(&mut query.having).for_each(plain);
    query.sources = sources;
    Ok((query, values))
}

fn column(name: &str, kind: Type) -> Column {
    Column { name: name.to_string(), kind }
}

/// Looks up what an entry of FROM reads, and gives it its place behind the ones before it.
fn source<'q>(work: &mut Work, join: &'q Join, before: &[Source]) -> Result<(Source, Input<'q>), Error> {
    let first = before.last().map_or(0, |last| last.first + last.columns.len());
    let ast::Source { from, alias, columns: names } = &join.source;
    let (own, from, mut columns) = match from {
        From::Table(name) => {
            let table = work.table(name)?;
            let columns = columns_of(&table);
            (&name.text[..], Reads::Table(table), columns)
        }
        From::Call(name, _) if name.text != "generate_series" => {
            return Err(Error::unsupported("a function other than generate_series in FROM").at(name.at));
        }
        From::Call(name, args) => {
            let mut binder = Binder::new(before, work, "functions in FROM");
            let args = args.iter().map(|arg| binder.expr(arg)).collect::<Result<Vec<Typed>, _>>()?;
            if args.iter().any(|arg| !arg.exp.is_fixed() && !matches!(arg.exp, Exp::Param(_))) {
                return Err(Error::unsupported("a function in FROM that reads another table").at(name.at));
            }
            let (args, (_, kind, _)) = binder.choose(ways(SERIES, &name.text).collect(), &name.text, args, name.at)?;
            let label = alias.as_ref().unwrap_or(name);
            (&name.text[..], Reads::Series(args), vec![column(&label.text, kind)])
        }
        From::Query(select) => {
            let query = bind(work, select, false)?.0;
            let columns = query.columns.clone();
            ("unnamed_subquery", Reads::Query(Box::new(query)), columns)
        }
        From::Set(kind, is_all, selects) => {
            let (parts, columns) = set(work, *kind, selects)?;
            // The name of the first one in PostgreSQL's messages
            ("*SELECT* 1", Reads::Set(*kind, *is_all, parts), columns)
        }
        From::Values(rows) => {
            let (rows, columns) = values(work, rows)?;
            ("*VALUES*", Reads::Values(rows), columns)
        }
    };
    let (name, hidden) = match (alias, &from) {
        (Some(alias), Reads::Query(_)) => (&alias.text[..], None),
        (Some(alias), _) => (&alias.text[..], Some(own.to_string())),
        (None, Reads::Query(_)) => ("", Some(own.to_string())),
        (None, _) => (own, None),
    };
    if names.len() > columns.len() {
        let counts = format!("{} columns available but {} columns specified", columns.len(), names.len());
        return Err(Error::new("42P10", format!("table \"{name}\" has {counts}")));
    }
    columns.iter_mut().zip(names).for_each(|(column, name)| column.name.clone_from(&name.text));
    let source = Source { name: name.to_string(), hidden, columns, first };
    Ok((source, Input { from, is_left: join.kind == JoinKind::Left }))
}

/// The queries of a UNION or the like, and its columns. PostgreSQL settles the types with each query that it comes to,
/// and then a literal has got its type, also one in the first query.
fn set<'q>(work: &mut Work, kind: SetKind, selects: &'q [Select]) -> Result<(Vec<Part<'q>>, Vec<Column>), Error> {
    let what = kind.to_string();
    let (mut parts, mut whole) = (Vec::<(Query, Vec<Typed>)>::new(), Vec::<Typed>::new());
    for select in selects {
        let (query, mut columns) = bind(work, select, true)?;
        if parts.is_empty() {
            whole = columns.clone();
        } else if columns.len() != whole.len() {
            let error = Error::new("42601", format!("each {what} query must have the same number of columns"));
            return Err(Error { at: columns.first().map(|first| first.at), ..error });
        } else {
            let mut binder = Binder::new(&[], work, "");
            for (at, (all, here)) in whole.iter_mut().zip(&mut columns).enumerate() {
                let (mut both, kind) = binder.same_type(vec![all.clone(), here.clone()], &what)?;
                *here = Typed { exp: both.remove(1), kind, ..here.clone() };
                let before = mem::replace(all, Typed { exp: Exp::Column(at), kind, at: all.at });
                if before.kind != kind {
                    for (_, columns) in &mut parts {
                        columns[at] = binder.convert(columns[at].clone(), kind)?;
                    }
                }
            }
        }
        parts.push((query, columns));
    }
    let columns = parts[0].0.columns.iter().zip(whole).map(|(it, all)| column(&it.name, all.kind)).collect();
    let part = |(query, columns): (Query<'q>, Vec<Typed>)| {
        let (mut items, places): (Vec<Exp>, _) = columns.into_iter().map(|it| (it.exp, it.at)).unzip();
        items.iter_mut().for_each(plain);
        Part { query, items, places }
    };
    Ok((parts.into_iter().map(part).collect(), columns))
}

/// The rows of a VALUES, and its columns. PostgreSQL settles the type of each column with all rows at once.
fn values(work: &mut Work, rows: &[Vec<Expr>]) -> Result<(Vec<Vec<Exp>>, Vec<Column>), Error> {
    let mut binder = Binder::new(&[], work, "VALUES");
    let mut found: Vec<Vec<Typed>> = rows[0].iter().map(|_| Vec::new()).collect();
    for row in rows {
        let row = row.iter().map(|expr| binder.expr(expr)).collect::<Result<Vec<_>, _>>()?;
        if row.len() != found.len() {
            return Err(Error::new("42601", "VALUES lists must all be the same length").at(row[0].at));
        }
        found.iter_mut().zip(row).for_each(|(column, it)| column.push(it));
    }
    check_columns(found.len())?;
    let (mut all, mut columns) = (vec![Vec::new(); rows.len()], Vec::new());
    for (at, column) in (1..).zip(found) {
        let (exps, kind) = binder.same_type(column, "VALUES")?;
        columns.push(Column { name: format!("column{at}"), kind });
        for (row, mut exp) in all.iter_mut().zip(exps) {
            plain(&mut exp);
            row.push(exp);
        }
    }
    Ok((all, columns))
}

pub fn columns_of(table: &Table) -> Vec<Column> {
    table.columns.iter().map(|it| column(&it.name.text, it.kind)).collect()
}

/// The entries of a select list or of RETURNING, each with its name. With `is_open`, a literal has no type yet.
pub fn outputs(binder: &mut Binder, items: &[Item], is_open: bool) -> Result<Vec<(String, Typed)>, Error> {
    let mut all = Vec::new();
    for item in items {
        match item {
            Item::Expr(expr, name) => {
                let mut it = binder.expr(expr)?;
                if !is_open {
                    it = binder.settled(it)?;
                }
                all.push((name.as_ref().map_or(binder.label(expr), |name| name.text.clone()), it));
            }
            Item::All(star) if binder.sources.is_empty() => {
                return Err(Error::new("42601", "SELECT * with no tables specified is not valid").at(star.at));
            }
            Item::All(star) => binder.sources.iter().for_each(|source| all.extend(all_of(source, star.at))),
            Item::AllOf(name) => match binder.sources.iter().find(|source| source.name == name.text) {
                Some(source) => all.extend(all_of(source, name.at)),
                None => return Err(binder.no_column(Some(name), name).at(name.at)),
            },
        }
        check_columns(all.len())?;
    }
    Ok(all)
}

fn check_columns(count: usize) -> Result<(), Error> {
    if count > MOST_COLUMNS {
        return Err(Error::new("54011", format!("target lists can have at most {MOST_COLUMNS} entries")));
    }
    Ok(())
}

/// All columns of a source, for a `*` at this place
fn all_of(source: &Source, at: usize) -> impl Iterator<Item = (String, Typed)> {
    let place = move |(column, it): (usize, &Column)| {
        let exp = Exp::Column(source.first + column);
        (it.name.clone(), Typed { exp, kind: it.kind, at })
    };
    source.columns.iter().enumerate().map(place)
}

/// The item that an entry of ORDER BY or GROUP BY means by a number or by a name, if it means one so. It needs a
/// type by now, since its values are compared.
fn item_named(
    binder: &mut Binder,
    outputs: &mut [(String, Typed)],
    expr: &Expr,
    clause: &str,
) -> Result<Option<usize>, Error> {
    let place = place_named(outputs, expr, clause)?;
    if let Some(place) = place
        && outputs[place].1.kind == Type::Unknown
    {
        outputs[place].1 = binder.settled(outputs[place].1.clone())?;
    }
    Ok(place)
}

fn place_named(outputs: &[(String, Typed)], expr: &Expr, clause: &str) -> Result<Option<usize>, Error> {
    match &expr.node {
        Node::Int(number) if i32::try_from(*number).is_ok() => match usize::try_from(*number) {
            Ok(place @ 1..) if place <= outputs.len() => Ok(Some(place - 1)),
            _ => {
                let message = format!("{clause} position {number} is not in select list");
                Err(Error::new("42P10", message).at(expr.at))
            }
        },
        Node::Int(_) | Node::Text(_) | Node::Decimal(_) | Node::Null | Node::Bool(_) => {
            Err(Error::new("42601", format!("non-integer constant in {clause}")).at(expr.at))
        }
        Node::Column(None, name) => {
            let mut found = (0..outputs.len()).filter(|place| outputs[*place].0 == name.text);
            let first = found.next();
            if first.is_some_and(|first| found.any(|other| outputs[other].1.exp != outputs[first].1.exp)) {
                return Err(Error::new("42702", format!("{clause} \"{}\" is ambiguous", name.text)).at(expr.at));
            }
            Ok(first)
        }
        _ => Ok(None),
    }
}

/// Which items decide the order. An expression that isn't an item becomes one that the answer doesn't show.
fn order(
    binder: &mut Binder,
    select: &Select,
    outputs: &mut Vec<(String, Typed)>,
) -> Result<Vec<(usize, bool)>, Error> {
    let shown = outputs.len();
    let (mut places, mut keys) = (Vec::new(), Vec::new());
    for entry in &select.order {
        let place = match item_named(binder, &mut outputs[..shown], &entry.expr, "ORDER BY")? {
            Some(place) => place,
            None => {
                let it = binder.value(&entry.expr)?;
                if select.is_set() {
                    let hint = "Add the expression/function to every SELECT, or move the UNION into a FROM clause.";
                    return Err(Error::new("0A000", "invalid UNION/INTERSECT/EXCEPT ORDER BY clause")
                        .detail("Only result column names can be used, not expressions or functions.")
                        .hint(hint)
                        .at(it.at));
                }
                let known = outputs[..shown].iter().position(|(_, other)| other.exp == it.exp);
                if known.is_none() && select.distinct {
                    let message = "for SELECT DISTINCT, ORDER BY expressions must appear in select list";
                    return Err(Error::new("42P10", message).at(it.at));
                }
                known.unwrap_or_else(|| {
                    outputs.push((String::new(), it));
                    outputs.len() - 1
                })
            }
        };
        // Rows that tie in an item still tie if it is named again.
        if places.contains(&place) {
            continue;
        }
        places.push(place);
        let it = outputs[place].1.clone();
        let mut hidden = |op, kind| {
            let exp = Exp::Call(op, vec![it.exp.clone()]);
            outputs.push((String::new(), Typed { exp, kind, at: it.at }));
            outputs.len() - 1
        };
        // The engine puts NULLs last, or first if descending. For the other way round they are a key too.
        if let Some(first) = entry.nulls_first.filter(|first| *first != entry.descending) {
            keys.push((hidden(Op::IsNull, Type::Bool), first));
        }
        // 1.0 and 1.00 tie, so that the next key decides.
        let place = if it.kind.has_twins() { hidden(Op::Bare(it.kind), Type::Bytea) } else { place };
        keys.push((place, entry.descending));
        check_columns(outputs.len())?;
    }
    Ok(keys)
}

/// The keys of GROUP BY. A name means a column of a table first, and then an item.
fn keys(binder: &mut Binder, group: &[Expr], outputs: &mut [(String, Typed)]) -> Result<Vec<Typed>, Error> {
    let mut keys: Vec<Typed> = Vec::new();
    for expr in group {
        let is_column = |name: &Name| binder.sources.iter().any(|it| it.columns.iter().any(|at| at.name == name.text));
        let place = match &expr.node {
            Node::Column(None, name) if is_column(name) => None,
            _ => item_named(binder, outputs, expr, "GROUP BY")?,
        };
        let key = match place {
            Some(place) => outputs[place].1.clone(),
            None => binder.value(expr)?,
        };
        if key.exp.has(&|part| matches!(part, Exp::Aggregate(_))) {
            return Err(Error::new("42803", "aggregate functions are not allowed in GROUP BY").at(key.at));
        }
        if keys.iter().all(|other| other.exp != key.exp) {
            keys.push(key);
            check_columns(keys.len())?;
        }
    }
    Ok(keys)
}

/// A primary key among the keys decides about the other columns of its table, so these can be used too.
fn add_dependent(inputs: &[Input], sources: &[Source], keys: &mut Vec<Exp>) {
    for (input, source) in inputs.iter().zip(sources) {
        let Reads::Table(table) = &input.from else { continue };
        let place = |column: &usize| Exp::Column(source.first + column);
        if !table.key().is_empty() && table.key().iter().all(|column| keys.contains(&place(column))) {
            let others: Vec<Exp> = (0..table.columns.len()).map(|column| place(&column)).collect();
            keys.extend(others.into_iter().filter(|other| !keys.contains(other)).collect::<Vec<_>>());
        }
    }
}

/// The same expression over the rows that grouping gives, which have the keys first and then the aggregates
fn over_groups(exp: &Exp, keys: &[Exp], sources: &[Source], places: &[(usize, usize)]) -> Result<Exp, Error> {
    let mut alone = None;
    let over = exp.replace(&mut |part| match part {
        _ if keys.contains(part) => keys.iter().position(|key| key == part).map(Exp::Column),
        Exp::Aggregate(at) => Some(Exp::Column(keys.len() + at)),
        Exp::Column(at) => {
            alone.get_or_insert(*at);
            None
        }
        _ => None,
    });
    let Some(at) = alone else { return Ok(over) };
    let source = sources.iter().rfind(|source| source.first <= at).map_or("", |source| source.shown());
    let name = sources.iter().flat_map(|source| &source.columns).nth(at).map_or("", |column| &column.name);
    let text = "must appear in the GROUP BY clause or be used in an aggregate function";
    let error = Error::new("42803", format!("column \"{source}.{name}\" {text}"));
    let place = places.iter().find(|(column, _)| *column == at);
    Err(place.map_or(error.clone(), |(_, place)| error.at(*place)))
}

// ---- Reading

/// The condition in the engine's words, if it has them
fn pred(exp: &Exp, limits: &Limits) -> Option<Pred> {
    let compare = |column: &usize, how: u8, value: &Exp| {
        let value = Some(value).filter(|value| value.is_fixed())?.eval(&[], limits).ok()?;
        Some(Pred::Compare(*column, how, value))
    };
    let Exp::Call(op, args) = exp else {
        return if let Exp::Column(column) = exp { compare(column, 0, &Exp::value(Value::Flag(true))) } else { None };
    };
    match (op, &args[..]) {
        (Op::And | Op::Or, _) => {
            all_preds(args.iter().map(|arg| pred(arg, limits)).collect::<Option<_>>()?, *op == Op::And)
        }
        (Op::Not, [inner]) => Some(Pred::Not(Box::new(pred(inner, limits)?))),
        (Op::IsNull, [Exp::Column(column)]) => Some(Pred::IsNull(*column)),
        (Op::Compare(how), [Exp::Column(column), value]) => compare(column, number(*how), value),
        (Op::Compare(how), [value, Exp::Column(column)]) => {
            let turned = match how {
                Binary::Less => Binary::Greater,
                Binary::LessEqual => Binary::GreaterEqual,
                Binary::Greater => Binary::Less,
                Binary::GreaterEqual => Binary::LessEqual,
                same => *same,
            };
            compare(column, number(turned), value)
        }
        (Op::In, [Exp::Column(column), values @ ..]) => {
            let values = listed(values)?;
            all_preds(values.iter().map(|value| compare(column, 0, value)).collect::<Option<_>>()?, false)
        }
        _ => None,
    }
}

/// The values behind an IN, or `None` if there are too many to look for each of them, or if copies of them take much
/// memory
fn listed(args: &[Exp]) -> Option<Vec<Exp>> {
    let mut all = args.to_vec();
    if let [Exp::Set(set)] = args {
        if set.values.len() > LOOKUPS || set.values.iter().map(|value| size(&value.0)).sum::<usize>() > 1 << 20 {
            return None;
        }
        all = set.values.iter().cloned().map(Exp::Const).collect();
        // Nothing equals NULL, but NOT IN has to know of it.
        all.extend(set.has_null.then_some(Exp::value(Value::Null)));
    }
    Some(all).filter(|all| all.len() <= LOOKUPS)
}

/// The conditions that an OR or an IN puts together, of which one has to be true. `None` if there are too many.
fn choices(exp: &Exp) -> Option<Vec<Exp>> {
    let equal = |one: &Exp, other: Exp| Exp::Call(Op::Compare(Binary::Equal), vec![one.clone(), other]);
    let all = match exp {
        Exp::Call(Op::Or, args) => args.iter().map(choices).collect::<Option<Vec<_>>>()?.concat(),
        Exp::Call(Op::In, args) => listed(&args[1..])?.into_iter().map(|value| equal(&args[0], value)).collect(),
        _ => vec![exp.clone()],
    };
    Some(all).filter(|all| all.len() <= LOOKUPS)
}

fn is_choice(exp: &Exp) -> bool {
    matches!(exp, Exp::Call(Op::Or | Op::In, _))
}

/// Whether a value is in the column, which leaves out NULL
fn is_known(column: usize) -> Pred {
    Pred::Not(Box::new(Pred::IsNull(column)))
}

fn comparisons(pred: &Pred) -> usize {
    match pred {
        Pred::And(one, other) | Pred::Or(one, other) => comparisons(one) + comparisons(other),
        Pred::Not(inner) => comparisons(inner),
        _ => 1,
    }
}

/// The engine's number of a comparison
fn number(how: Binary) -> u8 {
    match how {
        Binary::Equal => 0,
        Binary::NotEqual => 1,
        Binary::Less => 2,
        Binary::LessEqual => 3,
        Binary::Greater => 4,
        _ => 5,
    }
}

/// Puts conditions together as a tree that is no deeper than it has to be.
fn all_preds(mut all: Vec<Pred>, and: bool) -> Option<Pred> {
    if all.len() < 2 {
        return all.pop();
    }
    let right = all_preds(all.split_off(all.len() / 2), and)?;
    let left = all_preds(all, and)?;
    let both = if and { Pred::And } else { Pred::Or };
    Some(both(Box::new(left), Box::new(right)))
}

/// What a condition says of a column: `Some(true)` if it gives the column one value, `Some(false)` if it limits it.
/// The engine reads the same in it, to find the bounds of an index.
fn limit(pred: &Pred, column: usize) -> Option<bool> {
    match pred {
        Pred::Compare(at, 0, _) | Pred::IsNull(at) if *at == column => Some(true),
        Pred::Compare(at, 2.., _) if *at == column => Some(false),
        Pred::Not(inner) if matches!(**inner, Pred::IsNull(at) if at == column) => Some(false),
        Pred::And(left, right) => limit(left, column).max(limit(right, column)),
        _ => None,
    }
}

/// The conditions that the bounds of an index come from, and the others. Each column with one value counts, and the
/// limits of the first one without.
fn in_bounds<'c, 'q>(
    index: Option<&Index>,
    conditions: &[&'c Condition<'q>],
    first: usize,
    limits: &Limits,
) -> (Vec<&'c Condition<'q>>, Vec<&'c Condition<'q>>) {
    let (mut key, mut rest) = (Vec::new(), conditions.to_vec());
    for column in index.map_or(&[][..], |index| &index.columns) {
        let says = |it: &&Condition| limit(&pred(&shifted(&it.exp, first), limits)?, *column);
        let has_value = rest.iter().any(|it| says(it) == Some(true));
        let (more, others): (Vec<_>, Vec<_>) = rest.iter().partition(|it| says(it) == Some(has_value));
        key.extend(more);
        rest = others;
        if !has_value {
            break;
        }
    }
    (key, rest)
}

/// The index that the engine takes for the order of a column. It is the one on the most columns, of which it is the
/// last one, and the condition gives each one before it a value.
fn ordered<'t>(table: &'t Table, pred: &Pred, column: usize) -> Option<&'t Index> {
    let has_order = |index: &&Index| {
        let is_given = |(last, before): (&usize, &[usize])| {
            *last == column && before.iter().all(|at| limit(pred, *at) == Some(true))
        };
        index.columns.split_last().is_some_and(is_given)
    };
    table.indexes.iter().filter(has_order).rev().max_by_key(|index| index.columns.len())
}

/// The two sides of an equation, if one uses only the columns before this one and the other only those from it on
fn sides(exp: &Exp, first: usize) -> Option<(&Exp, &Exp)> {
    let Exp::Call(Op::Compare(Binary::Equal), args) = exp else { return None };
    match &args[..] {
        [one, other] | [other, one] if is_before(one, first) && is_behind(other, first) => Some((one, other)),
        _ => None,
    }
}

/// The columns of a table that have to equal something that is known from the columns before `first`, and what
fn given(conditions: &[&Condition], first: usize) -> Vec<(usize, Exp)> {
    let column = |it: &&Condition| match sides(&it.exp, first)? {
        (value, Exp::Column(at)) => Some((at - first, value.clone())),
        _ => None,
    };
    conditions.iter().filter_map(column).collect()
}

/// `(a = 1)`, or `((a = 1) AND (b = 2))`
fn text_of(conditions: &[&Condition]) -> String {
    let all: Vec<String> = conditions.iter().map(|condition| format!("({})", condition.text)).collect();
    if all.len() > 1 { format!("({})", all.join(" AND ")) } else { all.concat() }
}

/// A line of EXPLAIN about conditions, if there are any
fn line(what: &str, conditions: &[&Condition]) -> Vec<String> {
    if conditions.is_empty() { Vec::new() } else { vec![format!("  {what}: {}", text_of(conditions))] }
}

/// What EXPLAIN says about reading a table, with the conditions that the indexes see to and the others
fn scan_lines(
    table: &Table,
    name: &str,
    indexes: &[&Index],
    (key, rest): (Vec<&Condition>, Vec<&Condition>),
) -> Vec<String> {
    let label = if name == table.name { name.to_string() } else { format!("{} {name}", table.name) };
    let names: Vec<&str> = indexes.iter().map(|index| &index.name[..]).collect();
    let mut lines = vec![match names[..] {
        [] => format!("Seq Scan on {label}"),
        _ => format!("Index Scan using {} on {label}", names.join(", ")),
    }];
    lines.extend(line("Index Cond", &key));
    lines.extend(line("Filter", &rest));
    lines
}

fn group_lines(select: &Select) -> Vec<String> {
    let mut lines = vec![if select.group.is_empty() { "Aggregate" } else { "HashAggregate" }.to_string()];
    if !select.group.is_empty() {
        lines.push(format!("  Group Key: {}", list(&select.group)));
    }
    lines.extend(select.having.iter().map(|having| format!("  Filter: ({having})")));
    lines
}

fn list<T: Display>(all: &[T]) -> String {
    all.iter().map(T::to_string).collect::<Vec<_>>().join(", ")
}

fn too_many() -> Error {
    Error::new("54000", format!("a query can't make more than {MOST_ROWS} rows at once in LemmaDB"))
}

fn too_large() -> Error {
    Error::new("54000", "a query can't make rows of more than 1 GiB in LemmaDB")
}

/// How many bytes a value takes in memory
fn bytes(value: &Value) -> usize {
    size_of::<Value>() + size(value)
}

/// How many bytes a row takes in memory. Its list has a length and a place, and so has the memory of its values.
fn bytes_of(row: &[Value]) -> usize {
    2 * size_of::<Row>() + row.iter().map(bytes).sum::<usize>()
}

/// The values of a row as a key of a hash table, where equal rows have the same. This needs the types of the values,
/// but for the last ones if they depend on the others.
fn same(row: &[Value], kinds: &[Type]) -> Option<Vec<u8>> {
    if !kinds.iter().any(|kind| kind.has_twins()) {
        return encode_row(row);
    }
    let kinds = kinds.iter().copied().chain(iter::repeat(Type::Unknown));
    encode_row(&row.iter().zip(kinds).map(|(value, kind)| kind.bare(value)).collect::<Row>())
}

/// The values that expressions give for a row, as a key of a hash table. `None` if one is NULL, which equals nothing
fn key_of(exps: &[Exp], row: &[Value], limits: &Limits) -> Result<Option<Vec<u8>>, Error> {
    let values = exps.iter().map(|exp| exp.eval(row, limits)).collect::<Result<Row, _>>()?;
    Ok(if values.iter().any(is_null) { None } else { encode_row(&values) })
}

/// Refuses a join before it begins, by the number of pairs that it would look at. If each of them makes a row, that
/// has so many values.
fn check_pairs(count: usize, values: Option<usize>) -> Result<(), Error> {
    if let Some(values) = values {
        let row: Row = (0..values).map(|_| Value::Null).collect();
        if count > MOST_ROWS {
            return Err(too_many());
        }
        if count.saturating_mul(bytes_of(&row)) > MOST_MEMORY {
            return Err(too_large());
        }
    }
    if count > MOST_PAIRS {
        let message = format!("a join can't look at more than {MOST_PAIRS} pairs of rows in LemmaDB");
        return Err(Error::new("54000", message).hint("A condition such as a.x = b.y makes it fast."));
    }
    Ok(())
}

impl Work<'_> {
    /// The rows of one table that meet conditions about it alone. The engine looks at the conditions that it has
    /// words for, and uses an index if one helps.
    pub fn fetch(
        &mut self,
        table: &Table,
        name: &str,
        conditions: &[&Condition],
        first: usize,
    ) -> Result<Vec<(u64, Row)>, Error> {
        let exps: Vec<Exp> = conditions.iter().map(|condition| shifted(&condition.exp, first)).collect();
        if let Some((at, preds)) = self.by_choices(table, &exps) {
            return self.fetch_choices(table, name, conditions, first, at, &preds);
        }
        let xid = self.transaction.xid;
        let (mut known, mut others, mut count) = (Vec::new(), Vec::new(), 0);
        for exp in exps {
            match pred(&exp, &self.limits).filter(|pred| count + comparisons(pred) <= MOST_COMPARISONS) {
                Some(pred) => {
                    count += comparisons(&pred);
                    known.push(pred);
                }
                None => others.push(exp),
            }
        }
        let known = all_preds(known, true);
        let rows = match &known {
            Some(pred) => plan::matching(self.turn.db(), xid, table.number, pred),
            None => self.turn.db().scan(xid, table.number),
        };
        if self.plan.is_some() {
            let number = known.and_then(|pred| plan::uses_index(self.turn.db(), table.number, &pred));
            let index = table.indexes.iter().find(|index| Some(index.number) == number);
            let parts = in_bounds(index, conditions, first, &self.limits);
            self.step(|| scan_lines(table, name, index.as_slice(), parts));
        }
        self.kept_rows(rows.unwrap_or_default(), |(_, row)| row, &others)
    }

    /// The number of a condition with OR or IN, and a question for the engine about each of its choices, since it
    /// would read the whole table for all of them together. `None` if it did so for a single one too, or if it finds
    /// an index for the other conditions.
    fn by_choices(&mut self, table: &Table, exps: &[Exp]) -> Option<(usize, Vec<Pred>)> {
        // Each choice goes with all other conditions, so of a great many only the first ones get this help.
        let mut open = (0..exps.len()).filter(|at| is_choice(&exps[*at])).take(MOST_COMPARISONS).peekable();
        open.peek()?;
        let (db, limits) = (self.turn.db(), &self.limits);
        let has_index = |pred: &Pred| plan::uses_index(db, table.number, pred).is_some();
        // What an index can have its bounds from
        let is_bound = |exp: &&Exp| !is_choice(exp) && pred(exp, limits).is_some_and(|pred| comparisons(&pred) == 1);
        let bounds: Vec<&Exp> = exps.iter().filter(is_bound).take(MOST_COMPARISONS).collect();
        let others = || bounds.iter().filter_map(|exp| pred(exp, limits));
        if all_preds(others().collect(), true).is_some_and(|pred| has_index(&pred)) {
            return None;
        }
        let ask = |choice: &Exp| all_preds(others().chain([pred(choice, limits)?]).collect(), true).filter(has_index);
        open.find_map(|at| Some((at, choices(&exps[at])?.iter().map(&ask).collect::<Option<_>>()?)))
    }

    /// The same as `fetch`, with one question for each choice of the condition with this number
    fn fetch_choices(
        &mut self,
        table: &Table,
        name: &str,
        conditions: &[&Condition],
        first: usize,
        at: usize,
        preds: &[Pred],
    ) -> Result<Vec<(u64, Row)>, Error> {
        if preds.is_empty() {
            self.step(|| vec!["Result".to_string(), "  One-Time Filter: false".to_string()]);
            return Ok(Vec::new());
        }
        // A row can meet more than one of them.
        let mut found = BTreeMap::new();
        for pred in preds {
            self.limits.check()?;
            found.extend(plan::matching(self.turn.db(), self.transaction.xid, table.number, pred).unwrap_or_default());
        }
        if self.plan.is_some() {
            let mut indexes: Vec<&Index> = Vec::new();
            for pred in preds {
                let number = plan::uses_index(self.turn.db(), table.number, pred);
                let known = |index: &&Index| Some(index.number) == number;
                indexes.extend(table.indexes.iter().find(known).filter(|_| !indexes.iter().any(known)));
            }
            // The index of the first choice has its bounds from that one.
            let choice = choices(&conditions[at].exp).map(|mut choices| choices.swap_remove(0));
            let choice = choice.map(|exp| Condition { exp, ..*conditions[at] });
            let mut all = conditions.to_vec();
            all[at] = choice.as_ref().unwrap_or(all[at]);
            let parts = in_bounds(indexes.first().copied(), &all, first, &self.limits);
            self.step(|| scan_lines(table, name, &indexes, parts));
        }
        let others = (0..conditions.len()).filter(|other| *other != at);
        let others: Vec<Exp> = others.map(|other| shifted(&conditions[other].exp, first)).collect();
        self.kept_rows(found.into_iter().collect(), |(_, row)| row, &others)
    }

    /// The rows of a query, before anything is grouped
    fn rows_of(&mut self, query: &Query) -> Result<Vec<Row>, Error> {
        if query.inputs.is_empty() {
            self.step(|| vec!["Result".to_string()]);
            let all: Vec<&Condition> = query.conditions.iter().collect();
            return Ok(if passes(&all, &[], &self.limits)? { vec![Vec::new()] } else { Vec::new() });
        }
        let mut rows = Vec::new();
        for at in 0..query.inputs.len() {
            rows = self.join(query, at, rows)?;
        }
        Ok(rows)
    }

    /// Reads one source by itself.
    fn read(&mut self, query: &Query, at: usize, conditions: &[&Condition]) -> Result<Vec<Row>, Error> {
        let source = &query.sources[at];
        let alone = || conditions.iter().map(|it| shifted(&it.exp, source.first)).collect::<Vec<Exp>>();
        match &query.inputs[at].from {
            Reads::Table(table) => {
                let rows = self.fetch(table, &source.name, conditions, source.first)?;
                Ok(rows.into_iter().map(|(_, row)| row).collect())
            }
            Reads::Series(args) => {
                let name = if source.hidden.is_some() { format!(" {}", source.name) } else { String::new() };
                self.step(|| {
                    let mut lines = vec![format!("Function Scan on generate_series{name}")];
                    lines.extend(line("Filter", conditions));
                    lines
                });
                self.series(args, &alone())
            }
            Reads::Query(inner) => {
                let rows = self.query(inner)?;
                self.step(|| {
                    let mut lines = vec![format!("Subquery Scan on {}", source.shown())];
                    lines.extend(line("Filter", conditions));
                    lines
                });
                self.kept_rows(rows, |row| row, &alone())
            }
            Reads::Set(kind, is_all, parts) => self.set(*kind, *is_all, parts, &kinds_of(&source.columns)),
            Reads::Values(rows) => {
                self.step(|| vec!["Values Scan on \"*VALUES*\"".to_string()]);
                rows.iter().map(|row| self.values(&Vec::new(), row)).collect()
            }
        }
    }

    /// The rows that UNION, INTERSECT or EXCEPT makes of those of its queries. Without ALL, each of them is there once.
    fn set(&mut self, kind: SetKind, is_all: bool, parts: &[Part], kinds: &[Type]) -> Result<Vec<Row>, Error> {
        let mut lines = vec![match kind {
            SetKind::Union => "Append".to_string(),
            _ => format!("HashSetOp {kind:?}{}", if is_all { " All" } else { "" }),
        }];
        let mut rows = Vec::new();
        for (at, Part { query, items, .. }) in parts.iter().enumerate() {
            let before = self.made;
            let mut found = self.query(query)?;
            if items.iter().enumerate().any(|(at, item)| *item != Exp::Column(at)) {
                found = self.project(found, items)?;
            }
            self.keeps(&found, before)?;
            if at == 0 || kind == SetKind::Union {
                rows.extend(found);
            } else {
                rows = self.compared(rows, found, kinds, kind == SetKind::Intersect, is_all)?;
            }
            if rows.len() > MOST_ROWS {
                return Err(too_many());
            }
            lines.extend(under(self.plan.as_mut().map(mem::take).unwrap_or_default()));
        }
        self.step(|| lines);
        if !is_all {
            rows = distinct(rows, kinds, &self.limits)?;
            if kind == SetKind::Union {
                self.step(|| vec!["Unique".to_string()]);
            }
        }
        Ok(rows)
    }

    /// Those of the rows that are among the others too, or those that aren't. With ALL, each of the others only counts
    /// for one row.
    fn compared(
        &self,
        rows: Vec<Row>,
        others: Vec<Row>,
        kinds: &[Type],
        is_there: bool,
        is_all: bool,
    ) -> Result<Vec<Row>, Error> {
        let mut counts = HashMap::new();
        for row in others {
            self.limits.check()?;
            *counts.entry(same(&row, kinds)).or_insert(0) += 1;
        }
        let mut kept = Vec::new();
        for row in rows {
            self.limits.check()?;
            let count = counts.get_mut(&same(&row, kinds)).filter(|count| **count > 0);
            if count.is_some() == is_there {
                kept.push(row);
            }
            if let Some(count) = count.filter(|_| is_all) {
                *count -= 1;
            }
        }
        Ok(kept)
    }

    /// Joins the rows so far with the next source.
    fn join(&mut self, query: &Query, at: usize, left: Vec<Row>) -> Result<Vec<Row>, Error> {
        let (input, source) = (&query.inputs[at], &query.sources[at]);
        let first = source.first;
        let here = query.conditions.iter().filter(|condition| condition.level == at);
        let (tests, after): (Vec<_>, Vec<_>) = here.partition(|it| it.is_match || !input.is_left);
        let (alone, both): (Vec<&Condition>, Vec<&Condition>) = tests.iter().partition(|it| is_behind(&it.exp, first));
        if at == 0 {
            return self.read(query, at, &alone);
        }
        let plan = self.plan.as_mut().map(mem::take);
        let (equal, rest): (Vec<_>, Vec<_>) = both.iter().partition(|it| sides(&it.exp, first).is_some());
        let mut way = self.way(query, at, &left, &tests, &alone, &equal)?;
        let is_all = rest.is_empty() && after.is_empty();
        check_pairs(way.pairs(left.len()), is_all.then_some(first + source.columns.len()))?;
        let tests = if let Way::Lookup(..) = way { &tests } else { &rest };
        let mut rows = Vec::new();
        for (number, mut row) in left.into_iter().enumerate() {
            self.limits.check()?;
            let mut is_found = false;
            for other in way.matches(self, number) {
                row.truncate(first);
                row.extend(other.iter().map(copy_value));
                if passes(tests, &row, &self.limits)? {
                    is_found = true;
                    if passes(&after, &row, &self.limits)? {
                        self.makes(bytes_of(&row))?;
                        rows.push(copy_row(&row));
                    }
                }
            }
            if input.is_left && !is_found {
                row.truncate(first);
                row.extend(source.columns.iter().map(|_| Value::Null));
                if passes(&after, &row, &self.limits)? {
                    self.makes(bytes_of(&row))?;
                    rows.push(row);
                }
            }
            if rows.len() > MOST_ROWS {
                return Err(too_many());
            }
        }
        if let Some(left) = plan {
            self.join_step(left, &way, input.is_left, &equal, &rest, &after);
        }
        Ok(rows)
    }

    /// Chooses how to find the rows that could match one on the left.
    fn way<'t>(
        &mut self,
        query: &'t Query,
        at: usize,
        left: &[Row],
        tests: &[&Condition],
        alone: &[&Condition],
        equal: &[&Condition],
    ) -> Result<Way<'t>, Error> {
        let first = query.sources[at].first;
        let given = given(tests, first);
        if let Reads::Table(table) = &query.inputs[at].from
            && let Some((index, preds)) = self.lookups(table, &given, left)?
        {
            self.step(|| {
                let has_value = |at: &&usize| given.iter().any(|(it, _)| it == *at);
                let key: Vec<usize> = index.columns.iter().take_while(has_value).map(|at| first + at).collect();
                let is_key = |it: &&&Condition| {
                    sides(&it.exp, first).is_some_and(|(_, it)| matches!(it, Exp::Column(at) if key.contains(at)))
                };
                scan_lines(table, &query.sources[at].name, &[index], tests.iter().partition(is_key))
            });
            return Ok(Way::Lookup(table, preds, Vec::new()));
        }
        let right = self.read(query, at, alone)?;
        if equal.is_empty() {
            return Ok(Way::All(right));
        }
        let equal = equal.iter().filter_map(|it| sides(&it.exp, first));
        let (keys, own): (Vec<Exp>, Vec<Exp>) = equal.map(|(one, own)| (one.clone(), shifted(own, first))).unzip();
        let (mut places, mut groups) = (HashMap::new(), vec![Vec::new()]);
        for row in right {
            self.limits.check()?;
            let Some(key) = key_of(&own, &row, &self.limits)? else { continue };
            let place = *places.entry(key).or_insert(groups.len());
            if place == groups.len() {
                groups.push(Vec::new());
            }
            groups[place].push(row);
        }
        let mut found = Vec::new();
        for row in left {
            self.limits.check()?;
            found.push(key_of(&keys, row, &self.limits)?.and_then(|key| places.get(&key).copied()).unwrap_or(0));
        }
        Ok(Way::Equal(groups, found))
    }

    /// What to ask the engine for, for each row on the left, and an index that it uses for that. `None` if there are
    /// too many, or if it would read the whole table for one of them.
    fn lookups<'t>(
        &mut self,
        table: &'t Table,
        given: &[(usize, Exp)],
        left: &[Row],
    ) -> Result<Option<(&'t Index, Vec<Pred>)>, Error> {
        if left.len() > LOOKUPS || given.iter().all(|(_, value)| value.is_fixed()) {
            return Ok(None);
        }
        let begins = |index: &&Index| given.iter().any(|(column, _)| index.columns.first() == Some(column));
        let mut number = table.indexes.iter().find(begins).map(|index| index.number);
        let mut preds = Vec::new();
        for row in left {
            let equal = |(column, exp): &(usize, Exp)| Ok(Pred::Compare(*column, 0, exp.eval(row, &self.limits)?));
            let all = all_preds(given.iter().map(equal).collect::<Result<_, Error>>()?, true);
            number = all.as_ref().and_then(|pred| plan::uses_index(self.turn.db(), table.number, pred));
            let (Some(pred), Some(_)) = (all, number) else { return Ok(None) };
            preds.push(pred);
        }
        let index = table.indexes.iter().find(|index| Some(index.number) == number);
        Ok(index.map(|index| (index, preds)))
    }

    /// Puts the step for a join on top of what EXPLAIN has for its two sides.
    fn join_step(
        &mut self,
        left: Vec<String>,
        way: &Way,
        is_left: bool,
        equal: &[&Condition],
        rest: &[&Condition],
        after: &[&Condition],
    ) {
        let right = self.plan.take().unwrap_or_default();
        let kind = match (way, is_left) {
            (Way::Equal(..), true) => "Hash Left Join",
            (Way::Equal(..), false) => "Hash Join",
            (_, true) => "Nested Loop Left Join",
            (_, false) => "Nested Loop",
        };
        let mut lines = vec![kind.to_string()];
        // With an index, its own step has them.
        if !matches!(way, Way::Lookup(..)) {
            lines.extend(line("Hash Cond", equal));
            lines.extend(line("Join Filter", rest));
        }
        lines.extend(line("Filter", after));
        lines.extend(under(left));
        lines.extend(under(right));
        self.plan = Some(lines);
    }
}

/// How a join finds the rows that could match one on the left.
enum Way<'t> {
    /// The engine finds them through an index, by what is asked here for each row on the left. The rows are those
    /// that it found last.
    Lookup(&'t Table, Vec<Pred>, Vec<Row>),
    /// A hash table has put those together that equal the same, and this has the group for each row on the left. The
    /// first group is for a row that nothing equals.
    Equal(Vec<Vec<Row>>, Vec<usize>),
    /// Any row could match.
    All(Vec<Row>),
}

impl Way<'_> {
    /// How many pairs of rows there are to look at, if that is known before
    fn pairs(&self, left: usize) -> usize {
        match self {
            Way::Lookup(..) => 0,
            Way::Equal(groups, found) => found.iter().map(|place| groups[*place].len()).sum(),
            Way::All(rows) => left.saturating_mul(rows.len()),
        }
    }

    /// The rows that could match the one on the left with this number
    fn matches(&mut self, work: &mut Work, number: usize) -> &[Row] {
        match self {
            Way::Lookup(table, preds, found) => {
                let rows = plan::matching(work.turn.db(), work.transaction.xid, table.number, &preds[number]);
                *found = rows.unwrap_or_default().into_iter().map(|(_, row)| row).collect();
                found
            }
            Way::Equal(groups, found) => &groups[found[number]],
            Way::All(rows) => rows,
        }
    }
}

/// The same expression for rows that begin with this column
fn shifted(exp: &Exp, first: usize) -> Exp {
    exp.replace(&mut |part| if let Exp::Column(at) = part { Some(Exp::Column(at - first)) } else { None })
}

/// The first number that `generate_series` gives, the step to the next one, and how many there are. There are none
/// if an argument is NULL. The distance between two bigints can be too large for a third one.
fn series(args: &[Exp], limits: &Limits) -> Result<(i128, i128, i128), Error> {
    let mut numbers = Vec::new();
    for arg in args {
        match arg.eval(&[], limits)? {
            Value::Int(number) => numbers.push(i128::from(number)),
            _ => return Ok((0, 1, 0)),
        }
    }
    let (start, stop, step) = (numbers[0], numbers[1], numbers.get(2).copied().unwrap_or(1));
    if step == 0 {
        return Err(Error::new("22023", "step size cannot equal zero"));
    }
    let is_empty = (stop < start) == (step > 0) && start != stop;
    let count = if is_empty { 0 } else { (stop - start) / step + 1 };
    if count > MOST_ROWS as i128 { Err(too_many()) } else { Ok((start, step, count)) }
}

/// The lines of a step that is a part of another one, as EXPLAIN shows it
pub fn under(lines: Vec<String>) -> impl Iterator<Item = String> {
    lines
        .into_iter()
        .enumerate()
        .map(|(at, line)| if at == 0 { format!("  ->  {line}") } else { format!("      {line}") })
}

// ---- Grouping, order and limits

/// The value of an aggregate for one group, whose rows have its arguments from this column on
fn total(aggregate: &Aggregate, rows: &[Row], first: usize, limits: &Limits) -> Result<Value, Error> {
    limits.check()?;
    if aggregate.distinct {
        let args = rows.iter().map(|row| copy_row(&row[first..first + aggregate.args.len()])).collect();
        // Only the first one can be a numeric.
        let kinds = [aggregate.kind, Type::Text];
        let mut rows = distinct(args, &kinds[..aggregate.args.len()], limits)?;
        // PostgreSQL finds equal values by sorting them. It shows in the order of texts, and in how a sum is rounded.
        if aggregate.what == Total::Join || aggregate.kind.is_float() {
            for column in (0..aggregate.args.len()).rev() {
                rows = sort_by(rows, column, false);
            }
        }
        return total(&Aggregate { distinct: false, ..aggregate.clone() }, &rows, 0, limits);
    }
    let known = || rows.iter().filter(|row| !is_null(&row[first]));
    Ok(match aggregate.what {
        Total::Rows => Value::Int(rows.len() as i64),
        Total::Count => Value::Int(count_sum(rows, first).0 as i64),
        Total::Least | Total::Greatest if aggregate.kind.has_twins() => {
            // Of 1.0 and 1.00, PostgreSQL gives the one that comes last.
            let loses = if aggregate.what == Total::Least { 2 } else { 0 };
            let better = |best, next| if aggregate.kind.compare(next, best) == loses { best } else { next };
            known().map(|row| &row[first]).reduce(better).map_or(Value::Null, copy_value)
        }
        Total::Least => min_max(rows, first).0,
        Total::Greatest => min_max(rows, first).1,
        what @ (Total::Sum | Total::Average | Total::Spread(..)) => {
            let values = known().map(|row| &row[first]);
            match (what, aggregate.kind) {
                (_, kind) if kind.is_float() => return sum_of(values.filter_map(as_float), kind, what),
                (_, Type::Numeric(_)) | (Total::Spread(..), _) => {
                    return sum_of_numerics(values, aggregate.kind, what, limits);
                }
                (_, kind) => return sum_of_integers(rows, first, kind, what),
            }
        }
        Total::Join => {
            let mut text: Option<Vec<u8>> = None;
            for row in known() {
                limits.check()?;
                if let (Value::Text(next), between) = (&row[first], &row[first + 1]) {
                    match (&mut text, between) {
                        (None, _) => text = Some(next.clone()),
                        (Some(text), Value::Text(between)) => text.extend([between, &next[..]].concat()),
                        (Some(text), _) => text.extend(next),
                    }
                    check_size(text.as_ref().map_or(0, Vec::len))?;
                }
            }
            text.map_or(Value::Null, Value::Text)
        }
    })
}

fn kinds_of(columns: &[Column]) -> Vec<Type> {
    columns.iter().map(|column| column.kind).collect()
}

/// The first row of all that have equal values in their first columns, which have these types
fn distinct(rows: Vec<Row>, kinds: &[Type], limits: &Limits) -> Result<Vec<Row>, Error> {
    let (mut seen, mut first) = (HashSet::new(), Vec::new());
    for row in rows {
        limits.check()?;
        if same(&row[..kinds.len()], kinds).is_none_or(|key| seen.insert(key)) {
            first.push(row);
        }
    }
    Ok(first)
}

fn as_float(value: &Value) -> Option<f64> {
    if let Value::Int(kept) = value { Some(to_float(*kept)) } else { None }
}

/// The sum of numbers, their mean or how far they are spread. The answer is a numeric.
fn sum_of_numerics<'v>(
    values: impl Iterator<Item = &'v Value>,
    kind: Type,
    what: Total,
    limits: &Limits,
) -> Result<Value, Error> {
    let mut sum = numeric::Sum::default();
    for value in values {
        limits.check()?;
        sum.add(kind.number(value), matches!(what, Total::Spread(..)));
    }
    match what {
        Total::Spread(is_sample, is_root) => sum.spread(is_sample, is_root),
        _ => sum.result(what == Total::Average),
    }
}

/// The sum or the mean of the integers in a column, which are of this type. The sum of bigints is a numeric.
fn sum_of_integers(rows: &[Row], column: usize, kind: Type, what: Total) -> Result<Value, Error> {
    let whole = |row: &Row| if let Value::Int(number) = row[column] { i128::from(number) } else { 0 };
    match count_sum(rows, column) {
        (_, None, false) => Ok(Value::Null),
        (_, sum, _) if what == Total::Sum && kind != Type::Int8 => {
            sum.map(Value::Int).ok_or_else(|| Type::Int8.out_of_range())
        }
        (count, sum, _) => {
            let sum = sum.map_or_else(|| rows.iter().map(whole).sum(), i128::from);
            numeric::Sum::of(count, sum).result(what == Total::Average)
        }
    }
}

/// The sum of floats, their mean or how far they are spread. It is an error if numbers that are finite lead out of the
/// range at any step.
///
/// Also for a mean, PostgreSQL adds up the squares of the distances from it. They can leave the range long before the
/// sum does, and then it has no mean.
fn sum_of(numbers: impl Iterator<Item = f64>, kind: Type, what: Total) -> Result<Value, Error> {
    let (mut count, mut sum, mut squares) = (0.0, 0.0, 0.0);
    for next in numbers {
        let before: f64 = sum;
        count += 1.0;
        // The sum of reals is a real at each step.
        sum = if kind == Type::Float4 { f64::from((sum + next) as f32) } else { sum + next };
        if what != Total::Sum && count > 1.0 {
            let distance: f64 = next * count - sum;
            squares += distance * distance / (count * (count - 1.0));
        } else if !next.is_finite() {
            squares = f64::NAN;
        }
        if sum.is_infinite() || squares.is_infinite() {
            if !before.is_infinite() && !next.is_infinite() {
                return Err(Error::new("22003", "value out of range: overflow"));
            }
            squares = f64::NAN;
        }
    }
    let others = if let Total::Spread(true, _) = what { count - 1.0 } else { count };
    let result = match what {
        _ if others <= 0.0 => return Ok(Value::Null),
        Total::Spread(_, true) => (squares / others).sqrt(),
        Total::Spread(..) => squares / others,
        Total::Average => sum / count,
        _ => sum,
    };
    Ok(float(result))
}

/// A number of rows, or `None` for all of them
fn count(exp: &Option<Exp>, code: &'static str, what: &str, limits: &Limits) -> Result<Option<usize>, Error> {
    match exp.as_ref().map(|exp| exp.eval(&[], limits)).transpose()? {
        Some(Value::Int(number)) if number < 0 => Err(Error::new(code, format!("{what} must not be negative"))),
        Some(Value::Int(number)) => Ok(Some(number as usize)),
        _ => Ok(None),
    }
}

impl Work<'_> {
    /// Those of them whose row meets all conditions
    fn kept_rows<T>(&self, all: Vec<T>, row: impl Fn(&T) -> &Row, conditions: &[Exp]) -> Result<Vec<T>, Error> {
        let mut kept = Vec::new();
        for it in all {
            if are_true(conditions, row(&it), &self.limits)? {
                kept.push(it);
            }
        }
        Ok(kept)
    }

    /// The rows of `generate_series` that meet all conditions
    fn series(&mut self, args: &[Exp], conditions: &[Exp]) -> Result<Vec<Row>, Error> {
        let (start, step, count) = series(args, &self.limits)?;
        let mut rows = Vec::new();
        for at in 0..count {
            let row = vec![Value::Int((start + at * step) as i64)];
            if are_true(conditions, &row, &self.limits)? {
                self.makes(bytes_of(&row))?;
                rows.push(row);
            }
        }
        Ok(rows)
    }

    /// One row for each group: the keys, and what each aggregate gives. Groups are in the order of their first rows.
    fn group(&mut self, rows: Vec<Row>, groups: &Groups) -> Result<Vec<Row>, Error> {
        let Groups { keys, kinds, aggregates } = groups;
        let args = aggregates.iter().flat_map(|aggregate| &aggregate.args);
        let needed: Vec<Exp> = keys.iter().chain(args).cloned().collect();
        let rows = self.project(rows, &needed)?;
        let mut groups: Vec<(Row, Vec<Row>)> = Vec::new();
        // Without GROUP BY there is one group, also if there are no rows.
        if keys.is_empty() {
            groups.push((Vec::new(), rows));
        } else {
            let mut places = HashMap::new();
            for mut key in rows {
                self.limits.check()?;
                let args = key.split_off(keys.len());
                let place = *places.entry(same(&key, kinds)).or_insert(groups.len());
                if place == groups.len() {
                    groups.push((key, Vec::new()));
                }
                groups[place].1.push(args);
            }
        }
        let mut out = Vec::new();
        for (mut row, members) in groups {
            let mut first = 0;
            for aggregate in aggregates {
                row.push(total(aggregate, &members, first, &self.limits)?);
                first += aggregate.args.len();
            }
            out.push(row);
        }
        Ok(out)
    }

    /// What the items of a select list or of RETURNING give for each row
    pub fn project(&mut self, rows: Vec<Row>, items: &[Exp]) -> Result<Vec<Row>, Error> {
        rows.into_iter().map(|row| self.values(&row, items)).collect()
    }

    /// What expressions give for a row. The new one takes its place, so only what is longer counts.
    fn values(&mut self, row: &Row, exps: &[Exp]) -> Result<Row, Error> {
        self.limits.check()?;
        let mut old = bytes_of(row);
        let mut new = Vec::with_capacity(exps.len());
        for exp in exps {
            let value = exp.eval(row, &self.limits)?;
            self.makes(bytes(&value).saturating_sub(old))?;
            old = old.saturating_sub(bytes(&value));
            new.push(value);
        }
        Ok(new)
    }

    /// Counts so many bytes for a new row. All rows stay in memory, so there has to be an end to it.
    fn makes(&mut self, bytes: usize) -> Result<(), Error> {
        self.made = self.made.saturating_add(bytes);
        if self.made > MOST_MEMORY { Err(too_large()) } else { Ok(()) }
    }

    /// Counts rows that stay while others are read, also if they are in a table and no step has made them. The steps
    /// since there were so many bytes `before` have counted the others.
    fn keeps(&mut self, rows: &[Row], before: usize) -> Result<(), Error> {
        let bytes: usize = rows.iter().map(|row| bytes_of(row)).sum();
        self.makes(bytes.saturating_sub(self.made - before))
    }

    /// Runs a subquery, of which nobody needs more rows than `most`. As long as the statement is only prepared, there
    /// are none.
    pub fn subquery(&mut self, query: &Query, most: usize) -> Result<Vec<Row>, Error> {
        if self.context.values.is_none() {
            return Ok(Vec::new());
        }
        let (outer, before) = (self.plan.as_mut().map(mem::take), self.made);
        let rows = self.first_rows(query, most);
        if let Some(outer) = outer {
            self.subplans.extend(self.plan.replace(outer));
        }
        let rows = rows?;
        self.keeps(&rows, before)?;
        Ok(rows)
    }

    /// Runs a query, and gives the rows of its answer.
    pub fn query(&mut self, query: &Query) -> Result<Vec<Row>, Error> {
        self.first_rows(query, usize::MAX)
    }

    fn first_rows(&mut self, query: &Query, most: usize) -> Result<Vec<Row>, Error> {
        let offset = count(&query.offset, "2201X", "OFFSET", &self.limits)?.unwrap_or(0);
        let limit = count(&query.limit, "2201W", "LIMIT", &self.limits)?;
        let end = limit.unwrap_or(usize::MAX).min(most).saturating_add(offset);
        let mut rows = match self.by_plan(query, end) {
            Some(rows) => self.project(rows, &query.items)?,
            None => self.by_steps(query, end)?,
        };
        if limit.is_some() || offset > 0 {
            self.step(|| vec!["Limit".to_string()]);
        }
        rows.truncate(end);
        rows.drain(..offset.min(rows.len()));
        rows.iter_mut().for_each(|row| row.truncate(query.columns.len()));
        Ok(rows)
    }

    /// The only table of a query, and all of its conditions in the engine's words, if it has them
    fn question<'t>(&self, query: &'t Query, more: Option<Pred>) -> Option<(&'t Table, Pred)> {
        let [Input { from: Reads::Table(table), .. }] = &query.inputs[..] else { return None };
        let mut all = query.conditions.iter().map(|it| pred(&it.exp, &self.limits)).collect::<Option<Vec<_>>>()?;
        all.extend(more);
        if all.is_empty() {
            // One that is always true: a value is NULL or it isn't.
            all.push(Pred::Or(Box::new(Pred::IsNull(0)), Box::new(is_known(0))));
        }
        Some((table, all_preds(all, true).filter(|pred| comparisons(pred) <= MOST_COMPARISONS)?))
    }

    /// The first rows of one table in the order of one column, which the engine finds by itself.
    fn by_plan(&mut self, query: &Query, end: usize) -> Option<Vec<Row>> {
        let [(item, down)] = query.order[..] else { return None };
        let Exp::Column(column) = query.items[item] else { return None };
        if end == usize::MAX || query.groups.is_some() || query.select.distinct {
            return None;
        }
        let (table, pred) = self.question(query, None)?;
        let (xid, number) = (self.transaction.xid, table.number);
        let conditions: Vec<Exp> = query.conditions.iter().map(|it| it.exp.clone()).collect();
        let has_choice = conditions.iter().any(is_choice);
        let is_early = (has_choice || self.plan.is_some())
            && plan::stops_early(self.turn.db(), xid, number, &pred, column, down, end);
        if has_choice && !is_early && self.by_choices(table, &conditions).is_some() {
            return None;
        }
        let rows = plan::query(self.turn.db(), xid, number, &pred, column, down, end)?;
        if self.plan.is_some() {
            let used = plan::uses_index(self.turn.db(), number, &pred);
            let used = table.indexes.iter().find(|index| Some(index.number) == used);
            let index = if is_early { ordered(table, &pred, column) } else { used };
            let lines = self.table_lines(query, table, index, is_early && down);
            self.step(|| lines);
            if !is_early {
                self.sort_step(query);
            }
        }
        Some(rows)
    }

    /// What EXPLAIN says about reading the only table of a query, from the end of an index or as usual
    fn table_lines(&self, query: &Query, table: &Table, index: Option<&Index>, down: bool) -> Vec<String> {
        let conditions: Vec<&Condition> = query.conditions.iter().collect();
        let parts = in_bounds(index, &conditions, 0, &self.limits);
        let mut lines = scan_lines(table, &query.sources[0].name, index.as_slice(), parts);
        if down {
            lines[0] = lines[0].replacen("Scan", "Scan Backward", 1);
        }
        lines
    }

    /// What `min` and `max` give for all rows of a query, if an index has each of these values at one of its ends
    fn ends(&mut self, query: &Query, aggregates: &[Aggregate]) -> Option<Row> {
        let end = |aggregate: &Aggregate| match (aggregate.what, &aggregate.args[..]) {
            (what @ (Total::Least | Total::Greatest), [Exp::Column(column)]) => {
                Some((*column, what == Total::Greatest))
            }
            _ => None,
        };
        let ends = aggregates.iter().map(end).collect::<Option<Vec<_>>>()?;
        let (mut row, mut lines) = (Row::new(), group_lines(query.select));
        for (column, down) in ends {
            let (table, pred) = self.question(query, Some(is_known(column)))?;
            let (db, xid, number) = (self.turn.db(), self.transaction.xid, table.number);
            if !plan::stops_early(db, xid, number, &pred, column, down, 1) {
                return None;
            }
            let rows = plan::query(db, xid, number, &pred, column, down, 1)?;
            row.push(rows.first().map_or(Value::Null, |row| copy_value(&row[column])));
            if self.plan.is_some() {
                lines.extend(under(self.table_lines(query, table, ordered(table, &pred, column), down)));
            }
        }
        if let Some(plan) = &mut self.plan {
            *plan = lines;
        }
        Some(row)
    }

    fn sort_step(&mut self, query: &Query) {
        self.step(|| vec!["Sort".to_string(), format!("  Sort Key: {}", list(&query.select.order))]);
    }

    /// The rows of a query up to HAVING, which are groups if there are any
    fn grouped(&mut self, query: &Query) -> Result<Vec<Row>, Error> {
        let Some(groups) = &query.groups else { return self.rows_of(query) };
        if groups.keys.is_empty()
            && let Some(row) = self.ends(query, &groups.aggregates)
        {
            return Ok(vec![row]);
        }
        let rows = self.rows_of(query)?;
        let rows = self.group(rows, groups)?;
        self.step(|| group_lines(query.select));
        Ok(rows)
    }

    fn by_steps(&mut self, query: &Query, end: usize) -> Result<Vec<Row>, Error> {
        let mut rows = self.grouped(query)?;
        if let Some(having) = &query.having {
            rows = self.kept_rows(rows, |row| row, std::slice::from_ref(having))?;
        }
        if query.order.is_empty() && !query.select.distinct {
            rows.truncate(end);
        }
        rows = self.project(rows, &query.items)?;
        if query.select.distinct {
            rows = distinct(rows, &kinds_of(&query.columns), &self.limits)?;
            self.step(|| vec!["Unique".to_string()]);
        }
        // Sorting keeps the order of rows that tie, so the last key goes first.
        for (at, (item, descending)) in query.order.iter().enumerate().rev() {
            self.limits.check()?;
            rows = match at {
                0 => top_k(rows, *item, *descending, end),
                _ => sort_by(rows, *item, *descending),
            };
        }
        if !query.order.is_empty() {
            self.sort_step(query);
        }
        Ok(rows)
    }
}
