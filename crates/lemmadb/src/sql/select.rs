//! Queries: which table is read in which way, and what becomes of the rows.
//!
//! The engine reads tables, sorts and adds up, and its choice of an index can't change an answer. Joins, groups and
//! what it can't say, such as `a + b > 3`, are worked out here. Every step works on whole lists of rows in memory.

pub mod prepared;

use super::arrays::gather;
use super::ast::{Binary, Expr, IndexKey, Item, Locking, Name, Node, Order, Select, SetKind, lock_clause};
use super::bind::rows::Calls;
use super::bind::{
    Aggregate, Binder, EQUALITY, RECURSION, Source, Total, Typed, check_compared, float, plain, sort_keys, start,
};
use super::catalog::{Index, Table};
use super::eval::{Exp, Op, Set, check_size, is_null, is_outer, is_random, is_true, on_integers, size};
use super::from::{Tables, add, name_of, shown_as, use_all};
use super::run::{Row, Work, sort};
use super::sequence::Phase;
use super::subquery::{Args, Stack, failed};
use super::system::System;
use super::types::array::Array;
use super::types::interval::Interval;
use super::types::{Math, Type, numeric, to_float};
use crate::store::Limits;
use crate::{Column, Error, Value};
use lemmadb_core::lemma_core::{Db, plan};
use lemmadb_core::lemma_exec::{Pred, count_sum, min_max, sort_by, top_k};
use lemmadb_core::lemma_row::{compare, compare_rows, copy_row, copy_value, encode_row};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Display;
use std::rc::Rc;
use std::sync::Arc;
use std::{iter, mem};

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
pub const MOST_COLUMNS: usize = 1664;

/// A query whose names and types are settled.
#[derive(Default)]
pub struct Query {
    pub columns: Vec<Column>,
    pub locking: Option<Locking>,
    distinct: bool,
    pub inputs: Vec<Input>,
    pub conditions: Vec<Condition>,
    groups: Option<Groups>,
    windows: Vec<super::window::Function>,
    having: Option<Exp>,
    /// The columns of the answer, and behind them what only ORDER BY needs
    pub items: Vec<Exp>,
    /// Which items decide the order, the first one first, and whether each is descending
    order: Vec<(usize, bool)>,
    /// Extra sort keys derived from projected values. None tests for NULL, Some takes the comparison key.
    derived: Vec<(usize, Option<Type>)>,
    /// With so many of these keys DISTINCT ON compares the rows, and the first of those that are equal stays.
    compared: usize,
    limit: Option<Exp>,
    with_ties: bool,
    offset: Option<Exp>,
    /// What EXPLAIN says of its groups and of its order
    texts: [Vec<String>; 2],
    /// How often it has run, with this time
    runs: Cell<usize>,
    /// What its first source has to equal in this run, besides its own conditions
    asked: RefCell<Vec<Condition>>,
}

impl Query {
    /// All columns of some inputs, which have these types
    pub fn of(inputs: Vec<Input>, conditions: Vec<Condition>, kinds: &[Type]) -> Query {
        let columns = kinds.iter().map(|kind| column("", *kind)).collect();
        Query { columns, items: (0..kinds.len()).map(Exp::Column).collect(), inputs, conditions, ..Query::default() }
    }

    /// The same for EXISTS, which only asks if there are rows and not what is in them. With OFFSET the items stay,
    /// since how many rows DISTINCT leaves depends on them.
    pub fn without_items(mut self) -> Self {
        if self.offset.is_none() {
            self.columns.clear();
            self.items.clear();
            self.derived.clear();
            self.windows.clear();
            (self.order, self.compared) = (Vec::new(), 0);
        }
        self
    }

    /// Whether something like this is in its list
    pub fn lists(&self, test: &impl Fn(&Exp) -> bool) -> bool {
        self.items.iter().any(|item| item.has(test))
    }

    /// Whether something like this is in one of its expressions, or in what it reads
    pub fn has(&self, test: &dyn Fn(&Exp) -> bool) -> bool {
        let groups =
            self.groups.iter().flat_map(|it| it.keys.iter().chain(it.aggregates.iter().flat_map(|it| &it.args)));
        let conditions = self.conditions.iter().map(|condition| &condition.exp);
        let limits = self.having.iter().chain(&self.limit).chain(&self.offset);
        self.items.iter().chain(conditions).chain(groups).chain(limits).any(|exp| exp.has(&test))
            || self.windows.iter().any(|window| window.has(test))
            || self.inputs.iter().any(|input| input.from.has(test))
    }

    /// The parts of a UNION or the like, and whether it has ALL
    pub fn into_parts(self) -> Option<(bool, Vec<Part>)> {
        match self.inputs.into_iter().next()?.from {
            Reads::Set(_, is_all, parts) => Some((is_all, parts)),
            _ => None,
        }
    }

    /// Whether it only joins, filters and works out its rows one by one
    fn is_plain(&self) -> bool {
        let has_limit = self.limit.is_some() || self.offset.is_some();
        self.windows.is_empty() && self.groups.is_none() && !self.distinct && self.compared == 0 && !has_limit
    }

    /// Which column of its first source this one of its own is, if it is one of those
    fn origin(&self, column: usize) -> Option<usize> {
        let width = self.inputs.first()?.kinds.len();
        if let Exp::Column(at) = self.items[column] { Some(at).filter(|at| *at < width) } else { None }
    }

    /// Whether an index finds all of its rows that have some value in this column of its first source
    fn has_index(&self, column: usize) -> bool {
        self.is_plain()
            && !self.inputs.iter().any(|input| input.is_full)
            && match &self.inputs[0].from {
                Reads::Table(table) => table.indexes.iter().any(|index| index.columns.first() == Some(&column)),
                Reads::System(system) => system.is_about_table(column),
                Reads::Query(query) => query.origin(column).is_some_and(|column| query.has_index(column)),
                _ => false,
            }
    }

    /// Those of some conditions that are equations by which an index finds rows of this query, which stands in FROM
    fn indexed<'c>(&self, conditions: &[&'c Condition], first: usize) -> Vec<&'c Condition> {
        let column = |it: &&Condition| match sides(&it.exp, first)? {
            (_, Exp::Column(at)) if it.what == Use::Equal => self.origin(at - first),
            _ => None,
        };
        let has_index = conditions.iter().filter_map(column).any(|column| self.has_index(column));
        conditions.iter().filter(|it| has_index && column(it).is_some()).copied().collect()
    }

    /// The equations of a join, or of a subquery with what is around it, that a query in FROM gets for each row. There
    /// are none if no index finds what they ask for, or if so many rows ask that reading all at once is less.
    fn asks(&self, at: usize) -> Vec<&Condition> {
        let Input { from: Reads::Query(query), first, looks, .. } = &self.inputs[at] else { return Vec::new() };
        if looks.get() > LOOKUPS || self.inputs[at].is_full || self.inputs[at].changes {
            return Vec::new();
        }
        query.indexed(&self.conditions(at, &[Use::Equal]), *first)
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
    sets: Vec<Vec<usize>>,
    keys: Vec<Exp>,
    /// The types of the keys. There are none for the last ones if they depend on the others.
    kinds: Vec<Type>,
    aggregates: Vec<Aggregate>,
}

/// What a query reads, and how it joins that with the rows of the inputs before
pub struct Input {
    pub from: Reads,
    /// What EXPLAIN calls it. Empty for joins that have a query of their own.
    label: String,
    /// Where its columns begin in a row of all inputs
    pub first: usize,
    /// The types of its columns
    pub kinds: Vec<Type>,
    /// What it uses of the inputs before it, as LATERAL lets it, and of the queries around
    pub args: Args,
    /// Whether it is the right side of a LEFT or FULL JOIN, so that each row before it stays
    pub is_left: bool,
    /// Whether it is the right side of a FULL JOIN, so that each of its rows stays too
    pub is_full: bool,
    /// How many queries of joins stand in each other here
    pub depth: usize,
    /// Whether it has other rows each time that its query runs
    changes: bool,
    /// How many times the query wanted rows of it
    looks: Cell<usize>,
    /// Its rows, once the query has run twice
    kept: RefCell<Option<Rc<Hashed>>>,
}

impl Input {
    pub fn new(from: Reads, label: String, first: usize, kinds: Vec<Type>, args: Args) -> Input {
        let changes = !args.is_empty() || from.has(&is_random);
        let (looks, kept) = (Cell::default(), RefCell::default());
        Input { from, label, first, kinds, args, is_left: false, is_full: false, depth: 0, changes, looks, kept }
    }

    /// Hands the conditions about it alone to a query that only joins and filters, as if they stood there.
    pub fn takes(&mut self, level: usize, conditions: &mut Vec<Condition>) {
        let Reads::Query(query) = &mut self.from else { return };
        let item = |at: &usize| &query.items[at - self.first];
        // What it works out stays inside, or that would be done twice.
        let is_made = |part: &Exp| matches!(part, Exp::Column(at) if !matches!(item(at), Exp::Column(_)));
        let is_taken = |it: &Condition| it.level == level && it.what == Use::Alone && !it.exp.has(&is_made);
        if !query.is_plain() || !conditions.iter().any(is_taken) {
            return;
        }
        let (mut taken, others): (Vec<_>, _) = mem::take(conditions).into_iter().partition(is_taken);
        *conditions = others;
        for condition in &mut taken {
            let own = |part: &Exp| if let Exp::Column(at) = part { Some(item(at).clone()) } else { None };
            (condition.exp, condition.what) = (condition.exp.replace(&mut { own }), Use::After);
        }
        add(taken, 0, &query.inputs, &mut query.conditions);
        use_all(&mut query.inputs, &mut query.conditions);
    }
}

