//! What a statement does, once it has the engine and a transaction in it.
//!
//! First its names and types are settled, which is all that `prepare` needs. Then it reads all that it has
//! to know, and only then it writes, so it never sees its own changes. If another transaction is in the way
//! of a write, it waits, and then looks again at the row, which may have changed in the meantime.

mod merge;

use super::ast::{self, Assign, Check, CreateTableAs, Expr, Identity, Item, LockWait, Locking, Name, Rows, Statement};
use super::bind::rows::ALONE;
use super::bind::{ARGUMENTS, Binder, CHECKS, Context, DEFAULTS, Source, fields};
use super::catalog::{Counter, Dated, Index, Kept, Known, SCHEMA_NAME, Table, number_at, rows_of, write_counters};
use super::eval::{Exp, Op, internal, is_null, is_setting, is_true};
use super::from::shown_as;
use super::locks::Locks;
use super::print::quoted_name;
use super::select::{self, Condition, Query, columns_of, labelled, outputs, passes, under};
use super::sequence::{Asked, Phase};
use super::subquery::{Queries, Stage, Sub};
use super::system::{self, Listing};
use super::triggers::Event;
use super::types::{Style, Type};
use crate::store::{Limits, Store, Turn};
use crate::tables::{Mode, RowAction};
use crate::{Answer, Column, Error, Value};
use lemmadb_core::lemma_core::rowlock::RowMode;
use lemmadb_core::lemma_core::{Db, Outcome};
use lemmadb_core::lemma_row::{compare_rows, copy_row, copy_value};
use lemmadb_core::lemma_wal::MAX_PAYLOAD;
use std::cell::RefCell;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, MutexGuard, PoisonError};
use std::time::Instant;

pub type Row = Vec<Value>;

/// Indexes, foreign keys and old database files share a single representation for both zeros.
pub(super) fn stored_zeros(table: &Table, row: &mut [Value]) {
    for (column, value) in table.columns.iter().zip(row) {
        if column.kind.is_float() && matches!(value, Value::Int(-1)) {
            *value = Value::Int(0);
        }
    }
}

/// Sorts a list as its own `sort_by` does. The compiler makes that one anew for each type and each order, 5 to 20 kB
/// every time. Here it sorts places, so that it is there once.
pub fn sort<T>(list: &mut Vec<T>, order: impl Fn(&T, &T) -> Ordering) {
    let mut places: Vec<usize> = (0..list.len()).collect();
    let by_place: &dyn Fn(&usize, &usize) -> Ordering = &|one, other| order(&list[*one], &list[*other]);
    places.sort_by(by_place);
    let mut old: Vec<Option<T>> = std::mem::take(list).into_iter().map(Some).collect();
    list.extend(places.into_iter().filter_map(|place| old[place].take()));
}

/// Puts values for columns into the order of the table, in which most statements have them already.
fn in_order(fills: &mut Vec<(usize, Exp)>) {
    if !fills.is_sorted_by_key(|(column, _)| *column) {
        sort(fills, |(one, _), (other, _)| one.cmp(other));
    }
}

/// A transaction of the engine, and what its session has to know about it.
#[derive(Clone)]
pub struct Transaction {
    pub xid: u64,
    pub repeatable: bool,
    /// How many rows it has written, also only to try them, and numbers of sequences, so that the store knows when to
    /// clean up
    pub written: usize,
    /// How many bytes they need in the log
    size: usize,
    /// The engine's numbers of the tables whose definition it has written. Nobody else can change that before it ends.
    pub made: Vec<usize>,
    /// Rows updated here, plus inserted and deleted children for repeatable reads.
    pub own_children: HashSet<(usize, u64)>,
    pub(super) constraints: super::foreign::Constraints,
    /// COPY writes each row in a separate step and fires its queued triggers at the end.
    pub(super) after_rows: Vec<super::triggers::After>,
    pub(super) after_bytes: usize,
    pub new_labels: HashSet<(u64, String)>,
    pub new_enums: HashSet<u64>,
    /// The counters that it has moved to a new table, each with the one before. That one moves along.
    pub moved: Vec<(Counter, Counter)>,
    /// Whether it has claimed a table, so that nobody can drop that before it ends
    pub claims: bool,
    /// A private transaction, a session between snapshots, or no locks for a standalone read.
    pub locks_as: Option<u64>,
    /// Where the log ended when it took the snapshot that it keeps, or `u64::MAX` if it keeps none
    pub sees: u64,
    /// Whether it has changed a definition
    pub defines: bool,
    /// Rewrites in order, so a lock follows even a table replaced twice before commit.
    pub replacements: Vec<(usize, usize)>,
    /// The tables as it sees them, if others see something else
    listing: Option<Dated>,
    /// Where the log ended after its last number of a sequence. They are stored with its end, whatever that is.
    pub numbers: u64,
}

impl Transaction {
    pub fn new(xid: u64, repeatable: bool) -> Transaction {
        let (made, moved, sees) = (Vec::new(), Vec::new(), u64::MAX);
        Transaction {
            xid,
            repeatable,
            written: 0,
            size: 0,
            made,
            own_children: HashSet::new(),
            constraints: Default::default(),
            new_labels: HashSet::new(),
            after_rows: Vec::new(),
            after_bytes: 0,
            new_enums: HashSet::new(),
            moved,
            claims: false,
            locks_as: None,
            sees,
            defines: false,
            replacements: Vec::new(),
            listing: None,
            numbers: 0,
        }
    }

    /// Whether the next statement of the session needs this one. READ COMMITTED looks at everything anew for each
    /// statement, so after one that only reads a new transaction does as well.
    pub fn is_needed(&self) -> bool {
        self.repeatable || self.claims || self.written > 0 || self.constraints.has_modes() || self.constraints.pending()
    }

    /// Begins one in the engine.
    pub fn begin(turn: &mut Turn, repeatable: bool) -> Transaction {
        let sees = if repeatable { turn.end() } else { u64::MAX };
        let xid = turn.begin(repeatable);
        Transaction { sees, locks_as: Some(xid), ..Transaction::new(xid, repeatable) }
    }

    pub fn view(&self) -> (u64, u64) {
        (self.xid, self.sees)
    }

    /// When a definition was changed last, as a position, if this one sees all of them as that has left them
    pub fn definitions(&self, turn: &Turn) -> Option<u64> {
        turn.definitions(self.view()).filter(|_| !self.defines)
    }
}

/// A place in a transaction, and what that was then
#[derive(Clone)]
pub struct Place {
    at: (u64, u64),
    then: Transaction,
}

impl Place {
    /// Where a transaction is now, if it can go on
    pub fn of(transaction: &Transaction, turn: &mut Turn) -> Option<Place> {
        Some(Place { at: turn.mark(transaction.xid)?, then: transaction.clone() })
    }

    /// Takes back all that the transaction has done since. The numbers that it took stay taken.
    pub fn go_back(&self, transaction: &Transaction, turn: &mut Turn) -> Result<Transaction, Error> {
        match turn.go_back(transaction.xid, self.at, transaction.written - self.then.written) {
            Outcome::Done => Ok(Transaction { numbers: transaction.numbers, ..self.then.clone() }),
            refused => Err(failure(refused)),
        }
    }
}

/// How many bytes the log needs for a row that is gone: what was done, the table and the row's number
pub const GONE: usize = 17;

/// How many bytes the log needs for a row that is written, as the engine encodes it
pub fn size_in_log(row: &[Value]) -> usize {
    // What was done, the table, the row's number and its length. Then a version, the number of columns, and a bit for
    // each column.
    let head = 25 + 3 + row.len().div_ceil(8);
    let size = |value: &Value| match value {
        Value::Null => 0,
        Value::Flag(_) => 2,
        Value::Int(_) => 9,
        // Its length is written with seven bits in each byte.
        Value::Text(bytes) => 2 + bytes.len().max(1).ilog2() as usize / 7 + bytes.len(),
    };
    head + row.iter().map(size).sum::<usize>()
}

/// A transaction is one commit in the log, and that has its limit.
pub fn too_large() -> Error {
    Error::new("54000", "a transaction can't write more than 64 MiB in LemmaDB").hint("Use several transactions.")
}

/// A statement at work.
pub struct Work<'a> {
    pub turn: Turn<'a>,
    pub store: &'a Store,
    /// The tables that the session knows
    pub known: Known,
    pub transaction: Transaction,
    pub context: Context,
    pub limits: Limits,
    /// Since when it has been waiting to write one row
    since: Option<Instant>,
    /// Whether this is the only statement of its transaction, which ends with it
    pub is_alone: bool,
    /// Only resolving the types and names reported by PREPARE. No executable plan is kept.
    pub describing: bool,
    /// Whether it has waited, so that rows may have changed since it read them
    waited: bool,
    pub notices: Vec<Error>,
    /// The sequences that it uses
    pub asked: Vec<Asked>,
    /// Whether it writes rows in a transaction that may only read, so that it ends once its names are settled
    pub is_refused: bool,
    pub locks: Locks,
    /// What EXPLAIN shows, if this is for one
    pub plan: RefCell<Option<Vec<String>>>,
    /// Its subqueries, with PostgreSQL's word for each
    pub subplans: RefCell<Vec<(&'static str, Rc<Sub>)>>,
    pub queries: Queries,
    /// All tables, once a part of the statement has asked for them
    pub listing: Option<Arc<Listing>>,
    /// Only this statement can see the temporary entries. Never put them in the shared listing.
    pub local_listing: std::cell::OnceCell<Listing>,
    pub changes: Vec<super::foreign::Changed>,
}

/// A statement whose names and types are settled.
pub enum Ready<'q> {
    Query(Box<Query>),
    Insert(Insert),
    Change(Change),
    Merge(Box<merge::Merge>),
    Returning(Box<Ready<'q>>, usize, Box<Query>),
    CreateTableAs(&'q CreateTableAs, Box<Query>),
    Explain(Box<Ready<'q>>, Vec<Column>),
    /// One that has no expressions to settle
    Other(&'q Statement),
}

/// What every row of a table has to meet
struct Rules {
    table: Arc<Table>,
    view_check: Option<(String, Vec<Condition>)>,
    checks: Vec<Exp>,
    before: Vec<super::triggers::Before>,
    updated: Vec<String>,
    domains: Vec<(usize, super::domains::Rule)>,
}

/// Columns that a statement gives a value to, and what they get, in the order in which PostgreSQL works that out
type Set = Vec<(usize, Exp)>;

/// The columns of the answer, and what they show of each row
type Returning = Option<(Vec<Column>, Vec<Exp>)>;

/// A row that is written, if RETURNING asks for it. Otherwise it only counts, and there can be a million of them.
fn shown(returning: &Returning, row: Row) -> Row {
    if returning.is_some() { row } else { Row::new() }
}

pub struct Insert {
    rules: Rules,
    through_view: bool,
    rows: Supply,
    /// What the columns get for which a row has nothing of its own
    fills: Set,
    conflict: Option<Conflict>,
    returning: Returning,
    /// Whether it has subqueries that depend on its rows
    asks: bool,
}

/// The new rows
enum Supply {
    Values(Vec<Set>),
    /// Those of a query, whose columns the fills use
    Query(Box<Query>),
}

struct Conflict {
    parents: Vec<String>,
    /// Both partial and full indexes can match the same target. An empty list means all unique indexes.
    indexes: Vec<usize>,
    /// Whether no index has the columns that it names. That is only an error once the statement runs.
    is_lost: bool,
    /// DO UPDATE with its condition, over the row that is there and the new one behind it
    update: Option<(Set, Option<Exp>)>,
}

impl Conflict {
    /// Whether a row that has the same key in this index is what ON CONFLICT is about
    fn is_about(&self, index: &Index) -> bool {
        index.unique
            && if self.parents.is_empty() {
                self.indexes.is_empty() || self.indexes.contains(&index.number)
            } else {
                index.parent.as_ref().is_some_and(|name| self.parents.contains(name))
            }
    }
}

/// What a new row has of its own, the row that the rest comes from, and what they give, if that is known by now
type New<'i> = (&'i [(usize, Exp)], Row, Option<Result<Row, Error>>);

/// The number of a row that is there, the row, and what becomes of it, if that is known by now
type Found = (u64, Row, Option<Result<Row, Error>>);

/// UPDATE or DELETE
pub struct Change {
    joined: Option<(Arc<Table>, String)>,
    rules: Rules,
    /// What EXPLAIN calls the table
    label: String,
    conditions: Vec<Condition>,
    /// `None` for DELETE
    set: Option<Set>,
    returning: Returning,
    /// Whether it has subqueries that depend on its rows
    asks: bool,
}

impl Ready<'_> {
    /// What PostgreSQL calls a statement that writes rows. One that only defines something comes to
    /// [`Statement::definition`] before.
    fn writes(&self) -> Option<&'static str> {
        match self {
            Ready::Returning(change, ..) => change.writes(),
            Ready::Insert(_) => Some("INSERT"),
            Ready::Merge(_) => Some("MERGE"),
            Ready::Change(change) => Some(if change.set.is_some() { "UPDATE" } else { "DELETE" }),
            Ready::CreateTableAs(..) => Some("CREATE TABLE AS"),
            Ready::Query(query) => query.locking.as_ref().map(|lock| match lock.mode {
                RowMode::Update => "SELECT FOR UPDATE",
                RowMode::NoKeyUpdate => "SELECT FOR NO KEY UPDATE",
                RowMode::Share => "SELECT FOR SHARE",
                RowMode::KeyShare => "SELECT FOR KEY SHARE",
            }),
            Ready::Explain(..) | Ready::Other(_) => None,
        }
    }

    /// The columns of the answer, or `None` if there are no rows in it
    pub fn columns(&self) -> Option<&[Column]> {
        match self {
            Ready::Query(query) | Ready::Returning(_, _, query) => Some(&query.columns),
            Ready::Explain(_, columns) => Some(columns),
            Ready::Insert(Insert { returning, .. }) | Ready::Change(Change { returning, .. }) => {
                returning.as_ref().map(|(columns, _)| &columns[..])
            }
            Ready::Merge(merge) => merge.returning.as_ref().map(|(columns, _)| &columns[..]),
            Ready::CreateTableAs(..) | Ready::Other(_) => None,
        }
    }
}

