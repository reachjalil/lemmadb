//! WITH: queries that have a name, and those that go on with their own rows.
//!
//! Such a query runs when its rows are first asked for. They stay until the statement ends, so that everybody reads the
//! same ones. A recursive query makes them in rounds: the first one has the rows of all parts of its UNION but the last,
//! which then runs over the rows of the round before, until there are no new ones. No round is made before somebody
//! needs it, so a LIMIT ends a recursion that would go on for ever.

use super::ast::{From, Name, Named, Select, SetKind, With};
use super::eval::{Exp, internal};
use super::run::{Row, Work};
use super::select::{self, Part, Query, Reads, bytes_of, rename, same, under};
use super::types::Type;
use crate::{Column, Error, Value};
use lemmadb_core::lemma_row::copy_row;
use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::{mem, ptr};

/// A query of a WITH while names are settled
pub struct WithQuery {
    name: Name,
    /// Its place among those of the whole statement
    number: usize,
    is_recursive: bool,
    /// The parts of its UNION, by which `select::set` knows it, if it can use itself
    parts: *const Select,
    names: Vec<Name>,
    columns: Vec<Column>,
    state: State,
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    /// Its text comes later.
    Later,
    /// It can't use itself where its text is being read, for this reason.
    Barred(&'static str),
    /// It can.
    Open,
    Ready,
}

const NO_UNION: &str = "outside of a UNION";
const FIRST: &str = "within its non-recursive term";
const TWICE: &str = "more than once";
const IN_WITH: &str = "within a WITH inside of it";

/// The rows of a query of a WITH, and what makes them
pub struct Rounds {
    name: String,
    first: Vec<Part>,
    /// What makes all rounds but the first, if the query is recursive
    next: Option<Part>,
    /// The types of its columns, if it is a recursive UNION that gives each row only once
    distinct: Option<Vec<Type>>,
    /// The rows that it has given, for that
    given: RefCell<HashSet<Option<Vec<u8>>>>,
    made: RefCell<Vec<Rc<[Row]>>>,
    /// What EXPLAIN shows of its parts
    steps: RefCell<Vec<String>>,
}

impl Rounds {
    /// What EXPLAIN shows, which is nothing if it never ran
    pub fn lines(&self) -> Vec<String> {
        let mut steps = self.steps.take();
        if steps.is_empty() {
            return steps;
        }
        if self.next.is_some() {
            steps = ["Recursive Union".to_string()].into_iter().chain(steps).collect();
        }
        let steps = under(steps).map(|line| format!("  {line}"));
        [format!("  CTE {}", self.name)].into_iter().chain(steps).collect()
    }
}

impl Work<'_> {
    pub fn name_returning(&mut self, name: &Name, columns: &[Column]) -> usize {
        let mut all = self.queries.with.borrow_mut();
        let number = all.len();
        self.context.with.push(WithQuery {
            name: name.clone(),
            number,
            is_recursive: false,
            parts: ptr::null(),
            names: Vec::new(),
            columns: columns.to_vec(),
            state: State::Ready,
        });
        all.push(Some(Rc::new(rounds(name, Vec::new()))));
        number
    }

    pub fn keep_returning(&self, number: usize, rows: Vec<Row>) -> Result<(), Error> {
        let all = self.queries.with.borrow();
        let it = all[number].as_ref().ok_or_else(|| internal("missing WITH result"))?;
        for row in &rows {
            self.makes(bytes_of(row))?;
        }
        it.made.replace(vec![Rc::from(rows)]);
        Ok(())
    }