/// Rows of a source, where they are by what they have to equal, and the steps that read them, for EXPLAIN
struct Hashed {
    rows: Vec<Row>,
    places: HashMap<Vec<u8>, Vec<usize>>,
    steps: Vec<String>,
}

/// Where a join finds the rows that can go with each row on the left
enum Others<'t> {
    /// An index of this table finds them, with a question for each
    Asked(&'t Table, Vec<Pred>),
    /// They are here, by what they have to equal, and so is that for each row on the left. A NULL equals nothing.
    Kept(Rc<Hashed>, Vec<Option<Vec<u8>>>),
    /// Each row on the left has its own, which are read for it. These equations go along then.
    Made(Vec<&'t Condition>),
}

pub enum Reads {
    Table(Arc<Table>),
    /// A table of PostgreSQL's catalog
    System(&'static System),
    /// The rows of the query of a WITH with this number. With the flag, these are only the ones of its last round, for
    /// the recursive query itself.
    With(usize, bool),
    /// The calls of functions that stand side by side, and whether their rows get numbers
    Call(Vec<Exp>, bool),
    /// The relation passed to pg_partition_tree and whether to add WITH ORDINALITY.
    PartitionTree(Exp, bool),
    /// A function that gives JSON objects, and what each column of its rows is of one
    Records(Exp, Vec<Exp>),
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
            Reads::Table(_) | Reads::System(_) => false,
            // A recursive query has other rows in each round, as if they were random.
            Reads::With(_, is_last) => *is_last && test(&Exp::Call(Op::Random, Vec::new())),
            Reads::Call(calls, _) => calls.iter().any(|call| call.has(&test)),
            Reads::Records(call, _) | Reads::PartitionTree(call, _) => call.has(&test),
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
    /// The last input that it needs. It is tested as soon as that one is read.
    pub level: usize,
    pub what: Use,
}

impl Condition {
    pub fn new(exp: Exp, text: String) -> Condition {
        Condition { exp, text, level: 0, what: Use::After }
    }
}

/// What a condition decides once its source is there
#[derive(Clone, Copy, PartialEq)]
pub enum Use {
    /// Which rows of that source are read
    Alone,
    /// Which of them go with a row on the left, or with what a subquery got from outside, by what they have to equal
    Equal,
    /// The same by any other condition
    Pair,
    /// Which rows stay behind an outer join, also of those that it filled with NULLs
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

/// The conditions in WHERE or ON, but for those that are always true. Those with a subquery come last, since they take
/// the longest.
pub fn conditions(binder: &mut Binder, expr: &Expr, what: &str) -> Result<Vec<Condition>, Error> {
    let all = parts(expr);
    let what = if all.len() > 1 { "AND" } else { what };
    let mut found = Vec::new();
    for text in all {
        let mut exp = binder.condition(text, what)?;
        plain(&mut exp);
        found.push(Condition::new(exp, binder.shown(text)));
    }
    found.retain(|condition| !matches!(&condition.exp, Exp::Const(value) if is_true(&value.0)));
    found.sort_by_key(|condition| condition.exp.has(&|part| matches!(part, Exp::Sub(..))));
    Ok(found)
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
pub fn is_behind(exp: &Exp, first: usize) -> bool {
    !exp.has(&|part| is_outer(part) || matches!(part, Exp::Column(at) if *at < first))
}

// ---- Names and types

/// The query, and what each column of its rows is for whoever takes them. If those are an INSERT or a UNION, a literal
/// can stay `open`, since it gets its type there.
pub fn bind(work: &mut Work, select: &Select, open: bool) -> Result<(Query, Vec<Typed>), Error> {
    if let Some(lock) = &select.locking {
        let clause = lock_clause(lock.mode);
        let super::ast::From::Table(name) = &select.from[0].source.from else {
            return Err(Error::unsupported(format!("{clause} without a single table")));
        };
        if work.plan.borrow().is_some()
            || super::system::system(name).is_some()
            || name.text == super::catalog::SCHEMA_NAME
        {
            return Err(Error::unsupported(format!("{clause} here")).at(name.at));
        }
        if work.context.settings.borrow().selected_role().is_some() {
            let table = work.table(name)?;
            work.require_columns(&table, "UPDATE", &[])?;
        }
        if work.claim_mode(&work.sought(name), crate::tables::Mode::Rows)?.is_empty() {
            work.table(name)?;
            return Err(Error::unsupported(format!("{clause} on this relation")).at(name.at));
        }
    }
    let known = work.context.with.len();
    work.name_queries(&select.with)?;
    let Tables { sources, mut inputs, conditions: mut all, .. } = Tables::of(work, &select.from)?;
    let place = if inputs.iter().any(|it| matches!(it.from, Reads::With(_, true))) { RECURSION } else { "" };
    let mut binder = Binder::new(&sources, work, place);
    binder.calls = Ok(Calls::new(inputs.last().map_or(0, |input| input.first + input.kinds.len())));
    // PostgreSQL works out the list once the rows have their order, unless that depends on the list.
    let has_order = select.distinct || !select.distinct_on.is_empty() || !select.order.is_empty();
    let is_last = (select.counts || select.locks) && !has_order;
    binder.phase = if is_last { Phase::List } else { Phase::Before };
    binder.define_windows(&select.windows)?;
    let mut outputs = outputs(&mut binder, &select.items)?;
    binder.phase = Phase::Before;
    if let [Input { from: Reads::Set(_, _, parts), .. }] = &inputs[..] {
        // PostgreSQL points at the first query for a column of the whole.
        outputs.iter_mut().zip(&parts[0].places).for_each(|((_, it), at)| it.at = *at);
    }
    if let Some(filter) = &select.filter {
        binder.place = "WHERE";
        let found = binder.without_rows("WHERE", |binder| conditions(binder, filter, "WHERE"))?;
        add(found, 0, &inputs, &mut all);
        binder.place = place;
    }
    use_all(&mut inputs, &mut all);
    binder.place = "HAVING";
    let having = select.having.as_ref();
    let having = having.map(|having| binder.without_rows("HAVING", |binder| binder.condition(having, "HAVING")));
    let having = having.transpose()?;
    binder.place = place;
    let shown = outputs.len();
    let (entries, count) = entries(&mut binder, select, &mut outputs)?;
    let mut derived = Vec::new();
    let mut order = keys_of(binder.work, &entries[..count], &mut outputs, &mut derived)?;
    let compared = order.len();
    order.extend(keys_of(binder.work, &entries[count..], &mut outputs, &mut derived)?);
    binder.place = "GROUP BY";
    let keys = keys(&mut binder, &select.group, &mut outputs[..shown])?;
    let (mut keys, kinds): (Vec<Exp>, _) = keys.into_iter().map(|key| (key.exp, key.kind)).unzip();
    // DISTINCT compares all of them, so they need their types by now.
    if select.distinct {
        settle(&mut binder, &mut outputs[..shown])?;
        check_equal(binder.work, outputs[..shown].iter().map(|(_, it)| it))?;
    }
    // The limits behind a UNION don't see its columns.
    binder.hidden = if select.is_set() { 1 } else { 0 };
    let mut counts = [None, None];
    for (count, expr, what) in [(1, &select.offset, "OFFSET"), (0, &select.limit, "LIMIT")] {
        binder.place = what;
        let bound = expr.as_ref().map(|expr| binder.without_rows(what, |binder| binder.count(expr, what)));
        counts[count] = bound.transpose()?;
    }
    if !open {
        settle(&mut binder, &mut outputs[..shown])?;
    }
    let columns: Vec<Column> = outputs[..shown].iter().map(|(name, it)| shown_as(&sources, name, it)).collect();
    let values = outputs[..shown].iter().enumerate().map(|(at, (_, it))| it.of_query(at)).collect();
    let named_windows = binder.named_windows;
    let windows = binder.windows;
    let (mut aggregates, places, calls) = (binder.aggregates, binder.places, binder.calls);
    let has_groups = select.grouping.is_some() || !keys.is_empty() || !aggregates.is_empty() || having.is_some();
    if let Ok(calls) = calls {
        if has_groups {
            calls.check(&keys, outputs.iter().map(|(_, it)| &it.exp).chain(&having))?;
        }
        let extra = calls.input();
        if !windows.is_empty() && extra.is_some() {
            return Err(Error::unsupported("a function that gives rows beside a window function"));
        }
        inputs.extend(extra);
    }
    let texts =
        if work.plan.borrow().is_some() { [group_lines(select), sort_lines(&entries)] } else { Default::default() };
    let mut query = Query {
        columns,
        locking: select.locking.clone(),
        distinct: select.distinct,
        items: outputs.into_iter().map(|(_, it)| it.exp).collect(),
        conditions: all,
        groups: None,
        windows,
        having,
        order,
        derived,
        compared,
        limit: counts[0].take(),
        with_ties: select.with_ties,
        offset: counts[1].take(),
        inputs,
        texts,
        ..Query::default()
    };
    if has_groups {
        let sets = if let Some(grouping) = &select.grouping {
            if keys.len() != select.group.len() {
                return Err(Error::unsupported("repeated grouping expressions"));
            }
            grouping_sets(grouping, keys.len())?
        } else {
            add_dependent(&sources, &mut keys);
            Vec::new()
        };
        for (_, definition) in named_windows {
            for exp in definition.keys() {
                over_groups(exp, &keys, &sources, &places)?;
            }
        }
        let parts = query.windows.iter_mut().flat_map(|window| window.expressions());
        for exp in query.items.iter_mut().chain(&mut query.having).chain(parts) {
            *exp = over_groups(exp, &keys, &sources, &places)?;
        }
        keys.iter_mut().chain(aggregates.iter_mut().flat_map(|it| &mut it.args)).for_each(plain);
        query.groups = Some(Groups { keys, kinds, aggregates, sets });
    }
    if let Some(lock) = &select.locking {
        let clause = lock_clause(lock.mode);
        check_locking(select, &query, clause)?;
        if let Some(of) = &lock.of
            && of.text != sources[0].name
        {
            let message = format!("relation \"{}\" in {clause} clause not found in FROM clause", of.text);
            return Err(Error::new("42P01", message).at(of.at));
        }
    }
    if !query.windows.is_empty() {
        let positions = super::window::arrange(&mut query.windows);
        let width = query.groups.as_ref().map_or_else(
            || query.inputs.iter().map(|input| input.kinds.len()).sum::<usize>(),
            |groups| groups.keys.len() + groups.aggregates.len(),
        );
        for item in &mut query.items {
            *item = item.replace(&mut |part| match part {
                Exp::Window(at) => Some(Exp::Column(width + positions[*at])),
                _ => None,
            });
        }
    }
    query.items.iter_mut().chain(&mut query.having).for_each(plain);
    work.context.with.truncate(known);
    Ok((query, values))
}

fn check_locking(select: &Select, query: &Query, clause: &str) -> Result<(), Error> {
    let reason = if select.distinct || !select.distinct_on.is_empty() {
        "DISTINCT clause"
    } else if !select.group.is_empty() || select.grouping.is_some() {
        "GROUP BY clause"
    } else if select.having.is_some() {
        "HAVING clause"
    } else if query.groups.is_some() {
        "aggregate functions"
    } else if !query.windows.is_empty() {
        "window functions"
    } else {
        if !matches!(&query.inputs[..], [Input { from: Reads::Table(_), .. }]) || query.has(&is_random) {
            let super::ast::From::Table(name) = &select.from[0].source.from else { unreachable!() };
            return Err(Error::unsupported(format!("{clause} on this source or expression")).at(name.at));
        }
        return Ok(());
    };
    Err(Error::new("0A000", format!("{clause} is not allowed with {reason}")))
}

/// Refuses values that can't be equal to each other.
fn check_equal<'t>(work: &Work, all: impl IntoIterator<Item = &'t Typed>) -> Result<(), Error> {
    all.into_iter().try_for_each(|it| check_compared(it.kind, EQUALITY, work).map_err(|error| error.at(it.at)))
}

pub fn column(name: &str, kind: Type) -> Column {
    Column { name: name.to_string(), kind, origin: (0, 0) }
}

/// Gives the first columns of something other names.
pub fn rename<'c>(
    columns: impl ExactSizeIterator<Item = &'c mut String>,
    names: &[Name],
    what: impl Fn() -> String,
) -> Result<(), Error> {
    if names.len() > columns.len() {
        let counts = format!("{} columns available but {} columns specified", columns.len(), names.len());
        return Err(Error::new("42P10", format!("{} has {counts}", what())));
    }
    columns.zip(names).for_each(|(column, name)| column.clone_from(&name.text));
    Ok(())
}

/// The queries of a UNION or the like, and its columns. PostgreSQL settles the types with each query that it comes to,
/// and then a literal has got its type, also one in the first query.
pub fn set(
    work: &mut Work,
    kind: SetKind,
    is_all: bool,
    selects: &[Select],
) -> Result<(Vec<Part>, Vec<Column>), Error> {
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
    if !is_all || kind != SetKind::Union {
        check_equal(work, &whole)?;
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
pub fn values(work: &mut Work, rows: &[Vec<Expr>]) -> Result<(Vec<Vec<Exp>>, Vec<Column>), Error> {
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
    for (at, values) in (1..).zip(found) {
        let (exps, kind) = binder.same_type(values, "VALUES")?;
        columns.push(column(&format!("column{at}"), kind));
        for (row, mut exp) in all.iter_mut().zip(exps) {
            plain(&mut exp);
            row.push(exp);
        }
    }
    Ok((all, columns))
}

/// The columns of a table that has this number in PostgreSQL's catalog
pub fn columns_of(table: &Table, number: u32) -> Vec<Column> {
    let columns = (1..).zip(&table.columns);
    columns.map(|(at, it)| Column { origin: (number, at), ..column(&it.name.text, it.kind) }).collect()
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
                for column in binder.sources.iter().flat_map(Source::seen) {
                    all.push(column.output(star.at)?);
                }
            }
            Item::AllOf(name) => match binder.sources.iter().find(|source| source.is(name)) {
                Some(source) => {
                    for column in &source.columns {
                        all.push(column.output(name.at)?);
                    }
                }
                None if binder.is_around(name) => {
                    let what = format!("{}.* of a table outside of the query", name.text);
                    return Err(Error::unsupported(what).at(name.at));
                }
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
    outputs.iter_mut().filter(|(_, it)| it.kind == Type::Unknown).try_for_each(|(_, it)| {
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
        Node::Int(_) | Node::Bits(_) | Node::Text(_) | Node::Decimal(_) | Node::Null | Node::Bool(_) => {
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

/// The item that an entry of ORDER BY or DISTINCT ON means. An expression that isn't one becomes one, behind those that
/// the answer shows.
fn item_of(
    binder: &mut Binder,
    select: &Select,
    outputs: &mut Vec<(String, Typed)>,
    shown: usize,
    (expr, clause): (&Expr, &str),
) -> Result<usize, Error> {
    if let Some(place) = item_named(binder, &mut outputs[..shown], expr, clause)? {
        return Ok(place);
    }
    let it = binder.value(expr)?;
    if select.is_set() {
        return Err(Error::new("0A000", "invalid UNION/INTERSECT/EXCEPT ORDER BY clause")
            .detail("Only result column names can be used, not expressions or functions.")
            .hint("Add the expression/function to every SELECT, or move the UNION into a FROM clause.")
            .at(it.at));
    }
    let seen = if select.distinct { shown } else { outputs.len() };
    if let Some(place) = outputs[..seen].iter().position(|(_, other)| other.exp == it.exp) {
        return Ok(place);
    }
    if select.distinct {
        let message = "for SELECT DISTINCT, ORDER BY expressions must appear in select list";
        return Err(Error::new("42P10", message).at(it.at));
    }
    outputs.push((String::new(), it));
    Ok(outputs.len() - 1)
}

/// Entries of ORDER BY and of DISTINCT ON, each with the item that it means
type Entries<'s> = Vec<(usize, &'s Order)>;

/// The entries of ORDER BY and then those of DISTINCT ON, and with how many of them DISTINCT ON compares the rows. These
/// have to come first.
fn entries<'s>(
    binder: &mut Binder,
    select: &'s Select,
    outputs: &mut Vec<(String, Typed)>,
) -> Result<(Entries<'s>, usize), Error> {
    let shown = outputs.len();
    let (mut all, mut compared) = (Entries::new(), Vec::new());
    for (entries, clause) in [(&select.order, "ORDER BY"), (&select.distinct_on, "DISTINCT ON")] {
        for entry in entries {
            let place = item_of(binder, select, outputs, shown, (&entry.expr, clause))?;
            if clause == "DISTINCT ON" {
                compared.push((place, start(&entry.expr)));
            }
            // Rows that tie in an item still tie if it is named again.
            if all.iter().all(|(other, _)| *other != place) {
                all.push((place, entry));
            }
        }
    }
    let is_compared = |(place, _): &(usize, _)| compared.iter().find(|(other, _)| other == place);
    let count = all.iter().take_while(|entry| is_compared(entry).is_some()).count();
    if let Some((_, at)) = all[count..].iter().find_map(is_compared) {
        let message = "SELECT DISTINCT ON expressions must match initial ORDER BY expressions";
        return Err(Error::new("42P10", message).at(*at));
    }
    Ok((all, count))
}

/// Which items the engine sorts by for these entries. Some need one more that the answer doesn't show.
fn keys_of(
    work: &Work,
    entries: &[(usize, &Order)],
    outputs: &mut Vec<(String, Typed)>,
    derived: &mut Vec<(usize, Option<Type>)>,
) -> Result<Vec<(usize, bool)>, Error> {
    let mut keys = Vec::new();
    for (place, entry) in entries {
        let it = outputs[*place].1.clone();
        for (exp, descending) in sort_keys(entry, &it, work)? {
            if exp == it.exp {
                keys.push((*place, descending));
            } else {
                derived.push((*place, (!matches!(exp, Exp::Call(Op::IsNull, _))).then_some(it.kind)));
                keys.push((outputs.len(), descending));
                outputs.push((String::new(), Typed { exp, ..it.clone() }));
            }
        }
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
        if key.exp.has(&|part| matches!(part, Exp::Window(_))) {
            return Err(Error::new("42P20", "window functions are not allowed in GROUP BY").at(key.at));
        }
        if key.exp.has(&|part| matches!(part, Exp::Aggregate(_))) {
            return Err(Error::new("42803", "aggregate functions are not allowed in GROUP BY").at(key.at));
        }
        check_equal(binder.work, [&key])?;
        if keys.iter().all(|other| other.exp != key.exp) {
            keys.push(key);
            check_columns(keys.len())?;
        }
    }
    Ok(keys)
}

fn grouping_sets(grouping: &super::ast::Grouping, count: usize) -> Result<Vec<Vec<usize>>, Error> {
    use super::ast::Grouping;
    Ok(match grouping {
        Grouping::Rollup => (0..=count).rev().map(|n| (0..n).collect()).collect(),
        Grouping::Cube if count > 12 => return Err(Error::new("54011", "CUBE is limited to 12 elements")),
        Grouping::Cube => {
            (0..1usize << count).rev().map(|mask| (0..count).filter(|i| mask & (1 << i) != 0).collect()).collect()
        }
        Grouping::Sets(sets) => {
            if sets.is_empty() || sets.len() > 4096 || sets.iter().flatten().any(|i| *i >= count) {
                return Err(Error::unsupported("invalid or excessive grouping sets"));
            }
            sets.clone()
        }
    })
}

/// A primary key among the keys decides about the other columns of its table, so these can be used too.
fn add_dependent(sources: &[Source], keys: &mut Vec<Exp>) {
    for source in sources.iter().filter(|source| !source.key.is_empty()) {
        if source.key.iter().all(|column| keys.contains(&source.columns[*column].exp)) {
            let others = source.columns.iter().map(|column| &column.exp).filter(|exp| !keys.contains(exp));
            keys.extend(others.cloned().collect::<Vec<_>>());
        }
    }
}

/// The same expression over the rows that grouping gives, which have the keys first and then the aggregates
fn over_groups(exp: &Exp, keys: &[Exp], sources: &[Source], places: &[(usize, usize)]) -> Result<Exp, Error> {
    // A subquery can repeat a whole grouping expression even if its individual columns are not keys.
    let reduced;
    let exp = if exp.has(&|it| matches!(it, Exp::Sub(..))) && exp.needs(keys).is_some() {
        reduced = exp.replace(&mut |it| match it {
            Exp::Sub(sub, args) => sub.scalar(args).filter(|value| keys.contains(value)),
            _ => None,
        });
        &reduced
    } else {
        exp
    };
    let Some((at, inside)) = exp.needs(keys) else {
        return Ok(exp.replace(&mut |part| match part {
            Exp::Aggregate(at) => Some(Exp::Column(keys.len() + at)),
            _ => keys.iter().position(|key| key == part).map(Exp::Column),
        }));
    };
    let name = name_of(sources, &Exp::Column(at));
    let text = match inside {
        Some(_) => format!("subquery uses ungrouped column \"{name}\" from outer query"),
        None => format!("column \"{name}\" must appear in the GROUP BY clause or be used in an aggregate function"),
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
    for column in index.map_or(&[][..], Index::tree_columns) {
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
        index.key == IndexKey::Direct
            && !table.decimal_index(index)
            && index.tree_columns().split_last().is_some_and(is_given)
    };
    table.indexes.iter().filter(has_order).rev().max_by_key(|index| index.tree_columns().len())
}

/// The two sides of an equation, if one uses only the columns before this one and the other only those from it on
pub fn sides(exp: &Exp, first: usize) -> Option<(&Exp, &Exp)> {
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

/// Those of some conditions that aren't among these others
fn without<'c>(mut all: Vec<&'c Condition>, others: &[&Condition]) -> Vec<&'c Condition> {
    all.retain(|it| !others.iter().any(|other| std::ptr::eq(*it, *other)));
    all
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

/// What EXPLAIN calls something that has a name of its own, and maybe an alias
pub fn labelled(own: &str, name: &str) -> String {
    if name == own { name.to_string() } else { format!("{own} {name}") }
}

/// What EXPLAIN says about reading a table, with the conditions that the indexes see to and the others
fn scan_lines(label: &str, indexes: &[&Index], (key, rest): (Vec<&Condition>, Vec<&Condition>)) -> Vec<String> {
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

fn sort_lines(entries: &[(usize, &Order)]) -> Vec<String> {
    let keys: Vec<&Order> = entries.iter().map(|(_, entry)| *entry).collect();
    vec!["Sort".to_string(), format!("  Sort Key: {}", list(&keys))]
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
    if !kinds.iter().any(|kind| kind.needs_key()) {
        return encode_row(row);
    }
    encode_row(&row.iter().zip(kinds).map(|(value, kind)| kind.bare(value)).collect::<Row>())
}

/// The values that expressions give for a row, as a key of a hash table. `None` if one is NULL, which equals nothing
fn key_of(exps: &[&Exp], row: &[Value], work: &Work) -> Result<Option<Vec<u8>>, Error> {
    let values = exps.iter().map(|exp| exp.eval(row, work)).collect::<Result<Row, _>>()?;
    let key = if values.iter().any(is_null) { None } else { encode_row(&values) };
    work.keeps_beside(row, key.as_ref().map_or(0, Vec::len))?;
    Ok(key)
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

impl Others<'_> {
    /// Which conditions are still to be tested for each pair of rows
    fn tests(&self) -> &'static [Use] {
        match self {
            Others::Asked(..) => &BEFORE,
            Others::Kept(..) => &[Use::Pair],
            Others::Made(..) => &[Use::Equal, Use::Pair],
        }
    }
}

impl Hashed {
    /// Where the rows are that equal what a row on the left has
    fn with(&self, key: &Option<Vec<u8>>) -> &[usize] {
        key.as_ref().and_then(|key| self.places.get(key)).map_or(&[], |places| places)
    }
}

impl Work<'_> {
    /// The rows of one table that meet conditions about it alone. The engine looks at the conditions that it has
    /// words for, and uses an index if one helps.
    pub fn fetch(
        &self,
        table: &Table,
        label: &str,
        conditions: &[&Condition],
        first: usize,
        most: usize,
    ) -> Result<Vec<(u64, Row)>, Error> {
        let mut exps: Vec<Exp> = conditions.iter().map(|condition| shifted(&condition.exp, first)).collect();
        if table.partition_key.is_some() {
            let mut rows = Vec::new();
            for child in &table.children {
                if rows.len() >= most {
                    break;
                }
                rows.extend(self.fetch(child, &child.name, conditions, first, most - rows.len())?);
            }
            return Ok(rows);
        }
        if table.number == super::catalog::SCHEMA {
            // Hide verifier rows before any expression or predicate can inspect a value.
            let rows = self.turn.view().scan(self.transaction.xid, table.number).unwrap_or_default();
            let visible = rows.into_iter().filter(|(_, row)| super::catalog::text_at(row, 0) != "role-password");
            return self.kept_rows(visible, |(_, row)| row, &exps, most);
        }
        if table.temporary() {
            self.step(|| scan_lines(label, &[], (Vec::new(), conditions.to_vec())));
            return self.kept_rows(self.known.temporary.rows(&table.name), |(_, row)| row, &exps, most);
        }
        for index in table.computed() {
            let Some(key) = index.lookup(table, &exps, self) else { continue };
            let lookup = |db: &Db, xid| db.index_scan(xid, table.number, index.number, std::slice::from_ref(&key));
            if let Some(rows) = self.turn.read(self.transaction.view(), same_row, lookup) {
                self.step(|| scan_lines(label, &[index], (Vec::new(), conditions.to_vec())));
                // In particular two distinct values can have the same hash.
                return self.kept_rows(table.visible(rows), |(_, row)| row, &exps, most);
            }
        }
        if let Some((at, preds)) = self.by_choices(table, &exps) {
            let found = self.fetch_choices(table, label, conditions, first, at, &preds)?;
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
            scan_lines(label, index.as_slice(), in_bounds(index, conditions, first, self))
        });
        self.kept_rows(table.visible(rows.unwrap_or_default()), |(_, row)| row, &others, most)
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
        label: &str,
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
            scan_lines(label, &indexes, in_bounds(indexes.first().copied(), &all, first, self))
        });
        Ok(found.into_iter().collect())
    }

    /// The rows of a table that meet a condition, with their numbers
    fn matching(&self, table: &Table, pred: &Pred) -> Vec<(u64, Row)> {
        let look = |db: &Db, xid| plan::matching(db, xid, table.number, pred);
        table.visible(self.turn.read(self.transaction.view(), same_row, look).unwrap_or_default())
    }

    /// The rows of a query, before anything is grouped. Nobody needs more of them than `most`.
    fn rows_of(&self, query: &Query, most: usize) -> Result<Vec<Row>, Error> {
        // What no row decides is asked before any is read. A FULL JOIN gives rows even if there are none before it.
        let has_full = query.inputs.iter().any(|input| input.is_full);
        let is_left = |it: &Condition| query.inputs.get(it.level).is_none_or(|input| input.is_left);
        let is_first = |it: &&Condition| query.inputs.is_empty() || it.exp.is_fixed() && !is_left(it) && !has_full;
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

    /// Reads one source by itself, for this row on the left if it uses that.
    fn read(
        &self,
        query: &Query,
        at: usize,
        left: &[Value],
        conditions: &[&Condition],
        most: usize,
    ) -> Result<Vec<Row>, Error> {
        let Input { from, label, first, kinds, args, .. } = &query.inputs[at];
        let uses = args.iter().map(|(arg, _)| arg.eval(left, self)).collect::<Result<Row, _>>()?;
        let found = if let Reads::Query(inner) = from { inner.indexed(conditions, *first) } else { Vec::new() };
        let conditions = &without(conditions.to_vec(), &found)[..];
        let alone = || conditions.iter().map(|it| shifted(&it.exp, *first)).collect::<Vec<Exp>>();
        let scan = |what| self.step(|| [vec![format!("{what} Scan on {label}")], line("Filter", conditions)].concat());
        let rows: Result<Vec<Row>, Error> = match from {
            Reads::Table(table) => {
                let rows = self.fetch(table, label, conditions, *first, most)?;
                return Ok(rows.into_iter().map(|(_, row)| row).collect());
            }
            Reads::System(system) => {
                scan("Seq");
                let (alone, first_ones) = (alone(), MOST_COMPARISONS);
                let preds: Vec<Pred> = alone.iter().filter_map(|exp| pred(exp, self)).take(first_ones).collect();
                return self.kept_rows(self.system_rows(system, &preds)?, |row| row, &alone, most);
            }
            Reads::Call(calls, is_counted) => {
                scan("Function");
                return self.called(calls, *is_counted, uses, &alone(), most);
            }
            Reads::PartitionTree(relation, counted) => {
                scan("Function");
                self.given(uses, || self.partition_tree(&relation.eval(&[], self)?, *counted))
            }
            Reads::Records(call, fields) => {
                self.step(|| vec![format!("Function Scan on {label}")]);
                self.given(uses, || each_value(call, self)?.map(|it| self.values(&vec![it], fields)).collect())
            }
            Reads::With(at, is_last) => {
                let rows = self.read_with(*at, *is_last, &alone(), most)?;
                scan(if *is_last { "WorkTable" } else { "CTE" });
                return Ok(rows);
            }
            Reads::Query(inner) => {
                inner.asked.replace(found.iter().map(|it| self.handed(it, inner, *first, left)).collect());
                let most = if conditions.is_empty() { most } else { usize::MAX };
                let rows = self.given(uses, || self.first_rows(inner, most));
                if !label.is_empty() {
                    self.step(|| vec![format!("Subquery Scan on {label}")]);
                }
                rows
            }
            Reads::Set(kind, is_all, parts) => self.given(uses, || self.set(*kind, *is_all, parts, kinds)),
            Reads::Values(rows) => {
                let step = if rows.len() == 1 { "Result" } else { "Values Scan on \"*VALUES*\"" };
                self.step(|| vec![step.to_string()]);
                self.given(uses, || rows.iter().map(|row| self.values(&Vec::new(), row)).collect())
            }
        };
        // All that gives its rows without a look at the conditions comes by here.
        if conditions.is_empty() && most == usize::MAX {
            return rows;
        }
        if let Some(steps) = &mut *self.plan.borrow_mut() {
            let below = steps.iter().position(|step| step.starts_with("  ->")).unwrap_or(steps.len());
            steps.splice(below..below, line("Filter", conditions));
        }
        self.kept_rows(rows?, |row| row, &alone(), most)
    }

    /// A condition about a query in FROM in its own words, with the values that all else in it has for this row
    fn handed(&self, condition: &Condition, inner: &Query, first: usize, left: &[Value]) -> Condition {
        let exp = condition.exp.replace(&mut |part| match part {
            Exp::Column(at) if *at >= first => Some(inner.items[at - first].clone()),
            Exp::Column(_) | Exp::Outer(_) => Some(part.eval(left, self).map_or_else(failed, Exp::value)),
            _ => None,
        });
        Condition { exp, level: 0, ..condition.clone() }
    }

    /// The rows that UNION, INTERSECT or EXCEPT makes of those of its queries. Without ALL, each of them is there once.
    fn set(&self, kind: SetKind, is_all: bool, parts: &[Part], kinds: &[Type]) -> Result<Vec<Row>, Error> {
        let mut lines = vec![match kind {
            SetKind::Union => "Append".to_string(),
            _ => format!("HashSetOp {kind:?}{}", if is_all { " All" } else { "" }),
        }];
        let mut rows = Vec::new();
        for (at, part) in parts.iter().enumerate() {
            if at > 0 && kind != SetKind::Union && self.is_done(&rows) {
                break;
            }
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

    /// Whether nothing comes of these rows, since there are none. An EXPLAIN goes on, to show the whole plan.
    fn is_done(&self, rows: &[Row]) -> bool {
        rows.is_empty() && self.plan.borrow().is_none()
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
        let input = &query.inputs[at];
        let (first, width) = (input.first, input.kinds.len());
        input.looks.set(input.looks.get() + left.len());
        let asked = query.asked.borrow();
        if at == 0 && (query.runs.get() == 1 || input.changes || !asked.is_empty() || self.finds(query)) {
            let conditions = query.conditions(at, &BEFORE).into_iter().chain(&*asked).collect::<Vec<_>>();
            return self.read(query, at, &[], &conditions, most);
        }
        if !input.is_full && self.is_done(&left) {
            return Ok(left);
        }
        let steps = self.steps();
        let others = self.others(query, at, &left)?;
        let tests = query.conditions(at, others.tests());
        let (alone, after) = (query.conditions(at, &[Use::Alone]), query.conditions(at, &[Use::After]));
        if let Others::Kept(hashed, keys) = &others
            && most == usize::MAX
        {
            let makes_all = tests.is_empty() && after.is_empty();
            let pairs = keys.iter().map(|key| hashed.with(key).len()).sum();
            check_pairs(pairs, makes_all.then_some(first + width))?;
        }
        if let Others::Made(found) = &others
            && !found.is_empty()
            && left.is_empty()
        {
            // EXPLAIN shows how an index finds them, also if no row asks for that.
            self.read(query, at, &(0..first).map(|_| Value::Null).collect::<Row>(), found, usize::MAX)?;
        }
        let (mut rows, mut met) = (Vec::new(), HashSet::new());
        for (number, mut row) in left.into_iter().enumerate() {
            self.limits.check()?;
            let own: Vec<Row>;
            let others: &mut dyn Iterator<Item = (usize, &Row)> = match &others {
                Others::Kept(hashed, keys) => {
                    &mut hashed.with(&keys[number]).iter().map(|place| (*place, &hashed.rows[*place]))
                }
                Others::Asked(table, preds) => {
                    own = self.matching(table, &preds[number]).into_iter().map(|(_, row)| row).collect();
                    &mut own.iter().enumerate()
                }
                Others::Made(found) => {
                    let before = self.queries.made.get();
                    self.steps();
                    own = self.read(query, at, &row, &[&alone[..], found].concat(), usize::MAX)?;
                    self.queries.made.set(before);
                    &mut own.iter().enumerate()
                }
            };
            let mut is_found = false;
            for (place, other) in others {
                row.truncate(first);
                row.extend(other.iter().map(copy_value));
                self.queries.pairs.update(|pairs| pairs + 1);
                if passes(tests.iter().copied(), &row, self)? {
                    is_found = true;
                    if input.is_full {
                        met.insert(place);
                    }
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
                self.fills(row, &after, &mut rows)?;
            }
            if rows.len() > MOST_ROWS {
                return Err(too_many());
            }
            if rows.len() >= most {
                break;
            }
        }
        if let Others::Kept(hashed, _) = &others
            && input.is_full
            && rows.len() < most
        {
            for (_, other) in hashed.rows.iter().enumerate().filter(|(place, _)| !met.contains(place)) {
                let nothing = (0..first).map(|_| Value::Null);
                self.fills(nothing.chain(other.iter().map(copy_value)).collect(), &after, &mut rows)?;
            }
        }
        if let Some(steps) = steps {
            self.join_step(query, at, steps, &others);
        }
        Ok(rows)
    }

    /// Adds a row of one side of an outer join, with NULLs for the other side, if it meets the conditions behind that.
    fn fills(&self, row: Row, after: &[&Condition], rows: &mut Vec<Row>) -> Result<(), Error> {
        if passes(after.iter().copied(), &row, self)? {
            self.makes(bytes_of(&row))?;
            rows.push(row);
        }
        if rows.len() > MOST_ROWS { Err(too_many()) } else { Ok(()) }
    }

    /// Finds the rows that can go with each of those on the left: with an index, as long as that isn't asked too often,
    /// or among all rows that meet the conditions about them alone.
    fn others<'q>(&self, query: &'q Query, at: usize, left: &[Row]) -> Result<Others<'q>, Error> {
        let (input, found) = (&query.inputs[at], query.asks(at));
        if !found.is_empty() || input.args.iter().any(|(arg, _)| !is_before(arg, 0)) {
            return Ok(Others::Made(found));
        }
        if input.looks.get() <= LOOKUPS
            && !input.is_full
            && let Reads::Table(table) = &input.from
            && let Some(preds) = self.lookups(query, at, table, left)?
        {
            return Ok(Others::Asked(table, preds));
        }
        let equal = query.conditions(at, &[Use::Equal]);
        let (keys, own): (Vec<&Exp>, Vec<&Exp>) = equal.iter().filter_map(|it| sides(&it.exp, input.first)).unzip();
        let hashed = self.hashed(query, at, &own, self.narrowed(input, &equal, left)?)?;
        let key = |row: &Row| self.limits.check().and_then(|()| key_of(&keys, row, self));
        Ok(Others::Kept(hashed, left.iter().map(key).collect::<Result<_, _>>()?))
    }

    /// A condition for the only rows of a table of the catalog that can go with those on the left, if these are few. It
    /// says which tables they are about, and so all others needn't be looked at.
    fn narrowed(&self, input: &Input, equal: &[&Condition], left: &[Row]) -> Result<Option<Condition>, Error> {
        let Reads::System(system) = &input.from else { return Ok(None) };
        let mut all = equal.iter().filter_map(|it| Some((it, sides(&it.exp, input.first)?)));
        let is_about = |own: &Exp| matches!(own, Exp::Column(at) if system.is_about_table(at - input.first));
        let Some((condition, (value, own))) = all.find(|(_, (_, own))| is_about(own)) else { return Ok(None) };
        if input.is_full || input.looks.get() > LOOKUPS {
            return Ok(None);
        }
        let values = left.iter().map(|row| value.eval(row, self)).collect::<Result<_, _>>()?;
        let exp = Exp::Call(Op::In, vec![own.clone(), Exp::Set(Arc::new(Set::new(values)))]);
        Ok(Some(Condition { exp, ..(*condition).clone() }))
    }

    /// Whether an index finds the rows of the first table that a subquery asks for in this run
    fn finds(&self, query: &Query) -> bool {
        let Reads::Table(table) = &query.inputs[0].from else { return !query.asks(0).is_empty() };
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

    /// The rows of a source that meet the conditions about it alone, and where they are by the values that they have to
    /// equal. A query that runs again keeps them, unless one more condition leaves only the rows for this run.
    fn hashed(&self, query: &Query, at: usize, own: &[&Exp], more: Option<Condition>) -> Result<Rc<Hashed>, Error> {
        let input = &query.inputs[at];
        if let Some(kept) = &*input.kept.borrow() {
            self.step(|| kept.steps.clone());
            return Ok(kept.clone());
        }
        let own: Vec<Exp> = own.iter().map(|exp| shifted(exp, input.first)).collect();
        let own: Vec<&Exp> = own.iter().collect();
        let (mut rows, mut places, mut bytes) = (Vec::new(), HashMap::<_, Vec<usize>>::new(), 0);
        let conditions: Vec<&Condition> = query.conditions(at, &[Use::Alone]).into_iter().chain(&more).collect();
        for row in self.read(query, at, &[], &conditions, usize::MAX)? {
            self.limits.check()?;
            let key = key_of(&own, &row, self)?;
            if key.is_some() || input.is_full {
                bytes += key.as_ref().map_or(0, Vec::len) + bytes_of(&row);
                if let Some(key) = key {
                    places.entry(key).or_default().push(rows.len());
                }
                rows.push(row);
            }
        }
        let hashed = Rc::new(Hashed { rows, places, steps: self.plan.borrow().clone().unwrap_or_default() });
        if query.runs.get() > 1 && !input.changes && more.is_none() {
            self.keep(bytes)?;
            input.kept.replace(Some(hashed.clone()));
        }
        Ok(hashed)
    }

    /// What to ask the engine for, for each row on the left, if an index finds that. `None` if it would read the whole
    /// table for one of them.
    fn lookups(&self, query: &Query, at: usize, table: &Table, left: &[Row]) -> Result<Option<Vec<Pred>>, Error> {
        if table.temporary() || table.partition_key.is_some() {
            return Ok(None);
        }
        let (Input { label, first, .. }, conditions) = (&query.inputs[at], query.conditions(at, &BEFORE));
        let given = given(&conditions, *first);
        if given.iter().all(|(_, value)| value.is_fixed()) {
            return Ok(None);
        }
        let begins = |index: &&Index| given.iter().any(|(column, _)| index.columns.first() == Some(column));
        let mut index = table.indexes.iter().find(begins);
        let mut preds = Vec::new();
        for row in left {
            let equal = |(column, exp): &(usize, Exp)| {
                let value = exp.eval(row, self)?;
                self.keeps_beside(row, bytes(&value))?;
                Ok(Pred::Compare(*column, 0, value))
            };
            let all = all_preds(given.iter().map(equal).collect::<Result<_, Error>>()?, true);
            index = self.index(table, &all);
            let (Some(pred), Some(_)) = (all, index) else { return Ok(None) };
            preds.push(pred);
        }
        let Some(index) = index else { return Ok(None) };
        self.step(|| {
            let has_value = |at: &&usize| given.iter().any(|(it, _)| it == *at);
            let key: Vec<usize> = index.tree_columns().iter().take_while(has_value).map(|at| first + at).collect();
            let is_key = |it: &&&Condition| {
                sides(&it.exp, *first).is_some_and(|(_, it)| matches!(it, Exp::Column(at) if key.contains(at)))
            };
            scan_lines(label, &[index], conditions.iter().partition(is_key))
        });
        Ok(Some(preds))
    }

    /// Puts the step for a join on top of what EXPLAIN has for its two sides. On the left of the first source is nothing.
    fn join_step(&self, query: &Query, at: usize, left: Vec<String>, others: &Others) {
        let mut right = self.steps().unwrap_or_default();
        if right.is_empty() {
            let label = &query.inputs[at].label;
            let step = if label.is_empty() { "Nested Loop".to_string() } else { format!("Scan on {label}") };
            right.push(format!("{step} (never executed)"));
        }
        // If an index is asked for the rows, its own step has the conditions.
        let (equal, rest) = match others {
            Others::Asked(..) => (Vec::new(), Vec::new()),
            Others::Kept(..) => (query.conditions(at, &[Use::Equal]), query.conditions(at, others.tests())),
            Others::Made(found) => (Vec::new(), without(query.conditions(at, others.tests()), found)),
        };
        let kind = match &query.inputs[at] {
            Input { is_full: true, .. } => " Full Join",
            Input { is_left: true, .. } => " Left Join",
            _ if equal.is_empty() => "",
            _ => " Join",
        };
        let kind = format!("{}{kind}", if equal.is_empty() { "Nested Loop" } else { "Hash" });
        let rest = line(if at == 0 { "Filter" } else { "Join Filter" }, &rest);
        let after = line("Filter", &query.conditions(at, &[Use::After]));
        let own: Vec<String> = [line("Hash Cond", &equal), rest, after].concat();
        if at == 0 {
            right.splice(1..1, own);
        } else {
            right = [kind].into_iter().chain(own).chain(under(left)).chain(under(right)).collect();
        }
        self.plan.replace(Some(right));
    }
}

/// The same expression for rows that begin with this column
pub fn shifted(exp: &Exp, first: usize) -> Exp {
    exp.replace(&mut |part| if let Exp::Column(at) = part { Some(Exp::Column(at - first)) } else { None })
}

/// The first number that `generate_series` gives, the step to the next one, and how many there are. There are none
/// if an argument is NULL. The distance between two bigints can be too large for a third one.
fn series(args: &[Exp], work: &Work) -> Result<(i128, i128, i128), Error> {
    let mut numbers = Vec::new();
    for arg in args {
        match arg.eval(&[], work)? {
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

/// The times that `generate_series` gives. Each is a step later than the one before, so months can end on other days.
fn steps(kind: Type, args: &[Exp], work: &Work) -> Result<Vec<Value>, Error> {
    let args = args.iter().map(|arg| arg.eval(&[], work)).collect::<Result<Vec<_>, _>>()?;
    let [Value::Int(first), Value::Int(last), step @ Value::Text(_)] = &args[..] else { return Ok(Vec::new()) };
    let way = Type::Interval.compare(step, &Interval::default().keep());
    if way == 1 || Interval::of(step).is_infinite() {
        let what = if way == 1 { "equal zero" } else { "be infinite" };
        return Err(Error::new("22023", format!("step size cannot {what}")));
    }
    let (mut times, mut time, zone) = (Vec::new(), Value::Int(*first), work.context.style.get().zone);
    while compare(&time, &Value::Int(*last)) != way {
        let next = kind.on_times(Math::Plus, &time, step, zone)?;
        times.push(mem::replace(&mut time, next));
        work.limits.check()?;
        if times.len() > MOST_ROWS {
            return Err(too_many());
        }
    }
    work.makes(times.len() * size_of::<Value>())?;
    Ok(times)
}

/// What a function in FROM gives, with one value for each row. Most of them have only one.
fn each_value(call: &Exp, work: &Work) -> Result<Box<dyn Iterator<Item = Value>>, Error> {
    Ok(match call {
        Exp::Call(Op::Series, args) => {
            let (start, step, count) = series(args, work)?;
            Box::new((0..count).map(move |at| Value::Int((start + at * step) as i64)))
        }
        Exp::Call(Op::Steps(kind), args) => Box::new(steps(*kind, args, work)?.into_iter()),
        Exp::Call(Op::Rows, args) => {
            let entries = Array::of(&args[0].eval(&[], work)?).entries;
            work.makes(entries.len() * size_of::<Value>())?;
            Box::new(entries.into_iter())
        }
        _ => Box::new(iter::once(call.eval(&[], work)?)),
    })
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
fn total(aggregate: &Aggregate, rows: &mut Vec<Row>, first: usize, limits: &Limits) -> Result<Value, Error> {
    limits.check()?;
    let own = first..first + aggregate.args.len();
    if aggregate.what == Total::Entries(true) {
        let entry = |row: &Row| {
            let mut row = copy_row(&row[own.clone()]);
            row[0] = Array::of(&row[0]).entries.pop()?;
            Some(row)
        };
        let mut rows = rows.iter().filter_map(entry).collect();
        return total(&Aggregate { what: Total::Entries(false), ..aggregate.clone() }, &mut rows, 0, limits);
    }
    if aggregate.distinct {
        let args = rows.iter().map(|row| &row[own.clone()]);
        // Here a NULL is a value like others, and only the text behind it says that FILTER leaves the row out.
        let args = args.filter(|args| aggregate.what != Total::Json || !is_null(&args[1]));
        // Only the first one can be a numeric.
        let kinds = [aggregate.kind, Type::Text];
        let count = if aggregate.what == Total::Join { 2 } else { 1 };
        let mut rows: Vec<Row> = distinct(args, &kinds[..count], limits)?.into_iter().map(copy_row).collect();
        // PostgreSQL finds equal values by sorting them. It shows in the order of texts and of entries, and in how a sum
        // is rounded.
        if matches!(aggregate.what, Total::Join | Total::Json | Total::Entries(_)) || aggregate.kind.is_float() {
            let compare = |at: usize, one: &Row, other: &Row| kinds[at].compare(&one[at], &other[at]).cmp(&1);
            sort(&mut rows, |one, other| compare(0, one, other).then_with(|| compare(count - 1, one, other)));
        }
        return total(&Aggregate { distinct: false, ..aggregate.clone() }, &mut rows, 0, limits);
    }
    // An aggregate behind this one that asks for no order has the rows in this one too.
    for (key, descending) in aggregate.order.iter().rev() {
        limits.check()?;
        if matches!(aggregate.what, Total::Percentile(_)) && aggregate.kind.needs_key() {
            sort(rows, |one, other| {
                let order = aggregate.kind.compare(&one[first], &other[first]).cmp(&1);
                if *descending { order.reverse() } else { order }
            });
        } else {
            *rows = sort_by(mem::take(rows), first + key, *descending);
        }
    }
    summarize(aggregate, rows, first, limits)
}

/// Merge a non-null argument into a bitwise aggregate, including the first value.
pub(super) fn combine_bits(math: Math, kind: Type, all: &Value, next: &Value) -> Result<Value, Error> {
    match (all, next) {
        (Value::Text(all), Value::Text(next)) => super::types::bits::combine(math, all, next),
        (Value::Int(all), Value::Int(next)) => on_integers(math, kind, *all, *next),
        _ => Ok(copy_value(next)),
    }
}

pub(super) fn summarize(aggregate: &Aggregate, rows: &[Row], first: usize, limits: &Limits) -> Result<Value, Error> {
    let known = || rows.iter().filter(|row| !is_null(&row[first]));
    Ok(match aggregate.what {
        Total::Rows => Value::Int(rows.len() as i64),
        Total::Count => Value::Int(count_sum(rows, first).0 as i64),
        Total::Percentile(None) => Value::Null,
        Total::Percentile(Some(fraction)) => {
            let fraction = to_float(fraction);
            if !(0.0..=1.0).contains(&fraction) {
                return Err(Error::new("22003", format!("percentile value {fraction} is not between 0 and 1")));
            }
            let rank = (fraction * known().count() as f64).ceil() as usize;
            known().nth(rank.saturating_sub(1)).map_or(Value::Null, |row| copy_value(&row[first]))
        }
        Total::Least | Total::Greatest if aggregate.kind.needs_key() => {
            // Of 1.0 and 1.00, PostgreSQL gives the one that comes last, and of two texts the one that comes first.
            let (wins, last) = (if aggregate.what == Total::Least { 0 } else { 2 }, !aggregate.kind.is_text());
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
                all = combine_bits(math, aggregate.kind, &all, &row[first])?;
            }
            all
        }
        what @ (Total::Sum | Total::Average | Total::Spread(..)) => {
            let values = known().map(|row| &row[first]);
            match (what, aggregate.kind) {
                (_, kind) if kind.is_float() => return sum_of(values.filter_map(as_float), kind, what),
                (_, Type::Interval) => return sum_of_intervals(values, what),
                (_, Type::Numeric(_)) | (Total::Spread(..), _) => {
                    return sum_of_numerics(values, aggregate.kind, what, limits);
                }
                (_, kind) => return sum_of_integers(rows, first, kind, what),
            }
        }
        Total::Join => joined(rows, first, limits)?,
        Total::Json => joined(rows, first + 1, limits)?,
        Total::Entries(_) if rows.is_empty() => Value::Null,
        Total::Entries(_) => gather(rows.iter().map(|row| &row[first]), aggregate.kind)?,
    })
}

/// The texts in one column, with that of the next column in front of each but the first
fn joined(rows: &[Row], column: usize, limits: &Limits) -> Result<Value, Error> {
    let mut text: Option<Vec<u8>> = None;
    for row in rows {
        limits.check()?;
        if let (Value::Text(next), between) = (&row[column], &row[column + 1]) {
            match (&mut text, between) {
                (None, _) => text = Some(next.clone()),
                (Some(text), Value::Text(between)) => text.extend([between, &next[..]].concat()),
                (Some(text), _) => text.extend(next),
            }
            check_size(text.as_ref().map_or(0, Vec::len))?;
        }
    }
    Ok(text.map_or(Value::Null, Value::Text))
}

pub fn kinds_of(columns: &[Column]) -> Vec<Type> {
    columns.iter().map(|column| column.kind).collect()
}

/// The first row of all that have equal values in their first columns, which have these types
fn distinct<R: AsRef<[Value]>>(
    rows: impl IntoIterator<Item = R>,
    kinds: &[Type],
    limits: &Limits,
) -> Result<Vec<R>, Error> {
    let (mut seen, mut first) = (HashSet::new(), Vec::new());
    for row in rows {
        limits.check()?;
        if same(&row.as_ref()[..kinds.len()], kinds).is_none_or(|key| seen.insert(key)) {
            first.push(row);
        }
    }
    Ok(first)
}

fn as_float(value: &Value) -> Option<f64> {
    if let Value::Int(kept) = value { Some(to_float(*kept)) } else { None }
}

fn sum_of_intervals<'v>(values: impl Iterator<Item = &'v Value>, what: Total) -> Result<Value, Error> {
    let (mut sum, mut count) = (Interval::default(), 0);
    for value in values {
        (sum, count) = (sum.plus(Interval::of(value))?, count + 1);
    }
    Ok(match what {
        _ if count == 0 => Value::Null,
        Total::Average => sum.times(f64::from(count), true)?.keep(),
        _ => sum.keep(),
    })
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
#[derive(Default)]
pub(super) struct FloatSum {
    count: f64,
    sum: f64,
    squares: f64,
}

impl FloatSum {
    pub fn add(&mut self, next: f64, kind: Type, what: Total) -> Result<(), Error> {
        let before = self.sum;
        self.count += 1.0;
        // The sum of reals is a real at each step.
        self.sum = if kind == Type::Float4 { f64::from((before + next) as f32) } else { before + next };
        if what != Total::Sum && self.count > 1.0 {
            let distance = next * self.count - self.sum;
            self.squares += distance * distance / (self.count * (self.count - 1.0));
        } else if !next.is_finite() {
            self.squares = f64::NAN;
        }
        if self.sum.is_infinite() || self.squares.is_infinite() {
            if !before.is_infinite() && !next.is_infinite() {
                return Err(Error::new("22003", "value out of range: overflow"));
            }
            self.squares = f64::NAN;
        }
        Ok(())
    }

    pub fn result(&self, what: Total) -> Value {
        let others = if let Total::Spread(true, _) = what { self.count - 1.0 } else { self.count };
        let result = match what {
            _ if others <= 0.0 => return Value::Null,
            Total::Spread(_, true) => (self.squares / others).sqrt(),
            Total::Spread(..) => self.squares / others,
            Total::Average => self.sum / self.count,
            _ => self.sum,
        };
        float(result)
    }
}

fn sum_of(numbers: impl Iterator<Item = f64>, kind: Type, what: Total) -> Result<Value, Error> {
    let mut sum = FloatSum::default();
    for next in numbers {
        sum.add(next, kind, what)?;
    }
    Ok(sum.result(what))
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

    /// The rows of functions in FROM that meet all conditions, side by side. Where one has fewer rows than another, NULLs
    /// take their place.
    fn called(
        &self,
        calls: &[Exp],
        is_counted: bool,
        uses: Row,
        conditions: &[Exp],
        most: usize,
    ) -> Result<Vec<Row>, Error> {
        let each = || calls.iter().map(|call| each_value(call, self)).collect::<Result<Vec<_>, _>>();
        let mut columns = self.given(uses, each)?;
        let mut rows = Vec::new();
        for place in 1.. {
            let (mut row, mut is_end) = (Row::with_capacity(columns.len() + usize::from(is_counted)), true);
            for column in &mut columns {
                let value = column.next();
                is_end &= value.is_none();
                row.push(value.unwrap_or(Value::Null));
            }
            if is_end || rows.len() >= most {
                break;
            }
            row.extend(is_counted.then_some(Value::Int(place)));
            if are_true(conditions, &row, self)? {
                self.makes(bytes_of(&row))?;
                rows.push(row);
            }
        }
        Ok(rows)
    }

    /// One row for each group: the keys, and what each aggregate gives. Groups are in the order of their first rows.
    fn group(&self, rows: Vec<Row>, groups: &Groups) -> Result<Vec<Row>, Error> {
        let Groups { keys, aggregates, sets, .. } = groups;
        let args = aggregates.iter().flat_map(|aggregate| &aggregate.args);
        let needed: Vec<Exp> = keys.iter().chain(args).cloned().collect();
        let rows = self.project(rows, &needed)?;
        if sets.is_empty() {
            return self.group_set(rows, groups, keys.is_empty());
        }
        let mut result = Vec::new();
        for set in sets {
            self.limits.check()?;
            let mut keep = vec![false; keys.len()];
            for &i in set {
                keep[i] = true;
            }
            let mut input = Vec::with_capacity(rows.len());
            for row in &rows {
                self.limits.check()?;
                self.makes(bytes_of(row))?;
                input.push(
                    row.iter()
                        .enumerate()
                        .map(|(i, value)| if i < keep.len() && !keep[i] { Value::Null } else { copy_value(value) })
                        .collect(),
                );
            }
            let output = self.group_set(input, groups, set.is_empty())?;
            for row in &output {
                self.makes(bytes_of(row))?;
            }
            result.extend(output);
        }
        Ok(result)
    }

    fn group_set(&self, rows: Vec<Row>, groups: &Groups, grand_total: bool) -> Result<Vec<Row>, Error> {
        let Groups { keys, kinds, aggregates, .. } = groups;
        let mut groups: Vec<(Row, Vec<Row>)> = Vec::new();
        // A grand total also has one row on empty input.
        if grand_total {
            let args = if keys.is_empty() {
                rows
            } else {
                rows.into_iter().map(|mut row| row.split_off(keys.len())).collect()
            };
            groups.push(((0..keys.len()).map(|_| Value::Null).collect(), args));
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
        for (mut row, mut members) in groups {
            let mut first = 0;
            for aggregate in aggregates {
                row.push(total(aggregate, &mut members, first, &self.limits)?);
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

    /// Counts what a join keeps beside a row, such as what its partners have to equal. That can be much longer than the
    /// row itself, and only then it counts.
    fn keeps_beside(&self, row: &[Value], bytes: usize) -> Result<(), Error> {
        self.makes(bytes.saturating_sub(bytes_of(row)))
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

    /// OFFSET consumes locked rows too, but a row that no longer matches does not count.
    pub fn locked_rows(&mut self, query: &Query, lock: &Locking) -> Result<Vec<Row>, Error> {
        let [input] = &query.inputs[..] else { unreachable!() };
        let Reads::Table(table) = &input.from else { unreachable!() };
        if table.partition_key.is_some() {
            return Err(Error::unsupported("row locking on partitioned tables"));
        }
        let mut offset = count(&query.offset, "2201X", "OFFSET", self)?.unwrap_or(0);
        let limit = count(&query.limit, "2201W", "LIMIT", self)?.unwrap_or(usize::MAX);
        let mut rows = Vec::new();
        if limit == 0 {
            return Ok(rows);
        }
        let conditions = query.conditions.iter().collect::<Vec<_>>();
        let found = self.fetch(table, &input.label, &conditions, 0, usize::MAX)?;
        let found = self.lock_order(query, found)?;
        for (id, row) in found {
            let Some(row) = self.lock_selected(table, id, row, &query.conditions, lock)? else { continue };
            if offset > 0 {
                offset -= 1;
                continue;
            }
            rows.push(self.values(&row, &query.items[..query.columns.len()])?);
            if rows.len() == limit {
                break;
            }
        }
        Ok(rows)
    }

    fn lock_order(&self, query: &Query, mut found: Vec<(u64, Row)>) -> Result<Vec<(u64, Row)>, Error> {
        // The order belongs to the snapshot, even when a wait changes the value of a key.
        for &(at, descending) in query.order.iter().rev() {
            let mut keyed = Vec::with_capacity(found.len());
            for (id, row) in found {
                self.limits.check()?;
                let key = query.items[at].eval(&row, self)?;
                self.makes(bytes(&key))?;
                keyed.push((key, (id, row)));
            }
            sort(&mut keyed, |(a, _), (b, _)| {
                let order = compare(a, b).cmp(&1);
                if descending { order.reverse() } else { order }
            });
            found = keyed.into_iter().map(|(_, pair)| pair).collect();
        }
        Ok(found)
    }

    /// Runs a query, and gives the rows of its answer.
    pub fn query(&self, query: &Query) -> Result<Vec<Row>, Error> {
        self.first_rows(query, usize::MAX)
    }

    /// Queries that wait for each other, such as those of a WITH or of views, all have their place on the stack.
    pub fn check_stack(&self) -> Result<(), Error> {
        if self.queries.stack.0.abs_diff(Stack::default().0) > MOST_STACK {
            return Err(Error::new("54001", "stack depth limit exceeded"));
        }
        Ok(())
    }

    /// The same if nobody needs more rows than `most`
    pub fn first_rows(&self, query: &Query, most: usize) -> Result<Vec<Row>, Error> {
        self.check_stack()?;
        query.runs.set(query.runs.get() + 1);
        let offset = count(&query.offset, "2201X", "OFFSET", self)?.unwrap_or(0);
        let limit = count(&query.limit, "2201W", "LIMIT", self)?;
        let end = limit.unwrap_or(usize::MAX).min(most).saturating_add(offset);
        // A bounded index scan or top-k sort can discard peers of the last row.
        let ties = query.with_ties && end > offset && limit.is_some_and(|n| n < most);
        let needed = if ties { usize::MAX } else { end };
        let mut rows = match self.by_plan(query, needed) {
            Some(rows) => self.project(rows, &query.items)?,
            None => self.by_steps(query, needed)?,
        };
        let mut end = end;
        if ties && end < rows.len() {
            let last = &rows[end - 1];
            while end < rows.len().min(offset.saturating_add(most))
                && query.order.iter().all(|(at, _)| compare(&last[*at], &rows[end][*at]) == 1)
            {
                self.limits.check()?;
                end += 1;
            }
        }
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
        if table.number == super::catalog::SCHEMA
            || table.temporary()
            || table.partition_key.is_some()
            || !query.asked.borrow().is_empty()
        {
            return None;
        }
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
        if !query.windows.is_empty()
            || end == usize::MAX
            || query.groups.is_some()
            || query.distinct
            || query.compared > 0
        {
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
            self.table_lines(query, index, is_early && down)
        });
        if !is_early {
            self.step(|| query.texts[1].clone());
        }
        Some(rows)
    }

    /// What EXPLAIN says about reading the only table of a query, from the end of an index or as usual
    fn table_lines(&self, query: &Query, index: Option<&Index>, down: bool) -> Vec<String> {
        let conditions: Vec<&Condition> = query.conditions.iter().collect();
        let parts = in_bounds(index, &conditions, 0, self);
        let mut lines = scan_lines(&query.inputs[0].label, index.as_slice(), parts);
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
                lines.extend(under(self.table_lines(query, index, down)));
            }
        }
        self.step(|| lines);
        Some(row)
    }

    /// The rows of a query up to HAVING, which are groups if there are any
    fn grouped(&self, query: &Query, most: usize) -> Result<Vec<Row>, Error> {
        let Some(groups) = &query.groups else { return self.rows_of(query, most) };
        if groups.keys.is_empty()
            && groups.sets.is_empty()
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
        let most = if query.windows.is_empty() && query.order.is_empty() && !query.distinct { end } else { usize::MAX };
        let mut rows = self.grouped(query, most)?;
        if let Some(having) = &query.having {
            rows = self.kept_rows(rows, |row| row, std::slice::from_ref(having), most)?;
        }
        rows.truncate(most);
        for ordered in query.windows.chunk_by(super::window::Function::same_order) {
            rows = ordered[0].apply(ordered, rows, self)?;
            self.step(|| vec!["WindowAgg".to_string()]);
        }
        // A volatile expression must be evaluated only once, even for NULL ordering and values with two zeros.
        rows = self.project(rows, &query.items[..query.items.len() - query.derived.len()])?;
        if !query.derived.is_empty() {
            for row in &mut rows {
                for &(place, kind) in &query.derived {
                    let value = match kind {
                        None => Value::Flag(is_null(&row[place])),
                        Some(kind) => kind.bare(&row[place]),
                    };
                    self.makes(bytes(&value))?;
                    row.push(value);
                }
            }
        }
        if query.distinct {
            rows = distinct(rows, &kinds_of(&query.columns), &self.limits)?;
            self.step(|| vec!["Unique".to_string()]);
        }
        // The limit counts the rows that DISTINCT ON leaves.
        let end = if query.compared == 0 { end } else { usize::MAX };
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
        if query.compared > 0 {
            let keys = &query.order[..query.compared];
            rows.dedup_by(|row, first| keys.iter().all(|(item, _)| compare(&row[*item], &first[*item]) == 1));
            self.step(|| vec!["Unique".to_string()]);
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