/// PostgreSQL's error for what the engine refuses. The transaction is over by then.
pub fn failure(outcome: Outcome) -> Error {
    match outcome {
        Outcome::Deadlock => Error::new("40P01", "deadlock detected"),
        Outcome::Conflict => Error::new("40001", "could not serialize access due to concurrent update"),
        other => internal(&format!("the engine refused a call with {other:?}")),
    }
}

/// The error for a table that isn't there
fn no_relation(name: &Name) -> Error {
    let error = if system::is_missing(name) {
        Error::unsupported(format!("the catalog table {}", name.shown()))
    } else if system::system(name).is_some() {
        is_catalog(&name.text)
    } else {
        Error::new("42P01", format!("relation \"{}\" does not exist", name.shown()))
    };
    error.at(name.at)
}

/// The error for a statement that would change the catalog itself
pub fn is_catalog(name: &str) -> Error {
    Error::new("42501", format!("permission denied: \"{name}\" is a system catalog"))
}

impl Table {
    pub(super) fn keeps_keys(&self, old: &[Value], new: &[Value]) -> bool {
        self.indexes.iter().filter(|index| index.unique).all(|index| {
            index.includes(old) == index.includes(new)
                && index.parts().iter().all(|&at| self.columns[at].kind.compare(&old[at], &new[at]) == 1)
        })
    }
}

fn null_key(index: &Index, row: &[Value]) -> bool {
    index.nulls_equal && index.parts().iter().any(|at| is_null(&row[*at]))
}

/// The rows of a unique index that have the key of this row, other than the row itself
fn holder(db: &Db, xid: u64, table: &Table, index: &Index, row: &[Value], own: Option<u64>) -> Option<(u64, Row)> {
    if !index.includes(row) {
        return None;
    }
    let key = table.parts_of(index, row);
    if null_key(index, row) {
        return db.scan(xid, table.number)?.into_iter().find(|(id, other)| {
            if Some(*id) == own || !index.includes(other) {
                return false;
            }
            let candidate = table.parts_of(index, other);
            compare_rows(&candidate, &key) == 1
        });
    }
    let key = table.tree_key(index, key);
    let rows = db.index_scan(xid, table.number, index.number, &key).filter(|_| index.unique)?;
    rows.into_iter().find(|(id, _)| Some(*id) != own)
}

/// A row with the keys of these indexes and no other. A NULL is never in the way.
fn only_keys(indexes: &[&Index], row: &[Value]) -> Row {
    let is_key = |column| {
        indexes
            .iter()
            .any(|index| index.parts().contains(&column) || index.key.tests().iter().any(|(at, _)| *at == column))
    };
    (0..row.len()).map(|column| if is_key(column) { copy_value(&row[column]) } else { Value::Null }).collect()
}

/// `(a, b)=(1, x)`, for the detail of an error about a key
pub fn key_text(table: &Table, columns: &[usize], row: &[Value], style: Style) -> String {
    let names: Vec<String> = columns.iter().map(|column| quoted_name(&table.columns[*column].name.text)).collect();
    let show = |column: &usize| table.columns[*column].kind.print_in(&row[*column], style).unwrap_or("null".into());
    let values: Vec<String> = columns.iter().map(show).collect();
    format!("({})=({})", names.join(", "), values.join(", "))
}

impl Index {
    pub(super) fn detail(&self, table: &Table, row: &[Value], style: Style) -> String {
        if !matches!(self.key, ast::IndexKey::Expression(..)) {
            return key_text(table, self.parts(), row, style);
        }
        let names = (0..self.parts().len()).map(|i| self.column_sql(table, i)).collect::<Vec<_>>();
        let value = |(i, &at): (usize, &usize)| {
            match self.key.function(i) {
                Some(function) => function.result().print_in(&function.apply(&row[at]), style),
                None => table.columns[at].kind.print_in(&row[at], style),
            }
            .unwrap_or("null".into())
        };
        let values = self.parts().iter().enumerate().map(value).collect::<Vec<_>>();
        format!("({})=({})", names.join(", "), values.join(", "))
    }
}

pub(super) fn duplicate(table: &Table, index: &Index, row: &[Value], style: Style) -> Error {
    if index.exclusion {
        let shown = index.detail(table, row, style);
        return Error::new(
            "23P01",
            format!("conflicting key value violates exclusion constraint \"{}\"", super::schema::bare(&index.name)),
        )
        .detail(format!("Key {shown} conflicts with existing key {shown}."))
        .constraint(&table.name, &index.name);
    }
    Error::new(
        "23505",
        format!("duplicate key value violates unique constraint \"{}\"", super::schema::bare(&index.name)),
    )
    .detail(format!("Key {} already exists.", index.detail(table, row, style)))
    .constraint(&table.name, &index.name)
}

impl Rules {
    /// Checks a row before it goes into the table.
    fn check(&self, row: &[Value], work: &Work) -> Result<(), Error> {
        let table = &self.table;
        let relation = || table.route(row, work).map(|t| &t.name);
        for (at, rule) in &self.domains {
            rule.check(&row[*at], work)?;
        }
        let refuse = |code, message| self.refuse(row, work, code, message);
        for (column, value) in table.columns.iter().zip(row) {
            if column.not_null && is_null(value) {
                let relation = relation()?;
                let what = format!("null value in column \"{}\" of relation \"{}\"", column.name.text, relation);
                let error = refuse("23502", format!("{what} violates not-null constraint"));
                return Err(error.column(relation, &column.name.text));
            }
        }
        for (check, exp) in table.checks.iter().zip(&self.checks) {
            // NULL is fine, and only a plain no isn't.
            if let Value::Flag(false) = exp.eval(row, work)? {
                let relation = relation()?;
                let what = format!("new row for relation \"{relation}\"");
                let error = refuse("23514", format!("{what} violates check constraint \"{}\"", check.name.text));
                return Err(error.constraint(relation, &check.name.text));
            }
        }
        Ok(())
    }

    fn refuse(&self, row: &[Value], work: &Work, code: &'static str, message: String) -> Error {
        let table = &self.table;
        let show =
            |(column, value): (&ast::ColumnDef, &Value)| clipped(column.kind.print_in(value, work.context.style.get()));
        let error = Error::new(code, message);
        let columns = table.columns.iter().zip(row);
        if work.require(table, "SELECT").is_ok() {
            let values: Vec<String> = columns.map(show).collect();
            return error.detail(format!("Failing row contains ({}).", values.join(", ")));
        }
        let mut names = Vec::new();
        let mut values = Vec::new();
        for (at, (column, value)) in columns.enumerate() {
            if work.require_columns(table, "SELECT", &[at]).is_ok() {
                names.push(column.name.text.clone());
                values.push(show((column, value)));
            }
        }
        if names.is_empty() {
            return error;
        }
        error.detail(format!("Failing row contains ({}) = ({}).", names.join(", "), values.join(", ")))
    }

    /// A view checks the final row after the base table has enforced its unique indexes.
    fn check_view(&self, row: &[Value], work: &Work) -> Result<(), Error> {
        if let Some((name, conditions)) = &self.view_check
            && !passes(conditions, row, work)?
        {
            return Err(self.refuse(row, work, "44000", format!("new row violates check option for view \"{name}\"")));
        }
        Ok(())
    }
}

/// A value in the detail of an error, with at most 64 bytes of it, as in PostgreSQL
pub(super) fn clipped(text: Option<String>) -> String {
    let Some(mut text) = text else { return "null".to_string() };
    if text.len() > 64 {
        text.truncate((0..=64).rev().find(|end| text.is_char_boundary(*end)).unwrap_or(0));
        text.push_str("...");
    }
    text
}

