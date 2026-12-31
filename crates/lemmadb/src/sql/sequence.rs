//! Sequences: what counts for `nextval`, for `serial` columns and for identities.
//!
//! A sequence has an entry in the catalog as a table has, with CREATE SEQUENCE as its text. The engine has a table without
//! rows for it, whose number is the key of its counter. Most columns that count do without. There the key is the number of
//! their own table with their place in it, and the name of the sequence follows from their names. It only gets an entry of
//! its own once somebody changes it or names it in a default.
//!
//! As in PostgreSQL, a ROLLBACK gives no number back. ALTER SEQUENCE goes on with another counter, so that a ROLLBACK
//! finds the old one as it was.

use super::ast::{Call, ColumnDef, Counting, CreateSequence, Expr, Identity, Name, Node};
use super::bind::{Binder, DEFAULTS, Typed};
use super::catalog::{Counter, SCHEMA, State, Table, row_named, text_at};
use super::define::{Draft, Entries, exists, free_name, no_relation, unplaced};
use super::eval::{Const, Exp, Op, internal, is_null};
use super::lex::clip;
use super::parse::{asks_sequence, relation_name};
use super::run::{Row, Work, column_of, failure, is_catalog};
use super::types::{Type, check_text};
use crate::{Answer, Error, Value};
use lemmadb_core::lemma_core::Outcome;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// How a sequence counts
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Range {
    kind: Type,
    by: i64,
    least: i64,
    most: i64,
    start: i64,
    cycles: bool,
}

#[derive(Clone, Debug)]
pub struct Sequence {
    pub name: String,
    /// The table whose entry in the catalog says that there is such a sequence. If it has its own, that is itself.
    pub table: String,
    pub counter: Counter,
    range: Range,
    /// The table and the column that it is dropped with, if it has an entry of its own
    pub owner: Option<(Name, Name)>,
}

/// The numbers that a session has got: the last one of each sequence, and which sequence was the latest
#[derive(Clone, Default)]
pub struct Given {
    numbers: HashMap<usize, i64>,
    latest: Option<(usize, String)>,
    /// A dropped sequence may come back on rollback.
    missing: bool,
}

/// What a function on sequences does
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ask {
    /// `nextval`
    Next,
    /// `currval`
    Current,
    /// `lastval`
    Last,
    /// `setval`
    Set,
}

/// When a part of a statement is worked out
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Phase {
    /// Before anything is written, and perhaps for more rows or fewer than in PostgreSQL. So no number is taken there.
    #[default]
    Before,
    /// Row by row, for the list of the query that the statement is about
    List,
    /// Row by row, for what is written
    Writes,
}

/// A sequence that a statement uses, or none for `lastval`, which can be about any
pub struct Asked {
    sequence: Option<Sequence>,
    phase: Phase,
    takes: bool,
}

/// Refuses an identity of any other type.
pub fn check_counts(kind: Type) -> Result<(), Error> {
    match kind {
        Type::Int2 | Type::Int4 | Type::Int8 => Ok(()),
        _ => Err(Error::new("22023", "identity column type must be smallint, integer, or bigint")),
    }
}

/// The least and the greatest number of a type
fn limits(kind: Type) -> (i64, i64) {
    match kind {
        Type::Int2 => (i16::MIN.into(), i16::MAX.into()),
        Type::Int4 => (i32::MIN.into(), i32::MAX.into()),
        _ => (i64::MIN, i64::MAX),
    }
}

impl Range {
    /// How a sequence of this type counts if nobody says more
    fn of(kind: Type, by: i64) -> Range {
        let (lowest, highest) = limits(kind);
        let (least, most) = if by > 0 { (1, highest) } else { (lowest, -1) };
        Range { kind, by, least, most, start: if by > 0 { least } else { most }, cycles: false }
    }

    /// Where it begins if nobody says that, and also where it begins again
    fn first(&self) -> i64 {
        if self.by > 0 { self.least } else { self.most }
    }

    /// What these options make of a sequence, or of a new one. The checks have PostgreSQL's order.
    fn told(old: Option<Range>, options: &[Counting]) -> Result<Range, Error> {
        let wrong = |message: String| Err(Error::new("22023", message));
        let (mut kind, mut by) = old.map_or((Type::Int8, 1), |old| (old.kind, old.by));
        for option in options {
            match *option {
                Counting::As(other) => kind = other,
                Counting::By(other) => by = other,
                _ => {}
            }
        }
        if !matches!(kind, Type::Int2 | Type::Int4 | Type::Int8) {
            return wrong("sequence type must be smallint, integer, or bigint".to_string());
        }
        if by == 0 {
            return wrong("INCREMENT must not be zero".to_string());
        }
        let (mut usual, (lowest, highest)) = (Range::of(kind, by), limits(kind));
        let mut new = Range { kind, by, ..old.unwrap_or(usual) };
        // AS carries an endpoint to the new type's limit even when NO MINVALUE or
        // NO MAXVALUE would ordinarily pick a different bound after a direction change.
        if let Some(old) = old
            && options.iter().any(|option| matches!(option, Counting::As(_)))
        {
            let ends = limits(old.kind);
            if old.least == ends.0 {
                usual.least = lowest;
                new.least = lowest;
            }
            if old.most == ends.1 {
                usual.most = highest;
                new.most = highest;
            }
        }
        let mut start = old.map(|old| old.start);
        for option in options {
            match *option {
                Counting::Least(least) => new.least = least.unwrap_or(usual.least),
                Counting::Most(most) => new.most = most.unwrap_or(usual.most),
                Counting::Cycles(cycles) => new.cycles = cycles,
                Counting::Start(number) => start = Some(number),
                _ => {}
            }
        }
        for (name, limit) in [("MAXVALUE", new.most), ("MINVALUE", new.least)] {
            if !(lowest..=highest).contains(&limit) {
                return wrong(format!("{name} ({limit}) is out of range for sequence data type {}", kind.name()));
            }
        }
        if new.least >= new.most {
            return wrong(format!("MINVALUE ({}) must be less than MAXVALUE ({})", new.least, new.most));
        }
        new.start = start.unwrap_or(new.first());
        new.check("START", new.start)?;
        if let Some(Counting::Cache(count)) = options.iter().find(|option| matches!(option, Counting::Cache(..=0))) {
            return wrong(format!("CACHE ({count}) must be greater than zero"));
        }
        Ok(new)
    }

