//! FROM: what its names mean, and what is read for them in which order.
//!
//! A query reads one input after the other, and joins each with the rows that it has so far. That goes for all joins but
//! three kinds. A RIGHT JOIN is a LEFT JOIN with its sides the other way round. If more than one input is on the side of
//! an outer join that can be missing, or a FULL JOIN stands behind a comma, they are joined by a query of their own. The
//! names don't notice any of that: each column knows what it is in a row of all inputs.

use super::ast::{self, Binary, From, Join, JoinKind, Name, On};
use super::bind::{Binder, FROM, Field, Source, Typed, fields, on_json, plain};
use super::eval::{Exp, Op, internal};
use super::run::Work;
use super::select::{
    Condition, Input, MOST_COLUMNS, Query, Reads, Use, bind, column, columns_of, conditions, is_behind,
};
use super::select::{kinds_of, labelled, rename, set, sides, values};
use super::subquery::{Args, Scope, handed};
use super::system::{Fact, TREE_FIELDS, function, system};
use super::types::Type;
use crate::{Column, Error};
use std::mem;

/// How many queries of joins can stand in each other. Each one has to wait for the next, with its part of the stack.
const MOST_NESTS: usize = 100;

/// What FROM names, what it reads, and the conditions of its joins
#[derive(Default)]
pub struct Tables {
    /// In the order in which `*` shows them
    pub sources: Vec<Source>,
    /// In the order in which they are read
    pub inputs: Vec<Input>,
    pub conditions: Vec<Condition>,
    /// How many entries of FROM there were
    count: usize,
}

/// Where what is at this place goes if all from `middle` to `end` moves before what is between `begin` and `middle`
fn moved(place: usize, [begin, middle, end]: [usize; 3]) -> usize {
    match place {
        _ if (begin..middle).contains(&place) => place + end - middle,
        _ if (middle..end).contains(&place) => place + begin - middle,
        _ => place,
    }
}

/// The last input that an expression needs
fn level(exp: &Exp, inputs: &[Input]) -> usize {
    let needs = |input: &Input| exp.has(&|part| matches!(part, Exp::Column(at) if *at >= input.first));
    inputs.iter().rposition(needs).unwrap_or(0)
}

/// Adds conditions that are tested as soon as all that they need is there, but not before this input. A FULL JOIN gives
/// rows of its own, so whatever comes behind it is about them too.
pub fn add(found: Vec<Condition>, least: usize, inputs: &[Input], all: &mut Vec<Condition>) {
    let full = inputs.iter().rposition(|input| input.is_full).unwrap_or(0);
    for mut condition in found {
        condition.level = level(&condition.exp, inputs).max(least).max(full);
        all.push(condition);
    }
}

/// Finds the use of all conditions, once no input moves any more. Some go into the queries that they are about.
pub fn use_all(inputs: &mut [Input], conditions: &mut Vec<Condition>) {
    for condition in &mut *conditions {
        let Some(input) = inputs.get(condition.level) else { continue };
        condition.what = match &condition.exp {
            _ if condition.what == Use::After && input.is_left => Use::After,
            exp if is_behind(exp, input.first) && !input.is_full => Use::Alone,
            exp if sides(exp, input.first).is_some() => Use::Equal,
            _ => Use::Pair,
        };
    }
    inputs.iter_mut().enumerate().for_each(|(level, input)| input.takes(level, conditions));
}

/// The only column of this name on one side of a join, which from now on only the name of its table leads to
fn shared(sources: &mut [Source], name: &str, side: &str) -> Result<Typed, Error> {
    let columns = sources.iter_mut().flat_map(|source| &mut source.columns);
    let mut found = columns.filter(|column| !column.is_merged && column.name == name);
    let Some(column) = found.next() else {
        let message = format!("column \"{name}\" specified in USING clause does not exist in {side} table");
        return Err(Error::new("42703", message));
    };
    if found.next().is_some() {
        let message = format!("common column name \"{name}\" appears more than once in {side} table");
        return Err(Error::new("42702", message));
    }
    column.is_merged = true;
    Ok(column.output(0)?.1)
}

/// The column that is this in a row of all sources, and its table
fn whose<'s>(sources: &'s [Source], exp: &Exp) -> Option<(&'s Source, &'s Field)> {
    // What a join puts in front of its tables only stands for their columns, so those are asked first.
    let mut all = sources.iter().rev().flat_map(|source| source.columns.iter().map(move |column| (source, column)));
    all.find(|(_, column)| column.exp == *exp)
}