impl<'a> Work<'a> {
    pub fn new(
        store: &'a Store,
        turn: Turn<'a>,
        (transaction, known): (Transaction, Known),
        context: Context,
        limits: Limits,
        is_alone: bool,
    ) -> Work<'a> {
        Work {
            turn,
            store,
            known,
            transaction,
            context,
            limits,
            since: None,
            is_alone,
            waited: false,
            notices: Vec::new(),
            asked: Vec::new(),
            is_refused: false,
            describing: false,
            locks: Locks::default(),
            plan: RefCell::default(),
            subplans: RefCell::default(),
            queries: Queries::default(),
            changes: Vec::new(),
            listing: None,
            local_listing: std::cell::OnceCell::new(),
        }
    }

    /// What the sessions share. Nobody may keep this while it waits, since the others need it too.
    pub fn kept(&self) -> MutexGuard<'a, Kept> {
        self.store.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The table with this name, for a statement that reads it
    pub fn table(&mut self, name: &Name) -> Result<Arc<Table>, Error> {
        if (!self.context.views.is_reading() || name.is_in("pg_temp"))
            && let Some(table) = self.local_relation(name)
        {
            return Ok(table);
        }
        loop {
            let table = self.read_table(name)?;
            if self.transaction.locks_as.is_none() || table.sequence.is_some() {
                return Ok(table);
            }
            let mut waited = self.lock_number(&table, Mode::Read, false)?;
            for child in &table.children {
                waited |= self.lock_number(child, Mode::Read, false)?;
            }
            if !waited {
                return Ok(table);
            }
        }
    }

    pub(super) fn require_schema_usage(&self, name: &Name) -> Result<(), Error> {
        if let Some(schema) = &name.schema
            && let Some(who) = self.context.settings.borrow().selected_role()
            && self.has_schema(schema)
            && !self.schema_access(schema, who)
        {
            return Err(Error::new("42501", format!("permission denied for schema {schema}")).at(name.at));
        }
        Ok(())
    }

    fn read_table(&mut self, name: &Name) -> Result<Arc<Table>, Error> {
        self.require_schema_usage(name)?;
        let resolved = self.sought(name);
        let sought = resolved.as_str();
        self.turn.read_definition(self.transaction.view());
        let last = self.transaction.definitions(&self.turn);
        if let Some(table) = last.and_then(|last| self.known.since(last).get(sought)) {
            return Ok(table.clone());
        }
        let found = self.kept().table(self.turn.view(), self.transaction.xid, sought)?;
        let implied = |work: &mut Self| {
            let table = work.implied(sought)?;
            table.counting(table.counts_with(sought)?).map(|sequence| {
                let mut owned = Table::of(sequence);
                owned.owner = table.owner.clone();
                Arc::new(owned)
            })
        };
        let table = found.or_else(|| implied(self)).ok_or_else(|| {
            if self.is_composite(sought) {
                Error::new("42809", format!("cannot open relation \"{}\"", name.text))
                    .detail("This operation is not supported for composite types.")
                    .at(name.at)
            } else {
                no_relation(name)
            }
        })?;
        if name.text != SCHEMA_NAME {
            self.settle(false)?;
        }
        let table = self.with_children(table, false)?;
        if let Some(last) = last {
            self.known.since(last).insert(sought.to_string(), table.clone());
        }
        Ok(table)
    }

    /// Lists the tables, which has to come before anything asks PostgreSQL's catalog.
    pub fn list(&mut self) {
        if self.listing.is_some() {
            return;
        }
        let view = self.transaction.view();
        self.turn.read_definition(view);
        let (last, is_common) = (self.store.defined(), self.is_common());
        let is_current = |(at, _): &Dated| *at == last;
        let own = if is_common { &self.known.listing } else { &self.transaction.listing };
        self.listing = own.clone().filter(is_current).map(|it| it.1);
        if self.listing.is_none() {
            let shared = self.kept().listing.clone().filter(|it| is_common && is_current(it));
            let listing = shared.map(|it| it.1);
            self.keep_listing(listing.unwrap_or_else(|| self.kept().list(self.turn.view(), view.0)));
        }
    }

    /// Keeps a listing for this statement and for all others that see the same definitions.
    pub fn keep_listing(&mut self, listing: Arc<Listing>) {
        let dated = Some((self.store.defined(), listing.clone()));
        self.listing = Some(listing);
        if self.is_common() {
            self.kept().listing.clone_from(&dated);
            self.known.listing = dated;
        } else {
            self.transaction.listing = dated;
        }
    }

    /// Whether the transaction sees the definitions as the last change has left them, as everybody else does
    fn is_common(&self) -> bool {
        self.transaction.definitions(&self.turn).is_some()
    }

    /// Comes before each use of a table. See [`Seat::settle`](crate::databases::Seat::settle).
    pub fn settle(&mut self, closes: bool) -> Result<(), Error> {
        self.notices.extend(self.context.login.settle(closes)?);
        Ok(())
    }

    /// Serialize definitions with changes to their catalog dependencies.
    pub fn guard_objects(&mut self) -> Result<(), Error> {
        self.transaction.claims = true;
        while self.turn.claim(
            self.transaction.xid,
            super::catalog::SCHEMA,
            Mode::Close,
            &self.limits,
            &mut self.since,
        )? {}
        self.since = None;
        if self.turn.changed_after(self.transaction.sees) {
            return Err(failure(Outcome::Conflict));
        }
        Ok(())
    }

    /// The rows of the catalog for the table with this name, once this transaction may write to it, or if it
    /// `closes` the table, once nobody else does. That holds until it ends. There are none without such a table.
    pub fn claim(&mut self, name: &str, closes: bool) -> Result<Vec<(u64, Row)>, Error> {
        self.claim_mode(name, if closes { Mode::Close } else { Mode::WRITE })
    }

    pub fn claim_mode(&mut self, name: &str, mode: Mode) -> Result<Vec<(u64, Row)>, Error> {
        let closes = matches!(mode, Mode::Close | Mode::Build | Mode::Reindex | Mode::Change);
        loop {
            let rows = self.defined(name)?;
            let Some((_, first)) = rows.first() else { return Ok(rows) };
            self.settle(closes)?;
            let (xid, number) = (self.transaction.xid, number_at(first, 3));
            self.transaction.claims = true;
            // The engine omits NULL keys. Hold writers out through commit while SQL checks these keys.
            let guard_nulls =
                mode == Mode::WRITE && self.kept().read(&rows)?.indexes.iter().any(|index| index.nulls_equal);
            let wanted = if guard_nulls { Mode::Close } else { mode };
            let has_waited = self.turn.claim(xid, number, wanted, &self.limits, &mut self.since)?;
            self.since = None;
            // After a wait, the name can belong to another table or to none.
            if !has_waited {
                if guard_nulls {
                    self.turn.rest_on_all();
                    if self.turn.changed_after(self.transaction.sees) {
                        return Err(failure(Outcome::Conflict));
                    }
                }
                return Ok(rows);
            }
        }
    }

    /// Returns true after a wait. The caller then looks up the name again.
    fn lock_number(&mut self, table: &Table, mode: Mode, nowait: bool) -> Result<bool, Error> {
        let xid = self.transaction.locks_as.expect("a table lock needs an owner");
        self.transaction.claims = true;
        if nowait {
            if !self.turn.try_claim(xid, table.number, mode) {
                return Err(Error::new("55P03", format!("could not obtain lock on relation \"{}\"", table.name)));
            }
            return Ok(false);
        }
        let waited = self.turn.claim(xid, table.number, mode, &self.limits, &mut self.since)?;
        self.since = None;
        Ok(waited)
    }

    fn lock_tables(&mut self, names: &[(Name, bool)], mode: Mode, nowait: bool) -> Result<Answer, Error> {
        let mut todo: Vec<_> = names.iter().rev().cloned().collect();
        let mut expanded = HashSet::new();
        while let Some((name, only)) = todo.pop() {
            if self.local_relation(&name).is_some() {
                continue;
            }
            let table = self.lock_one(&name, only, mode, nowait)?;
            if let Some(mut select) = table.view.clone()
                && expanded.insert(table.number)
            {
                let start = todo.len();
                select.each(&mut |part| {
                    if let ast::Part::Source(ast::Source { from: ast::From::Table(source), .. }) = part
                        && source.is_in("public")
                    {
                        todo.push((source.clone(), false));
                    }
                });
                todo[start..].reverse();
            }
        }
        self.tagged("LOCK TABLE")
    }

    fn lock_one(&mut self, name: &Name, only: bool, mode: Mode, nowait: bool) -> Result<Arc<Table>, Error> {
        let resolved = self.sought(name);
        let sought = resolved.as_str();
        let wrong = |kind: &str| {
            Error::new("42809", format!("cannot lock relation \"{}\"", name.text))
                .detail(format!("This operation is not supported for {kind}."))
        };
        loop {
            let rows = self.defined(sought)?;
            if rows.is_empty() {
                if super::catalog::row_named(self.turn.view(), self.transaction.xid, sought).is_some() {
                    return Err(wrong("indexes"));
                }
                return Err(super::define::unplaced(no_relation(name)));
            }
            let table = self.kept().read(&rows)?;
            self.settle(false)?;
            if table.sequence.is_some() || table.materialized {
                return Err(wrong(if table.materialized { "materialized views" } else { "sequences" }));
            }
            if self.lock_number(&table, mode, nowait)? {
                continue;
            }
            if only {
                return Ok(table);
            }
            let table = self.with_children(table, false)?;
            let mut waited = false;
            for child in &table.children {
                waited |= self.lock_number(child, mode, nowait)?;
            }
            if !waited {
                return Ok(table);
            }
        }
    }

    /// Closes each relation that `find` names, and gives these names. Somebody can rename one of them while this waits
    /// for it, so this looks again until it finds the same ones.
    pub fn close_each(&mut self, find: impl Fn(&mut Self) -> Result<Vec<String>, Error>) -> Result<Vec<String>, Error> {
        let mut names = find(self)?;
        while !names.is_empty() {
            for name in &names {
                // A snapshot goes on showing the old name.
                if self.claim(name, true)?.is_empty() && self.transaction.repeatable {
                    return Err(failure(Outcome::Conflict));
                }
            }
            let now = find(self)?;
            if now == names {
                break;
            }
            names = now;
        }
        Ok(names)
    }

    /// The rows of the catalog for a table as it is now. A REPEATABLE READ transaction may still see one that was
    /// dropped since its snapshot, or not see an index that was made since. If all rows have moved to a new table, it
    /// can't write to that, since it doesn't see them there.
    fn defined(&mut self, name: &str) -> Result<Vec<(u64, Row)>, Error> {
        let number_of = |rows: &[(u64, Row)]| rows.first().map(|(_, row)| number_at(row, 3));
        self.turn.read_definition((self.transaction.xid, u64::MAX));
        let rows = rows_of(self.turn.view(), self.transaction.xid, name);
        let number = number_of(&rows);
        if !self.transaction.repeatable || number.is_none_or(|number| self.transaction.made.contains(&number)) {
            return Ok(rows);
        }
        let now = self.look(|db, xid| rows_of(db, xid, name));
        if now.is_empty() || number_of(&now) == number { Ok(now) } else { Err(failure(Outcome::Conflict)) }
    }

    /// Puts a step on top of what EXPLAIN shows so far. The lines are only made if this is for one.
    pub fn step(&self, lines: impl FnOnce() -> Vec<String>) {
        if let Some(steps) = self.steps() {
            let mut all = lines();
            all.extend(under(steps));
            self.plan.replace(Some(all));
        }
    }

    /// Takes what EXPLAIN shows so far, so that the next steps begin anew. `None` if this isn't for one.
    pub fn steps(&self) -> Option<Vec<String>> {
        self.plan.borrow_mut().as_mut().map(std::mem::take)
    }

    /// Lets others work until this transaction has ended, which has a row or a key that is wanted.
    pub fn wait(&mut self, holder: u64) -> Result<(), Error> {
        // Otherwise another session writes down the numbers that this one has taken, and this one doesn't know where.
        self.write_counters()?;
        self.waited = true;
        self.turn.wait_for(self.transaction.xid, holder, &self.limits, &mut self.since)
    }

    /// Counts a row that is written, and its bytes in the log. The engine refuses a transaction that is too large only
    /// at its end, and until then all of it is in memory.
    pub fn wrote(&mut self, size: usize) -> Result<(), Error> {
        self.since = None;
        self.transaction.written += 1;
        self.transaction.size += size;
        if self.transaction.size > MAX_PAYLOAD { Err(too_large()) } else { Ok(()) }
    }

    /// Counts a row that is part of a definition.
    pub fn wrote_definition(&mut self, size: usize) -> Result<(), Error> {
        (self.transaction.defines, self.transaction.listing) = (true, None);
        self.wrote(size)
    }

    // ---- Names and types

    pub fn bind<'q>(&mut self, statement: &'q Statement) -> Result<Ready<'q>, Error> {
        self.check_temp_target(statement)?;
        if self.context.settings.borrow().selected_role().is_some()
            && matches!(statement, Statement::Lock(..) | Statement::Vacuum(_))
        {
            return Err(Error::new("42501", "permission denied for schema public"));
        }
        let writes = statement.target().is_some() || matches!(statement, Statement::CreateTableAs(_));
        self.is_refused |= writes && self.context.settings.borrow().read_only;
        Ok(match statement {
            Statement::Declare(declare) => {
                if let Some(lock) = &declare.select.locking {
                    let clause = ast::lock_clause(lock.mode);
                    let (what, kind) = if declare.hold {
                        ("CURSOR WITH HOLD", "Holdable")
                    } else if declare.scroll == Some(true) {
                        ("SCROLL CURSOR", "Scrollable")
                    } else {
                        return Err(Error::unsupported("row locking in a cursor query").at(declare.name.at));
                    };
                    return Err(Error::new("0A000", format!("DECLARE {what} ... {clause} is not supported"))
                        .detail(format!("{kind} cursors must be READ ONLY.")));
                }
                self.context.reading_statement = true;
                self.context.in_cursor = true;
                Ready::Query(Box::new(select::bind(self, &declare.select, false)?.0))
            }
            Statement::Select(select) => {
                self.context.reading_statement = super::only_reads(statement);
                Ready::Query(Box::new(select::bind(self, select, false)?.0))
            }
            Statement::CreateTableAs(create) => {
                Ready::CreateTableAs(create, Box::new(select::bind(self, &create.select, false)?.0))
            }
            Statement::Merge(merge) => Ready::Merge(Box::new(self.bind_merge(merge)?)),
            Statement::Insert(insert) => Ready::Insert(self.bind_insert(insert, &[])?),
            Statement::Update(update) => {
                let (alias, filter) = (&update.alias, &update.filter);
                Ready::Change(self.bind_change(
                    &update.table,
                    alias,
                    Some(&update.set),
                    &update.joined,
                    filter,
                    &update.returning,
                )?)
            }
            Statement::Delete(delete) => Ready::Change(self.bind_change(
                &delete.table,
                &delete.alias,
                None,
                &delete.joined,
                &delete.filter,
                &delete.returning,
            )?),
            Statement::Returning(name, inner, select) => {
                let change = self.bind(inner)?;
                let Some(columns) = change.columns() else {
                    return Err(Error::new(
                        "0A000",
                        format!("WITH query \"{}\" does not have a RETURNING clause", name.text),
                    ));
                };
                let number = self.name_returning(name, columns);
                let query = select::bind(self, select, false)?.0;
                if query.inputs.iter().any(|input| !matches!(input.from,select::Reads::With(n,false) if n == number)) {
                    return Err(Error::unsupported("reading other sources after a change in WITH").at(name.at));
                }
                Ready::Returning(Box::new(change), number, Box::new(query))
            }
            Statement::With(with, inner) => {
                // If somebody is changing that table, these queries have to read what comes of it, as the rest does.
                if let Some(name) = inner.target() {
                    self.claim(&self.sought(name), false)?;
                }
                self.name_queries(with)?;
                self.bind(inner)?
            }
            Statement::Explain(inner) => {
                // The subqueries run while their names are settled, and it shows their steps too.
                self.plan.replace(Some(Vec::new()));
                let columns = vec![select::column("QUERY PLAN", Type::Text)];
                Ready::Explain(Box::new(self.bind(inner)?), columns)
            }
            Statement::Vacuum(tables) => {
                for name in tables {
                    self.table(name).map_err(|error| Error { at: None, ..error })?;
                }
                Ready::Other(statement)
            }
            other => Ready::Other(other),
        })
    }

    /// The table that a statement writes to. `what` it does is only for an error.
    fn claimed_table(&mut self, name: &Name) -> Result<Arc<Table>, Error> {
        if let Some(table) = self.local_relation(name) {
            return Ok(table);
        }
        if name.text == SCHEMA_NAME {
            return Err(is_catalog(SCHEMA_NAME));
        }
        let rows = self.claim(&self.sought(name), false)?;
        let table = if rows.is_empty() { self.table(name)? } else { self.kept().read(&rows)? };
        if table.materialized {
            return Err(Error::new("42809", format!("cannot change materialized view \"{}\"", name.text)));
        }
        if table.sequence.is_some() {
            return Err(Error::new("42809", format!("cannot change sequence \"{}\"", name.text)));
        }
        if rows.is_empty() {
            return Err(no_relation(name));
        }
        self.with_children(table, true)
    }

    fn write_rules(&mut self, table: Arc<Table>, set: Option<&[Assign]>) -> Result<Rules, Error> {
        let checks = self.bind_checks(&table, &table.checks)?;
        let updated = table.trigger_targets(set.unwrap_or_default());
        let before = self.before(&table, &updated)?;
        let domains = self.domain_rules(&table)?;
        Ok(Rules { table, checks, before, domains, updated, view_check: None })
    }

    pub fn bind_checks<'c>(
        &mut self,
        table: &Table,
        checks: impl IntoIterator<Item = &'c Check>,
    ) -> Result<Vec<Exp>, Error> {
        let sources = [source(table, None, 0)];
        let mut binder = Binder::new(&sources, self, CHECKS);
        checks.into_iter().map(|check| binder.condition(&check.expr, "CHECK")).collect()
    }

    /// What a column gets if nobody gives it a value
    pub fn default(&mut self, table: &Table, column: usize) -> Result<Exp, Error> {
        let definition = &table.columns[column];
        if definition.identity.is_some() {
            return self.next_number(table, column);
        }
        let inherited = match (&definition.default, &definition.domain) {
            (None, Some(name)) if !matches!(definition.kind, Type::Enum(_) | Type::Composite(_)) => {
                self.stored_domain(name)?.default
            }
            _ => None,
        };
        let Some(default) = definition.default.as_ref().or(inherited.as_ref()) else {
            return Ok(Exp::value(Value::Null));
        };
        let mut binder = Binder::new(&[], self, DEFAULTS);
        let it = binder.expr(default)?;
        binder.assign(it, &definition.name.text, definition.kind, "default expression")
    }

    /// The values that EXECUTE gives to parameters of these types. All types are settled before any of them is worked out.
    pub fn arguments(&mut self, args: &[Expr], kinds: &[Type]) -> Result<Row, Error> {
        let mut binder = Binder::new(&[], self, ARGUMENTS);
        let exps = args.iter().zip(kinds).zip(1..).map(|((arg, kind), number)| binder.argument(arg, number, *kind));
        let exps = exps.collect::<Result<Vec<_>, _>>()?;
        exps.iter().map(|exp| exp.eval(&[], self)).collect()
    }

    /// Bind the stored projection again because base columns can have new names.
    fn write_projection(
        &mut self,
        name: &Name,
        target: &Arc<Table>,
        visible: &mut Source,
        what: &str,
    ) -> Result<(Arc<Table>, Vec<Condition>), Error> {
        self.require_schema_usage(name)?;
        let select = target.view.as_ref().expect("a view");
        if super::view::unwritable(select).is_some() {
            return Err(self.cannot_write(name, target, what));
        }
        let ast::From::Table(base) = &select.from[0].source.from else {
            return Err(self.cannot_write(name, target, what));
        };
        let base = self.claimed_table(base)?;
        if base.view.is_some() {
            return Err(self.cannot_write(name, target, what));
        }
        let query = self.as_view_owner(target, |work| {
            if what != "insert into" {
                return work.open(target);
            }
            // Inserting alone does not read any base column. Bind the mapping without executing the view.
            let before = work.describing;
            work.describing = true;
            let query = work.only_named(|work| work.open(target));
            work.describing = before;
            query
        })?;
        if !super::view::projection(&query).is_some_and(|table| table.number == base.number && table.name == base.name)
        {
            return Err(self.cannot_write(name, target, what));
        }
        visible.columns = fields(query.columns, 0);
        for (field, expr) in visible.columns.iter_mut().zip(query.items) {
            field.exp = expr;
        }
        self.protect(target, visible)?;
        if what == "insert into" && (self.context.settings.borrow().selected_role().is_some() || target.owner.is_some())
        {
            let mut access = source(&base, None, 0);
            self.as_view_owner(target, |work| work.protect(&base, &mut access))?;
            for field in &mut visible.columns {
                let Exp::Column(at) = field.exp else { unreachable!() };
                if field.denied.is_none() {
                    field.denied.clone_from(&access.columns[at].denied);
                }
            }
        }
        Ok((base, query.conditions))
    }

    fn bind_insert(&mut self, insert: &ast::Insert, sources: &[Source]) -> Result<Insert, Error> {
        let target = self.claimed_table(&insert.table)?;
        self.require_columns(&target, "INSERT", &[])?;
        let alias = insert.alias.as_ref();
        let set = insert.conflict.as_ref().and_then(|conflict| conflict.update.as_ref()).map(|(set, _)| set.as_slice());
        let mut visible = None;
        let rules = if target.view.is_some() {
            if insert.conflict.is_some() {
                return Err(Error::unsupported("ON CONFLICT through a view").at(insert.table.at));
            }
            let mut source = source(&target, alias, 0);
            let (base, conditions) = self.write_projection(&insert.table, &target, &mut source, "insert into")?;
            let mut rules = self.write_rules(base, None)?;
            rules.view_check = target.view_check.map(|_| (insert.table.text.clone(), conditions));
            visible = Some(source);
            rules
        } else {
            self.write_rules(target.clone(), set)?
        };
        let table = &rules.table;
        let mut targets = Vec::new();
        for ast::InsertColumn { name, path } in &insert.columns {
            let column = column_of(&target, name)?;
            if targets
                .iter()
                .enumerate()
                .any(|(i, &prev)| prev == column && (path.is_empty() || insert.columns[i].path.is_empty()))
            {
                let message = format!("column \"{}\" specified more than once", name.text);
                return Err(Error::new("42701", message).at(name.at));
            }
            targets.push(column);
        }
        if insert.columns.is_empty() && insert.rows != Rows::Defaults {
            targets.extend(0..target.columns.len());
        }
        if let Some(source) = &visible {
            let mut used = HashMap::new();
            for column in &mut targets {
                let Exp::Column(index) = source.columns[*column].exp else { unreachable!() };
                if used.insert(index, *column).is_some_and(|other| other != *column) {
                    return Err(Error::unsupported("assigning the same base column through several view columns")
                        .at(insert.table.at));
                }
                *column = index;
            }
        }
        let mut fills = Set::new();
        let mut rows = match &insert.rows {
            Rows::Defaults => Supply::Values(vec![Set::new()]),
            Rows::Values(rows) => {
                let (mut sets, mut defaults) = (Vec::new(), HashMap::new());
                for row in rows {
                    if row.len() != rows[0].len() {
                        let place = row.iter().flatten().next().map_or(insert.table.at, |expr| expr.at);
                        return Err(Error::new("42601", "VALUES lists must all be the same length").at(place));
                    }
                    let places: Vec<Option<usize>> = row.iter().map(|value| Some(value.as_ref()?.at)).collect();
                    check_count(insert, targets.len(), &places)?;
                    sets.push(self.bind_row(
                        table,
                        (&targets, &insert.columns),
                        row,
                        rows.len() == 1,
                        &mut defaults,
                        sources,
                    )?);
                }
                targets.truncate(rows[0].len());
                Supply::Values(sets)
            }
            Rows::Select(select) => {
                let (query, values) = select::bind(self, select, true)?;
                // PostgreSQL has no place for a column of VALUES.
                let place = |at: usize| (!select.is_values()).then_some(at);
                let places: Vec<Option<usize>> = values.iter().map(|it| place(it.at)).collect();
                check_count(insert, targets.len(), &places)?;
                targets.truncate(values.len());
                let mut binder = Binder::new(&[], self, "");
                for (i, (&column, it)) in targets.iter().zip(values).enumerate() {
                    let definition = &table.columns[column];
                    if let Some(target) = insert.columns.get(i).filter(|t| !t.path.is_empty()) {
                        insert_part(&mut binder, &mut fills, column, definition.kind, target, Some(it))?;
                        continue;
                    }
                    let value = binder.assign(it, &definition.name.text, definition.kind, "expression");
                    fills.push((column, value.map_err(|error| Error { at: error.at.and_then(place), ..error })?));
                }
                Supply::Query(Box::new(query))
            }
        };
        if target.view.is_some() {
            self.as_view_owner(&target, |work| work.require_columns(table, "INSERT", &targets))?;
        } else {
            self.require_columns(table, "INSERT", &targets)?;
        }
        check_identities(table, &targets, &insert.rows, insert.overriding.is_some())?;
        if insert.overriding == Some(false) {
            // An identity gets its number, whatever the statement says.
            let is_other = |column: &usize| !table.columns[*column].is_identity();
            targets.retain(is_other);
            fills.retain(|(column, _)| is_other(column));
            if let Supply::Values(sets) = &mut rows {
                sets.iter_mut().for_each(|set| set.retain(|(column, _)| is_other(column)));
            }
        }
        for column in (0..table.columns.len()).filter(|column| !targets.contains(column)) {
            fills.push((column, self.default(table, column)?));
        }
        in_order(&mut fills);
        if let Supply::Values(sets) = &mut rows
            && let [only] = &mut sets[..]
        {
            // Of several rows PostgreSQL makes a list first, which has the order of the text.
            only.append(&mut fills);
            in_order(only);
        }
        let mut conflict =
            insert.conflict.as_ref().map(|conflict| self.bind_conflict(table, alias, conflict)).transpose()?;
        let returning = if let Some(source) = visible {
            self.returning_from(&[source], &insert.returning)?
        } else {
            self.bind_returning(table, alias, &insert.returning)?
        };
        let update = conflict.iter().filter_map(|conflict| conflict.update.as_ref());
        let update = update.flat_map(|(set, filter)| values(set).chain(filter));
        let asks = asks(update.chain(returning.iter().flat_map(|(_, items)| items)))?;
        self.work_out(&mut fills)?;
        if let Some(Conflict { update: Some((set, _)), .. }) = &mut conflict {
            self.work_out(set)?;
        }
        if let Supply::Values(sets) = &mut rows {
            sets.iter_mut().try_for_each(|set| self.work_out(set))?;
        }
        let is_run = self.context.values.is_some();
        if is_run && conflict.as_ref().is_some_and(|conflict| conflict.is_lost) {
            let message = "there is no unique or exclusion constraint matching the ON CONFLICT specification";
            return Err(Error::new("42P10", message));
        }
        Ok(Insert { rows, fills, conflict, returning, asks, rules, through_view: target.view.is_some() })
    }

    /// Works out what is the same for each row before there is one, as PostgreSQL does. So if a value doesn't fit, that
    /// is the error, whatever else is wrong with the rows, and no sequence has counted for it.
    fn work_out(&self, set: &mut Set) -> Result<(), Error> {
        self.limits.check()?;
        let is_known = |exp: &Exp| matches!(exp, Exp::Call(..)) && exp.is_fixed() && !exp.has(&is_setting);
        // Without values the statement is only prepared.
        let is_run = self.context.values.is_some();
        for (_, exp) in set.iter_mut().filter(|(_, exp)| is_run && is_known(exp)) {
            *exp = Exp::value(exp.eval(&[], self)?);
        }
        Ok(())
    }

    /// One row of VALUES. `defaults` has those that a row before has asked for.
    fn bind_row(
        &mut self,
        table: &Table,
        (targets, columns): (&[usize], &[ast::InsertColumn]),
        row: &[Option<Expr>],
        is_alone: bool,
        defaults: &mut HashMap<usize, Exp>,
        sources: &[Source],
    ) -> Result<Set, Error> {
        let mut binder = Binder::new(sources, self, "VALUES");
        binder.phase = Phase::Writes;
        if is_alone {
            binder.calls = Err(ALONE);
        }
        let values =
            binder.all(row.iter().zip(targets).map(|(expr, &at)| (expr.as_ref(), Some(table.columns[at].kind))))?;
        let mut set = Set::new();
        for (i, (column, it)) in targets.iter().zip(values).enumerate() {
            if let Some(target) = columns.get(i).filter(|t| !t.path.is_empty()) {
                let mut binder = Binder::new(sources, self, "VALUES");
                binder.phase = Phase::Writes;
                insert_part(&mut binder, &mut set, *column, table.columns[*column].kind, target, it)?;
                continue;
            }
            let Some(it) = it else {
                if !defaults.contains_key(column) {
                    defaults.insert(*column, self.default(table, *column)?);
                }
                set.push((*column, defaults[column].clone()));
                continue;
            };
            let definition = &table.columns[*column];
            let mut binder = Binder::new(&[], self, "VALUES");
            set.push((*column, binder.assign(it, &definition.name.text, definition.kind, "expression")?));
        }
        Ok(set)
    }

    fn bind_conflict(
        &mut self,
        table: &Table,
        alias: Option<&Name>,
        conflict: &ast::Conflict,
    ) -> Result<Conflict, Error> {
        let mut columns = Vec::new();
        for (name, function) in &conflict.columns {
            let none = || Error::new("42703", format!("column \"{}\" does not exist", name.text)).at(name.at);
            let at = table.column(&name.text).ok_or_else(none)?;
            if let Some(function) = function {
                function.check(table.columns[at].kind)?;
            }
            columns.push((at, function.as_ref()));
        }
        let tests = table.index_tests(&conflict.predicate)?;
        let same = |index: &&Index| {
            let keys = || index.parts().iter().enumerate().map(|(i, &at)| (at, index.key.function(i)));
            index.unique
                && !index.exclusion
                && index.key.tests().iter().all(|test| tests.contains(test))
                && keys().all(|key| columns.contains(&key))
                && columns.iter().all(|column| keys().any(|key| key == *column))
        };
        let matches: Vec<&Index> = if let Some(name) = &conflict.constraint {
            let named =
                table.indexes.iter().find(|index| index.is_key && super::schema::bare(&index.name) == name.text);
            if !table.has_constraint(&name.text) {
                return Err(Error::new(
                    "42704",
                    format!("constraint \"{}\" for table \"{}\" does not exist", name.text, table.name),
                ));
            }
            let key =
                named.ok_or_else(|| Error::new("42809", "constraint in ON CONFLICT clause has no associated index"))?;
            if key.exclusion && conflict.update.is_some() {
                return Err(Error::new("42809", "ON CONFLICT DO UPDATE not supported with exclusion constraints"));
            }
            vec![key]
        } else {
            table.indexes.iter().filter(same).collect()
        };
        if let Some(key) = matches.first() {
            self.require_columns(table, "SELECT", key.parts())?;
            if !tests.is_empty() {
                self.require_columns(table, "SELECT", &tests.iter().map(|(at, _)| *at).collect::<Vec<_>>())?;
            }
        }
        let parents =
            if table.partition_key.is_some() { matches.iter().map(|i| i.name.clone()).collect() } else { Vec::new() };
        let indexes = matches.iter().map(|i| i.number).collect();
        let is_lost = matches.is_empty() && !columns.is_empty();
        let Some((set, filter)) = &conflict.update else {
            return Ok(Conflict { parents, indexes, is_lost, update: None });
        };
        let excluded = source(table, None, table.columns.len());
        let excluded = Source { name: "excluded".to_string(), schema: "".into(), ..excluded };
        let mut sources = [source(table, alias, 0), excluded];
        self.protect(table, &mut sources[0])?;
        self.protect(table, &mut sources[1])?;
        let set = self.bind_set(table, &sources, set)?;
        let mut binder = Binder::new(&sources, self, "WHERE");
        let filter = filter.as_ref().map(|filter| binder.condition(filter, "WHERE")).transpose()?;
        Ok(Conflict { parents, indexes, is_lost, update: Some((set, filter)) })
    }

    fn bind_set(&mut self, table: &Table, sources: &[Source], set: &[Assign]) -> Result<Set, Error> {
        let mut binder = Binder::new(sources, self, "UPDATE");
        binder.phase = Phase::Writes;
        let values = binder.all(set.iter().map(|it| {
            let target = table.column(&it.column.text).filter(|_| it.field.is_none()).map(|at| table.columns[at].kind);
            (it.value.as_ref(), target)
        }))?;
        let mut all = Set::new();
        for (Assign { column: name, path, field, .. }, value) in set.iter().zip(values) {
            let is_table = field.is_some() && sources[0].name == name.text;
            let hint = "SET target columns cannot be qualified with the relation name.";
            let column = column_of(table, name).map_err(|error| if is_table { error.hint(hint) } else { error })?;
            if let Some(field) = field {
                let what = format!("cannot assign to field \"{}\" of column \"{}\"", field.text, name.text);
                if let Type::Composite(id) = table.columns[column].kind {
                    if all.iter().any(|(other, _)| *other == column) {
                        return Err(Error::unsupported("multiple assignments to one composite column"));
                    }
                    let Some(value) = value else {
                        return Err(Error::unsupported("a default for one composite field"));
                    };
                    let shape = self.shape(id)?;
                    let Some((index, (_, kind))) =
                        shape.fields.iter().enumerate().find(|(_, (n, _))| n.text == field.text)
                    else {
                        let kind = self.type_display(&shape.name);
                        let message = format!("{what} because there is no such column in data type {kind}");
                        return Err(Error::new("42703", message).at(name.at));
                    };
                    let mut binder = Binder::new(sources, self, "UPDATE");
                    let member = binder.assign(value, &field.text, *kind, "expression")?;
                    let args =
                        vec![Exp::value(shape.oids()), Exp::Column(column), Exp::Call(Op::Send(*kind), vec![member])];
                    all.push((column, Exp::Call(Op::SetField(index), args)));
                    continue;
                }
                let kind = table.columns[column].kind.name();
                let message = format!("{what} because its type {kind} is not a composite type");
                return Err(Error::new("42804", message).at(name.at));
            }
            let definition = &table.columns[column];
            let previous = all.iter_mut().find(|(other, _)| *other == column);
            if !path.is_empty() && definition.generated.is_none() {
                if definition.kind.is_vector() {
                    return Err(Error::unsupported("an entry of a vector as a column").at(name.at));
                }
                if !matches!(definition.kind, Type::Array(_) | Type::Jsonb) {
                    let message = format!(
                        "cannot subscript type {} because it does not support subscripting",
                        definition.kind.name()
                    );
                    return Err(Error::new("42804", message).at(name.at));
                }
                let it =
                    value.ok_or_else(|| Error::new("0A000", "cannot set an array element to DEFAULT").at(name.at))?;
                let mut binder = Binder::new(sources, self, "UPDATE");
                binder.phase = Phase::Writes;
                let (op, update) = binder.subscript_assignment(name, definition.kind, path, it)?;
                match previous {
                    Some((_, Exp::Call(previous, args))) if *previous == op => args.extend(update),
                    None => {
                        let mut args = vec![Exp::Column(column)];
                        args.extend(update);
                        all.push((column, Exp::Call(op, args)));
                    }
                    _ => {
                        return Err(Error::new(
                            "42601",
                            format!("multiple assignments to same column \"{}\"", name.text),
                        ));
                    }
                }
                continue;
            }
            if previous.is_some() {
                return Err(Error::new("42601", format!("multiple assignments to same column \"{}\"", name.text)));
            }
            let fill = match value {
                None => self.default(table, column)?,
                Some(_) if definition.generated.is_some() => {
                    let message = format!("column \"{}\" can only be updated to DEFAULT", name.text);
                    return Err(
                        Error::new("428C9", message).detail(format!("Column \"{}\" is a generated column.", name.text))
                    );
                }
                Some(_) if definition.identity == Some(Identity::Always) => {
                    let message = format!("column \"{}\" can only be updated to DEFAULT", name.text);
                    return Err(Error::new("428C9", message).detail(is_always(&name.text)));
                }
                Some(it) => {
                    let mut binder = Binder::new(sources, self, "UPDATE");
                    binder.assign(it, &name.text, definition.kind, "expression")?
                }
            };
            all.push((column, fill));
        }
        self.require_columns(table, "UPDATE", &all.iter().map(|(i, _)| *i).collect::<Vec<_>>())?;
        in_order(&mut all);
        Ok(all)
    }

    fn bind_change(
        &mut self,
        name: &Name,
        alias: &Option<Name>,
        set: Option<&[Assign]>,
        joined: &Option<(Name, Option<Name>)>,
        filter: &Option<Expr>,
        returning: &[Item],
    ) -> Result<Change, Error> {
        let target = self.claimed_table(name)?;
        if set.is_some() {
            self.require_columns(&target, "UPDATE", &[])?;
        } else {
            self.require(&target, "DELETE")?;
        }
        let mut conditions = Vec::new();
        let mut mapped;
        let mut set = set;
        let mut visible = source(&target, alias.as_ref(), 0);
        self.protect(&target, &mut visible)?;
        let rules = if target.view.is_some() {
            let what = if set.is_some() { "update" } else { "delete from" };
            if joined.is_some() {
                return Err(self.cannot_write(name, &target, what));
            }
            let (base, filters) = self.write_projection(name, &target, &mut visible, what)?;
            if let Some(assignments) = set {
                mapped = assignments.to_vec();
                for assignment in &mut mapped {
                    let at = column_of(&target, &assignment.column)?;
                    let Exp::Column(index) = visible.columns[at].exp else { unreachable!() };
                    assignment.column.text.clone_from(&base.columns[index].name.text);
                }
                set = Some(mapped.as_slice());
            }
            if set.is_none() {
                self.as_view_owner(&target, |work| work.require(&base, "DELETE"))?;
            }
            let mut rules = self.write_rules(base, set)?;
            if set.is_some() && target.view_check.is_some() {
                rules.view_check = Some((name.text.clone(), filters.clone()));
            }
            conditions = filters;
            rules
        } else {
            self.write_rules(target.clone(), set)?
        };
        let table = &rules.table;
        let mut sources = vec![visible];
        let joined = if let Some((name, alias)) = joined {
            let other = self.table(name)?;
            self.require_columns(&other, "SELECT", &[])?;
            if other.view.is_some() || other.sequence.is_some() || name.text == SCHEMA_NAME {
                return Err(Error::unsupported("a joined write from a view, sequence or catalog"));
            }
            let mut right = source(&other, alias.as_ref(), table.columns.len());
            self.protect(&other, &mut right)?;
            if right.name == sources[0].name {
                return Err(Error::new("42712", format!("table name \"{}\" specified more than once", right.name)));
            }
            let label = labelled(&other.name, &right.name);
            sources.push(right);
            Some((other, label))
        } else {
            None
        };
        let mut binder = Binder::new(&sources, self, "WHERE");
        if let Some(filter) = filter {
            conditions.extend(select::conditions(&mut binder, filter, "WHERE")?);
        }
        let returning = if target.view.is_some() {
            self.returning_from(&sources, returning)?
        } else {
            self.bind_returning(table, alias.as_ref(), returning)?
        };
        // PostgreSQL finds a mistake in SET last.
        let mut set = set.map(|set| self.bind_set(table, &sources, set)).transpose()?;
        if target.view.is_some()
            && let Some(set) = &set
        {
            let columns = set.iter().map(|(at, _)| *at).collect::<Vec<_>>();
            self.as_view_owner(&target, |work| work.require_columns(table, "UPDATE", &columns))?;
        }
        let filters = conditions.iter().map(|it| &it.exp);
        let new = set.iter().flat_map(values).chain(returning.iter().flat_map(|(_, items)| items));
        let asks = asks(filters.chain(new))?;
        set.iter_mut().try_for_each(|set| self.work_out(set))?;
        let label = labelled(&table.name, &sources[0].name);
        if joined.is_some() && asks {
            return Err(Error::unsupported("a correlated subquery in a joined write"));
        }
        Ok(Change { rules, label, conditions, set, returning, asks, joined })
    }

    fn bind_returning(&mut self, table: &Table, alias: Option<&Name>, items: &[Item]) -> Result<Returning, Error> {
        if items.is_empty() {
            return Ok(None);
        }
        let columns = fields(columns_of(table, self.number(table)), 0);
        let mut sources = [Source { columns, ..source(table, alias, 0) }];
        self.protect(table, &mut sources[0])?;
        self.returning_from(&sources, items)
    }

    fn returning_from(&mut self, sources: &[Source], items: &[Item]) -> Result<Returning, Error> {
        if items.is_empty() {
            return Ok(None);
        }
        let mut binder = Binder::new(sources, self, "RETURNING");
        let mut outputs = outputs(&mut binder, items)?;
        select::settle(&mut binder, &mut outputs)?;
        Ok(Some(outputs.into_iter().map(|(name, it)| (shown_as(sources, &name, &it), it.exp)).unzip()))
    }

    // ---- Work

    pub fn run(&mut self, ready: &Ready, copy: Option<super::CopyStep>) -> Result<Answer, Error> {
        self.check_locks(ready)?;
        if let Some(what) = ready.writes() {
            self.context.settings.borrow().check_writes(what)?;
        }
        if matches!(ready, Ready::CreateTableAs(..) | Ready::Other(_)) {
            self.turn.rest_on_all();
        }
        if copy.is_some() {
            self.makes(self.transaction.after_bytes)?;
        }
        let answer = match (copy, ready) {
            (Some(_), Ready::Insert(insert)) if insert.through_view => {
                Err(Error::unsupported("COPY FROM through a view"))
            }
            (Some(super::CopyStep::Row), Ready::Insert(insert)) => self.insert(insert, &[]),
            (Some(step), Ready::Insert(insert)) => {
                let table = &insert.rules.table;
                if matches!(step, super::CopyStep::Before) {
                    self.fire_statement(table, Event::Insert, true, &[], &[])
                } else {
                    self.fire_after(table, &[Event::Insert], &[])
                }
                .and_then(|()| self.tagged("COPY"))
            }
            _ => self.answer_to(ready),
        };
        // After an error too, since the numbers that it has used are gone.
        let only_reads = matches!(ready, Ready::Query(_)) && !self.takes_numbers();
        if !only_reads && !matches!(ready, Ready::Explain(..)) {
            self.write_counters()?;
        }
        answer
    }

    pub fn write_counters(&mut self) -> Result<(), Error> {
        let mut kept = self.kept();
        let written = write_counters(&mut self.turn, &mut kept)?;
        if written > 0 {
            self.transaction.written += written;
            self.transaction.numbers = self.turn.end();
        }
        Ok(())
    }

    fn answer_to(&mut self, ready: &Ready) -> Result<Answer, Error> {
        match ready {
            Ready::Query(query) => {
                let rows =
                    if let Some(lock) = &query.locking { self.locked_rows(query, lock)? } else { self.query(query)? };
                Ok(self.answer(format!("SELECT {}", rows.len()), Some(query.columns.clone()), rows))
            }
            Ready::Returning(change, number, query) => {
                let answer = self.answer_to(change)?;
                self.notices.extend(answer.notices);
                self.keep_returning(*number, answer.rows)?;
                let rows = self.query(query)?;
                Ok(self.answer(format!("SELECT {}", rows.len()), Some(query.columns.clone()), rows))
            }
            Ready::Insert(insert) => {
                // ON CONFLICT DO UPDATE fires both events even when no row conflicts.
                let events: &[Event] = if insert.conflict.as_ref().is_some_and(|conflict| conflict.update.is_some()) {
                    &[Event::Insert, Event::Update]
                } else {
                    &[Event::Insert]
                };
                self.insert(insert, events)
            }
            Ready::Change(change) => self.change(change),
            Ready::Merge(merge) => self.merge(merge),
            Ready::CreateTableAs(create, query) => self.create_table_as(create, query),
            Ready::Explain(inner, columns) => {
                self.undone(|work| work.explain(inner))?;
                let mut lines = self.plan.take().unwrap_or_default();
                let with = self.queries.with.take();
                let with: Vec<_> = with.iter().flatten().map(|it| it.lines()).filter(|it| !it.is_empty()).collect();
                let first = with.len() + 1;
                lines.extend(with.into_iter().flatten());
                for (number, (kind, sub)) in (first..).zip(self.subplans.take()) {
                    let steps = sub.steps.take();
                    let note = if steps.is_empty() { " (never executed)" } else { "" };
                    lines.push(format!("  {kind} {number}{note}"));
                    lines.extend(under(steps).map(|line| format!("  {line}")));
                }
                let rows = lines.into_iter().map(|line| vec![Value::Text(line.into())]).collect();
                Ok(self.answer("EXPLAIN".to_string(), Some(columns.clone()), rows))
            }
            Ready::Other(Statement::CreateRole(name, inherit, login, password)) => {
                self.create_role(name, *inherit, *login, password.as_ref())
            }
            Ready::Other(Statement::AlterRole(name, inherit, login, password)) => {
                self.alter_role(name, *inherit, *login, password.as_ref())
            }
            Ready::Other(Statement::DropRoles(names, skip)) => self.drop_roles(names, *skip),
            Ready::Other(Statement::SchemaGrant(schemas, roles, rights, by, action)) => {
                self.schema_grant(schemas, roles, *rights, by, *action)
            }
            Ready::Other(Statement::TableGrant(tables, roles, rights, sequence, by, grant)) => {
                self.grant_tables(tables, roles, rights, *sequence, by, *grant)
            }
            Ready::Other(Statement::Membership(roles, members, options, by, grant)) => {
                self.grant_roles(roles, members, *options, by, *grant)
            }
            // USAGE on public already belongs to every role.
            Ready::Other(Statement::PublicUsage) => self.tagged("GRANT"),
            Ready::Other(Statement::Set(name, Some(values), local)) if name.text.eq_ignore_ascii_case("role") => {
                self.select_role(&super::settings::joined(&name.text, values)?, *local)
            }
            Ready::Other(Statement::SetConstraints(names, deferred)) => self.set_constraints(names, *deferred),
            Ready::Other(Statement::CreateTemp(create, action)) => self.create_temp(create, *action),
            Ready::Other(Statement::DetachPartition(parent, name)) => self.detach_partition(parent, name),
            Ready::Other(Statement::AttachPartition(name, bounds)) => self.attach_partition(name, bounds),
            Ready::Other(Statement::CreatePartition(name, skip, bounds)) => self.create_partition(name, *skip, bounds),
            Ready::Other(Statement::CreateTable(create)) => self.create_table(create),
            Ready::Other(Statement::Reindex(index)) => self.reindex(index),
            Ready::Other(Statement::CreateIndex(create)) => self.create_index(create),
            Ready::Other(Statement::Trigger(table, trigger)) => self.trigger(table, &trigger.name, Some(trigger), None),
            Ready::Other(Statement::ChangeTrigger(table, name, enabled)) => self.trigger(table, name, None, *enabled),
            Ready::Other(Statement::Function(create, replace)) => self.create_function(create, *replace),
            Ready::Other(Statement::FunctionOwner(name, types, owner)) => self.function_owner(name, types, owner),
            Ready::Other(Statement::DropFunction(name, types)) => self.drop_function(name, types),
            Ready::Other(Statement::Notice(message)) => {
                self.notices.push(Error::new("00000", message.clone()));
                self.tagged("DO")
            }
            Ready::Other(Statement::Domain(name, change)) => self.change_domain(name, change),
            Ready::Other(Statement::AlterComposite(name, action)) => self.alter_composite(name, action),
            Ready::Other(Statement::Composite(name, fields)) => self.create_composite(name, fields),
            Ready::Other(Statement::Enum(name, action)) => self.change_enum(name, action),
            Ready::Other(Statement::CreateSequence(create)) => self.create_sequence(create),
            Ready::Other(Statement::Refresh { name, concurrently, no_data }) => {
                self.refresh(name, *concurrently, *no_data)
            }
            Ready::Other(Statement::CreateView(create)) => self.create_view(create),
            Ready::Other(Statement::AlterTable(alter)) => self.alter(alter),
            Ready::Other(Statement::CreateSchema(name, if_not_exists, owner)) => {
                self.create_schema(name, *if_not_exists, owner.as_ref())
            }
            Ready::Other(Statement::RenameSchema(name, new)) => self.rename_schema(name, new),
            Ready::Other(Statement::AlterSchemaOwner(name, owner)) => self.alter_schema_owner(name, owner.as_ref()),
            Ready::Other(Statement::CreateExtension(if_not_exists)) => self.create_extension(*if_not_exists),
            Ready::Other(Statement::Drop(drop)) if drop.what == "index" => self.drop_index(drop),
            Ready::Other(Statement::Drop(drop)) if drop.what == "schema" => self.drop_schema(drop),
            Ready::Other(Statement::Drop(drop)) => self.drop_relations(drop),
            Ready::Other(Statement::Lock(names, mode, nowait)) => {
                self.lock_tables(names, Mode::Lock(*mode as u8), *nowait)
            }
            Ready::Other(Statement::Truncate(names, restarts, cascades, only)) => {
                self.truncate(names, *restarts, *cascades, only)
            }
            Ready::Other(Statement::Vacuum(_)) => Ok(self.answer("VACUUM".to_string(), None, Vec::new())),
            Ready::Other(_) => Err(internal("a statement came to the wrong place")),
        }
    }

    pub fn answer(&mut self, tag: String, columns: Option<Vec<Column>>, rows: Vec<Row>) -> Answer {
        Answer { tag, columns, rows, notices: std::mem::take(&mut self.notices), style: self.context.style.get() }
    }

    /// Does what a statement reads, which says how it is done, and none of what it writes.
    fn explain(&mut self, ready: &Ready) -> Result<(), Error> {
        match ready {
            Ready::Query(query) => self.query(query).map(|_| ()),
            Ready::Change(change) => {
                _ = self.found(change, &change.rules.table)?;
                let what = if change.set.is_some() { "Update" } else { "Delete" };
                self.step(|| vec![format!("{what} on {}", change.label)]);
                Ok(())
            }
            Ready::Insert(insert) => {
                _ = self.new_rows(insert)?;
                match &insert.rows {
                    Supply::Values(rows) if rows.len() > 1 => {
                        self.step(|| vec!["Values Scan on \"*VALUES*\"".to_string()]);
                    }
                    Supply::Values(_) => self.step(|| vec!["Result".to_string()]),
                    Supply::Query(_) => {}
                }
                self.step(|| insert.lines());
                Ok(())
            }
            _ => Err(Error::unsupported("EXPLAIN of this statement")),
        }
    }

    /// A new row. `source` has what its expressions need.
    fn filled(&self, insert: &Insert, own: &[(usize, Exp)], source: &Row) -> Result<Row, Error> {
        let row = insert.rules.table.columns.iter().map(|_| Value::Null).collect();
        set_all(own.iter().chain(&insert.fills), row, source, self)
    }

    /// The rows that an INSERT is about to write. If it has subqueries that use them, these are asked now.
    fn new_rows<'i>(&mut self, insert: &'i Insert) -> Result<Box<dyn Iterator<Item = New<'i>> + 'i>, Error> {
        let rows: Box<dyn Iterator<Item = New>> = match &insert.rows {
            Supply::Values(rows) => Box::new(rows.iter().map(|own| (&own[..], Vec::new(), None))),
            Supply::Query(query) => Box::new(self.query(query)?.into_iter().map(|row| (&[][..], row, None))),
        };
        if !insert.asks {
            return Ok(rows);
        }
        let mut rows: Vec<New> = rows.collect();
        self.prepare(|work| {
            for (own, source, ready) in &mut rows {
                work.limits.check()?;
                let row = work.filled(insert, own, source);
                // Another error waits until the turn of its row comes.
                _ = row.as_ref().map(|row| work.ask_for_insert(insert, row));
                *ready = Some(row);
            }
            Ok(Box::new(rows.into_iter()) as _)
        })
    }

    pub(super) fn trigger_insert(
        &mut self,
        source: &Table,
        statement: &ast::Insert,
        sources: &[Source],
    ) -> Result<(), Error> {
        self.require_schema_usage(&statement.table)?;
        let insert = self.bind_insert(statement, sources)?;
        let target = &insert.rules.table;
        if target.name == source.name
            || target.triggers.iter().any(|(t, on)| *on && (!t.row || !t.before) && t.events.contains(&Event::Insert))
        {
            return Err(Error::unsupported("recursive or chained triggers"));
        }
        let answer = self.insert(&insert, &[])?;
        self.notices.extend(answer.notices);
        Ok(())
    }

    fn insert(&mut self, insert: &Insert, events: &[Event]) -> Result<Answer, Error> {
        let table = &insert.rules.table;
        // The input query uses the statement snapshot, before a trigger can insert into a source table.
        let rows = self.new_rows(insert)?;
        for &event in events {
            self.fire_statement(table, event, true, &insert.rules.updated, &[])?;
        }
        let (mut touched, mut done) = (HashSet::new(), Vec::new());
        for (own, source, ready) in rows {
            self.limits.check()?;
            let row = match ready {
                Some(row) => self.numbered(own.iter().chain(&insert.fills), row?, &source)?,
                None => self.filled(insert, own, &source)?,
            };
            if let Some(row) = self.insert_row(insert, row, &mut touched)? {
                insert.rules.check_view(&row, self)?;
                done.push(shown(&insert.returning, row));
            }
        }
        self.done(&insert.rules, events, format!("INSERT 0 {}", done.len()), &insert.returning, done)
    }

    /// Does what a statement that writes has to do before, so that its subqueries see nothing of what it writes. The
    /// numbers that it took here are given back, since PostgreSQL takes one when a row is written.
    fn prepare<T>(&mut self, work: impl FnOnce(&mut Self) -> T) -> T {
        self.queries.stage.set(Stage::Prepares);
        let done = self.undone(work);
        self.queries.stage.set(Stage::Writes);
        done
    }

    /// A row that was prepared, now with numbers that are used up
    fn numbered<'e>(
        &self,
        fills: impl Iterator<Item = &'e (usize, Exp)>,
        row: Row,
        source: &Row,
    ) -> Result<Row, Error> {
        let counts = |exp: &Exp| exp.has(&|part| matches!(part, Exp::Call(Op::Count(_), _)));
        set_all(fills.filter(|(_, fill)| counts(fill)), row, source, self)
    }

    /// Asks the subqueries what they will be asked again once this row is written.
    fn ask_for_insert(&mut self, insert: &Insert, row: &Row) -> Result<(), Error> {
        let table = insert.rules.table.route(row, self)?;
        let mut new = Some(copy_row(row));
        if let Some(conflict @ Conflict { update: Some(update), .. }) = &insert.conflict {
            for index in table.indexes.iter().filter(|index| conflict.is_about(index)) {
                let found = if table.temporary() {
                    self.temp_holder(table, index, row, None)?
                } else {
                    holder(self.turn.view(), self.transaction.xid, table, index, row, None)
                };
                if let Some((_, old)) = found {
                    new = self.merged(update, &old, row)?;
                    break;
                }
            }
        }
        let items = insert.returning.as_ref().map_or(&[][..], |(_, items)| items);
        self.project(new.into_iter().collect(), items).map(|_| ())
    }

    /// The answer of a statement that has written rows. RETURNING gives them as they are now.
    fn done(
        &mut self,
        rules: &Rules,
        events: &[Event],
        tag: String,
        returning: &Returning,
        rows: Vec<Row>,
    ) -> Result<Answer, Error> {
        self.check_foreign()?;
        let (columns, rows) = match returning {
            Some((columns, items)) => (Some(columns.clone()), self.project(rows, items)?),
            None => (None, Vec::new()),
        };
        if !events.is_empty() {
            self.fire_after(&rules.table, events, &rules.updated)?;
        }
        Ok(self.answer(tag, columns, rows))
    }

    fn temp_holder(
        &self,
        table: &Table,
        index: &Index,
        row: &[Value],
        own: Option<u64>,
    ) -> Result<Option<(u64, Row)>, Error> {
        if !index.includes(row) {
            return Ok(None);
        }
        let key = table.parts_of(index, row);
        if !index.nulls_equal && key.iter().any(is_null) {
            return Ok(None);
        }
        for (id, other) in self.known.temporary.borrowed(&table.name) {
            self.limits.check()?;
            if Some(id) != own && index.includes(other) && compare_rows(&table.parts_of(index, other), &key) == 1 {
                return Ok(Some((id, copy_row(other))));
            }
        }
        Ok(None)
    }

    fn check_temp_keys(&self, table: &Table, row: &[Value], own: Option<u64>) -> Result<(), Error> {
        for index in table.indexes.iter().filter(|i| i.unique) {
            if self.temp_holder(table, index, row, own)?.is_some() {
                return Err(table.local_error(duplicate(table, index, row, self.context.style.get())));
            }
        }
        Ok(())
    }

    fn check_null_keys(&self, table: &Table, row: &[Value], own: Option<u64>) -> Result<(), Error> {
        for index in table.indexes.iter().filter(|index| null_key(index, row)) {
            self.limits.check()?;
            if holder(self.turn.view(), self.transaction.xid, table, index, row, own).is_some() {
                return Err(duplicate(table, index, row, self.context.style.get()));
            }
        }
        Ok(())
    }

    /// Inserts a row, or does what ON CONFLICT says, and gives the row that is there after it. `touched` has the
    /// rows that this statement has written, since it may not write one twice.
    fn insert_row(
        &mut self,
        insert: &Insert,
        row: Row,
        touched: &mut HashSet<(usize, u64)>,
    ) -> Result<Option<Row>, Error> {
        let mut row = row;
        super::triggers::fire(&insert.rules.before, None, &mut row, self)?;
        stored_zeros(&insert.rules.table, &mut row);
        insert.rules.check(&row, self).map_err(|e| insert.rules.table.local_error(e))?;
        let table = insert.rules.table.route(&row, self)?;
        if table.temporary() {
            if let Some(conflict) = &insert.conflict {
                for index in table.indexes.iter().filter(|i| conflict.is_about(i)) {
                    if let Some(found) = self.temp_holder(table, index, &row, None)? {
                        return self.insert_or_update(insert, conflict, &row, found, touched).map(Option::flatten);
                    }
                }
            }
            self.check_temp_keys(table, &row, None)?;
            self.makes(select::bytes_of(&row))?;
            let id = self.known.temporary.change(&table.name, None, Some(&row));
            self.changed(table, id, None, Some(&row))?;
            if insert.conflict.is_some() {
                touched.insert((table.number, id));
            }
            return Ok(Some(row));
        }
        let (xid, number) = (self.transaction.xid, table.number);
        let mut is_refused = false;
        loop {
            if let Some(conflict) = &insert.conflict
                && let Some((id, old)) = self.rival(table, conflict, &row, is_refused)?
            {
                match self.insert_or_update(insert, conflict, &row, (id, old), touched)? {
                    Some(done) => return Ok(done),
                    None => continue,
                }
            }
            self.check_null_keys(table, &row, None)?;
            let before = self.turn.db().mark(xid);
            let stored = table.stored(&row);
            let size = size_in_log(&stored);
            match self.turn.db().insert(xid, number, stored) {
                Outcome::Row(id) => {
                    self.wrote(size)?;
                    self.check_keys(table, &row, None);
                    self.changed(table, id, None, Some(&row))?;
                    if insert.conflict.is_some() {
                        touched.insert((table.number, id));
                    }
                    return Ok(Some(row));
                }
                // The key that ON CONFLICT names comes before all others. The engine may have met another one first, while
                // somebody is adding that one, or has added it after the snapshot.
                Outcome::Duplicate if insert.conflict.is_some() && !is_refused => {
                    is_refused = true;
                    if let Some(before) = before {
                        self.turn.db().undo_to(xid, before);
                    }
                }
                other => self.wait_or_fail(other, table, &row, None, before)?,
            }
        }
    }

    /// The row that has the key of a new one, for ON CONFLICT. If another transaction is changing it, this waits
    /// and looks again.
    ///
    /// The first key that somebody has decides, and not the first one that this transaction can see: a row can be
    /// newer than its snapshot, or not be committed yet. But most rows are new. So if this sees none with a key, it
    /// leaves that to the INSERT, and only looks closer once that `is_refused`.
    fn rival(
        &mut self,
        table: &Table,
        conflict: &Conflict,
        row: &Row,
        is_refused: bool,
    ) -> Result<Option<(u64, Row)>, Error> {
        let xid = self.transaction.xid;
        self.turn.rest_on_all();
        let all: Vec<&Index> =
            table.indexes.iter().filter(|index| conflict.is_about(index) && index.includes(row)).collect();
        let db = self.turn.db();
        if !is_refused && all.iter().all(|index| holder(db, xid, table, index, row, None).is_none()) {
            return Ok(None);
        }
        let mut at = 0;
        while let Some(index) = all.get(at) {
            if null_key(index, row) {
                if let Some(found) = holder(self.turn.view(), xid, table, index, row, None) {
                    return Ok(Some(found));
                }
                at += 1;
                continue;
            }
            // If somebody has one of the keys from here on, a row with all of them doesn't get in and isn't left behind.
            // But a snapshot can still have a row that is gone, and there each key has to answer for itself.
            let last = if self.transaction.repeatable { at + 1 } else { all.len() };
            let keys = only_keys(&all[at..last], row);
            let tried = self.try_keys(table, index, &keys);
            let db = self.turn.db();
            let seen = holder(db, xid, table, index, row, None);
            at += 1;
            match (tried, seen) {
                ((Outcome::Blocked(other), _), _) if other != xid => {
                    // This transaction has to ask for itself, so that the engine knows who waits for whom.
                    let blocked = db.insert(xid, table.number, table.stored(&keys));
                    self.wait_or_fail(blocked, table, row, None, None)?;
                    at = 0;
                }
                // It has the key itself. If it still sees a row that lost the key since its snapshot, it can't say which
                // of the two is its own.
                ((Outcome::Blocked(_), _), Some((id, seen))) => {
                    let is_unclear = holder(db, xid, table, index, row, Some(id)).is_some();
                    if conflict.update.is_some() && is_unclear {
                        return Err(failure(Outcome::Conflict));
                    }
                    return Ok(Some((id, seen)));
                }
                ((Outcome::Duplicate, Some((same, now))), Some((id, seen)))
                    if same == id && compare_rows(&now, &seen) == 1 =>
                {
                    return Ok(Some((id, seen)));
                }
                // The row came or changed after the snapshot, so there is none that this transaction could update.
                ((Outcome::Duplicate, Some(_)), _) => return Err(failure(Outcome::Conflict)),
                // Nobody has this key. A row that had it is gone by now or has another one.
                _ => {}
            }
        }
        Ok(None)
    }

    /// ON CONFLICT, for a new row and the one that has its key. `None` if it has to look again, and otherwise
    /// what became of the new row, which is nothing if it was left out.
    fn insert_or_update(
        &mut self,
        insert: &Insert,
        conflict: &Conflict,
        row: &Row,
        (id, old): (u64, Row),
        touched: &mut HashSet<(usize, u64)>,
    ) -> Result<Option<Option<Row>>, Error> {
        let table = insert.rules.table.route(row, self)?;
        let Some(update) = &conflict.update else { return Ok(Some(None)) };
        if touched.contains(&(table.number, id)) {
            let message = "ON CONFLICT DO UPDATE command cannot affect row a second time";
            let hint = "Ensure that no rows proposed for insertion within the same command have duplicate \
                        constrained values.";
            return Err(Error::new("21000", message).hint(hint));
        }
        // Also if the condition isn't true, nobody else may change that row now.
        if !table.temporary() && !self.lock_row(table, id, &old)? {
            return Ok(None);
        }
        let Some(new) = self.merged(update, &old, row)? else { return Ok(Some(None)) };
        let mut new = new;
        super::triggers::fire(&insert.rules.before, Some(&old), &mut new, self)?;
        stored_zeros(&insert.rules.table, &mut new);
        insert.rules.check(&new, self).map_err(|e| table.local_error(e))?;
        if table.temporary() {
            self.check_temp_keys(table, &new, Some(id))?;
            self.makes(select::bytes_of(&new))?;
            self.changed(table, id, Some(&old), Some(&new))?;
            self.known.temporary.change(&table.name, Some(id), Some(&new));
            touched.insert((table.number, id));
            return Ok(Some(Some(new)));
        }
        table.route(&new, self)?;
        self.check_null_keys(table, &new, Some(id))?;
        let before = self.turn.db().mark(self.transaction.xid);
        let stored = table.stored(&new);
        let size = size_in_log(&stored);
        match self.update_copy(table, id, &old, &new, stored) {
            Outcome::Done => {
                self.wrote(size)?;
                self.check_keys(table, &new, Some((id, &old)));
                self.changed(table, id, Some(&old), Some(&new))?;
                touched.insert((table.number, id));
                Ok(Some(Some(new)))
            }
            Outcome::Missing => Ok(None),
            other => self.wait_or_fail(other, table, &new, Some(id), before).map(|_| None),
        }
    }

    /// What DO UPDATE makes of a row that is there and a new one. `None` if its condition isn't true.
    fn merged(&mut self, (set, filter): &(Set, Option<Exp>), old: &Row, row: &Row) -> Result<Option<Row>, Error> {
        let mut both = copy_row(&old[..row.len()]);
        both.extend(copy_row(row));
        match filter {
            Some(filter) if !is_true(&filter.eval(&both, self)?) => Ok(None),
            _ => set_all(set, copy_row(&old[..row.len()]), &both, self).map(Some),
        }
    }

    /// What becomes of a row, which is itself if it is deleted
    fn new_row(&mut self, change: &Change, row: &Row) -> Result<Row, Error> {
        set_all(change.set.iter().flatten(), copy_row(row), row, self)
    }

    /// The rows that an UPDATE or a DELETE is about. If it has subqueries that depend on them, these are asked now, and
    /// each row has the new one beside it that they have seen.
    fn found(&mut self, change: &Change, table: &Arc<Table>) -> Result<Box<dyn Iterator<Item = Found>>, Error> {
        let conditions: Vec<&Condition> = change.conditions.iter().collect();
        let fetch = |work: &Self| work.fetch(table, &change.label, &conditions, 0, usize::MAX);
        if let Some((other, label)) = &change.joined {
            // Both inputs must be read before the first write, also for a self-join.
            let inputs = self.fetch(other, label, &[], 0, usize::MAX)?;
            let mut found = Vec::new();
            for (id, mut row) in self.fetch(table, &change.label, &[], 0, usize::MAX)? {
                for (_, input) in &inputs {
                    row.truncate(table.columns.len());
                    row.extend(copy_row(input));
                    if passes(&change.conditions, &row, self)? {
                        self.makes(select::bytes_of(input))?;
                        found.push((id, row, None));
                        break;
                    }
                }
            }
            return Ok(Box::new(found.into_iter()));
        }
        if !change.asks {
            return Ok(Box::new(fetch(self)?.into_iter().map(|(id, row)| (id, row, None))));
        }
        let items = change.returning.as_ref().map_or(&[][..], |(_, items)| items);
        self.prepare(|work| {
            let mut found = Vec::new();
            for (id, row) in fetch(work)? {
                work.limits.check()?;
                let new = work.new_row(change, &row);
                // Another error waits until the turn of its row comes.
                _ = new.as_ref().map(|new| work.project(vec![copy_row(new)], items));
                found.push((id, row, Some(new)));
            }
            Ok(Box::new(found.into_iter()) as _)
        })
    }

    fn change(&mut self, change: &Change) -> Result<Answer, Error> {
        let mut done = Vec::new();
        let root = &change.rules.table;
        let event = if change.set.is_some() { Event::Update } else { Event::Delete };
        let tables = if root.partition_key.is_some() { root.children.as_slice() } else { std::slice::from_ref(root) };
        // Read every child before changing any row. Joined inputs may include the parent itself.
        let mut inputs = Vec::new();
        for table in tables {
            inputs.push((table, self.found(change, table)?));
        }
        self.fire_statement(root, event, true, &change.rules.updated, &[])?;
        for (table, rows) in inputs {
            for found in rows {
                self.limits.check()?;
                if let Some(row) = self.change_row(change, table, found, false)? {
                    change.rules.check_view(&row, self)?;
                    done.push(shown(&change.returning, row));
                }
            }
        }
        self.done(&change.rules, &[event], format!("{} {}", event.name(), done.len()), &change.returning, done)
    }

    /// Changes or deletes one row, and gives the new one, or the one that is gone. After a wait it looks at the
    /// row again. If that doesn't meet the condition any more, it stays as it is, and if it is gone, nothing happens.
    fn change_row(
        &mut self,
        change: &Change,
        table: &Arc<Table>,
        (id, mut row, mut ready): Found,
        merging: bool,
    ) -> Result<Option<Row>, Error> {
        let (xid, number) = (self.transaction.xid, table.number);
        let input = row.split_off(table.columns.len());
        loop {
            if self.waited && !table.temporary() {
                let Some(mut now) = self.turn.db().get(xid, number, id) else { return Ok(None) };
                now.truncate(table.columns.len());
                // A different row version could switch the selected WHEN branch.
                if merging && compare_rows(&now, &row) != 1 {
                    return Err(failure(Outcome::Conflict));
                }
                let mut both = copy_row(&now);
                both.extend(copy_row(&input));
                if !passes(&change.conditions, &both, self)? {
                    match self.lock_row(table, id, &now)? {
                        true => return Ok(None),
                        false => continue,
                    }
                }
                (row, ready) = (now, None);
            }
            let mut new = match ready.take() {
                Some(new) => self.numbered(change.set.iter().flatten(), new?, &row)?,
                None if merging || change.joined.is_some() => {
                    let mut both = copy_row(&row);
                    both.extend(copy_row(&input));
                    set_all(change.set.iter().flatten(), copy_row(&row), &both, self)?
                }
                None => self.new_row(change, &row)?,
            };
            if table.temporary() {
                if change.set.is_some() {
                    stored_zeros(table, &mut new);
                    change.rules.check(&new, self).map_err(|e| table.local_error(e))?;
                    self.check_temp_keys(table, &new, Some(id))?;
                }
                let value = change.set.as_ref().map(|_| &new);
                self.changed(table, id, Some(&row), value)?;
                self.known.temporary.change(&table.name, Some(id), value);
                return Ok(Some(new));
            }
            let before = self.turn.db().mark(xid);
            let mut size = GONE;
            let outcome = if change.set.is_some() {
                super::triggers::fire(&change.rules.before, Some(&row), &mut new, self)?;
                stored_zeros(&change.rules.table, &mut new);
                change.rules.check(&new, self)?;
                let destination = change.rules.table.route(&new, self)?;
                self.check_null_keys(destination, &new, (destination.number == number).then_some(id))?;
                let stored = destination.stored(&new);
                if destination.number == number {
                    size = size_in_log(&stored);
                    self.update_copy(table, id, &row, &new, stored)
                } else {
                    let moved = self.move_partition_row(table, destination, id, &row, &new, stored)?;
                    if moved == Outcome::Done {
                        return Ok(Some(new));
                    }
                    moved
                }
            } else {
                self.turn.delete_row(xid, number, id)
            };
            match outcome {
                Outcome::Done => {
                    self.wrote(size)?;
                    if change.set.is_some() {
                        self.check_keys(table, &new, Some((id, &row)));
                    }
                    self.changed(table, id, Some(&row), change.set.as_ref().map(|_| &new))?;
                    return Ok(Some(new));
                }
                Outcome::Missing => return Ok(None),
                other => self.wait_or_fail(other, table, &new, Some(id), before)?,
            }
        }
    }

    /// Lock before testing the new version. A row that no longer matches still stays locked.
    pub fn lock_selected(
        &mut self,
        table: &Table,
        id: u64,
        row: Row,
        conditions: &[Condition],
        lock: &Locking,
    ) -> Result<Option<Row>, Error> {
        if table.temporary() {
            return Ok(Some(row));
        }
        let xid = self.transaction.xid;
        self.since = None;
        let mut followed = None;
        loop {
            self.limits.check()?;
            match self.turn.lock_row(xid, table.number, id, lock.mode, lock.wait == LockWait::Wait) {
                Outcome::Done => break,
                Outcome::Missing => return Ok(None),
                // NOWAIT and SKIP LOCKED apply to the version we found. PostgreSQL
                // waits when following a compatible update to a locked successor.
                Outcome::Blocked(holder)
                    if lock.mode == RowMode::KeyShare && self.turn.follows(holder, table.number, id) =>
                {
                    followed.get_or_insert_with(|| self.turn.watch_keys(xid));
                    self.wait(holder)?;
                }
                Outcome::Blocked(holder) => match lock.wait {
                    LockWait::Wait => self.wait(holder)?,
                    LockWait::SkipLocked => return Ok(None),
                    LockWait::NoWait => {
                        let message = format!("could not obtain lock on row in relation \"{}\"", table.name);
                        return Err(Error::new("55P03", message));
                    }
                },
                other => self.wait_or_fail(other, table, &row, Some(id), None)?,
            }
        }
        if !self.is_alone && lock.mode == RowMode::Update {
            self.turn.note_row(xid, table.number, id, RowAction::Lock);
        }
        if lock.mode == RowMode::KeyShare
            && self.transaction.repeatable
            && self.turn.key_changed(table.number, id, self.transaction.sees)
        {
            return Err(failure(Outcome::Conflict));
        }
        if !self.waited || self.transaction.repeatable {
            return Ok(Some(row));
        }
        let Some(now) = self.turn.db().get(xid, table.number, id) else { return Ok(None) };
        if let Some(since) = followed
            && !self.turn.key_changed(table.number, id, since)
            && table.keeps_keys(&row, &now)
        {
            return Ok(Some(row));
        }
        Ok(passes(conditions, &now, self)?.then_some(now))
    }

    fn update_copy(&mut self, table: &Table, id: u64, old: &Row, new: &Row, stored: Row) -> Outcome {
        let xid = self.transaction.xid;
        if self.turn.has_copies() {
            let mode = if table.keeps_keys(old, new) { RowMode::NoKeyUpdate } else { RowMode::Update };
            let locked = self.turn.lock_old(xid, table.number, id, mode, true);
            if locked != Outcome::Done {
                return locked;
            }
        }
        self.turn.update(xid, table.number, id, stored)
    }

    /// A move updates references to the old key and checks the new row at its new physical address.
    fn move_partition_row(
        &mut self,
        table: &Arc<Table>,
        destination: &Arc<Table>,
        id: u64,
        old: &Row,
        new: &Row,
        stored: Row,
    ) -> Result<Outcome, Error> {
        let xid = self.transaction.xid;
        for index in destination.indexes.iter().filter(|i| i.unique) {
            if holder(self.turn.view(), xid, destination, index, new, None).is_some() {
                return Err(duplicate(destination, index, new, self.context.style.get()));
            }
        }
        let deleted = self.turn.delete_row(xid, table.number, id);
        if deleted != Outcome::Done {
            return Ok(deleted);
        }
        self.wrote(GONE + size_in_log(&stored))?;
        let new_id = match self.turn.db().insert(xid, destination.number, stored) {
            Outcome::Row(id) => id,
            other => return Err(failure(other)),
        };
        self.changed(table, id, Some(old), Some(new))?;
        self.changed(destination, new_id, None, Some(new))?;
        Ok(Outcome::Done)
    }

    /// Cascades have no RETURNING rows, but follow the same checks and log accounting as direct writes.
    pub fn cascade_row(
        &mut self,
        root: &Arc<Table>,
        table: &Arc<Table>,
        id: u64,
        old: &Row,
        new: Option<&Row>,
    ) -> Result<(), Error> {
        let xid = self.transaction.xid;
        let mut changed;
        let new = if let Some(row) = new
            && (!table.triggers.is_empty()
                || table.columns.iter().any(|column| column.kind.is_float() || column.generated.is_some()))
        {
            changed = copy_row(row);
            super::triggers::fire(&self.before(table, &[])?, Some(old), &mut changed, self)?;
            stored_zeros(table, &mut changed);
            Some(&changed)
        } else {
            new
        };
        if let Some(row) = new {
            let checks = self.bind_checks(table, &table.checks)?;
            Rules {
                view_check: None,
                table: table.clone(),
                checks,
                before: Vec::new(),
                updated: Vec::new(),
                domains: self.domain_rules(table)?,
            }
            .check(row, self)?;
        }
        if table.temporary() {
            if let Some(row) = new {
                self.check_temp_keys(table, row, Some(id))?;
            }
            self.changed(table, id, Some(old), new)?;
            self.known.temporary.change(&table.name, Some(id), new);
            return Ok(());
        }
        if let Some(row) = new {
            let destination = root.route(row, self)?;
            if destination.number != table.number {
                self.check_null_keys(destination, row, None)?;
                let moved = self.move_partition_row(table, destination, id, old, row, destination.stored(row))?;
                return if moved == Outcome::Done { Ok(()) } else { Err(failure(moved)) };
            }
            self.check_null_keys(table, row, Some(id))?;
        }
        loop {
            let mark = self.turn.db().mark(xid);
            let mut size = GONE;
            let outcome = match new {
                Some(row) => {
                    let stored = table.stored(row);
                    size = size_in_log(&stored);
                    self.update_copy(table, id, old, row, stored)
                }
                None => self.turn.delete_row(xid, table.number, id),
            };
            if outcome == Outcome::Done {
                self.wrote(size)?;
                if let Some(row) = new {
                    self.check_keys(table, row, Some((id, old)));
                }
                self.changed(table, id, Some(old), new)?;
                return Ok(());
            }
            self.wait_or_fail(outcome, table, new.unwrap_or(old), Some(id), mark)?;
        }
    }

    /// Locks a row until the end of the transaction, also if that then leaves it as it is. `false` means that the row can
    /// be another one by now, or gone, and has to be looked at again.
    fn lock_row(&mut self, table: &Table, id: u64, row: &Row) -> Result<bool, Error> {
        loop {
            match self.turn.lock_row(self.transaction.xid, table.number, id, RowMode::NoKeyUpdate, true) {
                Outcome::Done => return Ok(true),
                Outcome::Missing => return Ok(false),
                other => self.wait_or_fail(other, table, row, Some(id), None)?,
            }
            // A snapshot has the same row as before, and the engine says if it has changed since.
            if !self.transaction.repeatable {
                return Ok(false);
            }
        }
    }

    /// That a row could be written says that nobody else has its keys. If somebody has one in the durable state, the
    /// answer has to wait until that isn't so any more.
    fn check_keys(&mut self, table: &Table, row: &Row, old: Option<(u64, &Row)>) {
        if !self.turn.is_ahead() {
            return;
        }
        let (db, readers) = (self.turn.view(), self.turn.readers());
        let is_new = |index: &&Index| {
            old.is_none_or(|(_, old)| {
                let key = |row: &Row| table.parts_of(index, row);
                !index.includes(old) || compare_rows(&key(old), &key(row)) != 1
            })
        };
        let own = old.map(|(id, _)| id);
        let mut indexes = table.indexes.iter().filter(|index| index.unique).filter(is_new);
        if indexes.any(|index| readers.clone().any(|reader| holder(db, reader, table, index, row, own).is_some())) {
            self.turn.rest_on_all();
        }
    }

    /// Waits for the transaction that is in the way of a write, or says why the write can't be. That is about the
    /// row with this id, or about a new one. `before` is the engine's mark for the time before the write.
    fn wait_or_fail(
        &mut self,
        outcome: Outcome,
        table: &Table,
        row: &Row,
        id: Option<u64>,
        before: Option<u64>,
    ) -> Result<(), Error> {
        match (outcome, id) {
            (Outcome::Blocked(holder), _) => return self.wait(holder),
            (Outcome::Duplicate, _) => {
                if let Some(index) = before.and_then(|before| self.refused_by(table, row, id, before)) {
                    return Err(duplicate(table, index, row, self.context.style.get()));
                }
            }
            (Outcome::Conflict, Some(id)) if self.look(|db, xid| db.get(xid, table.number, id).is_none()) => {
                return Err(Error::new("40001", "could not serialize access due to concurrent delete"));
            }
            _ => {}
        }
        Err(failure(outcome))
    }

    /// The unique index that has refused this row, which has the id `own` if it isn't a new one. The engine doesn't say
    /// which of several it was. Without the mark the rows of this transaction would be gone by now, and one of them can
    /// have the key.
    fn refused_by<'t>(&mut self, table: &'t Table, row: &Row, own: Option<u64>, before: u64) -> Option<&'t Index> {
        let xid = self.transaction.xid;
        self.turn.db().undo_to(xid, before);
        table.indexes.iter().filter(|index| index.unique && index.includes(row)).find(|index| {
            match self.try_keys(table, index, &only_keys(&[index], row)) {
                (Outcome::Duplicate, now) => now.is_some_and(|(id, _)| Some(id) != own),
                (Outcome::Blocked(holds), _) if holds == xid => {
                    holder(self.turn.db(), xid, table, index, row, own).is_some()
                }
                _ => false,
            }
        })
    }

    /// What the engine says to another transaction that comes for these keys now, and the row that has the one of this
    /// index. The engine only says at a write who has a key, so this tries one and takes it back. If there is no such
    /// row, the answer is about another key.
    fn try_keys(&mut self, table: &Table, index: &Index, keys: &Row) -> (Outcome, Option<(u64, Row)>) {
        let db = self.turn.db();
        let probe = db.begin(false);
        let now = holder(db, probe, table, index, keys, None);
        let tried = db.insert(probe, table.number, table.stored(keys));
        db.abort(probe);
        // If all of them were free, the engine keeps this row until the next VACUUM.
        self.transaction.written += usize::from(matches!(tried, Outcome::Row(_)));
        (tried, now)
    }

    /// Looks at what is there now. A transaction with a snapshot from before may not see what is in its way.
    pub fn look<T>(&mut self, at: impl Fn(&Db, u64) -> T) -> T {
        let db = self.turn.db();
        let xid = db.begin(false);
        let found = at(db, xid);
        db.abort(xid);
        found
    }
}