    fn check(&self, what: &str, number: i64) -> Result<(), Error> {
        let limit = match number {
            _ if number < self.least => format!("less than MINVALUE ({})", self.least),
            _ if number > self.most => format!("greater than MAXVALUE ({})", self.most),
            _ => return Ok(()),
        };
        Err(Error::new("22023", format!("{what} value ({number}) cannot be {limit}")))
    }

    /// What `told` has to hear for the same again
    fn options(&self) -> Vec<Counting> {
        let usual = Range::of(self.kind, self.by);
        let all = [
            (self.kind != Type::Int8, Counting::As(self.kind)),
            (self.by != 1, Counting::By(self.by)),
            (self.least != usual.least, Counting::Least(Some(self.least))),
            (self.most != usual.most, Counting::Most(Some(self.most))),
            (self.start != self.first(), Counting::Start(self.start)),
            (self.cycles, Counting::Cycles(true)),
        ];
        all.into_iter().filter(|(is_told, _)| *is_told).map(|(_, option)| option).collect()
    }
}

/// What the options say about an owner, if they do
fn owner_in(options: &[Counting]) -> Option<Option<(Name, Name)>> {
    options.iter().find_map(|option| if let Counting::Owner(owner) = option { Some(owner.clone()) } else { None })
}

/// The number behind RESTART, or without one the first of all
fn restart_in(options: &[Counting], range: Range) -> Option<i64> {
    let number = |option: &Counting| {
        if let Counting::Restart(number) = option { Some(number.unwrap_or(range.start)) } else { None }
    };
    options.iter().find_map(number)
}

impl Sequence {
    /// Reads the definition from the catalog, where the number of its table in the engine stands beside it.
    pub fn read(create: &CreateSequence, number: usize) -> Result<Sequence, Error> {
        let (name, range) = (super::schema::physical(&create.name), Range::told(None, &create.options)?);
        let owner =
            owner_in(&create.options).flatten().map(|(name, col)| (Name::new(super::schema::physical(&name), 0), col));
        Ok(Sequence { table: name.clone(), name, counter: (number, 0), range, owner })
    }

    pub fn definition(&self) -> CreateSequence {
        let mut options = self.range.options();
        options.extend(
            self.owner
                .as_ref()
                .map(|(name, col)| Counting::Owner(Some((super::schema::stored(&name.text), col.clone())))),
        );
        CreateSequence { name: super::schema::stored(&self.name), if_not_exists: false, options }
    }

    /// Its type, its start, its step, its greatest and its least number, and whether it begins again after the last one
    pub fn range(&self) -> (Type, [i64; 4], bool) {
        let Range { kind, by, least, most, start, cycles } = self.range;
        (kind, [start, by, most, least], cycles)
    }

    /// The number that comes after this state
    fn next(&self, (next, is_fresh): State) -> Result<i64, Error> {
        let Range { by, least, most, cycles, .. } = self.range;
        // At the end of a bigint `next` has gone round, and this can't.
        let number = i128::from(next.wrapping_sub(by)) + i128::from(by);
        if is_fresh || (least.into()..=most.into()).contains(&number) {
            return Ok(next);
        }
        if cycles {
            return Ok(self.range.first());
        }
        let (what, end) = if by > 0 { ("maximum", most) } else { ("minimum", least) };
        let message = format!("nextval: reached {what} value of sequence \"{}\" ({end})", self.name);
        Err(Error::new("2200H", message))
    }
}

/// Sessions remember numbers by identity. Another connection may have reused
/// the old name by the time currval or lastval runs.
#[derive(Default)]
pub struct Identities {
    next: usize,
    by_counter: HashMap<Counter, usize>,
}

impl Identities {
    fn id(&mut self, counter: Counter) -> usize {
        *self.by_counter.entry(counter).or_insert_with(|| {
            self.next += 1;
            self.next
        })
    }

    pub fn follow(&mut self, old: Counter, new: Counter) {
        let id = self.id(old);
        self.by_counter.insert(new, id);
    }

    pub fn renumber(&self, numbers: &HashMap<usize, usize>) -> Self {
        let by_counter =
            self.by_counter.iter().filter_map(|(&(table, at), &id)| Some(((*numbers.get(&table)?, at), id))).collect();
        Self { next: self.next, by_counter }
    }
}

impl Table {
    /// What a query sees of a sequence
    pub fn of(sequence: Sequence) -> Table {
        let column = |(name, kind)| ColumnDef::new(Name::new(name, 0), kind);
        let columns = [("last_value", Type::Int8), ("log_cnt", Type::Int8), ("is_called", Type::Bool)].map(column);
        let (name, number) = (sequence.name.clone(), sequence.counter.0);
        Table { name, number, columns: columns.into(), sequence: Some(sequence), ..Table::default() }
    }