/// A column of an answer, which knows its table if it is a column of that and nothing else
pub fn shown_as(sources: &[Source], name: &str, it: &Typed) -> Column {
    let of = |source: &Source| {
        // The columns of a table stand side by side in a row of all sources.
        let (Exp::Column(first), Exp::Column(at)) = (&source.columns.first()?.exp, &it.exp) else { return None };
        let found = source.columns.get(at.checked_sub(*first)?)?;
        (found.exp == it.exp && found.kind == it.kind).then_some(found.origin)
    };
    Column { origin: sources.iter().rev().find_map(of).unwrap_or_default(), ..column(name, it.kind) }
}

/// How messages and EXPLAIN show a column, with the name of its table
pub fn name_of(sources: &[Source], exp: &Exp) -> String {
    match whose(sources, exp) {
        Some((source, column)) if source.shown().is_empty() => column.name.clone(),
        Some((source, column)) => format!("{}.{}", source.shown(), column.name),
        None => String::new(),
    }
}

/// Refuses a name that one of the sources before these has.
fn check_names(before: &[Source], sources: &[Source]) -> Result<(), Error> {
    let is_taken = |source: &&Source| !source.name.is_empty() && before.iter().any(|other| other.name == source.name);
    match sources.iter().find(is_taken) {
        Some(Source { name, .. }) => {
            Err(Error::new("42712", format!("table name \"{name}\" specified more than once")))
        }
        None => Ok(()),
    }
}

/// PostgreSQL can't do a FULL JOIN by other conditions than equations, or ones that are the same for all rows.
fn check_full(conditions: &[Condition], first: usize) -> Result<(), Error> {
    let is_equation = |(one, other): (&Exp, &Exp)| !one.is_fixed() && !other.is_fixed();
    if conditions.iter().any(|it| sides(&it.exp, first).is_some_and(is_equation))
        || conditions.iter().all(|it| it.exp.is_fixed())
    {
        return Ok(());
    }
    Err(Error::new("0A000", "FULL JOIN is only supported with merge-joinable or hash-joinable join conditions"))
}

/// What a name in FROM reads, and its columns
fn named(work: &mut Work, name: &Name) -> Result<(Reads, Vec<Column>), Error> {
    if let Some(found) = work.named(name)? {
        return Ok(found);
    }
    if let Some(system) = system(name) {
        let from = work.look_into(system)?.map_or(Reads::System(system), Reads::Query);
        return Ok((from, system.columns.clone()));
    }
    let table = work.table(name).map_err(|error| work.no_relation(name, error))?;
    if table.sequence.is_some() {
        work.require_sequence(&table, None)?;
    } else {
        work.require_columns(&table, "SELECT", &[])?;
    }
    let columns = columns_of(&table, work.number(&table));
    Ok(match &table.sequence {
        Some(_) if work.context.views.is_making() => {
            return Err(Error::unsupported("a view of a sequence").at(name.at));
        }
        Some(sequence) => (Reads::Values(vec![work.row_of(sequence).map(Exp::value).into()]), columns),
        None if table.view.is_some() => {
            if table.no_data && work.context.values.is_some() {
                return Err(Error::new("55000", format!("materialized view \"{}\" has not been populated", name.text))
                    .hint("Use the REFRESH MATERIALIZED VIEW command."));
            }
            let query = work.open(&table)?;
            let kinds = columns.into_iter().zip(&query.columns);
            let columns = kinds.map(|(column, own)| Column { kind: own.kind, ..column }).collect();
            if table.materialized { (Reads::Table(table), columns) } else { (Reads::Query(Box::new(query)), columns) }
        }
        None => (Reads::Table(table), columns),
    })
}

