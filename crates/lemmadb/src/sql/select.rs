//! Queries: which table is read in which way, and what becomes of the rows.
//!
//! The engine reads tables, sorts and adds up, and its choice of an index can't change an answer. Joins, groups and
//! what it can't say, such as `a + b > 3`, are worked out here. Every step works on whole lists of rows in memory.

use super::ast::{self, Binary, Expr, From, Item, Join, JoinKind, Name, Node, Select, SetKind};
use super::bind::{Aggregate, Binder, RECURSION, Source, Total, Typed, float, plain};
use super::catalog::{Index, Table};
use super::eval::{Exp, Op, check_size, is_null, is_outer, is_random, is_true, on_integers, size};
use super::run::{Row, Work};
use super::subquery::Stack;
use super::types::{NUMERIC, Type, numeric, to_float};
use crate::store::Limits;
use crate::{Column, Error, Value};
use lemmadb_core::lemma_core::{Db, plan};
use lemmadb_core::lemma_exec::{Pred, count_sum, min_max, sort_by, top_k};
use lemmadb_core::lemma_row::{compare_rows, copy_row, copy_value, encode_row};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Display;
use std::mem;
use std::rc::Rc;
use std::sync::Arc;

/// All rows are kept in memory, so a query that makes more than this many at once is refused.
const MOST_ROWS: usize = 10_000_000;

/// Up to this many times, a step asks the engine for rows that an index finds: for each row on the left of a join, for
/// each value of an IN, or for each run of a subquery.
const LOOKUPS: usize = 1000;

/// Joins that look at more pairs of rows than this would keep all other sessions waiting for minutes.
const MOST_PAIRS: usize = 1_000_000_000;

/// How many bytes of memory the rows can take that the queries of a statement make, beside those that they read
const MOST_MEMORY: usize = 1 << 30;

/// How many bytes of the stack the queries that wait for another one can take. A debug build needs more for each.
const MOST_STACK: usize = if cfg!(debug_assertions) { 4 << 20 } else { 1 << 20 };

/// How many comparisons the engine makes for each row at most. It reads a table in one step, which nobody can stop,
/// so with more of them `eval` looks at the rows afterwards.
const MOST_COMPARISONS: usize = 100;

/// PostgreSQL's limit for the columns of a query, and for what it orders and groups by
const MOST_COLUMNS: usize = 1664;

/// A query whose names and types are settled.
pub struct Query {
    pub columns: Vec<Column>,
    distinct: bool,
    sources: Vec<Source>,
    inputs: Vec<Input>,
    conditions: Vec<Condition>,
    groups: Option<Groups>,
    having: Option<Exp>,
    /// The columns of the answer, and behind them what only ORDER BY needs
    items: Vec<Exp>,
    /// Which items decide the order, the first one first, and whether each is descending
    order: Vec<(usize, bool)>,
    limit: Option<Exp>,
    offset: Option<Exp>,
    /// What EXPLAIN says of its groups and of its order
    texts: [Vec<String>; 2],
    /// How often it has run, with this time
    runs: Cell<usize>,
}

impl Query {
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

    /// Whether a part of an expression passes the test, here or in a query in FROM
    pub fn has(&self, test: &dyn Fn(&Exp) -> bool) -> bool {
        let groups =
            self.groups.iter().flat_map(|it| it.keys.iter().chain(it.aggregates.iter().flat_map(|it| &it.args)));
        let conditions = self.conditions.iter().map(|condition| &condition.exp);
        let limits = self.having.iter().chain(&self.limit).chain(&self.offset);
        self.items.iter().chain(conditions).chain(groups).chain(limits).any(|exp| exp.has(&test))
            || self.inputs.iter().any(|input| input.from.has(test))
    }

    /// The parts of a UNION or the like, and whether it has ALL
    pub fn into_parts(self) -> Option<(bool, Vec<Part>)> {
        match self.inputs.into_iter().next()?.from {
            Reads::Set(_, is_all, parts) => Some((is_all, parts)),
            _ => None,
        }
    }

    /// The conditions that are tested once this source is there, if they decide one of these things
    fn conditions(&self, level: usize, what: &[Use]) -> Vec<&Condition> {
        self.conditions.iter().filter(|it| it.level == level && what.contains(&it.what)).collect()
    }

    /// Whether the engine should find the rows of this run in the order of an index. A subquery runs again and again,
    /// so there it has to begin with a column that has its value from outside. Otherwise, reading all rows once is less.
    fn has_order(&self, index: Option<&Index>) -> bool {
        let conditions: Vec<&Condition> = self.conditions.iter().collect();
        let is_first = |(column, value): &(usize, Exp)| {
            index.is_some_and(|index| index.columns[0] == *column) && value.has(&is_outer)
        };
        self.runs.get() == 1 || given(&conditions, 0).iter().any(is_first)
    }
}

/// The keys of GROUP BY and the aggregates, if there is any of the two
struct Groups {
    keys: Vec<Exp>,
    /// The types of the keys. There are none for the last ones if they depend on the others.
    kinds: Vec<Type>,
    aggregates: Vec<Aggregate>,
}

struct Input {
    from: Reads,
    /// Whether it is the right side of a LEFT JOIN
    is_left: bool,
    /// Whether it has other rows each time that its query runs
    changes: bool,
    /// How many times the query wanted rows of it
    looks: Cell<usize>,
    /// Its rows, once the query has run twice
    kept: RefCell<Option<Rc<Hashed>>>,
}

/// Rows of a source by what they have to equal, and the steps that read them, for EXPLAIN
struct Hashed {
    rows: HashMap<Vec<u8>, Vec<Row>>,
    steps: Vec<String>,
}