    /// The sequence behind a column that counts, if that has no entry of its own
    pub fn counting(&self, at: usize) -> Option<Sequence> {
        let (column, table) = (&self.columns[at], self.name.clone());
        let (name, range) = (column.sequence(&table)?.text, Range::of(column.kind, 1));
        Some(Sequence { name, table, counter: (self.number, at), range, owner: None })
    }

    /// What messages call its sort
    pub fn sorts(&self) -> &'static str {
        match self {
            Table { sequence: Some(_), .. } => "sequences",
            Table { view: Some(_), .. } => "views",
            _ => "tables",
        }
    }

    /// The places of its counters beside its number in the engine
    pub fn counters(&self) -> Vec<usize> {
        let columns = (0..self.columns.len()).filter(|at| self.counting(*at).is_some());
        if self.sequence.is_some() { vec![0] } else { columns.collect() }
    }

    /// The column whose sequence has this name but no entry
    pub fn counts_with(&self, name: &str) -> Option<usize> {
        (0..self.columns.len()).find(|at| self.counting(*at).is_some_and(|sequence| sequence.name == name))
    }

    /// The columns that take their numbers from this sequence, by their default or as an identity
    fn users(&self, sequence: &str) -> Vec<usize> {
        let (all, name) = (0..self.columns.len(), super::schema::qualified(sequence).to_string());
        let uses = |at: &usize| {
            let column = &self.columns[*at];
            let mut found = column.called() == Some(sequence);
            column.default.clone().iter_mut().for_each(|it| each_name(it, &mut |text| found |= *text == name));
            found
        };
        all.filter(uses).collect()
    }
}

impl ColumnDef {
    /// The name of the sequence behind it in a table of this name, if that has no entry of its own
    pub fn sequence(&self, table: &str) -> Option<Name> {
        let usual = || Name::new(free_name(table, &self.name.text, "seq", |_| false), 0);
        let is_so = self.identity.is_some() && self.options.is_empty();
        is_so.then(|| self.label.clone().unwrap_or_else(usual))
    }

    /// The sequence of an identity, if that has an entry of its own
    pub fn called(&self) -> Option<&str> {
        if let [Counting::Called(name)] = &self.options[..] { Some(&name.text) } else { None }
    }
}

/// `nextval` of this sequence, as a default
pub fn next_of(name: &str) -> Expr {
    let args = vec![Expr { at: 0, node: Node::Text(super::schema::qualified(name).to_string()) }];
    let call = Call::new(Name::new("nextval", 0), args);
    Expr { at: 0, node: Node::Call(Box::new(call)) }
}

/// Shows the names of sequences in a default to somebody who can change them.
pub(super) fn each_name(expr: &mut Expr, show: &mut dyn FnMut(&mut String)) {
    expr.each(&mut |part| {
        if let Node::Call(call) = &mut part.node
            && asks_sequence(&call.name.text)
            && let Some(Expr { node: Node::Text(text), .. }) = call.args.first_mut()
        {
            show(text);
        }
    });
}

/// PostgreSQL's detail where a relation is of the wrong sort
pub fn not_for(sort: &str) -> String {
    format!("This operation is not supported for {sort}.")
}

/// The error for something that isn't a sequence
pub fn not_sequence(name: &str) -> Error {
    Error::new("42809", format!("\"{name}\" is not a sequence"))
}