/// What an entry of FROM reads, with its own name and its columns
fn reads<'f>(work: &mut Work, from: &'f From, alias: Option<&Name>) -> Result<(&'f str, Reads, Vec<Column>), Error> {
    Ok(match from {
        From::Table(name) => {
            let (from, columns) = named(work, name)?;
            (&name.text, from, columns)
        }
        From::Call(call, is_counted) => {
            if let Some(system) = function(call).filter(|_| !is_counted) {
                let from = work.look_into(system)?.map_or(Reads::System(system), Reads::Query);
                let columns = system.columns.iter().map(|it| column(&it.name, it.kind)).collect();
                return Ok((&call.name.text, from, columns));
            }
            if on_json::record(&call.name).is_some() {
                let message = "a column definition list is required for functions returning \"record\"";
                return Err(Error::new("42601", message).at(call.name.at));
            }
            let mut calls = Binder::new(&[], work, FROM).calls(call)?;
            if let [it] = calls.as_slice()
                && let Exp::Call(Op::Rows, expressions) = &it.exp
                && let [Exp::Call(Op::System(Fact::PartitionTree(None)), args)] = expressions.as_slice()
            {
                let mut relation = args[0].clone();
                plain(&mut relation);
                let mut columns: Vec<_> = TREE_FIELDS.iter().map(|(name, kind)| column(name, *kind)).collect();
                columns.extend(is_counted.then(|| column("ordinality", Type::Int8)));
                return Ok((&call.name.text, Reads::PartitionTree(relation, *is_counted), columns));
            }
            // If there is only one column, an alias names it too, unless the function has a name for it.
            let name = &alias.filter(|_| calls.len() == 1).unwrap_or(&call.name).text;
            let own = on_json::columns(&call.name.text);
            let name_of = |at: usize| own.get(at).copied().unwrap_or(name);
            let mut columns: Vec<Column> = (0..).zip(&calls).map(|(at, it)| column(name_of(at), it.kind)).collect();
            columns.extend(is_counted.then(|| column("ordinality", Type::Int8)));
            calls.iter_mut().for_each(|it| plain(&mut it.exp));
            let calls = calls.into_iter().map(|it| it.exp).collect();
            (&call.name.text, Reads::Call(calls, *is_counted), columns)
        }
        From::Record(call, columns) => {
            let (mut value, fields) = Binder::new(&[], work, FROM).records(call, columns)?;
            plain(&mut value);
            let columns = columns.iter().map(|(name, kind)| column(&name.text, *kind)).collect();
            (&call.name.text, Reads::Records(value, fields), columns)
        }
        From::Query(select) | From::Lateral(select) => {
            let query = bind(work, select, false)?.0;
            let columns = query.columns.clone();
            ("unnamed_subquery", Reads::Query(Box::new(query)), columns)
        }
        From::Set(kind, is_all, selects) => {
            let (parts, columns) = set(work, *kind, *is_all, selects)?;
            // The name of the first one in PostgreSQL's messages
            ("unnamed_subquery", Reads::Set(*kind, *is_all, parts), columns)
        }
        From::Values(rows) => {
            let (rows, columns) = values(work, rows)?;
            ("*VALUES*", Reads::Values(rows), columns)
        }
        From::Joined(_) => return Err(internal("a join has no name of its own")),
    })
}

impl Tables {
    pub fn of(work: &mut Work, from: &[Join]) -> Result<Tables, Error> {
        let mut all = Tables::default();
        all.join(work, from)?;
        // A round of a recursive query has few rows as a rule. If it comes first, an index finds what goes with them.
        let is_round = |input: &Input| matches!(input.from, Reads::With(_, true));
        if let Some(at) = all.inputs.iter().position(is_round)
            && !all.inputs[..at].iter().any(|input| input.is_left)
        {
            all.bring(0, at, at + 1);
        }
        Ok(all)
    }