impl Insert {
    /// What EXPLAIN shows for the step that writes
    fn lines(&self) -> Vec<String> {
        let table = &self.rules.table;
        let mut lines = vec![format!("Insert on {}", table.name)];
        if let Some(conflict) = &self.conflict {
            let what = if conflict.update.is_some() { "UPDATE" } else { "NOTHING" };
            lines.push(format!("  Conflict Resolution: {what}"));
            if !conflict.indexes.is_empty() {
                let names = table
                    .indexes
                    .iter()
                    .filter(|i| conflict.indexes.contains(&i.number))
                    .map(|i| super::schema::bare(&i.name))
                    .collect::<Vec<_>>();
                lines.push(format!("  Conflict Arbiter Indexes: {}", names.join(", ")));
            }
        }
        lines
    }
}

/// The expressions in a SET
fn values(set: &Set) -> impl Iterator<Item = &Exp> {
    set.iter().map(|(_, exp)| exp)
}

/// The row with new values, which are worked out from `source`
fn set_all<'e>(
    set: impl IntoIterator<Item = &'e (usize, Exp)>,
    mut row: Row,
    source: &Row,
    work: &Work,
) -> Result<Row, Error> {
    for (column, exp) in set {
        row[*column] = exp.eval(source, work)?;
    }
    Ok(row)
}