/// Where a join finds the rows that can go with each row on the left
enum Others<'t> {
    /// An index of this table finds them, with a question for each
    Asked(&'t Table, Vec<Pred>),
    /// This function gives them, and needs the row on the left for it
    Called(&'t Exp, bool),
    /// They are here, by what they have to equal, and so is that for each row on the left. A NULL equals nothing.
    Kept(Rc<Hashed>, Vec<Option<Vec<u8>>>),
}

pub enum Reads {
    Table(Arc<Table>),
    /// The rows of the query of a WITH with this number. With the flag, these are only the ones of its last round, for
    /// the recursive query itself.
    With(usize, bool),
    /// The name of a function, the call of it, and whether its rows get numbers
    Call(String, Exp, bool),
    /// A subquery
    Query(Box<Query>),
    /// The queries that UNION, INTERSECT or EXCEPT puts together, and whether it has ALL
    Set(SetKind, bool, Vec<Part>),
    /// The rows of a VALUES
    Values(Vec<Vec<Exp>>),
}

impl Reads {
    fn has(&self, test: &dyn Fn(&Exp) -> bool) -> bool {
        match self {
            // What a recursive query has of its own rows comes from outside, and changes with each round.
            Reads::With(_, is_last) => *is_last && test(&Exp::Outer(0)),
            Reads::Table(_) => false,
            Reads::Call(_, call, _) => call.has(&test),
            Reads::Query(query) => query.has(test),
            Reads::Set(_, _, parts) => parts.iter().any(|part| part.query.has(test)),
            Reads::Values(rows) => rows.iter().flatten().any(|exp| exp.has(&test)),
        }
    }
}

/// One of the queries of a UNION or the like
pub struct Part {
    pub query: Query,
    /// What the columns of the whole are for its rows. There are none if they are the same.
    pub items: Vec<Exp>,
    /// Where its own columns are in the text
    pub places: Vec<usize>,
}

impl Part {
    /// The only part of a query
    pub fn of(query: Query) -> Part {
        Part { query, items: Vec::new(), places: Vec::new() }
    }
}

/// One of the conditions that AND puts together.
#[derive(Clone)]
pub struct Condition {
    pub exp: Exp,
    /// What EXPLAIN shows of it
    text: String,
    /// The last source that it needs. It is tested as soon as that one is read.
    level: usize,
    what: Use,
}

/// What a condition decides once its source is there
#[derive(Clone, Copy, PartialEq)]
enum Use {
    /// Which rows of that source are read
    Alone,
    /// Which of them go with a row on the left, or with what a subquery got from outside, by what they have to equal
    Equal,
    /// The same by any other condition
    Pair,
    /// Which rows stay behind a LEFT JOIN, also of those that it filled with NULLs
    After,
}

/// All that decide which rows a source gives
const BEFORE: [Use; 3] = [Use::Alone, Use::Equal, Use::Pair];

/// The parts of a condition that all have to be true
fn parts(expr: &Expr) -> Vec<&Expr> {
    match &expr.node {
        Node::Binary(Binary::And, left, right) => [parts(left), parts(right)].concat(),
        _ => vec![expr],
    }
}

/// The conditions in WHERE or ON. Those with a subquery come last, since they take the longest.
pub fn conditions(binder: &mut Binder, expr: &Expr, what: &str) -> Result<Vec<Condition>, Error> {
    let all = parts(expr);
    let what = if all.len() > 1 { "AND" } else { what };
    let mut found = Vec::new();
    for text in all {
        let mut exp = binder.condition(text, what)?;
        plain(&mut exp);
        let level = level(&exp, binder.sources);
        found.push(Condition { exp, text: binder.shown(text), level, what: Use::After });
    }
    found.sort_by_key(|condition| condition.exp.has(&|part| matches!(part, Exp::Sub(..))));
    Ok(found)
}

/// The last source that an expression needs
fn level(exp: &Exp, sources: &[Source]) -> usize {
    let needs = |source: &Source| exp.has(&|part| matches!(part, Exp::Column(at) if *at >= source.first));
    sources.iter().rposition(needs).unwrap_or(0)
}

pub fn passes<'c>(
    conditions: impl IntoIterator<Item = &'c Condition>,
    row: &[Value],
    work: &Work,
) -> Result<bool, Error> {
    are_true(conditions.into_iter().map(|condition| &condition.exp), row, work)
}

pub fn are_true<'e>(exps: impl IntoIterator<Item = &'e Exp>, row: &[Value], work: &Work) -> Result<bool, Error> {
    work.limits.check()?;
    for exp in exps {
        if !is_true(&exp.eval(row, work)?) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether an expression uses only the columns before this one
fn is_before(exp: &Exp, first: usize) -> bool {
    !exp.has(&|part| matches!(part, Exp::Column(at) if *at >= first))
}

/// Whether it uses only this one and those behind it, and nothing from outside of a subquery
fn is_behind(exp: &Exp, first: usize) -> bool {
    !exp.has(&|part| is_outer(part) || matches!(part, Exp::Column(at) if *at < first))
}

// ---- Names and types

/// What FROM names, what each of them reads, and all conditions behind ON
type Tables = (Vec<Source>, Vec<Input>, Vec<Condition>);

fn tables(work: &mut Work, from: &[Join]) -> Result<Tables, Error> {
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
        let reason = (join.kind == JoinKind::Left).then_some("within an outer join");
        let (source, input) = work.within(reason, |work| source(work, join, &sources))?;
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
                found.iter_mut().for_each(|condition| (condition.level, condition.what) = (at, Use::Pair));
            }
            all.extend(found);
        }
    }
    let is_round = |input: &Input| matches!(input.from, Reads::With(_, true));
    if let Some(at) = inputs.iter().position(is_round)
        && !inputs[..at].iter().any(|input| input.is_left)
    {
        read_first(at, &mut sources, &mut inputs, &mut all);
    }
    Ok((sources, inputs, all))
}

/// Lets a query begin with this source. A round of a recursive query has few rows as a rule, and then an index finds
/// what goes with them.
fn read_first(at: usize, sources: &mut [Source], inputs: &mut [Input], all: &mut [Condition]) {
    let (before, width) = (sources[at].first, sources[at].columns.len());
    sources[..at].iter_mut().for_each(|source| source.first += width);
    sources[at].first = 0;
    sources[..=at].rotate_right(1);
    inputs[..=at].rotate_right(1);
    for condition in all {
        condition.exp = condition.exp.replace(&mut |part| match part {
            Exp::Column(column) if *column < before => Some(Exp::Column(column + width)),
            Exp::Column(column) if *column < before + width => Some(Exp::Column(column - before)),
            _ => None,
        });
        // One that stands behind a LEFT JOIN further on stays with that.
        if condition.level <= at {
            condition.level = level(&condition.exp, sources);
        }
    }
}

/// The query, and what each column of its rows is for whoever takes them. If those are an INSERT or a UNION, a literal
/// can stay `open`, since it gets its type there.
pub fn bind(work: &mut Work, select: &Select, open: bool) -> Result<(Query, Vec<Typed>), Error> {
    let known = work.context.with.len();
    work.name_queries(&select.with)?;
    let (sources, inputs, mut all) = tables(work, &select.from)?;
    let place = if inputs.iter().any(|it| matches!(it.from, Reads::With(_, true))) { RECURSION } else { "" };
    let mut binder = Binder::new(&sources, work, place);
    let mut outputs = outputs(&mut binder, &select.items)?;
    if let [Input { from: Reads::Set(_, _, parts), .. }] = &inputs[..] {
        // PostgreSQL points at the first query for a column of the whole.
        outputs.iter_mut().zip(&parts[0].places).for_each(|((_, it), at)| it.at = *at);
    }
    if let Some(filter) = &select.filter {
        binder.place = "WHERE";
        all.extend(conditions(&mut binder, filter, "WHERE")?);
        binder.place = place;
    }
    for condition in all.iter_mut().filter(|_| !inputs.is_empty()) {
        let first = sources[condition.level].first;
        condition.what = match &condition.exp {
            _ if condition.what == Use::After && inputs[condition.level].is_left => Use::After,
            exp if is_behind(exp, first) => Use::Alone,
            exp if sides(exp, first).is_some() => Use::Equal,
            _ => Use::Pair,
        };
    }
    let having = select.having.as_ref().map(|having| binder.condition(having, "HAVING")).transpose()?;
    let shown = outputs.len();
    let order = order(&mut binder, select, &mut outputs)?;
    binder.place = "GROUP BY";
    let keys = keys(&mut binder, &select.group, &mut outputs[..shown])?;
    let (mut keys, kinds): (Vec<Exp>, _) = keys.into_iter().map(|key| (key.exp, key.kind)).unzip();
    // DISTINCT compares all of them, so they need their types by now.
    if select.distinct {
        settle(&mut binder, &mut outputs[..shown])?;
    }
    // The limits behind a UNION don't see its columns.
    binder.hidden = if select.is_set() { 1 } else { 0 };
    let mut counts = [None, None];
    for (count, expr, what) in [(1, &select.offset, "OFFSET"), (0, &select.limit, "LIMIT")] {
        binder.place = what;
        counts[count] = expr.as_ref().map(|expr| binder.count(expr, what)).transpose()?;
    }
    if !open {
        settle(&mut binder, &mut outputs[..shown])?;
    }
    let columns: Vec<Column> = outputs[..shown].iter().map(|(name, it)| column(name, it.kind)).collect();
    let values = outputs[..shown].iter().enumerate().map(|(at, (_, it))| it.clone().of_query(at)).collect();
    let (mut aggregates, places) = (binder.aggregates, binder.places);
    let texts =
        if work.plan.borrow().is_some() { [group_lines(select), sort_lines(select)] } else { Default::default() };
    let mut query = Query {
        columns,
        distinct: select.distinct,
        items: outputs.into_iter().map(|(_, it)| it.exp).collect(),
        conditions: all,
        groups: None,
        having,
        order,
        limit: counts[0].take(),
        offset: counts[1].take(),
        sources: Vec::new(),
        inputs,
        texts,
        runs: Cell::new(0),
    };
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
    work.context.with.truncate(known);
    Ok((query, values))
}