    /// Reads sources that are joined from left to right.
    fn join(&mut self, work: &mut Work, joins: &[Join]) -> Result<(), Error> {
        // JOIN binds more tightly than a comma, so each of them only knows what stands behind the last comma.
        let (mut names, mut start) = (0, 0);
        for (number, join) in joins.iter().enumerate() {
            if join.kind == JoinKind::Comma {
                (names, start) = (self.sources.len(), self.inputs.len());
            }
            let mut behind = joins[number + 1..].iter().take_while(|join| join.kind != JoinKind::Comma);
            let is_filled = matches!(join.kind, JoinKind::Left | JoinKind::Full)
                || behind.any(|join| matches!(join.kind, JoinKind::Right | JoinKind::Full));
            if join.kind == JoinKind::Right {
                self.nest(start)?;
            }
            let (side, at) = (self.sources.len(), self.inputs.len());
            let reason = is_filled.then_some("within an outer join");
            work.within(reason, |work| self.source(work, &join.source))?;
            self.sources[side..].iter_mut().for_each(|source| source.is_filled |= is_filled);
            check_names(&self.sources[..side], &self.sources[side..])?;
            if matches!(join.kind, JoinKind::Right | JoinKind::Full) {
                self.check_lateral(start, at)?;
            }
            match join.kind {
                JoinKind::Left | JoinKind::Full => self.nest(at)?,
                JoinKind::Right => self.bring(start, at, self.inputs.len()),
                _ => {}
            }
            let mut found = self.condition(work, join, names, side)?;
            if !matches!(join.kind, JoinKind::Left | JoinKind::Right | JoinKind::Full) {
                add(found, start, &self.inputs, &mut self.conditions);
                continue;
            }
            let last = self.inputs.len() - 1;
            self.inputs[last].is_left = true;
            found.iter_mut().for_each(|condition| (condition.level, condition.what) = (last, Use::Pair));
            if join.kind == JoinKind::Full {
                self.inputs[last].is_full = true;
                check_full(&found, self.inputs[last].first)?;
            }
            self.conditions.extend(found);
            if join.kind == JoinKind::Full && start > 0 {
                self.nest(start)?;
            }
        }
        Ok(())
    }

    /// What has to be true of the rows that a join puts together. The names from the first number on are its own, and
    /// those from the second one on its right side.
    fn condition(&mut self, work: &mut Work, join: &Join, names: usize, side: usize) -> Result<Vec<Condition>, Error> {
        let of = |sources: &[Source]| {
            sources.iter().flat_map(Source::seen).map(|column| column.name.clone()).collect::<Vec<String>>()
        };
        match &join.on {
            On::Nothing => Ok(Vec::new()),
            On::True(on) => {
                let mut binder = Binder::new(&self.sources, work, "JOIN conditions");
                binder.hidden = names;
                conditions(&mut binder, on, "JOIN/ON")
            }
            On::Using(columns, alias) => {
                let columns: Vec<String> = columns.iter().map(|name| name.text.clone()).collect();
                self.merge(work, join.kind, &columns, alias.as_ref(), [names, side])
            }
            On::Natural => {
                let (mut columns, right) = (of(&self.sources[names..side]), of(&self.sources[side..]));
                columns.retain(|name| right.contains(name));
                self.merge(work, join.kind, &columns, None, [names, side])
            }
        }
    }

    /// Makes one column of each two with the same name on both sides of a join, which come first from now on. Gives the
    /// conditions that they are equal.
    fn merge(
        &mut self,
        work: &mut Work,
        kind: JoinKind,
        names: &[String],
        alias: Option<&Name>,
        [first, side]: [usize; 2],
    ) -> Result<Vec<Condition>, Error> {
        let (left, right) = self.sources[first..].split_at_mut(side - first);
        let mut pairs = Vec::new();
        for (at, name) in names.iter().enumerate() {
            if names[..at].contains(name) {
                let message = format!("column name \"{name}\" appears more than once in USING clause");
                return Err(Error::new("42701", message));
            }
            pairs.push((name, shared(left, name, "left")?, shared(right, name, "right")?));
        }
        let (mut found, mut columns) = (Vec::new(), Vec::new());
        let shown = |it: &Typed| name_of(&self.sources[first..], &it.exp);
        let mut binder = Binder::new(&[], work, "");
        let unplaced = |error: Error| Error { at: None, ..error };
        for (name, left, right) in pairs {
            let text = format!("{} = {}", shown(&left), shown(&right));
            let is_equal = binder.binary(Binary::Equal, left.clone(), right.clone(), 0).map_err(unplaced)?;
            found.push(Condition::new(is_equal.exp, text));
            let kinds = (left.kind, right.kind);
            let (mut both, common) = binder.same_type(vec![left, right], "JOIN/USING").map_err(unplaced)?;
            // Of an inner join, PostgreSQL takes the one that it needn't convert.
            let is_right = kind == JoinKind::Right || kind == JoinKind::Inner && kinds.0 != common && kinds.1 == common;
            let exp = if kind == JoinKind::Full {
                // A chain of these joins needs only one COALESCE.
                let parts = |exp| if let Exp::Call(Op::Coalesce, parts) = exp { parts } else { vec![exp] };
                Exp::Call(Op::Coalesce, both.into_iter().flat_map(parts).collect())
            } else {
                both.swap_remove(is_right.into())
            };
            columns.push(Field::new(name.clone(), common, exp));
        }
        let merged =
            Source { name: alias.map_or(String::new(), |alias| alias.text.clone()), columns, ..Source::default() };
        check_names(&self.sources[first..], std::slice::from_ref(&merged))?;
        self.sources.insert(first, merged);
        Ok(found)
    }