/// Whether a statement that writes has subqueries that depend on its rows. They have to give the same answer again once
/// it writes.
fn asks<'e>(exps: impl Iterator<Item = &'e Exp>) -> Result<bool, Error> {
    let mut asks = false;
    for exp in exps {
        if let Some(Exp::Sub(sub, _)) = exp.find(&|part| matches!(part, Exp::Sub(sub, _) if sub.is_random)) {
            let what = "a subquery with a random value that uses the rows of an INSERT, UPDATE or DELETE";
            return Err(Error::unsupported(what).at(sub.places[0]));
        }
        asks |= exp.has(&|part| matches!(part, Exp::Sub(..)));
    }
    Ok(asks)
}

pub fn source(table: &Table, alias: Option<&Name>, first: usize) -> Source {
    let bare = super::schema::bare(&table.name);
    let name = alias.map_or(bare, |a| &a.text).to_string();
    let hidden = alias.map(|_| bare.to_string());
    let schema = if alias.is_none() { super::schema::of(&table.name) } else { "" }.to_string();
    let (key, columns) = (table.key().to_vec(), fields(columns_of(table, 0), first));
    Source { name, hidden, schema, key, columns, ..Source::default() }
}

/// The place of a column that a statement writes to
pub fn column_of(table: &Table, name: &Name) -> Result<usize, Error> {
    table.column(&name.text).ok_or_else(|| {
        let message = format!("column \"{}\" of relation \"{}\" does not exist", name.text, table.name);
        Error::new("42703", message).at(name.at)
    })
}