/// What statements ask of sequences
impl Work<'_> {
    /// Reading the sequence relation requires SELECT. Functions have their own rules.
    pub fn require_sequence(&self, table: &Table, ask: Option<Ask>) -> Result<(), Error> {
        let allowed = self.permitted(table, |grant| match ask {
            Some(Ask::Next) => matches!(grant.right, "USAGE" | "UPDATE"),
            Some(Ask::Set) => grant.right == "UPDATE",
            Some(Ask::Current | Ask::Last) => matches!(grant.right, "SELECT" | "USAGE"),
            None => grant.right == "SELECT",
        })?;
        if allowed {
            Ok(())
        } else {
            Err(Error::new("42501", format!("permission denied for sequence {}", super::schema::bare(&table.name))))
        }
    }

    fn sequence(&mut self, name: &Name, takes: bool) -> Result<Sequence, Error> {
        self.resolve_sequence(name, takes, None)
    }

    fn resolve_sequence(&mut self, name: &Name, takes: bool, ask: Option<Ask>) -> Result<Sequence, Error> {
        let takes = takes && !self.is_refused;
        let known = self.asked.iter().filter(|it| it.takes >= takes).filter_map(|it| it.sequence.as_ref());
        if (ask.is_none() || self.context.settings.borrow().selected_role().is_none())
            && let Some(known) = known.into_iter().find(|it| it.name == self.sought(name))
        {
            return Ok(known.clone());
        }
        let mut claimed = String::new();
        loop {
            let table = self.table(name)?;
            if let Some(ask) = ask {
                self.require_sequence(&table, Some(ask))?;
            }
            let sequence = table.sequence.clone().ok_or_else(|| not_sequence(&name.text))?;
            if !takes || sequence.table == claimed {
                return Ok(sequence);
            }
            // While this waits for whoever changes it, it can become another one.
            let now = self.claim(&sequence.table, false)?;
            if self.transaction.repeatable && sequence.table != sequence.name {
                self.check_implied(&sequence, &now)?;
            }
            claimed = sequence.table;
        }
    }

    /// Refuses a sequence without an entry of its own if its table, which has these rows in the catalog now, doesn't
    /// count with it any more. A snapshot goes on showing it, but by now its numbers come from another counter.
    fn check_implied(&self, sequence: &Sequence, now: &[(u64, Row)]) -> Result<(), Error> {
        let table = if now.is_empty() { None } else { Some(self.kept().read(now)?) };
        let is_same = table.is_some_and(|table| table.counts_with(&sequence.name).is_some());
        if is_same { Ok(()) } else { Err(failure(Outcome::Conflict)) }
    }

    /// The table with a column that counts with the sequence of this name, if that has no entry of its own
    pub fn implied(&self, name: &str) -> Option<Arc<Table>> {
        if !name.trim_end_matches(|last: char| last.is_ascii_digit()).ends_with("_seq") {
            return None;
        }
        let (db, xid, shown) =
            (self.turn.view(), self.transaction.xid, Name::new(super::schema::bare(name), 0).to_string());
        db.scan(xid, SCHEMA)?.iter().find_map(|(_, row)| {
            let table = text_at(row, 1);
            // The name begins with that of the table, of which the end can be cut off, or it is in the text.
            if !name.starts_with(clip(table, 20)) && !text_at(row, 4).contains(&shown) {
                return None;
            }
            let table = self.kept().table(db, xid, table).ok().flatten();
            table.filter(|table| table.counts_with(name).is_some())
        })
    }

    /// The place of a sequence among those that the statement uses. PostgreSQL works out one row after the other, and
    /// LemmaDB one part of a statement after the other. If two parts use the same sequence, that makes a difference.
    fn place(&mut self, sequence: Option<Sequence>, phase: Phase, takes: bool) -> Result<Value, Error> {
        let counter = |sequence: &Option<Sequence>| sequence.as_ref().map(|sequence| sequence.counter);
        let own = counter(&sequence);
        let is_shared = |it: &Asked| own.is_none() || it.sequence.is_none() || counter(&it.sequence) == own;
        if self.asked.iter().any(|it| it.phase != phase && (it.takes || takes) && is_shared(it)) {
            let what = "a sequence that counts in one part of a statement and is used in another";
            return Err(Error::unsupported(what));
        }
        let is_same = |it: &Asked| (counter(&it.sequence), it.phase, it.takes) == (own, phase, takes);
        let place = self.asked.iter().position(is_same).unwrap_or_else(|| {
            self.asked.push(Asked { sequence, phase, takes });
            self.asked.len() - 1
        });
        Ok(Value::Int(place as i64))
    }

    /// Lets the parts of the statement that use this sequence go on with it as it is now.
    pub fn goes_on(&mut self, sequence: &Sequence) {
        let all = self.asked.iter_mut().filter_map(|it| it.sequence.as_mut());
        all.filter(|it| it.name == sequence.name).for_each(|it| it.clone_from(sequence));
    }

    /// Whether the statement takes numbers. Then it can't share the engine, and has to write down how far it got.
    pub fn takes_numbers(&self) -> bool {
        self.asked.iter().any(|it| it.takes)
    }

    /// The next number for a column that counts
    pub fn next_number(&mut self, table: &Table, at: usize) -> Result<Exp, Error> {
        let sequence = match (table.counting(at), table.columns[at].called()) {
            (Some(sequence), _) => sequence,
            (None, Some(name)) => self.resolve_sequence(
                &Name::known(name),
                true,
                (!table.columns[at].is_identity()).then_some(Ask::Next),
            )?,
            _ => return Err(internal("a column counts without a sequence")),
        };
        if table.counting(at).is_some()
            && !table.columns[at].is_identity()
            && let Some(who) = self.context.settings.borrow().selected_role()
            && !self.owns_relation(table, who)?
        {
            return Ok(Exp::Failed(Box::new(Error::new(
                "42501",
                format!("permission denied for sequence {}", super::schema::bare(&sequence.name)),
            ))));
        }
        let (is_same, column) = (sequence.range.kind == table.columns[at].kind, &table.columns[at]);
        let place = Exp::value(self.place(Some(sequence), Phase::Writes, true)?);
        let next = Exp::Call(Op::Count(Ask::Next), vec![place]);
        if is_same {
            return Ok(next);
        }
        // Somebody has told it that it counts with another type.
        let next = Typed { exp: next, kind: Type::Int8, at: 0 };
        Binder::new(&[], self, DEFAULTS).assign(next, &column.name.text, column.kind, "")
    }

    fn last_sequence(&mut self, id: usize, name: &str) -> Result<Option<String>, Error> {
        if let Ok(table) = self.table(&Name::known(name))
            && let Some(seq) = &table.sequence
            && self.kept().identities.by_counter.get(&seq.counter) == Some(&id)
        {
            self.require_sequence(&table, Some(Ask::Last))?;
            return Ok(Some(name.to_owned()));
        }
        // Only search the catalog if the saved name no longer identifies this sequence.
        for table in self.relations("") {
            for at in table.counters() {
                if self.kept().identities.by_counter.get(&(table.number, at)) != Some(&id) {
                    continue;
                }
                if let Some(sequence) = table.sequence.clone().or_else(|| table.counting(at)) {
                    self.resolve_sequence(&Name::known(&sequence.name), false, Some(Ask::Last))?;
                    return Ok(Some(sequence.name));
                }
            }
        }
        Ok(None)
    }

    /// A function on a sequence, whose name has to be known by now. What no part of the statement can change is worked
    /// out here.
    pub fn ask_sequence(&mut self, ask: Ask, mut args: Vec<Exp>, phase: Phase, at: usize) -> Result<Exp, Error> {
        let takes = matches!(ask, Ask::Next | Ask::Set);
        if takes && phase == Phase::Before {
            let places =
                "They can stand in VALUES, SET and DEFAULT, and in the list of a query without ORDER BY and DISTINCT.";
            let hint = "Such a query can stand in FROM. Then the list around it can count.";
            return Err(Error::unsupported("nextval or setval in this place").detail(places).hint(hint));
        }
        let name = match args.first() {
            // The statement is only prepared.
            Some(name) if name.has(&|part| matches!(part, Exp::Param(_))) => {
                return Ok(Exp::Call(Op::Count(ask), args));
            }
            Some(Exp::Const(Const(Value::Null))) => return Ok(Exp::value(Value::Null)),
            Some(Exp::Const(Const(Value::Text(text)))) => Some(relation_name(check_text(text)?, at)?),
            Some(Exp::Failed(error)) => return Err(Error::clone(error)),
            Some(_) => return Err(Error::unsupported("the name of a sequence that comes from a row").at(at)),
            None => None,
        };
        let sequence = match &name {
            Some(name) => match self.resolve_sequence(name, takes, Some(ask)) {
                Ok(found) => Some(found),
                // An expression in a row the query never produces must not raise a permission error.
                Err(e) if e.code == "42501" => return Ok(Exp::Failed(Box::new(e))),
                Err(e) => return Err(e),
            },
            None => {
                if let Some((id, name)) = self.known.given.get_mut().latest.clone() {
                    match self.last_sequence(id, &name) {
                        Ok(current) => {
                            let given = self.known.given.get_mut();
                            given.missing = current.is_none();
                            if let Some(name) = current {
                                given.latest = Some((id, name));
                            }
                        }
                        Err(e) if e.code == "42501" => return Ok(Exp::Failed(Box::new(e))),
                        Err(e) => return Err(e),
                    }
                }
                None
            }
        };
        let place = self.place(sequence, phase, takes)?;
        if phase == Phase::Before && self.context.values.is_some() {
            return Ok(self.count(ask, &[place]).map_or_else(|error| Exp::Failed(Box::new(error)), Exp::value));
        }
        args.splice(..args.len().min(1), [Exp::value(place)]);
        Ok(Exp::Call(Op::Count(ask), args))
    }

    /// What such a function gives when a row asks for it. The first argument is the place that the sequence has got.
    pub fn count(&self, ask: Ask, args: &[Value]) -> Result<Value, Error> {
        if args.iter().any(is_null) {
            return Ok(Value::Null);
        }
        // EXPLAIN only shows how it would be done.
        if matches!(ask, Ask::Next | Ask::Set) && self.plan.borrow().is_none() {
            let what = if ask == Ask::Next { "nextval()" } else { "setval()" };
            self.context.settings.borrow().check_writes(what)?;
        }
        let [Value::Int(place), more @ ..] = args else { return Err(internal("a sequence has no place")) };
        let mut given = self.known.given.borrow_mut();
        let undefined = |what: &str| Error::new("55000", format!("{what} is not yet defined in this session"));
        let number = match (ask, &self.asked[*place as usize].sequence, more) {
            (Ask::Next, Some(sequence), []) => {
                // That none is left tells of the last one, and whoever has taken that may not have stored it yet.
                let is_over = |_: &Error| self.turn.rest_on(self.turn.end());
                let number = sequence.next(self.state(sequence)).inspect_err(is_over)?;
                let id = self.go_to(sequence.counter, (number.wrapping_add(sequence.range.by), false));
                given.numbers.insert(id, number);
                given.missing = false;
                if given.latest.as_ref().map(|it| it.0) != Some(id) {
                    given.latest = Some((id, sequence.name.clone()));
                }
                number
            }
            (Ask::Set, Some(Sequence { name, counter, range, .. }), [Value::Int(number), more @ ..]) => {
                if range.check("", *number).is_err() {
                    let what = format!("setval: value {number} is out of bounds for sequence \"{name}\"");
                    return Err(Error::new("22003", format!("{what} ({}..{})", range.least, range.most)));
                }
                if let [Value::Flag(false)] = more {
                    self.go_to(*counter, (*number, true));
                } else {
                    let id = self.go_to(*counter, (number.wrapping_add(range.by), false));
                    given.numbers.insert(id, *number);
                }
                *number
            }
            (Ask::Current, Some(Sequence { name, counter, .. }), []) => {
                let id = self.kept().identities.id(*counter);
                let name = super::schema::bare(name);
                *given.numbers.get(&id).ok_or_else(|| undefined(&format!("currval of sequence \"{name}\"")))?
            }
            _ => {
                let latest = given.latest.as_ref().filter(|_| !given.missing).and_then(|(id, _)| given.numbers.get(id));
                *latest.ok_or_else(|| undefined("lastval"))?
            }
        };
        Ok(Value::Int(number))
    }

    fn state(&self, sequence: &Sequence) -> State {
        let state = self.kept().state(self.turn.view(), self.transaction.xid, sequence.counter);
        state.unwrap_or((sequence.range.start, true))
    }

    /// Moves a counter, and those that it has come from in this transaction, since a ROLLBACK goes back to them.
    fn go_to(&self, mut counter: Counter, state: State) -> usize {
        let mut kept = self.kept();
        let id = kept.identities.id(counter);
        kept.count(counter, state);
        while let Some((_, old)) = self.transaction.moved.iter().find(|(new, _)| *new == counter) {
            kept.count(*old, state);
            counter = *old;
        }
        id
    }

    /// The row that a query of a sequence gives. PostgreSQL has a number for itself in `log_cnt`, and here that is 0.
    pub fn row_of(&self, sequence: &Sequence) -> [Value; 3] {
        self.turn.rest_on(self.turn.end());
        let (next, is_fresh) = self.state(sequence);
        let last = if is_fresh { next } else { next.wrapping_sub(sequence.range.by) };
        [Value::Int(last), Value::Int(0), Value::Flag(!is_fresh)]
    }

    /// Does something that takes numbers, and gives them all back.
    pub fn undone<T>(&mut self, work: impl FnOnce(&mut Self) -> T) -> T {
        let kept = self.kept();
        let before = (kept.counters.clone(), kept.counted.clone(), self.known.given.clone());
        drop(kept);
        let done = work(self);
        let mut kept = self.kept();
        (kept.counters, kept.counted, self.known.given) = before;
        done
    }
}