    /// Makes one input of all from this one on: a query of its own that gives their columns.
    fn nest(&mut self, start: usize) -> Result<(), Error> {
        if self.inputs.len() < start + 2 {
            return Ok(());
        }
        let depth = 1 + self.inputs[start..].iter().map(|input| input.depth).max().unwrap_or(0);
        if depth > MOST_NESTS {
            return Err(Error::new("54001", "stack depth limit exceeded"));
        }
        let mut inputs = self.inputs.split_off(start);
        let first = inputs[0].first;
        inputs.iter_mut().for_each(|input| input.first -= first);
        let is_own = |condition: &Condition| condition.level >= start;
        let (mut own, others): (Vec<_>, Vec<_>) = mem::take(&mut self.conditions).into_iter().partition(is_own);
        self.conditions = others;
        // What its parts use from outside, the whole gets first.
        let mut args = Args::new();
        let mut inside = |exp: &mut Exp, at: usize| {
            *exp = exp.replace(&mut |part| match part {
                Exp::Column(column) if *column >= first => Some(Exp::Column(column - first)),
                Exp::Column(_) | Exp::Outer(_) => Some(handed(&mut args, part.clone(), at)),
                _ => None,
            });
        };
        inputs.iter_mut().flat_map(|input| &mut input.args).for_each(|(arg, at)| inside(arg, *at));
        for condition in &mut own {
            inside(&mut condition.exp, 0);
            condition.level -= start;
        }
        use_all(&mut inputs, &mut own);
        let kinds: Vec<Type> = inputs.iter().flat_map(|input| &input.kinds).copied().collect();
        let query = Query::of(inputs, own, &kinds);
        let mut nest = Input::new(Reads::Query(Box::new(query)), String::new(), first, kinds, args);
        nest.depth = depth;
        self.inputs.push(nest);
        Ok(())
    }

    /// Lets the inputs from `middle` to `end` be read before those from `begin` to `middle`.
    fn bring(&mut self, begin: usize, middle: usize, end: usize) {
        let first = |place: usize| match self.inputs.get(place) {
            Some(input) => input.first,
            None => self.width(),
        };
        let (levels, places) = ([begin, middle, end], [begin, middle, end].map(first));
        let change = |exp: &mut Exp| {
            *exp = exp.replace(&mut |part| match part {
                Exp::Column(at) => Some(Exp::Column(moved(*at, places))),
                _ => None,
            });
        };
        self.sources.iter_mut().flat_map(|source| &mut source.columns).for_each(|column| change(&mut column.exp));
        self.inputs.iter_mut().flat_map(|input| &mut input.args).for_each(|(arg, _)| change(arg));
        // One without columns begins where the next one does, so its place in a row doesn't say on which side it is.
        let (left, right) = self.inputs[begin..end].split_at_mut(middle - begin);
        left.iter_mut().for_each(|input| input.first += places[2] - places[1]);
        right.iter_mut().for_each(|input| input.first -= places[1] - places[0]);
        self.inputs[begin..end].rotate_left(middle - begin);
        for condition in &mut self.conditions {
            change(&mut condition.exp);
            // One of an outer join stays with that.
            if condition.what == Use::Pair {
                condition.level = moved(condition.level, levels);
            } else if (begin..end).contains(&condition.level) {
                condition.level = level(&condition.exp, &self.inputs).max(begin);
            }
        }
    }

    /// Refuses what the inputs from the second number on, which are the right side of a RIGHT or FULL JOIN, use of the
    /// left side, which begins at the first one.
    fn check_lateral(&self, start: usize, side: usize) -> Result<(), Error> {
        let left = self.inputs[start].first..self.inputs[side].first;
        let is_left = |part: &Exp| matches!(part, Exp::Column(at) if left.contains(at));
        let mut args = self.inputs[side..].iter().flat_map(|input| &input.args);
        let Some((exp, at)) = args.find_map(|(arg, at)| Some((arg.find(&is_left)?, *at))) else { return Ok(()) };
        let name = whose(&self.sources, exp).map_or("", |(source, _)| source.shown());
        Err(Error::new("42P10", format!("invalid reference to FROM-clause entry for table \"{name}\""))
            .detail("The combining JOIN type must be INNER or LEFT for a LATERAL reference.")
            .at(at))
    }