    /// Settles the queries of a WITH, one after the other. From then on, FROM finds them by their names.
    pub fn name_queries(&mut self, with: &With) -> Result<(), Error> {
        let (first, mut names) = (self.context.with.len(), HashSet::new());
        for Named { name, columns, query } in &with.queries {
            if !names.insert(&name.text) {
                let message = format!("WITH query name \"{}\" specified more than once", name.text);
                return Err(Error::new("42712", message).at(name.at));
            }
            let parts = match query.body() {
                Some(From::Set(SetKind::Union, _, selects)) if with.is_recursive => selects.as_ptr(),
                _ => ptr::null(),
            };
            let mut all = self.queries.with.borrow_mut();
            let (name, names, number) = (name.clone(), columns.clone(), all.len());
            let (is_recursive, columns, state) = (with.is_recursive, Vec::new(), State::Later);
            self.context.with.push(WithQuery { name, number, is_recursive, parts, names, columns, state });
            all.push(None);
        }
        for (place, it) in (first..).zip(&with.queries) {
            let known = &mut self.context.with[place];
            if with.is_recursive {
                known.state = State::Barred(if known.parts.is_null() { NO_UNION } else { FIRST });
            }
            let before = (self.context.outside, self.context.barred);
            (self.context.outside, self.context.barred) = (self.context.around.len(), (place, IN_WITH));
            let mut query = select::bind(self, &it.query, false)?.0;
            (self.context.outside, self.context.barred) = before;
            let known = &mut self.context.with[place];
            let labels = query.columns.iter_mut().map(|column| &mut column.name);
            rename(labels, &it.columns, || title(&it.name)).map_err(|error| error.at(it.name.at))?;
            let own = mem::replace(&mut known.columns, query.columns.clone());
            let is_used = known.state == State::Barred(TWICE);
            known.state = State::Ready;
            let rounds = if is_used { recursive(it, query, &own)? } else { rounds(&it.name, vec![Part::of(query)]) };
            self.queries.with.borrow_mut()[known.number] = Some(Rc::new(rounds));
        }
        Ok(())
    }

    /// Lets a recursive query use itself in the last part of its UNION, once the parts before it have settled its
    /// columns.
    pub fn opens(&mut self, parts: &[Select], columns: Vec<Column>) -> Result<(), Error> {
        let Some(it) = self.context.with.iter_mut().find(|it| ptr::eq(it.parts, parts.as_ptr())) else { return Ok(()) };
        (it.columns, it.state) = (columns, State::Open);
        for column in it.columns.iter_mut().filter(|column| column.kind == Type::Unknown) {
            column.kind = Type::Text;
        }
        let labels = it.columns.iter_mut().map(|column| &mut column.name);
        rename(labels, &it.names, || title(&it.name)).map_err(|error| error.at(it.name.at))
    }

    /// Reads a part of a query where no recursive query around it can use itself, if there is a reason for that.
    pub fn within<T>(&mut self, reason: Option<&'static str>, read: impl FnOnce(&mut Self) -> T) -> T {
        let before = self.context.barred;
        if let Some(reason) = reason {
            self.context.barred = (self.context.with.len(), reason);
        }
        let found = read(self);
        self.context.barred = before;
        found
    }

    /// What a name in FROM reads if it is one of a WITH, and its columns
    pub fn named(&mut self, name: &Name) -> Result<Option<(Reads, Vec<Column>)>, Error> {
        let is_seen = |it: &WithQuery| it.name == *name && (it.is_recursive || it.state == State::Ready);
        let Some(place) = self.context.with.iter().rposition(is_seen) else { return Ok(None) };
        let (count, around) = self.context.barred;
        let it = &mut self.context.with[place];
        let reason = match it.state {
            State::Ready => return Ok(Some((Reads::With(it.number, false), it.columns.clone()))),
            State::Later => return Err(Error::unsupported("a WITH query that uses a later one").at(name.at)),
            State::Barred(NO_UNION) => NO_UNION,
            _ if place < count => around,
            State::Barred(reason) => reason,
            State::Open => {
                it.state = State::Barred(TWICE);
                return Ok(Some((Reads::With(it.number, true), it.columns.clone())));
            }
        };
        if reason == IN_WITH {
            return Err(Error::unsupported("a recursive query that a WITH inside of it uses").at(name.at));
        }
        Err(if reason == NO_UNION {
            let form = "does not have the form non-recursive-term UNION [ALL] recursive-term";
            Error::new("42P19", format!("recursive query \"{}\" {form}", name.text)).at(it.name.at)
        } else {
            let message = format!("recursive reference to query \"{}\" must not appear {reason}", name.text);
            Error::new("42P19", message).at(name.at)
        })
    }

    /// The error for a table that isn't there, if it is about a query of a WITH that can't be used yet
    pub fn no_relation(&self, name: &Name, error: Error) -> Error {
        if !self.context.with.iter().any(|it| it.name == *name) {
            return error;
        }
        let what = format!("There is a WITH item named \"{}\", but it cannot be referenced", name.text);
        error
            .detail(format!("{what} from this part of the query."))
            .hint("Use WITH RECURSIVE, or re-order the WITH items to remove forward references.")
    }