/// A subscripted INSERT starts with NULL, even for a column with a default.
fn insert_part(
    binder: &mut Binder<'_, '_>,
    set: &mut Set,
    column: usize,
    kind: Type,
    target: &ast::InsertColumn,
    value: Option<super::bind::Typed>,
) -> Result<(), Error> {
    let ast::InsertColumn { name, path } = target;
    if kind.is_vector() {
        return Err(Error::unsupported("an entry of a vector as a column").at(name.at));
    }
    if !matches!(kind, Type::Array(_) | Type::Jsonb) {
        return Err(Error::new(
            "42804",
            format!("cannot subscript type {} because it does not support subscripting", kind.name()),
        ));
    }
    let it = value.ok_or_else(|| Error::new("0A000", "cannot set an array element to DEFAULT").at(name.at))?;
    let (op, update) = binder.subscript_assignment(name, kind, path, it)?;
    match set.iter_mut().find(|(at, _)| *at == column) {
        Some((_, Exp::Call(previous, args))) if *previous == op => args.extend(update),
        None => {
            let mut args = vec![Exp::value(Value::Null)];
            args.extend(update);
            set.push((column, Exp::Call(op, args)));
        }
        _ => return Err(internal("unexpected INSERT target")),
    }
    Ok(())
}

/// Whether as many values are there as columns. `places` is where the values are in the text.
fn check_count(insert: &ast::Insert, columns: usize, places: &[Option<usize>]) -> Result<(), Error> {
    if let Some(first) = places.get(columns) {
        return Err(Error { at: *first, ..Error::new("42601", "INSERT has more expressions than target columns") });
    }
    match insert.columns.get(places.len()) {
        Some(target) => Err(Error::new("42601", "INSERT has more target columns than expressions").at(target.name.at)),
        None => Ok(()),
    }
}