    /// How many columns all inputs have
    fn width(&self) -> usize {
        self.inputs.last().map_or(0, |last| last.first + last.kinds.len())
    }

    /// Looks up what an entry of FROM reads, and puts it behind the ones before it.
    fn source(&mut self, work: &mut Work, source: &ast::Source) -> Result<(), Error> {
        self.count += 1;
        if self.count > MOST_COLUMNS {
            return Err(Error::unsupported(format!("a query of more than {MOST_COLUMNS} tables")));
        }
        let ast::Source { from, alias, columns: names } = source;
        if let From::Joined(joins) = from {
            let start = self.sources.len();
            self.join(work, joins)?;
            return alias.as_ref().map_or(Ok(()), |alias| self.hide(start, alias, names));
        }
        // It has a scope of its own, which knows what it uses of the sources before it and of the queries around.
        let is_open = matches!(from, From::Lateral(_) | From::Call(..) | From::Record(..));
        let (mut scope, before) = (Scope::default(), mem::take(&mut self.sources));
        *if is_open { &mut scope.sources } else { &mut scope.barred } = before;
        let ((own, from, mut columns), scope) = work.scoped(scope, |work| reads(work, from, alias.as_ref()))?;
        self.sources = if is_open { scope.sources } else { scope.barred };
        let relation = match &source.from {
            From::Table(name) => Some(name),
            _ => None,
        };
        let (name, hidden) = match alias {
            Some(alias) => (&alias.text[..], relation.map(|name| name.text.clone())),
            None if relation.is_none() && matches!(from, Reads::Query(_)) => ("", Some(own.to_string())),
            None => (own, None),
        };
        rename(columns.iter_mut().map(|column| &mut column.name), names, || format!("table \"{name}\""))?;
        let key = if let Reads::Table(table) = &from { table.key().to_vec() } else { Vec::new() };
        let (first, kinds) = (self.width(), kinds_of(&columns));
        let columns = fields(columns, first);
        let is_value = matches!(&from, Reads::Call(calls, false) if calls.len() == 1);
        let mut source =
            Source { name: name.to_string(), hidden, schema: "".into(), is_filled: false, is_value, key, columns };
        if let Reads::Table(table) = &from {
            work.protect(table, &mut source)?;
        }
        if let Some(relation) = relation.filter(|_| !matches!(from, Reads::With(..))) {
            let resolved = work.sought(relation);
            let schema = if work.local_relation(relation).is_some() {
                "pg_temp"
            } else {
                system(relation).map_or_else(|| super::schema::of(&resolved), |system| system.names().0)
            };
            if alias.is_none() {
                source.schema = schema.to_string();
            }
            work.meet_views(relation, schema, &mut source, names.len());
        }
        let label = match from {
            Reads::Table(_)
            | Reads::System(_)
            | Reads::With(..)
            | Reads::Call(..)
            | Reads::PartitionTree(..)
            | Reads::Records(..) => labelled(own, name),
            _ => source.shown().to_string(),
        };
        self.inputs.push(Input::new(from, label, first, kinds, scope.args));
        self.sources.push(source);
        Ok(())
    }

    /// Puts one name in the place of those from this one on, as the alias of a join does.
    fn hide(&mut self, start: usize, alias: &Name, names: &[Name]) -> Result<(), Error> {
        let inside = &mut self.sources[start..];
        let mut columns: Vec<Field> = inside.iter().flat_map(Source::seen).cloned().collect();
        let what = || format!("join expression \"{}\"", alias.text);
        rename(columns.iter_mut().map(|column| &mut column.name), names, what)?;
        for source in inside {
            source.columns.iter_mut().for_each(|column| column.is_merged = true);
            if !source.name.is_empty() {
                source.hidden = Some(mem::take(&mut source.name));
            }
        }
        self.sources.insert(start, Source { name: alias.text.clone(), columns, ..Source::default() });
        Ok(())
    }
}
