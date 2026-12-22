//! Queries: which table is read in which way, and what becomes of the rows.
//!
//! The engine has an operation for most steps, and its choice of an index can't change an answer. What it
//! can't say, such as `a + b > 3`, is worked out here. Every step works on whole lists of rows in memory.

use super::ast::{Binary, Expr, From, Item, Join, JoinKind, Name, Node, Order, Select};
use super::bind::{Aggregate, Binder, SERIES, Source, Total, Typed, float, label, plain};
use super::catalog::{Index, Table};
use super::eval::{Exp, Op, check_size, is_null, is_true};
use super::run::{Row, Work};
use super::types::{Type, to_float};
use crate::{Column, Error, Value};
use lemmadb_core::lemma_core::plan;
use lemmadb_core::lemma_exec::{Pred, count_sum, join_eq, min_max, sort_by, top_k};
use lemmadb_core::lemma_row::{copy_row, copy_value, encode_row};
use std::collections::{HashMap, HashSet};
use std::fmt::Display;
use std::mem;
use std::sync::Arc;

/// All rows are kept in memory, so a query that makes more than this many at once is refused.
const MOST_ROWS: usize = 10_000_000;

/// Up to this many rows on the left, a join looks each of them up in an index.
const LOOKUPS: usize = 1000;

/// A join that has to look at more pairs of rows than this would keep all other sessions waiting for minutes.
const MOST_PAIRS: usize = 1_000_000_000;

/// A query whose names and types are settled.
pub struct Query<'q> {
    select: &'q Select,
    pub columns: Vec<Column>,
    sources: Vec<Source>,
    inputs: Vec<Input>,
    conditions: Vec<Condition<'q>>,
    /// The keys of GROUP BY and the aggregates, if there is any of the two
    groups: Option<(Vec<Exp>, Vec<Aggregate>)>,
    having: Option<Exp>,
    /// The columns of the answer, and behind them what only ORDER BY needs
    items: Vec<Exp>,
    /// Which items decide the order, the first one first, and whether each is descending
    order: Vec<(usize, bool)>,
    limit: Option<Exp>,
    offset: Option<Exp>,
}

struct Input {
    from: Reads,
    /// Whether it is the right side of a LEFT JOIN
    is_left: bool,
}

enum Reads {
    Table(Arc<Table>),
    /// `generate_series` with its arguments
    Series(Vec<Exp>),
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
        let exp = plain(&binder.condition(text, what)?);
        let needs = |source: &Source| exp.has(&|part| matches!(part, Exp::Column(at) if *at >= source.first));
        let level = binder.sources.iter().rposition(needs).unwrap_or(0);
        found.push(Condition { exp, text, level, is_match: false });
    }
    Ok(found)
}