fn is_always(column: &str) -> String {
    format!("Column \"{column}\" is an identity column defined as GENERATED ALWAYS.")
}

/// GENERATED ALWAYS takes no value from a statement, unless OVERRIDING says what to do.
fn check_identities(table: &Table, targets: &[usize], rows: &Rows, overriding: bool) -> Result<(), Error> {
    for (place, column) in targets.iter().map(|column| &table.columns[*column]).enumerate() {
        let is_given = match rows {
            Rows::Values(rows) => rows.iter().any(|row| row.get(place).is_some_and(Option::is_some)),
            _ => true,
        };
        if is_given && column.generated.is_some() {
            let name = &column.name.text;
            return Err(Error::new("428C9", format!("cannot insert a non-DEFAULT value into column \"{name}\""))
                .detail(format!("Column \"{name}\" is a generated column.")));
        }
        if is_given && !overriding && column.identity == Some(Identity::Always) {
            let name = &column.name.text;
            return Err(Error::new("428C9", format!("cannot insert a non-DEFAULT value into column \"{name}\""))
                .detail(is_always(name))
                .hint("Use OVERRIDING SYSTEM VALUE to override."));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::Database;

    /// So no transaction is refused that has room in a commit, and none goes on that hasn't.
    #[test]
    fn a_transaction_knows_the_size_of_its_commit() {
        let db = Database::memory();
        let mut me = db.connect();
        // A shorter log would have other commits.
        db.store.kept.lock().unwrap().look = usize::MAX;
        me.run("CREATE TABLE old (id int PRIMARY KEY)").unwrap();
        me.run("BEGIN; CREATE TABLE t (id int PRIMARY KEY, s text, f bool)").unwrap();
        me.run("INSERT INTO t SELECT n, 'row ' || n, n > 9 FROM generate_series(1, 60) n").unwrap();
        me.run("UPDATE t SET s = NULL WHERE id < 20; UPDATE t SET s = s || s; DELETE FROM t WHERE id > 40").unwrap();
        me.run("INSERT INTO t VALUES (1), (100) ON CONFLICT (id) DO UPDATE SET f = NULL, s = 'again'").unwrap();
        // What is taken back is in no commit.
        me.run("SAVEPOINT a; UPDATE t SET s = 'gone'; ALTER TABLE t ADD n int DEFAULT 5; ROLLBACK TO a").unwrap();
        // This writes all rows once more, into a table that has the index.
        me.run("CREATE INDEX ON t (s); DROP TABLE old").unwrap();
        let (size, before) = (me.transaction.as_ref().unwrap().size, db.log_bytes().unwrap().len());
        me.run("COMMIT").unwrap();
        // The log puts 20 bytes in front of a commit.
        assert_eq!(db.log_bytes().unwrap().len(), before + 20 + size);
    }

    /// Only a write says who has a key, so ON CONFLICT and the error for a duplicate try one and take it back. The
    /// engine keeps such a row until the next VACUUM, and a program can repeat such an INSERT for months.
    #[test]
    fn rows_that_were_only_tried_do_not_pile_up() {
        let db = Database::memory();
        let mut me = db.connect();
        me.run("CREATE TABLE t (id int PRIMARY KEY, u int UNIQUE); INSERT INTO t VALUES (0, 0)").unwrap();
        let stored = || db.store.enter().unwrap().db().stored();
        let before = stored();
        for id in 1..100 {
            me.run(&format!("INSERT INTO t VALUES ({id}, 0) ON CONFLICT DO NOTHING")).unwrap();
        }
        assert_eq!(stored(), before);
        me.run("BEGIN ISOLATION LEVEL REPEATABLE READ").unwrap();
        me.run("INSERT INTO t SELECT n, n FROM generate_series(1, 100) AS n ON CONFLICT DO NOTHING; COMMIT").unwrap();
        assert_eq!(stored(), before + 100);
        for id in 1000..5000 {
            assert!(me.run(&format!("INSERT INTO t VALUES ({id}, 0)")).is_err());
            assert!(stored() < 1200);
        }
    }
}