/// CREATE SEQUENCE, ALTER SEQUENCE, and what becomes of sequences when others change
impl Work<'_> {
    pub fn create_sequence(&mut self, create: &CreateSequence) -> Result<Answer, Error> {
        let create = &CreateSequence { name: self.for_create(&create.name)?, ..create.clone() };
        if !self.is_there(&create.name, create.if_not_exists)? {
            let owner = self.owner(owner_in(&create.options).flatten())?;
            self.new_sequence(&create.name.text, owner, &create.options)?;
        }
        self.tagged("CREATE SEQUENCE")
    }

    /// Makes a sequence with an entry of its own.
    pub fn new_sequence(&mut self, name: &str, owner: Option<(Name, Name)>, options: &[Counting]) -> Result<(), Error> {
        let range = Range::told(None, options)?;
        let first = restart_in(options, range).unwrap_or(range.start);
        range.check("RESTART", first)?;
        let (name, table) = (name.to_string(), name.to_string());
        self.put_sequence(
            Vec::new(),
            Sequence { name, table, counter: (SCHEMA, 0), range, owner },
            (first, true),
            self.creator(),
        )?;
        Ok(())
    }

    /// Writes the definition of a sequence in the place of these rows, with a new counter that begins like this.
    fn put_sequence(
        &mut self,
        old: Entries,
        sequence: Sequence,
        state: State,
        creator: Option<String>,
    ) -> Result<Counter, Error> {
        if let Some((table, _)) = &sequence.owner
            && super::schema::of(&table.text) != super::schema::of(&sequence.name)
        {
            return Err(Error::new("55000", "sequence must be in same schema as table it is linked to"));
        }
        let mut table = Table::of(sequence.clone());
        if old.is_empty() {
            table.owner = creator;
        } else {
            let previous = self.kept().read(&old)?;
            table.owner = previous.owner.clone();
            table.grants = previous.grants.clone();
        }
        self.make(&mut table)?;
        let sequence = Sequence { counter: (table.number, 0), ..sequence };
        if state != (sequence.range.start, true) {
            self.go_to(sequence.counter, state);
        }
        self.write_definition(old, &table)?;
        self.goes_on(&sequence);
        Ok(sequence.counter)
    }

    /// The owner that a sequence gets, with its names as the catalog has them
    fn owner(&mut self, owner: Option<(Name, Name)>) -> Result<Option<(Name, Name)>, Error> {
        let Some((table, column)) = owner else { return Ok(None) };
        // Until this transaction ends, nobody can rename or drop the table.
        self.claim(&self.sought(&table), false)?;
        let found = self.table(&table).map_err(unplaced)?;
        if found.number == SCHEMA {
            return Err(is_catalog(&found.name));
        }
        if found.sequence.is_some() {
            let error = Error::new("42809", format!("sequence cannot be owned by relation \"{}\"", found.name));
            return Err(error.detail(not_for("sequences")));
        }
        self.require_owner(&found)?;
        column_of(&found, &column).map_err(unplaced)?;
        Ok(Some((Name::new(&found.name, 0), Name::new(column.text, 0))))
    }

    /// The table and the column of the identity that has this sequence, if there is one
    fn identity(&mut self, sequence: &Sequence) -> Option<(String, String)> {
        let (table, column) = sequence.owner.as_ref()?;
        let table = self.table(&Name::known(&table.text)).ok()?;
        let at = table.column(&column.text)?;
        (table.columns[at].called()? == sequence.name).then(|| (table.name.clone(), column.text.clone()))
    }

    /// Refuses to drop a sequence that an identity can't be without.
    pub fn check_unlinked(&mut self, name: &str) -> Result<(), Error> {
        let sequence = self.sequence(&Name::known(name), false)?;
        let Some((table, column)) = self.identity(&sequence) else { return Ok(()) };
        let what = format!("column {column} of table {}", self.described(&table));
        let message = format!("cannot drop sequence {} because {what} requires it", self.described(name));
        Err(Error::new("2BP01", message).hint(format!("You can drop {what} instead.")))
    }

    /// ALTER SEQUENCE for one that follows its table
    pub fn tell(&mut self, name: &str, options: &[Counting]) -> Result<(), Error> {
        let Some((table, entries)) = self.close(name)? else { return Ok(()) };
        table.sequence.as_ref().map_or(Ok(()), |sequence| self.alter_sequence(sequence, entries, options))
    }

    /// ALTER SEQUENCE with options
    pub fn alter_sequence(&mut self, old: &Sequence, entries: Entries, options: &[Counting]) -> Result<(), Error> {
        let range = Range::told(Some(old.range), options)?;
        let (next, is_fresh) = self.state(old);
        let restart = restart_in(options, range);
        let last = restart.unwrap_or(if is_fresh { next } else { next.wrapping_sub(old.range.by) });
        range.check("RESTART", last)?;
        let is_fresh = is_fresh || restart.is_some();
        let state = if is_fresh { (last, true) } else { (last.wrapping_add(range.by), false) };
        let owner = match owner_in(options) {
            Some(owner) => {
                if let Some((table, _)) = self.identity(old) {
                    let detail = format!("Sequence \"{}\" is linked to table \"{table}\".", old.name);
                    return Err(Error::new("0A000", "cannot change ownership of identity sequence").detail(detail));
                }
                self.owner(owner)?
            }
            None => old.owner.clone(),
        };
        let counter = self.put_sequence(entries, Sequence { range, owner, ..old.clone() }, state, None)?;
        self.kept().identities.follow(old.counter, counter);
        if options.iter().all(|option| matches!(option, Counting::Owner(_))) {
            // It counts as before, so a ROLLBACK doesn't change that.
            self.transaction.moved.push((counter, old.counter));
        }
        Ok(())
    }

    /// Gives the sequence behind a column an entry of its own, from where on it can change without the table.
    pub fn unfold(&mut self, table: &mut Table, at: usize) -> Result<(), Error> {
        let Some(sequence) = table.counting(at) else { return Ok(()) };
        let name = sequence.name.clone();
        let owner = Some((Name::new(&table.name, 0), table.columns[at].name.clone()));
        // Its counter is where the catalog has the column, and a DROP COLUMN in the same statement can have given that
        // another place by now. A new column has none yet, and only that has asked for its numbers.
        let is_new = self.asked.iter().any(|it| it.takes && it.sequence.as_ref().is_some_and(|it| it.name == name));
        let old = if is_new { None } else { self.implied(&name) };
        let old = old.and_then(|old| old.counting(old.counts_with(&name)?));
        let state = old.as_ref().map_or((sequence.range.start, true), |old| self.state(old));
        let counter = self.put_sequence(Vec::new(), Sequence { owner, ..sequence }, state, table.owner.clone())?;
        if let Some(old) = old {
            self.kept().identities.follow(old.counter, counter);
            self.transaction.moved.push((counter, old.counter));
        }
        let column = &mut table.columns[at];
        column.label = None;
        match column.identity.take_if(|identity| *identity == Identity::Serial) {
            Some(_) => column.default = Some(next_of(&name)),
            None => column.options = vec![Counting::Called(Name::new(name, 0))],
        }
        Ok(())
    }

    /// The same for the sequence with this name, if it is one that has no entry. It can't be one of the table that is
    /// `changing`, whose new definition doesn't have it any more.
    pub fn unfold_named(&mut self, name: &str, changing: &str) -> Result<(), Error> {
        if row_named(self.turn.view(), self.transaction.xid, name).is_some() {
            return Ok(());
        }
        let table = |work: &mut Self| Ok(work.implied(name).iter().map(|table| table.name.clone()).collect());
        let Some(table) = self.close_each(table)?.pop() else { return Ok(()) };
        if table == changing {
            return Err(no_relation(name));
        }
        let Some((old, entries)) = self.close(&table)? else { return Ok(()) };
        let mut draft = Draft::of(&old);
        if let Some(at) = old.counts_with(name) {
            self.unfold(&mut draft.table, at)?;
        }
        self.put(&old, entries, draft)
    }

    /// Checks the default of a column. Sequences that it names get an entry, and it has their names as the catalog has
    /// them, so that they can be found.
    pub fn settle_default(&mut self, table: &mut Table, at: usize) -> Result<(), Error> {
        let mut names = Vec::new();
        if let Some(default) = &mut table.columns[at].default {
            each_name(default, &mut |text| names.extend(relation_name(text, 0)));
        }
        for name in &mut names {
            *name = Name::new(self.sought(name), name.at);
        }
        for Name { text: name, .. } in &names {
            match table.counts_with(name) {
                Some(at) => self.unfold(table, at)?,
                None => self.unfold_named(name, &table.name)?,
            }
        }
        self.new_default(table, at)?;
        if let Some(default) = &mut table.columns[at].default {
            let mut names = names.iter().map(|name| super::schema::qualified(&name.text).to_string());
            each_name(default, &mut |text| *text = names.next().unwrap_or_default());
        }
        Ok(())
    }

    /// Lets the sequences of a table follow when it or a column of it gets another name. Those without an entry keep
    /// their names, as in PostgreSQL.
    pub fn follow(&mut self, old: &Table, new: &mut Table) -> Result<(), Error> {
        for at in 0..new.columns.len() {
            if let Some(Sequence { name, .. }) = old.counting(at) {
                new.columns[at].label = None;
                let is_usual = new.counting(at).is_some_and(|sequence| sequence.name == name);
                new.columns[at].label = (!is_usual).then(|| Name::new(name, 0));
            }
        }
        for name in self.close_owned(&old.name, None)? {
            let Some((sequence, entries)) = self.close(&name)? else { continue };
            let mut sequence = Table::clone(&sequence);
            if let Some(Sequence { owner: Some((table, column)), .. }) = &mut sequence.sequence {
                table.text.clone_from(&new.name);
                let at = old.column(&column.text);
                *column = at.map_or(column.clone(), |at| new.columns[at].name.clone());
            }
            self.write_definition(entries, &sequence)?;
        }
        Ok(())
    }

    /// Gives a sequence another name, and lets all that use it follow.
    pub fn rename_sequence(&mut self, old: &Table, entries: Entries, new: &str) -> Result<(), Error> {
        if self.is_taken(&Table::default(), new) {
            return Err(exists(new));
        }
        let mut table = Table { name: new.to_string(), ..old.clone() };
        if let Some(sequence) = &mut table.sequence {
            sequence.name = new.to_string();
        }
        self.write_definition(entries, &table)?;
        let name = super::schema::qualified(&old.name).to_string();
        self.change_users(&old.name, "", |column| {
            column.options.iter_mut().for_each(|option| *option = Counting::Called(Name::new(new, 0)));
            let mut rename = |text: &mut String| {
                if *text == name {
                    *text = super::schema::qualified(new).to_string();
                }
            };
            column.default.iter_mut().for_each(|default| each_name(default, &mut rename));
        })
    }

    /// Changes each column that takes its numbers from this sequence, except in one table.
    fn change_users(&mut self, sequence: &str, except: &str, change: impl Fn(&mut ColumnDef)) -> Result<(), Error> {
        let users = |work: &mut Self| {
            let others = work.relations("").into_iter().filter(|table| table.name != except);
            Ok(others.filter(|table| !table.users(sequence).is_empty()).map(|table| table.name.clone()).collect())
        };
        for name in self.close_each(users)? {
            let Some((old, entries)) = self.close(&name)? else { continue };
            let mut draft = Draft::of(&old);
            old.users(sequence).into_iter().for_each(|at| change(&mut draft.table.columns[at]));
            self.put(&old, entries, draft)?;
        }
        Ok(())
    }

    /// The tables, sequences and views in the catalog whose text begins like this
    pub fn relations(&mut self, begins: &str) -> Vec<Arc<Table>> {
        let (db, xid) = (self.turn.view(), self.transaction.xid);
        let rows = db.scan(xid, SCHEMA).unwrap_or_default();
        let tables = rows.iter().filter(|(_, row)| text_at(row, 0) == "table" && text_at(row, 4).starts_with(begins));
        // One that a newer version has written can't be read, and nobody can change it either.
        tables.filter_map(|(_, row)| self.kept().table(db, xid, text_at(row, 1)).ok().flatten()).collect()
    }

    /// The names of the sequences with an entry that are dropped with a table, or with one column of it
    pub fn owned(&mut self, table: &str, column: Option<&str>) -> Vec<String> {
        let is_owned = |it: &Sequence| {
            it.owner
                .as_ref()
                .is_some_and(|(own, at)| own.text == table && column.is_none_or(|column| at.text == column))
        };
        let all = self.relations("CREATE SEQUENCE").into_iter().filter_map(|it| it.sequence.clone());
        all.filter(is_owned).map(|sequence| sequence.name).collect()
    }

    /// The same, once nobody else can change these sequences
    pub fn close_owned(&mut self, table: &str, column: Option<&str>) -> Result<Vec<String>, Error> {
        self.close_each(|work| Ok(work.owned(table, column)))
    }

    /// The names of all sequences that are dropped with some table
    pub fn owned_sequences(&mut self) -> HashSet<String> {
        let all = self.relations("CREATE SEQUENCE").into_iter().filter_map(|it| it.sequence.clone());
        all.filter(|sequence| sequence.owner.is_some()).map(|sequence| sequence.name).collect()
    }

    /// Drops sequences. Defaults that use them go with CASCADE, as do these views, each of which has what it rests on beside
    /// it. Otherwise there is an error, which says `what` can't be dropped and why. A table that is changing has its new
    /// definition only in `draft`.
    pub fn drop_sequences(
        &mut self,
        what: &str,
        gone: &[String],
        views: Vec<(String, String)>,
        cascades: bool,
        draft: &mut Table,
    ) -> Result<(), Error> {
        for name in gone {
            let entries = self.close(name)?.map_or(Vec::new(), |(_, entries)| entries);
            entries.into_iter().try_for_each(|(id, _)| self.drop_entry(id))?;
        }
        let mut lost = Vec::new();
        for name in gone.iter().rev() {
            let others = self.relations("");
            for table in others.iter().map(|table| if table.name == draft.name { &*draft } else { table }) {
                for at in table.users(name) {
                    let column = &table.columns[at].name.text;
                    let default = format!("default value for column {column} of table {}", self.described(&table.name));
                    lost.push((default, format!("sequence {}", self.described(name))));
                }
            }
        }
        lost.extend(views);
        self.report_dependencies(what, &lost, cascades)?;
        for name in gone {
            draft.users(name).into_iter().for_each(|at| draft.columns[at].default = None);
            self.change_users(name, &draft.name, |column| column.default = None)?;
        }
        Ok(())
    }

    pub(super) fn report_dependencies(
        &mut self,
        what: &str,
        lost: &[(String, String)],
        cascades: bool,
    ) -> Result<(), Error> {
        if !cascades && !lost.is_empty() {
            let details: Vec<String> = lost.iter().map(|(it, on)| format!("{it} depends on {on}")).collect();
            let error = Error::new("2BP01", format!("cannot drop {what}")).detail(details.join("\n"));
            return Err(error.hint("Use DROP ... CASCADE to drop the dependent objects too."));
        }
        let lost: Vec<String> = lost.iter().map(|(it, _)| format!("drop cascades to {it}")).collect();
        self.notices.extend(match &lost[..] {
            [] => None,
            [only] => Some(Error::new("00000", only)),
            all => {
                let count = format!("drop cascades to {} other objects", all.len());
                Some(Error::new("00000", count).detail(all.join("\n")))
            }
        });
        Ok(())
    }
}