pub fn passes(conditions: &[&Condition], row: &[Value]) -> Result<bool, Error> {
    for condition in conditions {
        if !is_true(&condition.exp.eval(row)?) {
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

/// The query, and what each column of its rows is for an INSERT that takes them
pub fn bind<'q>(work: &mut Work, select: &'q Select, is_inserted: bool) -> Result<(Query<'q>, Vec<Typed>), Error> {
    let (mut sources, mut inputs, mut all) = (Vec::new(), Vec::new(), Vec::new());
    // JOIN binds more tightly than a comma, so an ON only sees the tables from the last comma on.
    let mut comma = 0;
    for (at, join) in select.from.iter().enumerate() {
        if join.kind == JoinKind::Comma {
            comma = at;
        }
        let (source, input) = open(work, join, &sources)?;
        if sources.iter().any(|other: &Source| other.name == source.name) {
            return Err(Error::new("42712", format!("table name \"{}\" specified more than once", source.name)));
        }
        sources.push(source);
        inputs.push(input);
        if let Some(on) = &join.on {
            let mut binder = Binder::new(&sources, &mut work.context, "JOIN conditions");
            binder.hidden = comma;
            let mut found = conditions(&mut binder, on, "JOIN/ON")?;
            if join.kind == JoinKind::Left {
                found.iter_mut().for_each(|condition| (condition.level, condition.is_match) = (at, true));
            }
            all.extend(found);
        }
    }
    let mut binder = Binder::new(&sources, &mut work.context, "");
    // INSERT gives a literal the type of its column, unless DISTINCT has to compare it first.
    let mut outputs = outputs(&mut binder, &select.items, is_inserted && !select.distinct)?;
    if let Some(filter) = &select.filter {
        binder.place = "WHERE";
        all.extend(conditions(&mut binder, filter, "WHERE")?);
        binder.place = "";
    }
    let having = select.having.as_ref().map(|having| binder.condition(having, "HAVING")).transpose()?;
    let shown = outputs.len();
    let order = order(&mut binder, &select.order, &mut outputs, select.distinct)?;
    binder.place = "GROUP BY";
    let mut keys = keys(&mut binder, &select.group, &mut outputs[..shown])?;
    let columns: Vec<Column> = outputs[..shown].iter().map(|(name, it)| column(name, it.kind)).collect();
    let values = outputs[..shown].iter().enumerate().map(|(at, (_, it))| it.clone().of_query(at)).collect();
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
    let (aggregates, places) = (binder.aggregates, binder.places);
    if !keys.is_empty() || !aggregates.is_empty() || query.having.is_some() {
        add_dependent(&query.inputs, &sources, &mut keys);
        for exp in query.items.iter_mut().chain(&mut query.having) {
            *exp = over_groups(exp, &keys, &sources, &places)?;
        }
        query.groups = Some((keys, aggregates));
    }
    query.sources = sources;
    Ok((query, values))
}

fn column(name: &str, kind: Type) -> Column {
    Column { name: name.to_string(), kind }
}

/// Looks up what an entry of FROM reads, and gives it its place behind the ones before it.
fn open(work: &mut Work, join: &Join, before: &[Source]) -> Result<(Source, Input), Error> {
    let first = before.last().map_or(0, |last| last.first + last.columns.len());
    let (name, from, columns) = match &join.source.from {
        From::Table(name) => {
            let table = work.table(name)?;
            let columns = columns_of(&table);
            (name, Reads::Table(table), columns)
        }
        From::Call(name, _) if name.text != "generate_series" => {
            return Err(Error::unsupported("a function other than generate_series in FROM").at(name.at));
        }
        From::Call(name, args) => {
            let mut binder = Binder::new(before, &mut work.context, "functions in FROM");
            let args = args.iter().map(|arg| binder.expr(arg)).collect::<Result<Vec<Typed>, _>>()?;
            if args.iter().any(|arg| !arg.exp.is_fixed() && !matches!(arg.exp, Exp::Param(_))) {
                return Err(Error::unsupported("a function in FROM that reads another table").at(name.at));
            }
            let (args, (_, _, kind, _)) = binder.choose(SERIES, &name.text, args, name.at)?;
            let label = join.source.alias.as_ref().unwrap_or(name);
            (name, Reads::Series(args), vec![column(&label.text, kind)])
        }
    };
    let alias = join.source.alias.as_ref();
    let source =
        Source { name: alias.unwrap_or(name).text.clone(), hidden: alias.map(|_| name.text.clone()), columns, first };
    Ok((source, Input { from, is_left: join.kind == JoinKind::Left }))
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
                all.push((name.as_ref().map_or(label(expr), |name| &name.text).to_string(), it));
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
    }
    // PostgreSQL's limit. The protocol has no room for many more.
    if all.len() > 1664 {
        return Err(Error::new("54011", "target lists can have at most 1664 entries"));
    }
    Ok(all)
}

/// All columns of a source, for a `*` at this place
fn all_of(source: &Source, at: usize) -> impl Iterator<Item = (String, Typed)> {
    let place = move |(column, it): (usize, &Column)| {
        let exp = Exp::Column(source.first + column);
        (it.name.clone(), Typed { exp, kind: it.kind, at, is_decimal: false })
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
    order: &[Order],
    outputs: &mut Vec<(String, Typed)>,
    distinct: bool,
) -> Result<Vec<(usize, bool)>, Error> {
    let shown = outputs.len();
    let mut keys = Vec::new();
    for entry in order {
        let place = match item_named(binder, &mut outputs[..shown], &entry.expr, "ORDER BY")? {
            Some(place) => place,
            None => {
                let it = binder.value(&entry.expr)?;
                let known = outputs[..shown].iter().position(|(_, other)| other.exp == it.exp);
                if known.is_none() && distinct {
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
        if keys.iter().any(|(known, _)| *known == place) {
            continue;
        }
        // The engine puts NULLs last, or first if descending. For the other way round they are a key too.
        if let Some(first) = entry.nulls_first.filter(|first| *first != entry.descending) {
            let it = outputs[place].1.clone();
            let is_null = Exp::Call(Op::IsNull, vec![it.exp.clone()]);
            outputs.push((String::new(), Typed { exp: is_null, kind: Type::Bool, ..it }));
            keys.push((outputs.len() - 1, first));
        }
        keys.push((place, entry.descending));
    }
    Ok(keys)
}

/// The keys of GROUP BY. A name means a column of a table first, and then an item.
fn keys(binder: &mut Binder, group: &[Expr], outputs: &mut [(String, Typed)]) -> Result<Vec<Exp>, Error> {
    let mut keys: Vec<Exp> = Vec::new();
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
        if !keys.contains(&key.exp) {
            keys.push(key.exp);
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
    let source = sources.iter().rfind(|source| source.first <= at).map_or("", |source| &source.name);
    let name = sources.iter().flat_map(|source| &source.columns).nth(at).map_or("", |column| &column.name);
    let text = "must appear in the GROUP BY clause or be used in an aggregate function";
    let error = Error::new("42803", format!("column \"{source}.{name}\" {text}"));
    let place = places.iter().find(|(column, _)| *column == at);
    Err(place.map_or(error.clone(), |(_, place)| error.at(*place)))
}

// ---- Reading

/// The condition in the engine's words, if it has them
fn pred(exp: &Exp) -> Option<Pred> {
    let compare = |column: &usize, how: u8, value: &Exp| {
        let value = Some(value).filter(|value| value.is_fixed())?.eval(&[]).ok()?;
        Some(Pred::Compare(*column, how, value))
    };
    let Exp::Call(op, args) = exp else {
        return if let Exp::Column(column) = exp { compare(column, 0, &Exp::value(Value::Flag(true))) } else { None };
    };
    match (op, &args[..]) {
        (Op::And | Op::Or, _) => all_preds(args.iter().map(pred).collect::<Option<_>>()?, *op == Op::And),
        (Op::Not, [inner]) => Some(Pred::Not(Box::new(pred(inner)?))),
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
            all_preds(values.iter().map(|value| compare(column, 0, value)).collect::<Option<_>>()?, false)
        }
        _ => None,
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
) -> (Vec<&'c Condition<'q>>, Vec<&'c Condition<'q>>) {
    let (mut key, mut rest) = (Vec::new(), conditions.to_vec());
    for column in index.map_or(&[][..], |index| &index.columns) {
        let says = |it: &&Condition| pred(&shifted(&it.exp, first)).and_then(|pred| limit(&pred, *column));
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

/// The index whose columns all have to equal something that is known from the columns before `first`, and
/// those values. A unique one is best, and then the one with the most columns.
fn index_for<'t>(table: &'t Table, conditions: &[&Condition], first: usize) -> Option<(&'t Index, Vec<Exp>)> {
    let value_of = |column: usize| {
        conditions.iter().find_map(|condition| match &condition.exp {
            Exp::Call(Op::Compare(Binary::Equal), args) => match &args[..] {
                [Exp::Column(at), value] if *at == column && is_before(value, first) => Some(value.clone()),
                [value, Exp::Column(at)] if *at == column && is_before(value, first) => Some(value.clone()),
                _ => None,
            },
            _ => None,
        })
    };
    let fits = |index: &'t Index| {
        let key = index.columns.iter().map(|column| value_of(first + column)).collect::<Option<Vec<_>>>()?;
        Some((index, key))
    };
    table.indexes.iter().filter_map(fits).max_by_key(|(index, _)| (index.unique, index.columns.len()))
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

/// What EXPLAIN says about reading a table, with the conditions that the index sees to and the others
fn scan_lines(
    table: &Table,
    name: &str,
    index: Option<&Index>,
    (key, rest): (Vec<&Condition>, Vec<&Condition>),
) -> Vec<String> {
    let label = if name == table.name { name.to_string() } else { format!("{} {name}", table.name) };
    let mut lines = vec![match index {
        Some(index) => format!("Index Scan using {} on {label}", index.name),
        None => format!("Seq Scan on {label}"),
    }];
    lines.extend(line("Index Cond", &key));
    lines.extend(line("Filter", &rest));
    lines
}

fn list<T: Display>(all: &[T]) -> String {
    all.iter().map(T::to_string).collect::<Vec<_>>().join(", ")
}

/// Whether a lookup in the index sees to this condition, for a table whose columns begin at `first`
fn is_in_key(condition: &Condition, index: &Index, first: usize) -> bool {
    matches!(&condition.exp, Exp::Call(Op::Compare(Binary::Equal), args) if match &args[..] {
        [Exp::Column(at), value] | [value, Exp::Column(at)] => {
            *at >= first && index.columns.contains(&(at - first)) && is_before(value, first)
        }
        _ => false,
    })
}

fn too_many() -> Error {
    Error::new("54000", format!("a query can't make more than {MOST_ROWS} rows at once in LemmaDB"))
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
        let xid = self.transaction.xid;
        let (mut known, mut others) = (Vec::new(), Vec::new());
        for exp in conditions.iter().map(|condition| shifted(&condition.exp, first)) {
            match pred(&exp) {
                Some(pred) => known.push(pred),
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
            self.step(|| scan_lines(table, name, index, in_bounds(index, conditions, first)));
        }
        self.kept_rows(rows.unwrap_or_default(), &others)
    }

    /// The rows of a query, before anything is grouped
    fn rows_of(&mut self, query: &Query) -> Result<Vec<Row>, Error> {
        if query.inputs.is_empty() {
            self.step(|| vec!["Result".to_string()]);
            let all: Vec<&Condition> = query.conditions.iter().collect();
            return Ok(if passes(&all, &[])? { vec![Vec::new()] } else { Vec::new() });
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
                let alone: Vec<Exp> = conditions.iter().map(|it| shifted(&it.exp, source.first)).collect();
                let rows = series(args)?.into_iter().map(|number| (0, vec![Value::Int(number)])).collect();
                Ok(self.kept_rows(rows, &alone)?.into_iter().map(|(_, row)| row).collect())
            }
        }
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
        let mut way = self.way(query, at, &left, &tests, &alone, &both)?;
        let tests = if way.is_lookup() { &tests } else { &both };
        let mut rows = Vec::new();
        for (number, mut row) in left.into_iter().enumerate() {
            self.limits.check()?;
            let mut is_found = false;
            for other in way.matches(self, number, &row)? {
                self.limits.check()?;
                row.truncate(first);
                row.extend(other.iter().map(copy_value));
                if passes(tests, &row)? {
                    is_found = true;
                    if passes(&after, &row)? {
                        rows.push(copy_row(&row));
                    }
                }
            }
            if input.is_left && !is_found {
                row.truncate(first);
                row.extend(source.columns.iter().map(|_| Value::Null));
                if passes(&after, &row)? {
                    rows.push(row);
                }
            }
            if rows.len() > MOST_ROWS {
                return Err(too_many());
            }
        }
        if let Some(left) = plan {
            self.join_step(left, &way, input.is_left, &both, &after);
        }
        Ok(rows)
    }

    /// Chooses how to find the rows that match one on the left.
    fn way<'t>(
        &mut self,
        query: &'t Query,
        at: usize,
        left: &[Row],
        tests: &[&Condition],
        alone: &[&Condition],
        both: &[&Condition],
    ) -> Result<Way<'t>, Error> {
        let first = query.sources[at].first;
        if let Reads::Table(table) = &query.inputs[at].from
            && left.len() <= LOOKUPS
            && let Some((index, key)) = index_for(table, tests, first)
            && !key.iter().all(Exp::is_fixed)
        {
            self.step(|| {
                let parts = tests.iter().partition(|it| is_in_key(it, index, first));
                scan_lines(table, &query.sources[at].name, Some(index), parts)
            });
            return Ok(Way::Lookup(table, index, key, Vec::new()));
        }
        let mut right = self.read(query, at, alone)?;
        let equal = both.iter().find_map(|condition| match &condition.exp {
            Exp::Call(Op::Compare(Binary::Equal), args) => match &args[..] {
                [one, other] if is_before(one, first) && is_behind(other, first) => Some((one, other, condition)),
                [other, one] if is_before(one, first) && is_behind(other, first) => Some((one, other, condition)),
                _ => None,
            },
            _ => None,
        });
        let Some((left_key, right_key, condition)) = equal else {
            if left.len().saturating_mul(right.len()) > MOST_PAIRS {
                let message = format!("a join can't look at more than {MOST_PAIRS} pairs of rows in LemmaDB");
                return Err(Error::new("54000", message).hint("A condition such as a.x = b.y makes it fast."));
            }
            return Ok(Way::All(right));
        };
        // The rows on the left stay where they are, and only their numbers and keys take part.
        let mut probe = Vec::new();
        for (number, row) in left.iter().enumerate() {
            probe.push(vec![Value::Int(number as i64), left_key.eval(row)?]);
        }
        // Those on the right have their key behind them.
        let right_key = shifted(right_key, first);
        for row in &mut right {
            row.push(right_key.eval(row)?);
        }
        let last = query.sources[at].columns.len();
        if pairs(probe.iter().map(|row| &row[1..]), right.iter().map(|row| &row[last..])) > MOST_ROWS {
            return Err(too_many());
        }
        let mut found: Vec<Vec<Row>> = left.iter().map(|_| Vec::new()).collect();
        for mut pair in join_eq(&probe, &right, 1, last) {
            pair.pop();
            let row = pair.split_off(2);
            if let Value::Int(number) = pair[0] {
                found[number as usize].push(row);
            }
        }
        Ok(Way::Equal(found, condition.text.to_string()))
    }

    /// Puts the step for a join on top of what EXPLAIN has for its two sides.
    fn join_step(&mut self, left: Vec<String>, way: &Way, is_left: bool, both: &[&Condition], after: &[&Condition]) {
        let right = self.plan.take().unwrap_or_default();
        let kind = if is_left { " Left Join" } else { "" };
        let mut lines = match way {
            Way::Equal(_, text) if is_left => vec!["Merge Left Join".to_string(), format!("  Merge Cond: ({text})")],
            Way::Equal(_, text) => vec!["Merge Join".to_string(), format!("  Merge Cond: ({text})")],
            _ => vec![format!("Nested Loop{kind}")],
        };
        if let Way::Equal(_, text) = way {
            let rest: Vec<&Condition> = both.iter().copied().filter(|it| it.text.to_string() != *text).collect();
            lines.extend(line("Join Filter", &rest));
        } else if !way.is_lookup() {
            lines.extend(line("Join Filter", both));
        }
        lines.extend(line("Filter", after));
        lines.extend(under(left));
        lines.extend(under(right));
        self.plan = Some(lines);
    }
}

/// How a join finds the rows that match one on the left.
enum Way<'t> {
    /// An index has them, for the key that these expressions give. The rows are those of the last look.
    Lookup(&'t Table, &'t Index, Vec<Exp>, Vec<Row>),
    /// The engine has joined by one condition, whose text this is. The list has the matches of each row.
    Equal(Vec<Vec<Row>>, String),
    /// Any row could match.
    All(Vec<Row>),
}

impl Way<'_> {
    fn is_lookup(&self) -> bool {
        matches!(self, Way::Lookup(..))
    }

    fn matches(&mut self, work: &mut Work, number: usize, row: &Row) -> Result<&[Row], Error> {
        Ok(match self {
            Way::Lookup(table, index, key, found) => {
                let key = key.iter().map(|exp| exp.eval(row)).collect::<Result<Vec<_>, _>>()?;
                let xid = work.transaction.xid;
                let rows = work.turn.db().index_scan(xid, table.number, index.number, &key);
                *found = rows.unwrap_or_default().into_iter().map(|(_, row)| row).collect();
                found
            }
            Way::Equal(found, _) => &found[number],
            Way::All(rows) => rows,
        })
    }
}

/// How many pairs of a left and a right row have the same key
fn pairs<'r>(left: impl Iterator<Item = &'r [Value]>, right: impl Iterator<Item = &'r [Value]>) -> usize {
    let mut counts = HashMap::new();
    right.filter(|key| !is_null(&key[0])).for_each(|key| *counts.entry(encode_row(key)).or_insert(0) += 1);
    left.filter_map(|key| counts.get(&encode_row(key))).sum()
}

/// The same expression for rows that begin with this column
fn shifted(exp: &Exp, first: usize) -> Exp {
    exp.replace(&mut |part| if let Exp::Column(at) = part { Some(Exp::Column(at - first)) } else { None })
}

/// What `generate_series` gives. Nothing if an argument is NULL
fn series(args: &[Exp]) -> Result<Vec<i64>, Error> {
    let mut numbers = Vec::new();
    for arg in args {
        match arg.eval(&[])? {
            Value::Int(number) => numbers.push(number),
            _ => return Ok(Vec::new()),
        }
    }
    let (start, stop, step) = (numbers[0], numbers[1], numbers.get(2).copied().unwrap_or(1));
    if step == 0 {
        return Err(Error::new("22023", "step size cannot equal zero"));
    }
    if (stop < start) == (step > 0) && start != stop {
        return Ok(Vec::new());
    }
    // The distance between two bigints can be too large for a third one.
    let (start, stop, step) = (i128::from(start), i128::from(stop), i128::from(step));
    let count = (stop - start) / step + 1;
    if count > MOST_ROWS as i128 {
        return Err(too_many());
    }
    Ok((0..count).map(|at| (start + at * step) as i64).collect())
}

/// The lines of a step that is a part of another one, as EXPLAIN shows it
pub fn under(lines: Vec<String>) -> impl Iterator<Item = String> {
    lines
        .into_iter()
        .enumerate()
        .map(|(at, line)| if at == 0 { format!("  ->  {line}") } else { format!("      {line}") })
}

// ---- Grouping, order and limits

/// The values of an aggregate for one group, whose rows have its arguments from this column on
fn total(aggregate: &Aggregate, rows: &[Row], first: usize) -> Result<Value, Error> {
    if aggregate.distinct {
        let (mut seen, end) = (HashSet::new(), first + aggregate.args.len());
        let new = |row: &&Row| encode_row(&row[first..end]).is_some_and(|value| seen.insert(value));
        let mut rows: Vec<Row> = rows.iter().filter(new).map(|row| copy_row(&row[first..end])).collect();
        // PostgreSQL finds equal values by sorting them, and the order of the texts in string_agg shows it.
        for column in (0..end - first).rev() {
            rows = sort_by(rows, column, false);
        }
        return total(&Aggregate { distinct: false, ..aggregate.clone() }, &rows, 0);
    }
    let known = || rows.iter().filter(|row| !is_null(&row[first]));
    Ok(match aggregate.what {
        Total::Rows => Value::Int(rows.len() as i64),
        Total::Count => Value::Int(count_sum(rows, first).0 as i64),
        Total::Least => min_max(rows, first).0,
        Total::Greatest => min_max(rows, first).1,
        Total::Sum(Type::Float8) | Total::Average => {
            let numbers = known().filter_map(|row| as_float(&row[first]));
            return sum_of(numbers, aggregate.what == Total::Average);
        }
        Total::Sum(kind) => match count_sum(rows, first) {
            (_, _, true) => return Err(kind.out_of_range()),
            (_, sum, _) => sum.map_or(Value::Null, Value::Int),
        },
        Total::Join => {
            let mut text: Option<Vec<u8>> = None;
            for row in known() {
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

fn as_float(value: &Value) -> Option<f64> {
    if let Value::Int(kept) = value { Some(to_float(*kept)) } else { None }
}

/// The sum or the mean of floats. It is an error if numbers that are finite lead out of the range at any step.
///
/// For a mean, PostgreSQL also adds up the squares of the distances from it, which nobody sees here. They can
/// leave the range long before the sum does, and then PostgreSQL has no mean.
fn sum_of(numbers: impl Iterator<Item = f64>, is_mean: bool) -> Result<Value, Error> {
    let (mut count, mut sum, mut squares) = (0.0, 0.0, 0.0);
    for next in numbers {
        let before: f64 = sum;
        count += 1.0;
        sum += next;
        if is_mean && count > 1.0 {
            let distance: f64 = next * count - sum;
            squares += distance * distance / (count * (count - 1.0));
        }
        if sum.is_infinite() || squares.is_infinite() {
            if !before.is_infinite() && !next.is_infinite() {
                return Err(Error::new("22003", "value out of range: overflow"));
            }
            squares = f64::NAN;
        }
    }
    Ok(if count == 0.0 { Value::Null } else { float(if is_mean { sum / count } else { sum }) })
}

/// A number of rows, or `None` for all of them
fn count(exp: &Option<Exp>, code: &'static str, what: &str) -> Result<Option<usize>, Error> {
    match exp.as_ref().map(|exp| exp.eval(&[])).transpose()? {
        Some(Value::Int(number)) if number < 0 => Err(Error::new(code, format!("{what} must not be negative"))),
        Some(Value::Int(number)) => Ok(Some(number as usize)),
        _ => Ok(None),
    }
}

impl Work<'_> {
    /// The rows that meet all conditions
    fn kept_rows(&self, rows: Vec<(u64, Row)>, conditions: &[Exp]) -> Result<Vec<(u64, Row)>, Error> {
        let mut kept = Vec::new();
        'rows: for (id, row) in rows {
            self.limits.check()?;
            for condition in conditions {
                if !is_true(&condition.eval(&row)?) {
                    continue 'rows;
                }
            }
            kept.push((id, row));
        }
        Ok(kept)
    }

    /// One row for each group: the keys, and what each aggregate gives. Groups are in the order of their first rows.
    fn group(&self, rows: Vec<Row>, keys: &[Exp], aggregates: &[Aggregate]) -> Result<Vec<Row>, Error> {
        let mut places = HashMap::new();
        let mut groups: Vec<(Row, Vec<Row>)> = Vec::new();
        // Without GROUP BY there is one group, also if there are no rows.
        if keys.is_empty() {
            groups.push((Vec::new(), Vec::new()));
            places.insert(encode_row(&[]), 0);
        }
        for row in rows {
            self.limits.check()?;
            let key = keys.iter().map(|key| key.eval(&row)).collect::<Result<Row, _>>()?;
            let place = *places.entry(encode_row(&key)).or_insert(groups.len());
            if place == groups.len() {
                groups.push((key, Vec::new()));
            }
            let args = aggregates.iter().flat_map(|aggregate| &aggregate.args);
            groups[place].1.push(args.map(|arg| arg.eval(&row)).collect::<Result<_, _>>()?);
        }
        let mut out = Vec::new();
        for (mut row, members) in groups {
            self.limits.check()?;
            let mut first = 0;
            for aggregate in aggregates {
                row.push(total(aggregate, &members, first)?);
                first += aggregate.args.len();
            }
            out.push(row);
        }
        Ok(out)
    }

    /// What the items of a select list or of RETURNING give for each row
    pub fn project(&self, rows: Vec<Row>, items: &[Exp]) -> Result<Vec<Row>, Error> {
        let values = |row: Row| {
            self.limits.check()?;
            items.iter().map(|item| item.eval(&row)).collect()
        };
        rows.into_iter().map(values).collect()
    }

    /// Runs a query, and gives the rows of its answer.
    pub fn query(&mut self, query: &Query) -> Result<Vec<Row>, Error> {
        let offset = count(&query.offset, "2201X", "OFFSET")?.unwrap_or(0);
        let limit = count(&query.limit, "2201W", "LIMIT")?;
        let end = limit.map_or(usize::MAX, |limit| limit.saturating_add(offset));
        let mut rows = match self.by_plan(query, end) {
            Some(rows) => self.project(rows, &query.items)?,
            None => self.by_steps(query, end)?,
        };
        if limit.is_some() || offset > 0 {
            self.step(|| vec!["Limit".to_string()]);
            rows.truncate(end);
            rows.drain(..offset.min(rows.len()));
        }
        rows.iter_mut().for_each(|row| row.truncate(query.columns.len()));
        Ok(rows)
    }

    /// The first rows of one table in the order of one column, which the engine finds by itself.
    fn by_plan(&mut self, query: &Query, end: usize) -> Option<Vec<Row>> {
        let ([Input { from: Reads::Table(table), .. }], [(item, descending)]) = (&query.inputs[..], &query.order[..])
        else {
            return None;
        };
        let Exp::Column(column) = query.items[*item] else { return None };
        if end == usize::MAX || query.groups.is_some() || query.select.distinct {
            return None;
        }
        // Without a condition, one that is always true: a value is NULL or it isn't.
        let mut all = query.conditions.iter().map(|it| pred(&it.exp)).collect::<Option<Vec<_>>>()?;
        if all.is_empty() {
            let always = Pred::Or(Box::new(Pred::IsNull(0)), Box::new(Pred::Not(Box::new(Pred::IsNull(0)))));
            all.push(always);
        }
        let pred = all_preds(all, true)?;
        let (xid, number, down) = (self.transaction.xid, table.number, *descending);
        let rows = plan::query(self.turn.db(), xid, number, &pred, column, down, end)?;
        if self.plan.is_some() {
            let is_early = plan::stops_early(self.turn.db(), xid, number, &pred, column, down, end);
            let used = plan::uses_index(self.turn.db(), number, &pred);
            let has_order = |index: &Index| {
                let (last, before) = index.columns.split_last()?;
                Some(*last == column && before.iter().all(|at| limit(&pred, *at) == Some(true)))
            };
            let is_it = |it: &&Index| if is_early { has_order(it) == Some(true) } else { Some(it.number) == used };
            let index = table.indexes.iter().find(is_it);
            let conditions: Vec<&Condition> = query.conditions.iter().collect();
            self.step(|| {
                let mut lines = scan_lines(table, &query.sources[0].name, index, in_bounds(index, &conditions, 0));
                if is_early && down {
                    lines[0] = lines[0].replacen("Scan", "Scan Backward", 1);
                }
                lines
            });
            if !is_early {
                self.sort_step(query);
            }
        }
        Some(rows)
    }

    fn sort_step(&mut self, query: &Query) {
        self.step(|| vec!["Sort".to_string(), format!("  Sort Key: {}", list(&query.select.order))]);
    }

    fn by_steps(&mut self, query: &Query, end: usize) -> Result<Vec<Row>, Error> {
        let mut rows = self.rows_of(query)?;
        if let Some((keys, aggregates)) = &query.groups {
            rows = self.group(rows, keys, aggregates)?;
            self.step(|| {
                let select = query.select;
                let mut lines = vec![if select.group.is_empty() { "Aggregate" } else { "HashAggregate" }.to_string()];
                if !select.group.is_empty() {
                    lines.push(format!("  Group Key: {}", list(&select.group)));
                }
                lines.extend(select.having.iter().map(|having| format!("  Filter: ({having})")));
                lines
            });
        }
        if let Some(having) = &query.having {
            let kept = rows.into_iter().map(|row| (0, row)).collect();
            rows = self.kept_rows(kept, std::slice::from_ref(having))?.into_iter().map(|(_, row)| row).collect();
        }
        rows = self.project(rows, &query.items)?;
        if query.select.distinct {
            let mut seen = HashSet::new();
            rows.retain(|row| encode_row(&row[..query.columns.len()]).is_none_or(|key| seen.insert(key)));
            self.step(|| vec!["Unique".to_string()]);
        }
        // Sorting keeps the order of rows that tie, so the last key goes first.
        for (at, (item, descending)) in query.order.iter().enumerate().rev() {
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