fn column(name: &str, kind: Type) -> Column {
    Column { name: name.to_string(), kind }
}

/// Looks up what an entry of FROM reads, and gives it its place behind the ones before it.
fn source(work: &mut Work, join: &Join, before: &[Source]) -> Result<(Source, Input), Error> {
    let first = before.last().map_or(0, |last| last.first + last.columns.len());
    let ast::Source { from, alias, columns: names } = &join.source;
    let (own, from, mut columns) = match from {
        From::Table(name) => match work.named(name)? {
            Some((from, columns)) => (&name.text[..], from, columns),
            None => {
                let table = work.table(name).map_err(|error| work.no_relation(name, error))?;
                let columns = columns_of(&table);
                (&name.text[..], Reads::Table(table), columns)
            }
        },
        From::Call(call, is_counted) => {
            let own = &call.name.text[..];
            let mut it = Binder::new(before, work, "functions in FROM").call(call, call.name.at)?;
            plain(&mut it.exp);
            let mut columns = vec![column(alias.as_ref().map_or(own, |alias| &alias.text), it.kind)];
            columns.extend(is_counted.then(|| column("ordinality", Type::Int8)));
            (own, Reads::Call(own.to_string(), it.exp, *is_counted), columns)
        }
        From::Query(select) => {
            let query = bind(work, select, false)?.0;
            let columns = query.columns.clone();
            ("unnamed_subquery", Reads::Query(Box::new(query)), columns)
        }
        From::Set(kind, is_all, selects) => {
            let (parts, columns) = set(work, *kind, *is_all, selects)?;
            // The name of the first one in PostgreSQL's messages
            ("*SELECT* 1", Reads::Set(*kind, *is_all, parts), columns)
        }
        From::Values(rows) => {
            let (rows, columns) = values(work, rows)?;
            ("*VALUES*", Reads::Values(rows), columns)
        }
    };
    let (name, hidden) = match (alias, &from) {
        (Some(alias), Reads::Table(_) | Reads::With(..)) => (&alias.text[..], Some(own.to_string())),
        (Some(alias), _) => (&alias.text[..], None),
        (None, Reads::Query(_)) => ("", Some(own.to_string())),
        (None, _) => (own, None),
    };
    rename(&mut columns, names, &format!("table \"{name}\""))?;
    let is_table = alias.is_none() && matches!(from, Reads::Table(_));
    let source = Source { name: name.to_string(), hidden, is_table, columns, first, place: first };
    let changes = from.has(&|part| is_outer(part) || is_random(part));
    let is_left = join.kind == JoinKind::Left;
    Ok((source, Input { from, is_left, changes, looks: Cell::default(), kept: RefCell::default() }))
}

/// Gives the first columns of something other names.
pub fn rename(columns: &mut [Column], names: &[Name], what: &str) -> Result<(), Error> {
    if names.len() > columns.len() {
        let counts = format!("{} columns available but {} columns specified", columns.len(), names.len());
        return Err(Error::new("42P10", format!("{what} has {counts}")));
    }
    columns.iter_mut().zip(names).for_each(|(column, name)| column.name.clone_from(&name.text));
    Ok(())
}