    /// The rows of a query of a WITH that meet these conditions, up to so many. With `is_last`, these are only the ones
    /// of its last round.
    pub fn read_with(&self, at: usize, is_last: bool, conditions: &[Exp], most: usize) -> Result<Vec<Row>, Error> {
        let it = self.queries.with.borrow()[at].clone().ok_or_else(|| internal("a WITH query is missing"))?;
        let mut number = if is_last { it.made.borrow().len() - 1 } else { 0 };
        let mut rows = Vec::new();
        while let Some(round) = self.round(&it, number)? {
            for row in self.kept_rows(round.iter(), |row| *row, conditions, most - rows.len())? {
                self.makes(bytes_of(row))?;
                rows.push(copy_row(row));
            }
            if is_last || rows.len() >= most {
                break;
            }
            number += 1;
        }
        Ok(rows)
    }

    /// The rows of one round, which is made if it is the next one. There is none behind an empty one.
    fn round(&self, it: &Rounds, number: usize) -> Result<Option<Rc<[Row]>>, Error> {
        if let Some(round) = it.made.borrow().get(number) {
            return Ok(Some(round.clone()));
        }
        let parts = match it.made.borrow().last() {
            None => &it.first[..],
            Some(last) if last.is_empty() => &[],
            Some(_) => it.next.as_slice(),
        };
        if parts.is_empty() {
            return Ok(None);
        }
        let (steps, before) = (self.steps(), self.queries.made.get());
        let mut rows = Vec::new();
        for part in parts {
            for row in self.part(part)? {
                let mut bytes = bytes_of(&row);
                if let Some(kinds) = &it.distinct {
                    let key = same(&row, kinds);
                    bytes += size_of_val(&key) + key.as_ref().map_or(0, Vec::len);
                    if !it.given.borrow_mut().insert(key) {
                        continue;
                    }
                }
                self.keep(bytes)?;
                rows.push(row);
            }
            // Each later round goes the same way as the second one.
            if let Some(steps) = self.steps().filter(|_| number < 2) {
                let steps = if it.next.is_some() { under(steps).collect() } else { steps };
                it.steps.borrow_mut().extend(steps);
            }
        }
        if steps.is_some() {
            self.plan.replace(steps);
        }
        self.queries.made.set(before);
        // A round without rows takes memory too.
        self.keep(size_of::<Row>() + size_of::<Value>())?;
        let round: Rc<[Row]> = rows.into();
        it.made.borrow_mut().push(round.clone());
        Ok(Some(round))
    }
}

fn title(name: &Name) -> String {
    format!("WITH query \"{}\"", name.text)
}

fn rounds(name: &Name, first: Vec<Part>) -> Rounds {
    let (given, made, steps) = (RefCell::default(), RefCell::default(), RefCell::default());
    Rounds { name: name.text.clone(), first, next: None, distinct: None, given, made, steps }
}

/// A recursive query, which had these columns where it uses itself. The last part of its UNION makes the next rows.
fn recursive(it: &Named, query: Query, own: &[Column]) -> Result<Rounds, Error> {
    let order = it.query.order.first().map(|order| &order.expr);
    let clauses = [("ORDER BY", order), ("OFFSET", it.query.offset.as_ref()), ("LIMIT", it.query.limit.as_ref())];
    if let Some((clause, Some(expr))) = clauses.into_iter().find(|(_, expr)| expr.is_some()) {
        return Err(Error::new("0A000", format!("{clause} in a recursive query is not implemented")).at(expr.at));
    }
    let kinds: Vec<Type> = query.columns.iter().map(|column| column.kind).collect();
    let (is_all, mut parts) = query.into_parts().ok_or_else(|| internal("a recursive query has no parts"))?;
    if let Some(at) = (0..own.len()).find(|at| own[*at].kind != kinds[*at]) {
        let what = format!("recursive query \"{}\" column {} has type {}", it.name.text, at + 1, own[at].kind);
        let message = format!("{what} in non-recursive term but type {} overall", kinds[at]);
        let hint = "Cast the output of the non-recursive term to the correct type.";
        return Err(Error::new("42804", message).hint(hint).at(parts[0].places[at]));
    }
    let next = parts.pop();
    Ok(Rounds { next, distinct: (!is_all).then_some(kinds), ..rounds(&it.name, parts) })
}