/// The queries of a UNION or the like, and its columns. PostgreSQL settles the types with each query that it comes to,
/// and then a literal has got its type, also one in the first query.
fn set(work: &mut Work, kind: SetKind, is_all: bool, selects: &[Select]) -> Result<(Vec<Part>, Vec<Column>), Error> {
    let what = kind.to_string();
    let (mut parts, mut whole) = (Vec::<(Query, Vec<Typed>)>::new(), Vec::<Typed>::new());
    let columns = |parts: &[(Query, _)], whole: &[Typed]| {
        parts[0].0.columns.iter().zip(whole).map(|(it, all)| column(&it.name, all.kind)).collect::<Vec<_>>()
    };
    for select in selects {
        if parts.len() + 1 == selects.len() {
            work.opens(selects, columns(&parts, &whole))?;
        }
        let reason = match kind {
            SetKind::Intersect => is_all.then_some("within INTERSECT"),
            SetKind::Except => (!parts.is_empty()).then_some("within EXCEPT"),
            SetKind::Union => None,
        };
        let (query, mut columns) = work.within(reason, |work| bind(work, select, true))?;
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
    let columns = columns(&parts, &whole);
    let part = |(query, columns): (Query, Vec<Typed>)| {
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

/// The entries of a select list or of RETURNING, each with its name. A literal has no type yet.
pub fn outputs(binder: &mut Binder, items: &[Item]) -> Result<Vec<(String, Typed)>, Error> {
    let mut all = Vec::new();
    for item in items {
        match item {
            Item::Expr(expr, name) => {
                let it = binder.expr(expr)?;
                all.push((name.as_ref().map_or(binder.label(expr), |name| name.text.clone()), it));
            }
            Item::All(star) if binder.sources.is_empty() => {
                return Err(Error::new("42601", "SELECT * with no tables specified is not valid").at(star.at));
            }
            Item::All(star) => {
                let mut sources: Vec<&Source> = binder.sources.iter().collect();
                sources.sort_by_key(|source| source.place);
                sources.into_iter().for_each(|source| all.extend(all_of(source, star.at)));
            }
            Item::AllOf(name) => match binder.sources.iter().find(|source| source.is(name)) {
                Some(source) => all.extend(all_of(source, name.at)),
                None => return Err(binder.no_column(Some(name), name).at(name.at)),
            },
        }
        check_columns(all.len())?;
    }
    Ok(all)
}

/// Makes a text of each entry that has no type. As in PostgreSQL that comes last, so what the rest of the query says
/// about a parameter goes first.
pub fn settle(binder: &mut Binder, outputs: &mut [(String, Typed)]) -> Result<(), Error> {
    outputs.iter_mut().try_for_each(|(_, it)| {
        *it = binder.settled(it.clone())?;
        Ok(())
    })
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
    let Some((at, inside)) = exp.needs(keys) else {
        return Ok(exp.replace(&mut |part| match part {
            Exp::Aggregate(at) => Some(Exp::Column(keys.len() + at)),
            _ => keys.iter().position(|key| key == part).map(Exp::Column),
        }));
    };
    let source = sources.iter().rfind(|source| source.first <= at).map_or("", |source| source.shown());
    let name = sources.iter().flat_map(|source| &source.columns).nth(at).map_or("", |column| &column.name);
    let text = match inside {
        Some(_) => format!("subquery uses ungrouped column \"{source}.{name}\" from outer query"),
        None => {
            let rule = "must appear in the GROUP BY clause or be used in an aggregate function";
            format!("column \"{source}.{name}\" {rule}")
        }
    };
    let place = inside.or_else(|| Some(places.iter().find(|(column, _)| *column == at)?.1));
    Err(Error { at: place, ..Error::new("42803", text) })
}

// ---- Reading

/// The condition in the engine's words, if it has them
fn pred(exp: &Exp, work: &Work) -> Option<Pred> {
    let compare = |column: &usize, how: u8, value: &Exp| {
        let value = Some(value).filter(|value| value.is_fixed())?.eval(&[], work).ok()?;
        Some(Pred::Compare(*column, how, value))
    };
    let Exp::Call(op, args) = exp else {
        return if let Exp::Column(column) = exp { compare(column, 0, &Exp::value(Value::Flag(true))) } else { None };
    };
    match (op, &args[..]) {
        (Op::And | Op::Or, _) => {
            all_preds(args.iter().map(|arg| pred(arg, work)).collect::<Option<_>>()?, *op == Op::And)
        }
        (Op::Not, [inner]) => Some(Pred::Not(Box::new(pred(inner, work)?))),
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

/// The values behind an IN, or `None` if there are too many to look for each of them, if copies of them take much
/// memory, or if only a row says which they are
fn listed(args: &[Exp]) -> Option<Vec<Exp>> {
    if let [Exp::Sub(..)] = args {
        return None;
    }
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
fn in_bounds<'c>(
    index: Option<&Index>,
    conditions: &[&'c Condition],
    first: usize,
    work: &Work,
) -> (Vec<&'c Condition>, Vec<&'c Condition>) {
    let (mut key, mut rest) = (Vec::new(), conditions.to_vec());
    for column in index.map_or(&[][..], |index| &index.columns) {
        let says = |it: &&Condition| limit(&pred(&shifted(&it.exp, first), work)?, *column);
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
    let label = label(&table.name, name);
    let names: Vec<&str> = indexes.iter().map(|index| &index.name[..]).collect();
    let mut lines = vec![match names[..] {
        [] => format!("Seq Scan on {label}"),
        _ => format!("Index Scan using {} on {label}", names.join(", ")),
    }];
    lines.extend(line("Index Cond", &key));
    lines.extend(line("Filter", &rest));
    lines
}

/// What EXPLAIN says about calling a function in FROM
fn call_lines(own: &str, name: &str, conditions: &[&Condition]) -> Vec<String> {
    [vec![format!("Function Scan on {}", label(own, name))], line("Filter", conditions)].concat()
}

/// The own name of what is read, and its other one if it has one
fn label(own: &str, name: &str) -> String {
    if name == own { name.to_string() } else { format!("{own} {name}") }
}

fn group_lines(select: &Select) -> Vec<String> {
    let mut lines = vec![if select.group.is_empty() { "Aggregate" } else { "HashAggregate" }.to_string()];
    if !select.group.is_empty() {
        lines.push(format!("  Group Key: {}", list(&select.group)));
    }
    lines.extend(select.having.iter().map(|having| format!("  Filter: ({having})")));
    lines
}

fn sort_lines(select: &Select) -> Vec<String> {
    vec!["Sort".to_string(), format!("  Sort Key: {}", list(&select.order))]
}

fn list<T: Display>(all: &[T]) -> String {
    all.iter().map(T::to_string).collect::<Vec<_>>().join(", ")
}

/// Whether two looks at a row have found the same
pub fn same_row(one: &(u64, Row), other: &(u64, Row)) -> bool {
    one.0 == other.0 && same_values(&one.1, &other.1)
}

fn same_values(one: &Row, other: &Row) -> bool {
    compare_rows(one, other) == 1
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
pub fn bytes_of(row: &[Value]) -> usize {
    2 * size_of::<Row>() + row.iter().map(bytes).sum::<usize>()
}

/// The values of a row as a key of a hash table, where equal rows have the same. This needs the types of the values.
pub fn same(row: &[Value], kinds: &[Type]) -> Option<Vec<u8>> {
    if !kinds.iter().any(|kind| kind.has_twins()) {
        return encode_row(row);
    }
    encode_row(&row.iter().zip(kinds).map(|(value, kind)| kind.bare(value)).collect::<Row>())
}

/// The values that expressions give for a row, as a key of a hash table. `None` if one is NULL, which equals nothing
fn key_of(exps: &[&Exp], row: &[Value], work: &Work) -> Result<Option<Vec<u8>>, Error> {
    let values = exps.iter().map(|exp| exp.eval(row, work)).collect::<Result<Row, _>>()?;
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
        let message = format!("joins can't look at more than {MOST_PAIRS} pairs of rows in LemmaDB");
        return Err(Error::new("54000", message).hint("A condition such as a.x = b.y makes it fast."));
    }
    Ok(())
}

impl Hashed {
    /// The rows that equal what a row on the left has
    fn with(&self, key: &Option<Vec<u8>>) -> &[Row] {
        key.as_ref().and_then(|key| self.rows.get(key)).map_or(&[], |rows| rows)
    }
}

impl Work<'_> {
    /// The rows of one table that meet conditions about it alone. The engine looks at the conditions that it has
    /// words for, and uses an index if one helps.
    pub fn fetch(
        &self,
        table: &Table,
        name: &str,
        conditions: &[&Condition],
        first: usize,
        most: usize,
    ) -> Result<Vec<(u64, Row)>, Error> {
        let mut exps: Vec<Exp> = conditions.iter().map(|condition| shifted(&condition.exp, first)).collect();
        if let Some((at, preds)) = self.by_choices(table, &exps) {
            let found = self.fetch_choices(table, name, conditions, first, at, &preds)?;
            exps.remove(at);
            return self.kept_rows(found, |(_, row)| row, &exps, most);
        }
        let who = self.transaction.view();
        let (mut known, mut others, mut count) = (Vec::new(), Vec::new(), 0);
        for exp in exps {
            match pred(&exp, self).filter(|pred| count + comparisons(pred) <= MOST_COMPARISONS) {
                Some(pred) => {
                    count += comparisons(&pred);
                    known.push(pred);
                }
                None => others.push(exp),
            }
        }
        let known = all_preds(known, true);
        let rows = self.turn.read(who, same_row, |db, xid| match &known {
            Some(pred) => plan::matching(db, xid, table.number, pred),
            None => db.scan(xid, table.number),
        });
        self.step(|| {
            let index = self.index(table, &known);
            scan_lines(table, name, index.as_slice(), in_bounds(index, conditions, first, self))
        });
        self.kept_rows(rows.unwrap_or_default(), |(_, row)| row, &others, most)
    }

    /// The index that the engine uses for the rows that meet a condition
    fn index<'t>(&self, table: &'t Table, pred: &Option<Pred>) -> Option<&'t Index> {
        let number = plan::uses_index(self.turn.view(), table.number, pred.as_ref()?)?;
        table.indexes.iter().find(|index| index.number == number)
    }

    /// The number of a condition with OR or IN, and a question for the engine about each of its choices, since it
    /// would read the whole table for all of them together. `None` if it did so for a single one too, or if it finds
    /// an index for the other conditions.
    fn by_choices(&self, table: &Table, exps: &[Exp]) -> Option<(usize, Vec<Pred>)> {
        // Each choice goes with all other conditions, so of a great many only the first ones get this help.
        let mut open = (0..exps.len()).filter(|at| is_choice(&exps[*at])).take(MOST_COMPARISONS).peekable();
        open.peek()?;
        let has_index = |pred: &Pred| plan::uses_index(self.turn.view(), table.number, pred).is_some();
        // What an index can have its bounds from
        let is_bound = |exp: &&Exp| !is_choice(exp) && pred(exp, self).is_some_and(|pred| comparisons(&pred) == 1);
        let bounds: Vec<&Exp> = exps.iter().filter(is_bound).take(MOST_COMPARISONS).collect();
        let others = || bounds.iter().filter_map(|exp| pred(exp, self));
        if all_preds(others().collect(), true).is_some_and(|pred| has_index(&pred)) {
            return None;
        }
        let ask = |choice: &Exp| all_preds(others().chain([pred(choice, self)?]).collect(), true).filter(has_index);
        open.find_map(|at| Some((at, choices(&exps[at])?.iter().map(&ask).collect::<Option<_>>()?)))
    }

    /// What the engine finds with one question for each choice of the condition with this number
    fn fetch_choices(
        &self,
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
            found.extend(self.matching(table, pred));
        }
        self.step(|| {
            let mut indexes: Vec<&Index> = Vec::new();
            for pred in preds {
                let number = plan::uses_index(self.turn.view(), table.number, pred);
                let known = |index: &&Index| Some(index.number) == number;
                indexes.extend(table.indexes.iter().find(known).filter(|_| !indexes.iter().any(known)));
            }
            // The index of the first choice has its bounds from that one.
            let choice = choices(&conditions[at].exp).map(|mut choices| choices.swap_remove(0));
            let choice = choice.map(|exp| Condition { exp, ..conditions[at].clone() });
            let mut all = conditions.to_vec();
            all[at] = choice.as_ref().unwrap_or(all[at]);
            scan_lines(table, name, &indexes, in_bounds(indexes.first().copied(), &all, first, self))
        });
        Ok(found.into_iter().collect())
    }

    /// The rows of a table that meet a condition, with their numbers
    fn matching(&self, table: &Table, pred: &Pred) -> Vec<(u64, Row)> {
        let look = |db: &Db, xid| plan::matching(db, xid, table.number, pred);
        self.turn.read(self.transaction.view(), same_row, look).unwrap_or_default()
    }

    /// The rows of a query, before anything is grouped. Nobody needs more of them than `most`.
    fn rows_of(&self, query: &Query, most: usize) -> Result<Vec<Row>, Error> {
        // What no row decides is asked before any is read.
        let is_left = |it: &Condition| query.inputs.get(it.level).is_none_or(|input| input.is_left);
        let is_first = |it: &&Condition| query.inputs.is_empty() || it.exp.is_fixed() && !is_left(it);
        if !passes(query.conditions.iter().filter(is_first), &[], self)? {
            self.step(|| vec!["Result".to_string(), "  One-Time Filter: false".to_string()]);
            return Ok(Vec::new());
        }
        if query.inputs.is_empty() {
            self.step(|| vec!["Result".to_string()]);
        }
        let mut rows = vec![Row::new()];
        for at in 0..query.inputs.len() {
            let most = if at + 1 == query.inputs.len() { most } else { usize::MAX };
            rows = self.join(query, at, rows, most)?;
        }
        Ok(rows)
    }

    /// Reads one source by itself.
    fn read(&self, query: &Query, at: usize, conditions: &[&Condition], most: usize) -> Result<Vec<Row>, Error> {
        let source = &query.sources[at];
        let alone = || conditions.iter().map(|it| shifted(&it.exp, source.first)).collect::<Vec<Exp>>();
        match &query.inputs[at].from {
            Reads::Table(table) => {
                let rows = self.fetch(table, &source.name, conditions, source.first, most)?;
                Ok(rows.into_iter().map(|(_, row)| row).collect())
            }
            Reads::Call(own, call, is_counted) => {
                self.step(|| call_lines(own, &source.name, conditions));
                self.called(call, *is_counted, &[], &alone(), most)
            }
            Reads::Query(inner) => {
                let rows = self.query(inner)?;
                self.step(|| {
                    let mut lines = vec![format!("Subquery Scan on {}", source.shown())];
                    lines.extend(line("Filter", conditions));
                    lines
                });
                self.kept_rows(rows, |row| row, &alone(), most)
            }
            Reads::With(at, is_last) => {
                let rows = self.read_with(*at, *is_last, &alone(), most)?;
                self.step(|| {
                    let label =
                        source.hidden.as_ref().map_or(source.name.clone(), |own| format!("{own} {}", source.name));
                    let mut lines = vec![format!("{} Scan on {label}", if *is_last { "WorkTable" } else { "CTE" })];
                    lines.extend(line("Filter", conditions));
                    lines
                });
                Ok(rows)
            }
            Reads::Set(kind, is_all, parts) => self.set(*kind, *is_all, parts, &kinds_of(&source.columns)),
            Reads::Values(rows) => {
                let step = if rows.len() == 1 { "Result" } else { "Values Scan on \"*VALUES*\"" };
                self.step(|| vec![step.to_string()]);
                rows.iter().map(|row| self.values(&Vec::new(), row)).collect()
            }
        }
    }

    /// The rows that UNION, INTERSECT or EXCEPT makes of those of its queries. Without ALL, each of them is there once.
    fn set(&self, kind: SetKind, is_all: bool, parts: &[Part], kinds: &[Type]) -> Result<Vec<Row>, Error> {
        let mut lines = vec![match kind {
            SetKind::Union => "Append".to_string(),
            _ => format!("HashSetOp {kind:?}{}", if is_all { " All" } else { "" }),
        }];
        let mut rows = Vec::new();
        for (at, part) in parts.iter().enumerate() {
            let before = self.queries.made.get();
            let found = self.part(part)?;
            self.keeps(&found, before)?;
            if at == 0 || kind == SetKind::Union {
                rows.extend(found);
            } else {
                rows = self.compared(rows, found, kinds, kind == SetKind::Intersect, is_all)?;
            }
            if rows.len() > MOST_ROWS {
                return Err(too_many());
            }
            lines.extend(under(self.steps().unwrap_or_default()));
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

    /// The rows of one part, as the whole has them
    pub fn part(&self, Part { query, items, .. }: &Part) -> Result<Vec<Row>, Error> {
        let rows = self.query(query)?;
        let is_same = items.iter().enumerate().all(|(at, item)| *item == Exp::Column(at));
        if is_same { Ok(rows) } else { self.project(rows, items) }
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

    /// Joins the rows so far with the next source. The first one is joined with a single row without columns.
    fn join(&self, query: &Query, at: usize, left: Vec<Row>, most: usize) -> Result<Vec<Row>, Error> {
        let (input, source) = (&query.inputs[at], &query.sources[at]);
        let (first, width) = (source.first, source.columns.len());
        input.looks.set(input.looks.get() + left.len());
        if at == 0 && (query.runs.get() == 1 || input.changes || self.finds(query)) {
            return self.read(query, at, &query.conditions(at, &BEFORE), most);
        }
        let steps = self.steps();
        let others = self.others(query, at, &left)?;
        let is_asked = !matches!(others, Others::Kept(..));
        let tests = query.conditions(at, if is_asked { &BEFORE } else { &[Use::Pair] });
        let after = query.conditions(at, &[Use::After]);
        if let Others::Kept(hashed, keys) = &others
            && most == usize::MAX
        {
            let makes_all = tests.is_empty() && after.is_empty();
            let pairs = keys.iter().map(|key| hashed.with(key).len()).sum();
            check_pairs(pairs, makes_all.then_some(first + width))?;
        }
        let mut rows = Vec::new();
        for (number, mut row) in left.into_iter().enumerate() {
            self.limits.check()?;
            let asked: Vec<Row>;
            let others = match &others {
                Others::Kept(hashed, keys) => hashed.with(&keys[number]),
                Others::Asked(table, preds) => {
                    asked = self.matching(table, &preds[number]).into_iter().map(|(_, row)| row).collect();
                    &asked
                }
                Others::Called(call, is_counted) => {
                    asked = self.called(call, *is_counted, &row, &[], usize::MAX)?;
                    &asked
                }
            };
            let mut is_found = false;
            for other in others {
                row.truncate(first);
                row.extend(other.iter().map(copy_value));
                self.queries.pairs.update(|pairs| pairs + 1);
                if passes(tests.iter().copied(), &row, self)? {
                    is_found = true;
                    if passes(after.iter().copied(), &row, self)? {
                        self.makes(bytes_of(&row))?;
                        let next = copy_row(&row[..first]);
                        rows.push(mem::replace(&mut row, next));
                    }
                }
                if rows.len() >= most {
                    break;
                }
            }
            check_pairs(self.queries.pairs.get(), None)?;
            if input.is_left && !is_found {
                row.truncate(first);
                row.extend((0..width).map(|_| Value::Null));
                if passes(after.iter().copied(), &row, self)? {
                    self.makes(bytes_of(&row))?;
                    rows.push(row);
                }
            }
            if rows.len() > MOST_ROWS {
                return Err(too_many());
            }
            if rows.len() >= most {
                break;
            }
        }
        if let Some(steps) = steps {
            self.join_step(query, at, steps, is_asked);
        }
        Ok(rows)
    }

    /// Finds the rows that can go with each of those on the left: with an index, as long as that isn't asked too often,
    /// or among all rows that meet the conditions about them alone.
    fn others<'q>(&self, query: &'q Query, at: usize, left: &[Row]) -> Result<Others<'q>, Error> {
        if query.inputs[at].looks.get() <= LOOKUPS
            && let Reads::Table(table) = &query.inputs[at].from
            && let Some(preds) = self.lookups(query, at, table, left)?
        {
            return Ok(Others::Asked(table, preds));
        }
        if let Reads::Call(own, call, is_counted) = &query.inputs[at].from
            && call.has(&|part| matches!(part, Exp::Column(_)))
        {
            self.step(|| call_lines(own, &query.sources[at].name, &query.conditions(at, &BEFORE)));
            return Ok(Others::Called(call, *is_counted));
        }
        let first = query.sources[at].first;
        let equal = query.conditions(at, &[Use::Equal]);
        let (keys, own): (Vec<&Exp>, Vec<&Exp>) = equal.iter().filter_map(|it| sides(&it.exp, first)).unzip();
        let hashed = self.hashed(query, at, &own)?;
        let key = |row: &Row| self.limits.check().and_then(|()| key_of(&keys, row, self));
        Ok(Others::Kept(hashed, left.iter().map(key).collect::<Result<_, _>>()?))
    }

    /// Whether an index finds the rows of the first table that a subquery asks for in this run
    fn finds(&self, query: &Query) -> bool {
        let Reads::Table(table) = &query.inputs[0].from else { return false };
        let is_equal = |it: &Condition| it.level == 0 && it.what == Use::Equal;
        if query.inputs[0].looks.get() > LOOKUPS && query.conditions.iter().any(is_equal) {
            return false;
        }
        let tests = query.conditions(0, &BEFORE);
        let exps: Vec<Exp> = tests.iter().map(|it| it.exp.clone()).collect();
        if let Some((at, _)) = self.by_choices(table, &exps) {
            return exps[at].has(&is_outer);
        }
        let known = exps.iter().filter_map(|exp| pred(exp, self)).take(MOST_COMPARISONS).collect();
        let index = self.index(table, &all_preds(known, true));
        in_bounds(index, &tests, 0, self).0.iter().any(|it| it.exp.has(&is_outer))
    }

    /// The rows of a source that meet the conditions about it alone, by the values that they have to equal. A query that
    /// runs again keeps them.
    fn hashed(&self, query: &Query, at: usize, own: &[&Exp]) -> Result<Rc<Hashed>, Error> {
        let input = &query.inputs[at];
        if let Some(kept) = &*input.kept.borrow() {
            self.step(|| kept.steps.clone());
            return Ok(kept.clone());
        }
        let own: Vec<Exp> = own.iter().map(|exp| shifted(exp, query.sources[at].first)).collect();
        let own: Vec<&Exp> = own.iter().collect();
        let (mut rows, mut bytes) = (HashMap::<_, Vec<Row>>::new(), 0);
        for row in self.read(query, at, &query.conditions(at, &[Use::Alone]), usize::MAX)? {
            self.limits.check()?;
            if let Some(key) = key_of(&own, &row, self)? {
                bytes += key.len() + bytes_of(&row);
                rows.entry(key).or_default().push(row);
            }
        }
        let hashed = Rc::new(Hashed { rows, steps: self.plan.borrow().clone().unwrap_or_default() });
        if query.runs.get() > 1 && !input.changes {
            self.keep(bytes)?;
            input.kept.replace(Some(hashed.clone()));
        }
        Ok(hashed)
    }

    /// What to ask the engine for, for each row on the left, if an index finds that. `None` if it would read the whole
    /// table for one of them.
    fn lookups(&self, query: &Query, at: usize, table: &Table, left: &[Row]) -> Result<Option<Vec<Pred>>, Error> {
        let (source, conditions) = (&query.sources[at], query.conditions(at, &BEFORE));
        let first = source.first;
        let given = given(&conditions, first);
        if given.iter().all(|(_, value)| value.is_fixed()) {
            return Ok(None);
        }
        let begins = |index: &&Index| given.iter().any(|(column, _)| index.columns.first() == Some(column));
        let mut index = table.indexes.iter().find(begins);
        let mut preds = Vec::new();
        for row in left {
            let equal = |(column, exp): &(usize, Exp)| Ok(Pred::Compare(*column, 0, exp.eval(row, self)?));
            let all = all_preds(given.iter().map(equal).collect::<Result<_, Error>>()?, true);
            index = self.index(table, &all);
            let (Some(pred), Some(_)) = (all, index) else { return Ok(None) };
            preds.push(pred);
        }
        let Some(index) = index else { return Ok(None) };
        self.step(|| {
            let has_value = |at: &&usize| given.iter().any(|(it, _)| it == *at);
            let key: Vec<usize> = index.columns.iter().take_while(has_value).map(|at| first + at).collect();
            let is_key = |it: &&&Condition| {
                sides(&it.exp, first).is_some_and(|(_, it)| matches!(it, Exp::Column(at) if key.contains(at)))
            };
            scan_lines(table, &source.name, &[index], conditions.iter().partition(is_key))
        });
        Ok(Some(preds))
    }

    /// Puts the step for a join on top of what EXPLAIN has for its two sides. On the left of the first source is nothing.
    /// If an index is asked for the rows, its own step has the conditions.
    fn join_step(&self, query: &Query, at: usize, left: Vec<String>, is_asked: bool) {
        let mut right = self.steps().unwrap_or_default();
        let own = |what| if is_asked { Vec::new() } else { query.conditions(at, &[what]) };
        let equal = own(Use::Equal);
        let kind = match (equal.is_empty(), query.inputs[at].is_left) {
            (false, true) => "Hash Left Join",
            (false, false) => "Hash Join",
            (true, true) => "Nested Loop Left Join",
            (true, false) => "Nested Loop",
        };
        let rest = line(if at == 0 { "Filter" } else { "Join Filter" }, &own(Use::Pair));
        let after = line("Filter", &query.conditions(at, &[Use::After]));
        let own: Vec<String> = [line("Hash Cond", &equal), rest, after].concat();
        if at == 0 {
            right.splice(1..1, own);
        } else {
            right = [kind.to_string()].into_iter().chain(own).chain(under(left)).chain(under(right)).collect();
        }
        self.plan.replace(Some(right));
    }
}

/// The same expression for rows that begin with this column
fn shifted(exp: &Exp, first: usize) -> Exp {
    exp.replace(&mut |part| if let Exp::Column(at) = part { Some(Exp::Column(at - first)) } else { None })
}

/// The first number that `generate_series` gives, the step to the next one, and how many there are. There are none
/// if an argument is NULL. The distance between two bigints can be too large for a third one.
fn series(args: &[Exp], left: &[Value], work: &Work) -> Result<(i128, i128, i128), Error> {
    let mut numbers = Vec::new();
    for arg in args {
        match arg.eval(left, work)? {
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
            // Of 1.0 and 1.00, PostgreSQL gives the one that comes last, and of two texts the one that comes first.
            let (wins, last) = (if aggregate.what == Total::Least { 0 } else { 2 }, aggregate.kind == NUMERIC);
            let better = |best, next| match aggregate.kind.compare(next, best) {
                order if order == wins || order == 1 && last => next,
                _ => best,
            };
            known().map(|row| &row[first]).reduce(better).map_or(Value::Null, copy_value)
        }
        Total::Least => min_max(rows, first).0,
        Total::Greatest => min_max(rows, first).1,
        Total::Bits(math) => {
            let mut all = Value::Null;
            for row in known() {
                all = match (&all, &row[first]) {
                    (Value::Int(all), Value::Int(next)) => on_integers(math, aggregate.kind, *all, *next)?,
                    (_, next) => copy_value(next),
                };
            }
            all
        }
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
fn count(exp: &Option<Exp>, code: &'static str, what: &str, work: &Work) -> Result<Option<usize>, Error> {
    match exp.as_ref().map(|exp| exp.eval(&[], work)).transpose()? {
        Some(Value::Int(number)) if number < 0 => Err(Error::new(code, format!("{what} must not be negative"))),
        Some(Value::Int(number)) => Ok(Some(number as usize)),
        _ => Ok(None),
    }
}

impl Work<'_> {
    /// Those of them whose row meets all conditions, up to so many
    pub fn kept_rows<T>(
        &self,
        all: impl IntoIterator<Item = T>,
        row: impl Fn(&T) -> &Row,
        conditions: &[Exp],
        most: usize,
    ) -> Result<Vec<T>, Error> {
        let mut kept = Vec::new();
        for it in all {
            if are_true(conditions, row(&it), self)? {
                kept.push(it);
                if kept.len() >= most {
                    break;
                }
            }
        }
        Ok(kept)
    }

    /// The rows of a function in FROM that meet all conditions. It can use the row on its left.
    fn called(
        &self,
        call: &Exp,
        is_counted: bool,
        left: &[Value],
        conditions: &[Exp],
        most: usize,
    ) -> Result<Vec<Row>, Error> {
        let numbers = if let Exp::Call(Op::Series, args) = call { Some(series(args, left, self)?) } else { None };
        let mut rows = Vec::new();
        for at in 0..numbers.map_or(1, |(_, _, count)| count) {
            let mut row = Row::with_capacity(1 + usize::from(is_counted));
            row.push(match numbers {
                Some((start, step, _)) => Value::Int((start + at * step) as i64),
                None => call.eval(left, self)?,
            });
            row.extend(is_counted.then_some(Value::Int(at as i64 + 1)));
            if are_true(conditions, &row, self)? {
                self.makes(bytes_of(&row))?;
                rows.push(row);
                if rows.len() >= most {
                    break;
                }
            }
        }
        Ok(rows)
    }

    /// One row for each group: the keys, and what each aggregate gives. Groups are in the order of their first rows.
    fn group(&self, rows: Vec<Row>, groups: &Groups) -> Result<Vec<Row>, Error> {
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
                // The columns that depend on the others don't count. A snapshot can have two rows with one key: one that
                // is deleted by now, and one of its own.
                let place = *places.entry(same(&key[..kinds.len()], kinds)).or_insert(groups.len());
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
    pub fn project(&self, rows: Vec<Row>, items: &[Exp]) -> Result<Vec<Row>, Error> {
        // SELECT * can return the rows the scan already owns, including their text buffers.
        let unchanged = items.iter().enumerate().all(|(at, item)| *item == Exp::Column(at));
        rows.into_iter()
            .map(|row| {
                if unchanged && row.len() == items.len() {
                    self.limits.check()?;
                    self.makes(0)?;
                    Ok(row)
                } else {
                    self.values(&row, items)
                }
            })
            .collect()
    }

    /// What expressions give for a row. The new one takes its place, so only what is longer counts.
    fn values(&self, row: &Row, exps: &[Exp]) -> Result<Row, Error> {
        self.limits.check()?;
        let mut old = bytes_of(row);
        let mut new = Vec::with_capacity(exps.len());
        for exp in exps {
            let value = exp.eval(row, self)?;
            self.makes(bytes(&value).saturating_sub(old))?;
            old = old.saturating_sub(bytes(&value));
            new.push(value);
        }
        Ok(new)
    }

    /// Counts so many bytes for a new row. All rows stay in memory, so there has to be an end to it.
    pub fn makes(&self, bytes: usize) -> Result<(), Error> {
        let made = &self.queries.made;
        made.set(made.get().saturating_add(bytes));
        if made.get().saturating_add(self.queries.kept.get()) > MOST_MEMORY { Err(too_large()) } else { Ok(()) }
    }

    /// Counts so many bytes that stay until the statement ends.
    pub fn keep(&self, bytes: usize) -> Result<(), Error> {
        self.queries.kept.set(self.queries.kept.get().saturating_add(bytes));
        self.makes(0)
    }

    /// Counts rows that stay while others are read, also if they are in a table and no step has made them. The steps
    /// since there were so many bytes `before` have counted the others.
    pub fn keeps(&self, rows: &[Row], before: usize) -> Result<(), Error> {
        let bytes: usize = rows.iter().map(|row| bytes_of(row)).sum();
        self.makes(bytes.saturating_sub(self.queries.made.get() - before))
    }

    /// Runs a query, and gives the rows of its answer.
    pub fn query(&self, query: &Query) -> Result<Vec<Row>, Error> {
        self.first_rows(query, usize::MAX)
    }

    /// The same if nobody needs more rows than `most`
    pub fn first_rows(&self, query: &Query, most: usize) -> Result<Vec<Row>, Error> {
        // Queries that wait for each other, such as those of a WITH, all have their place on the stack.
        if self.queries.stack.0.abs_diff(Stack::default().0) > MOST_STACK {
            return Err(Error::new("54001", "stack depth limit exceeded"));
        }
        query.runs.set(query.runs.get() + 1);
        let offset = count(&query.offset, "2201X", "OFFSET", self)?.unwrap_or(0);
        let limit = count(&query.limit, "2201W", "LIMIT", self)?;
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
        let mut all = query.conditions.iter().map(|it| pred(&it.exp, self)).collect::<Option<Vec<_>>>()?;
        all.extend(more);
        if all.is_empty() {
            // One that is always true: a value is NULL or it isn't.
            all.push(Pred::Or(Box::new(Pred::IsNull(0)), Box::new(is_known(0))));
        }
        Some((table, all_preds(all, true).filter(|pred| comparisons(pred) <= MOST_COMPARISONS)?))
    }

    /// The first rows of one table in the order of one column, which the engine finds by itself.
    fn by_plan(&self, query: &Query, end: usize) -> Option<Vec<Row>> {
        let [(item, down)] = query.order[..] else { return None };
        let Exp::Column(column) = query.items[item] else { return None };
        if end == usize::MAX || query.groups.is_some() || query.distinct {
            return None;
        }
        let (table, pred) = self.question(query, None)?;
        let (db, xid, number) = (self.turn.view(), self.transaction.xid, table.number);
        if !query.has_order(ordered(table, &pred, column)) {
            return None;
        }
        let conditions: Vec<Exp> = query.conditions.iter().map(|it| it.exp.clone()).collect();
        let has_choice = conditions.iter().any(is_choice);
        let is_early = (has_choice || self.plan.borrow().is_some())
            && plan::stops_early(db, xid, number, &pred, column, down, end);
        if has_choice && !is_early && self.by_choices(table, &conditions).is_some() {
            return None;
        }
        let look = |db: &Db, xid| plan::query(db, xid, number, &pred, column, down, end);
        let rows = self.turn.read(self.transaction.view(), same_values, look)?;
        let pred = Some(pred);
        self.step(|| {
            let index = match &pred {
                Some(pred) if is_early => ordered(table, pred, column),
                _ => self.index(table, &pred),
            };
            self.table_lines(query, table, index, is_early && down)
        });
        if !is_early {
            self.step(|| query.texts[1].clone());
        }
        Some(rows)
    }

    /// What EXPLAIN says about reading the only table of a query, from the end of an index or as usual
    fn table_lines(&self, query: &Query, table: &Table, index: Option<&Index>, down: bool) -> Vec<String> {
        let conditions: Vec<&Condition> = query.conditions.iter().collect();
        let parts = in_bounds(index, &conditions, 0, self);
        let mut lines = scan_lines(table, &query.sources[0].name, index.as_slice(), parts);
        if down {
            lines[0] = lines[0].replacen("Scan", "Scan Backward", 1);
        }
        lines
    }

    /// What `min` and `max` give for all rows of a query, if an index has each of these values at one of its ends
    fn ends(&self, query: &Query, aggregates: &[Aggregate]) -> Option<Row> {
        let end = |aggregate: &Aggregate| match (aggregate.what, &aggregate.args[..]) {
            (what @ (Total::Least | Total::Greatest), [Exp::Column(column)]) => {
                Some((*column, what == Total::Greatest))
            }
            _ => None,
        };
        let ends = aggregates.iter().map(end).collect::<Option<Vec<_>>>()?;
        let (mut row, mut lines) = (Row::new(), query.texts[0].clone());
        for (column, down) in ends {
            let (table, pred) = self.question(query, Some(is_known(column)))?;
            let (db, xid, number) = (self.turn.view(), self.transaction.xid, table.number);
            let index = ordered(table, &pred, column);
            if !query.has_order(index) || !plan::stops_early(db, xid, number, &pred, column, down, 1) {
                return None;
            }
            let look = |db: &Db, xid| plan::query(db, xid, number, &pred, column, down, 1);
            let rows = self.turn.read(self.transaction.view(), same_values, look)?;
            row.push(rows.first().map_or(Value::Null, |row| copy_value(&row[column])));
            if self.plan.borrow().is_some() {
                lines.extend(under(self.table_lines(query, table, index, down)));
            }
        }
        self.step(|| lines);
        Some(row)
    }

    /// The rows of a query up to HAVING, which are groups if there are any
    fn grouped(&self, query: &Query, most: usize) -> Result<Vec<Row>, Error> {
        let Some(groups) = &query.groups else { return self.rows_of(query, most) };
        if groups.keys.is_empty()
            && let Some(row) = self.ends(query, &groups.aggregates)
        {
            return Ok(vec![row]);
        }
        let rows = self.rows_of(query, usize::MAX)?;
        let rows = self.group(rows, groups)?;
        self.step(|| query.texts[0].clone());
        Ok(rows)
    }

    fn by_steps(&self, query: &Query, end: usize) -> Result<Vec<Row>, Error> {
        let most = if query.order.is_empty() && !query.distinct { end } else { usize::MAX };
        let mut rows = self.grouped(query, most)?;
        if let Some(having) = &query.having {
            rows = self.kept_rows(rows, |row| row, std::slice::from_ref(having), most)?;
        }
        rows.truncate(most);
        rows = self.project(rows, &query.items)?;
        if query.distinct {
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
            self.step(|| query.texts[1].clone());
        }
        Ok(rows)
    }
}

#[test]
fn selecting_every_column_in_order_reuses_the_row() {
    use super::Transaction;
    let connection = crate::Database::memory().connect();
    let context = connection.context(vec![], None);
    let store = &connection.store;
    let own = (Transaction::new(0, false), super::Known::default());
    let mut work = Work::new(store, store.enter().unwrap(), own, context, connection.limits.clone(), true);
    let row = vec![Value::Int(42), Value::Text(b"hello".to_vec())];
    let address = row.as_ptr();
    let rows = work.project(vec![row], &[Exp::Column(0), Exp::Column(1)]).unwrap();
    assert_eq!(rows[0].as_ptr(), address);
    let rows = work.project(rows, &[Exp::Column(1), Exp::Column(0)]).unwrap();
    assert!(matches!(&rows[0][..], [Value::Text(text), Value::Int(42)] if text == b"hello"));
    let rows = work.project(rows, &[Exp::Column(0)]).unwrap();
    assert_eq!(rows[0].len(), 1);

    work.queries.made.set(MOST_MEMORY + 1);
    assert_eq!(work.project(rows, &[Exp::Column(0)]).err().unwrap().code, "54000");
    work.queries.made.set(0);
    work.limits.start(Some(std::time::Duration::ZERO), None);
    let timed_out = work.project(vec![vec![Value::Null]], &[Exp::Column(0)]);
    assert_eq!(timed_out.err().unwrap().code, "57014");
}
