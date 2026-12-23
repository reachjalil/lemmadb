//! What a statement does, once it has the engine and a transaction in it.
//!
//! First its names and types are settled, which is all that `prepare` needs. Then it reads all that it has
//! to know, and only then it writes, so it never sees its own changes. If another transaction is in the way
//! of a write, it waits, and then looks again at the row, which may have changed in the meantime.

use super::ast::{self, Assign, Expr, Identity, Item, Name, Rows, Statement};
use super::bind::{Binder, CHECKS, Context, DEFAULTS, Source};
use super::catalog::{
    Index, Kept, Known, SCHEMA_HINT, SCHEMA_NAME, Table, next_value, number_at, rows_of, write_counters,
};
use super::eval::{Exp, internal, is_null, is_true};
use super::select::{self, Condition, Query, columns_of, outputs, passes, under};
use super::types::Type;
use crate::store::{Limits, Store, Turn};
use crate::{Answer, Column, Error, Value};
use lemmadb_core::lemma_core::rowlock::RowMode;
use lemmadb_core::lemma_core::{Db, Outcome};
use lemmadb_core::lemma_row::{compare_rows, copy_row, copy_value};
use lemmadb_core::lemma_wal::MAX_PAYLOAD;
use std::collections::HashSet;
use std::sync::{Arc, MutexGuard, PoisonError};
use std::time::Instant;

pub type Row = Vec<Value>;

/// A transaction of the engine, and what its session has to know about it.
#[derive(Clone)]
pub struct Transaction {
    pub xid: u64,
    pub repeatable: bool,
    /// How many rows it has written, also only to try them, and numbers of `serial` columns, so that the store knows
    /// when to clean up
    pub written: usize,
    /// How many bytes they need in the log
    size: usize,
    /// The engine's numbers of the tables that it has made
    pub made: Vec<usize>,
    /// Whether it has claimed a table, so that nobody can drop that before it ends
    claims: bool,
    /// Where the log ended when it took the snapshot that it keeps, or `u64::MAX` if it keeps none
    pub sees: u64,
    /// Whether it has changed a definition
    pub defines: bool,
    /// Where the log ended after its last number of a `serial` column. They are stored with its end, whatever that is.
    pub numbers: u64,
}

impl Transaction {
    pub fn new(xid: u64, repeatable: bool) -> Transaction {
        let (made, sees) = (Vec::new(), u64::MAX);
        Transaction { xid, repeatable, written: 0, size: 0, made, claims: false, sees, defines: false, numbers: 0 }
    }

    /// Whether the next statement of the session needs this one. READ COMMITTED looks at everything anew for each
    /// statement, so after one that only reads a new transaction does as well.
    pub fn is_needed(&self) -> bool {
        self.repeatable || self.claims || self.written > 0
    }

    /// Begins one in the engine.
    pub fn begin(turn: &mut Turn, repeatable: bool) -> Transaction {
        let sees = if repeatable { turn.end() } else { u64::MAX };
        Transaction { sees, ..Transaction::new(turn.begin(repeatable), repeatable) }
    }

    pub fn view(&self) -> (u64, u64) {
        (self.xid, self.sees)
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
    /// Whether this is the only statement of its transaction
    pub is_alone: bool,
    /// Whether it has waited, so that rows may have changed since it read them
    waited: bool,
    pub notices: Vec<Error>,
    /// What EXPLAIN shows, if this is for one
    pub plan: Option<Vec<String>>,
    /// What it shows for each subquery
    pub subplans: Vec<Vec<String>>,
    /// How many bytes the rows take that its queries have made
    pub made: usize,
}

/// A statement whose names and types are settled.
pub enum Ready<'q> {
    Query(Query<'q>),
    Insert(Insert<'q>),
    Change(Change<'q>),
    Explain(Box<Ready<'q>>, Vec<Column>),
    /// One that has no expressions to settle
    Other(&'q Statement),
}

/// What every row of a table has to meet
struct Rules {
    table: Arc<Table>,
    checks: Vec<Exp>,
}

/// Where the value of a column comes from
#[derive(Clone)]
enum Fill {
    Value(Exp),
    /// The counter of the column
    Next,
}

/// Columns that a statement gives a value to, and what they get
type Set = Vec<(usize, Fill)>;

/// The columns of the answer, and what they show of each row
type Returning = Option<(Vec<Column>, Vec<Exp>)>;

pub struct Insert<'q> {
    rules: Rules,
    rows: Supply<'q>,
    /// What each column of the table gets where a row has nothing of its own for it
    fills: Vec<Fill>,
    conflict: Option<Conflict>,
    returning: Returning,
}

/// The new rows
enum Supply<'q> {
    Values(Vec<Set>),
    /// Those of a query, whose columns the fills use
    Query(Box<Query<'q>>),
}

struct Conflict {
    /// The engine's number of the index that decides, or `None` for all that are unique
    index: Option<usize>,
    /// DO UPDATE with its condition, over the row that is there and the new one behind it
    update: Option<(Set, Option<Exp>)>,
}

impl Conflict {
    /// Whether a row that has the same key in this index is what ON CONFLICT is about
    fn is_about(&self, index: &Index) -> bool {
        index.unique && self.index.is_none_or(|number| number == index.number)
    }
}

/// UPDATE or DELETE
pub struct Change<'q> {
    rules: Rules,
    /// The alias, or the name of the table
    name: String,
    conditions: Vec<Condition<'q>>,
    /// `None` for DELETE
    set: Option<Set>,
    returning: Returning,
}

impl Ready<'_> {
    /// The columns of the answer, or `None` if there are no rows in it
    pub fn columns(&self) -> Option<&[Column]> {
        match self {
            Ready::Query(query) => Some(&query.columns),
            Ready::Explain(_, columns) => Some(columns),
            Ready::Insert(Insert { returning, .. }) | Ready::Change(Change { returning, .. }) => {
                returning.as_ref().map(|(columns, _)| &columns[..])
            }
            Ready::Other(_) => None,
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
    let error = if name.text.starts_with("pg_") {
        // PostgreSQL finds its catalog without the schema, and all names in it begin like this.
        Error::unsupported(format!("the catalog table {}", name.text)).hint(SCHEMA_HINT)
    } else {
        Error::new("42P01", format!("relation \"{}\" does not exist", name.text))
    };
    error.at(name.at)
}

/// The error for a statement that would change the catalog itself
pub fn is_catalog() -> Error {
    Error::new("42501", format!("permission denied: \"{SCHEMA_NAME}\" is a system catalog"))
}

/// The rows of a unique index that have the key of this row, other than the row itself
fn holder(db: &Db, xid: u64, table: &Table, index: &Index, row: &[Value], own: Option<u64>) -> Option<(u64, Row)> {
    let key: Row = index.columns.iter().map(|column| copy_value(&row[*column])).collect();
    let rows = db.index_scan(xid, table.number, index.number, &key).filter(|_| index.unique)?;
    rows.into_iter().find(|(id, _)| Some(*id) != own)
}

/// A row with the keys of these indexes and no other. A NULL is never in the way.
fn only_keys(indexes: &[&Index], row: &[Value]) -> Row {
    let is_key = |column| indexes.iter().any(|index| index.columns.contains(&column));
    (0..row.len()).map(|column| if is_key(column) { copy_value(&row[column]) } else { Value::Null }).collect()
}

/// `(a, b)=(1, x)`, for the detail of an error about a key
pub fn key_text(table: &Table, columns: &[usize], row: &[Value]) -> String {
    let names: Vec<String> = columns.iter().map(|column| table.columns[*column].name.to_string()).collect();
    let show = |column: &usize| table.columns[*column].kind.print(&row[*column]).unwrap_or("null".into());
    let values: Vec<String> = columns.iter().map(show).collect();
    format!("({})=({})", names.join(", "), values.join(", "))
}

fn duplicate(table: &Table, index: &Index, row: &[Value]) -> Error {
    Error::new("23505", format!("duplicate key value violates unique constraint \"{}\"", index.name))
        .detail(format!("Key {} already exists.", key_text(table, &index.columns, row)))
        .constraint(&table.name, &index.name)
}

impl Rules {
    /// Checks a row before it goes into the table.
    fn check(&self, row: &[Value], limits: &Limits) -> Result<(), Error> {
        let table = &self.table;
        let refuse = |code, message: String| {
            let show = |(column, value): (&ast::ColumnDef, &Value)| clipped(column.kind.print(value));
            let values: Vec<String> = table.columns.iter().zip(row).map(show).collect();
            Error::new(code, message).detail(format!("Failing row contains ({}).", values.join(", ")))
        };
        for (column, value) in table.columns.iter().zip(row) {
            if column.not_null && is_null(value) {
                let what = format!("null value in column \"{}\" of relation \"{}\"", column.name.text, table.name);
                let error = refuse("23502", format!("{what} violates not-null constraint"));
                return Err(error.column(&table.name, &column.name.text));
            }
        }
        for (check, exp) in table.checks.iter().zip(&self.checks) {
            // NULL is fine, and only a plain no isn't.
            if let Value::Flag(false) = exp.eval(row, limits)? {
                let what = format!("new row for relation \"{}\"", table.name);
                let error = refuse("23514", format!("{what} violates check constraint \"{}\"", check.name.text));
                return Err(error.constraint(&table.name, &check.name.text));
            }
        }
        Ok(())
    }
}

/// A value in the detail of an error, with at most 64 bytes of it, as in PostgreSQL
fn clipped(text: Option<String>) -> String {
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
            plan: None,
            subplans: Vec::new(),
            made: 0,
        }
    }

    /// What the sessions share. Nobody may keep this while it waits, since the others need it too.
    pub fn kept(&self) -> MutexGuard<'a, Kept> {
        self.store.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The table with this name, for a statement that reads it
    pub fn table(&mut self, name: &Name) -> Result<Arc<Table>, Error> {
        self.turn.read_definition(self.transaction.xid);
        let last = self.turn.definitions(self.transaction.view()).filter(|_| !self.transaction.defines);
        if let Some(table) = last.and_then(|last| self.known.since(last).get(&name.text)) {
            return Ok(table.clone());
        }
        let found = self.kept().table(self.turn.view(), self.transaction.xid, &name.text)?;
        let table = found.ok_or_else(|| no_relation(name))?;
        if let Some(last) = last {
            self.known.since(last).insert(name.text.clone(), table.clone());
        }
        Ok(table)
    }

    /// The rows of the catalog for the table with this name, once this transaction may write to it, or if it
    /// `closes` the table, once nobody else does. That holds until it ends. There are none without such a table.
    pub fn claim(&mut self, name: &str, closes: bool) -> Result<Vec<(u64, Row)>, Error> {
        loop {
            let rows = self.defined(name);
            let Some((_, first)) = rows.first() else { return Ok(rows) };
            let (xid, number) = (self.transaction.xid, number_at(first, 3));
            self.transaction.claims = true;
            let has_waited = self.turn.claim(xid, number, closes, &self.limits, &mut self.since)?;
            self.since = None;
            // After a wait, the name can belong to another table or to none.
            if !has_waited {
                return Ok(rows);
            }
        }
    }

    /// The rows of the catalog for a table as it is now. A REPEATABLE READ transaction may still see one that was
    /// dropped since its snapshot, or not see an index that was made since.
    pub fn defined(&mut self, name: &str) -> Vec<(u64, Row)> {
        let number_of = |rows: &[(u64, Row)]| rows.first().map(|(_, row)| number_at(row, 3));
        self.turn.read_definition(self.transaction.xid);
        let rows = rows_of(self.turn.view(), self.transaction.xid, name);
        let number = number_of(&rows);
        if !self.transaction.repeatable || number.is_none_or(|number| self.transaction.made.contains(&number)) {
            return rows;
        }
        let now = self.look(|db, xid| rows_of(db, xid, name));
        if number_of(&now) == number { now } else { Vec::new() }
    }

    /// Puts a step on top of what EXPLAIN shows so far. The lines are only made if this is for one.
    pub fn step(&mut self, lines: impl FnOnce() -> Vec<String>) {
        if let Some(plan) = &mut self.plan {
            let mut all = lines();
            if !plan.is_empty() {
                all.extend(under(std::mem::take(plan)));
            }
            *plan = all;
        }
    }

    /// Lets others work until this transaction has ended, which has a row or a key that is wanted.
    pub fn wait(&mut self, holder: u64) -> Result<(), Error> {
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
        self.transaction.defines = true;
        self.wrote(size)
    }

    // ---- Names and types

    pub fn bind<'q>(&mut self, statement: &'q Statement) -> Result<Ready<'q>, Error> {
        Ok(match statement {
            Statement::Select(select) => Ready::Query(select::bind(self, select, false)?.0),
            Statement::Insert(insert) => Ready::Insert(self.bind_insert(insert)?),
            Statement::Update(update) => {
                let (alias, filter) = (&update.alias, &update.filter);
                Ready::Change(self.bind_change(&update.table, alias, Some(&update.set), filter, &update.returning)?)
            }
            Statement::Delete(delete) => Ready::Change(self.bind_change(
                &delete.table,
                &delete.alias,
                None,
                &delete.filter,
                &delete.returning,
            )?),
            Statement::Explain(inner) => {
                // The subqueries run while their names are settled, and it shows their steps too.
                self.plan = Some(Vec::new());
                let columns = vec![Column { name: "QUERY PLAN".to_string(), kind: Type::Text }];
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

    /// The table that a statement writes to
    fn target(&mut self, name: &Name) -> Result<Rules, Error> {
        if name.text == SCHEMA_NAME {
            return Err(is_catalog());
        }
        let rows = self.claim(&name.text, false)?;
        if rows.is_empty() {
            return Err(no_relation(name));
        }
        let table = self.kept().read(&rows)?;
        let checks = self.bind_checks(&table)?;
        Ok(Rules { table, checks })
    }

    pub fn bind_checks(&mut self, table: &Table) -> Result<Vec<Exp>, Error> {
        let sources = [source(table, None, 0)];
        let mut binder = Binder::new(&sources, self, CHECKS);
        table.checks.iter().map(|check| binder.condition(&check.expr, "CHECK")).collect()
    }

    /// What a column gets if nobody gives it a value
    fn default(&mut self, table: &Table, column: usize) -> Result<Fill, Error> {
        let definition = &table.columns[column];
        if definition.identity.is_some() {
            return Ok(Fill::Next);
        }
        let Some(default) = &definition.default else { return Ok(Fill::Value(Exp::value(Value::Null))) };
        let mut binder = Binder::new(&[], self, DEFAULTS);
        let it = binder.expr(default)?;
        Ok(Fill::Value(binder.assign(it, &definition.name.text, definition.kind, "default expression")?))
    }

    pub fn bind_defaults(&mut self, table: &Table) -> Result<(), Error> {
        (0..table.columns.len()).try_for_each(|column| self.default(table, column).map(|_| ()))
    }

    fn bind_insert<'q>(&mut self, insert: &'q ast::Insert) -> Result<Insert<'q>, Error> {
        let rules = self.target(&insert.table)?;
        let table = &rules.table;
        let mut targets = Vec::new();
        for name in &insert.columns {
            let column = column_of(table, name)?;
            if targets.contains(&column) {
                let message = format!("column \"{}\" specified more than once", name.text);
                return Err(Error::new("42701", message).at(name.at));
            }
            targets.push(column);
        }
        if insert.columns.is_empty() {
            targets.extend(0..table.columns.len());
        }
        let fills = (0..table.columns.len()).map(|column| self.default(table, column));
        let mut fills: Vec<Fill> = fills.collect::<Result<_, _>>()?;
        let rows = match &insert.rows {
            Rows::Defaults => Supply::Values(vec![Set::new()]),
            Rows::Values(rows) => {
                let mut sets = Vec::new();
                for row in rows {
                    if row.len() != rows[0].len() {
                        let place = row.iter().flatten().next().map_or(insert.table.at, |expr| expr.at);
                        return Err(Error::new("42601", "VALUES lists must all be the same length").at(place));
                    }
                    let places: Vec<Option<usize>> = row.iter().map(|value| Some(value.as_ref()?.at)).collect();
                    check_count(insert, targets.len(), &places)?;
                    sets.push(self.bind_row(table, &targets, row)?);
                }
                Supply::Values(sets)
            }
            Rows::Select(select) => {
                let (query, values) = select::bind(self, select, true)?;
                let places: Vec<Option<usize>> = values.iter().map(|it| Some(it.at)).collect();
                check_count(insert, targets.len(), &places)?;
                let mut binder = Binder::new(&[], self, "");
                for (column, it) in targets.iter().zip(values) {
                    check_identity(table, *column)?;
                    let definition = &table.columns[*column];
                    let value = binder.assign(it, &definition.name.text, definition.kind, "expression")?;
                    fills[*column] = Fill::Value(value);
                }
                Supply::Query(Box::new(query))
            }
        };
        let conflict = insert.conflict.as_ref().map(|conflict| self.bind_conflict(table, conflict)).transpose()?;
        let returning = self.bind_returning(table, None, &insert.returning)?;
        Ok(Insert { rows, fills, conflict, returning, rules })
    }

    /// One row of VALUES. A column with DEFAULT is left out.
    fn bind_row(&mut self, table: &Table, targets: &[usize], row: &[Option<Expr>]) -> Result<Set, Error> {
        let mut set = Set::new();
        for (column, expr) in targets.iter().zip(row) {
            let Some(expr) = expr else { continue };
            check_identity(table, *column)?;
            let definition = &table.columns[*column];
            let mut binder = Binder::new(&[], self, "VALUES");
            let it = binder.expr(expr)?;
            let value = binder.assign(it, &definition.name.text, definition.kind, "expression")?;
            set.push((*column, Fill::Value(value)));
        }
        Ok(set)
    }

    fn bind_conflict(&mut self, table: &Table, conflict: &ast::Conflict) -> Result<Conflict, Error> {
        let mut columns = Vec::new();
        for name in &conflict.columns {
            let none = || Error::new("42703", format!("column \"{}\" does not exist", name.text)).at(name.at);
            columns.push(table.column(&name.text).ok_or_else(none)?);
        }
        let same = |index: &&Index| {
            index.unique
                && index.columns.iter().all(|column| columns.contains(column))
                && columns.iter().all(|column| index.columns.contains(column))
        };
        let index = table.indexes.iter().find(same).map(|index| index.number);
        if index.is_none() && !columns.is_empty() {
            let message = "there is no unique or exclusion constraint matching the ON CONFLICT specification";
            return Err(Error::new("42P10", message));
        }
        let Some((set, filter)) = &conflict.update else { return Ok(Conflict { index, update: None }) };
        let excluded = Source { name: "excluded".to_string(), ..source(table, None, table.columns.len()) };
        let sources = [source(table, None, 0), excluded];
        let set = self.bind_set(table, &sources, set)?;
        let mut binder = Binder::new(&sources, self, "WHERE");
        let filter = filter.as_ref().map(|filter| binder.condition(filter, "WHERE")).transpose()?;
        Ok(Conflict { index, update: Some((set, filter)) })
    }

    fn bind_set(&mut self, table: &Table, sources: &[Source], set: &[Assign]) -> Result<Set, Error> {
        let mut all = Set::new();
        for Assign { column: name, field, value } in set {
            let is_table = field.is_some() && sources[0].name == name.text;
            let hint = "SET target columns cannot be qualified with the relation name.";
            let column = column_of(table, name).map_err(|error| if is_table { error.hint(hint) } else { error })?;
            if let Some(field) = field {
                let what = format!("cannot assign to field \"{}\" of column \"{}\"", field.text, name.text);
                let kind = table.columns[column].kind.name();
                let message = format!("{what} because its type {kind} is not a composite type");
                return Err(Error::new("42804", message).at(name.at));
            }
            if all.iter().any(|(other, _)| *other == column) {
                return Err(Error::new("42601", format!("multiple assignments to same column \"{}\"", name.text)));
            }
            let definition = &table.columns[column];
            let fill = match value {
                None => self.default(table, column)?,
                Some(_) if definition.identity == Some(Identity::Always) => {
                    let message = format!("column \"{}\" can only be updated to DEFAULT", name.text);
                    return Err(Error::new("428C9", message).detail(is_always(&name.text)));
                }
                Some(value) => {
                    let mut binder = Binder::new(sources, self, "UPDATE");
                    let it = binder.expr(value)?;
                    Fill::Value(binder.assign(it, &name.text, definition.kind, "expression")?)
                }
            };
            all.push((column, fill));
        }
        Ok(all)
    }

    fn bind_change<'q>(
        &mut self,
        name: &Name,
        alias: &Option<Name>,
        set: Option<&[Assign]>,
        filter: &'q Option<Expr>,
        returning: &[Item],
    ) -> Result<Change<'q>, Error> {
        let rules = self.target(name)?;
        let table = &rules.table;
        let sources = [source(table, alias.as_ref(), 0)];
        let mut binder = Binder::new(&sources, self, "WHERE");
        let conditions = match filter {
            Some(filter) => select::conditions(&mut binder, filter, "WHERE")?,
            None => Vec::new(),
        };
        let returning = self.bind_returning(table, alias.as_ref(), returning)?;
        // PostgreSQL finds a mistake in SET last.
        let set = set.map(|set| self.bind_set(table, &sources, set)).transpose()?;
        let [Source { name, .. }] = sources;
        Ok(Change { rules, name, conditions, set, returning })
    }

    fn bind_returning(&mut self, table: &Table, alias: Option<&Name>, items: &[Item]) -> Result<Returning, Error> {
        if items.is_empty() {
            return Ok(None);
        }
        let sources = [source(table, alias, 0)];
        let mut binder = Binder::new(&sources, self, "RETURNING");
        let outputs = outputs(&mut binder, items, false)?;
        Ok(Some(outputs.into_iter().map(|(name, it)| (Column { name, kind: it.kind }, it.exp)).unzip()))
    }

    // ---- Work

    pub fn run(&mut self, ready: &Ready) -> Result<Answer, Error> {
        if matches!(ready, Ready::Other(_)) {
            self.turn.rest_on_all();
        }
        let answer = self.answer_to(ready);
        // After an error too, since the numbers that it has used are gone.
        if !matches!(ready, Ready::Query(_) | Ready::Explain(..)) {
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
                let rows = self.query(query)?;
                Ok(self.answer(format!("SELECT {}", rows.len()), Some(query.columns.clone()), rows))
            }
            Ready::Insert(insert) => self.insert(insert),
            Ready::Change(change) => self.change(change),
            Ready::Explain(inner, columns) => {
                self.explain(inner)?;
                let mut lines = self.plan.take().unwrap_or_default();
                for (at, steps) in std::mem::take(&mut self.subplans).into_iter().enumerate() {
                    lines.push(format!("  InitPlan {}", at + 1));
                    lines.extend(under(steps).map(|line| format!("  {line}")));
                }
                let rows = lines.into_iter().map(|line| vec![Value::Text(line.into())]).collect();
                Ok(self.answer("EXPLAIN".to_string(), Some(columns.clone()), rows))
            }
            Ready::Other(Statement::CreateTable(create)) => self.create_table(create),
            Ready::Other(Statement::CreateIndex(create)) => self.create_index(create),
            Ready::Other(Statement::DropTable(drop)) => self.drop_table(drop),
            Ready::Other(Statement::Vacuum(_)) => Ok(self.answer("VACUUM".to_string(), None, Vec::new())),
            Ready::Other(_) => Err(internal("a statement came to the wrong place")),
        }
    }

    pub fn answer(&mut self, tag: String, columns: Option<Vec<Column>>, rows: Vec<Row>) -> Answer {
        Answer { tag, columns, rows, notices: std::mem::take(&mut self.notices) }
    }

    /// Does what a statement reads, which says how it is done, and none of what it writes.
    fn explain(&mut self, ready: &Ready) -> Result<(), Error> {
        match ready {
            Ready::Query(query) => self.query(query).map(|_| ()),
            Ready::Change(change) => {
                let conditions: Vec<&Condition> = change.conditions.iter().collect();
                self.fetch(&change.rules.table, &change.name, &conditions, 0)?;
                let (what, table) = (if change.set.is_some() { "Update" } else { "Delete" }, &change.rules.table.name);
                let alias = if change.name == *table { String::new() } else { format!(" {}", change.name) };
                self.step(|| vec![format!("{what} on {table}{alias}")]);
                Ok(())
            }
            Ready::Insert(insert) => {
                match &insert.rows {
                    Supply::Values(rows) if rows.len() > 1 => {
                        self.step(|| vec!["Values Scan on \"*VALUES*\"".to_string()]);
                    }
                    Supply::Values(_) => self.step(|| vec!["Result".to_string()]),
                    Supply::Query(query) => self.query(query).map(|_| ())?,
                }
                self.step(|| insert.lines());
                Ok(())
            }
            _ => Err(Error::unsupported("EXPLAIN of this statement")),
        }
    }

    /// The value that a column gets, from a row with what the expression needs
    fn filled(&mut self, table: &Table, column: usize, fill: &Fill, row: &[Value]) -> Result<Value, Error> {
        match fill {
            Fill::Value(exp) => exp.eval(row, &self.limits),
            Fill::Next => {
                let mut kept = self.kept();
                Ok(Value::Int(next_value(self.turn.db(), &mut kept, table, column)?))
            }
        }
    }

    fn insert(&mut self, insert: &Insert) -> Result<Answer, Error> {
        let table = &insert.rules.table;
        let sources: Vec<(&[(usize, Fill)], Row)> = match &insert.rows {
            Supply::Values(rows) => rows.iter().map(|own| (&own[..], Vec::new())).collect(),
            Supply::Query(query) => self.query(query)?.into_iter().map(|row| (&[][..], row)).collect(),
        };
        let mut touched = HashSet::new();
        let mut done = Vec::new();
        for (own, source) in sources {
            self.limits.check()?;
            let mut fills: Vec<&Fill> = insert.fills.iter().collect();
            own.iter().for_each(|(column, fill)| fills[*column] = fill);
            let mut row = Vec::with_capacity(fills.len());
            for (column, fill) in fills.into_iter().enumerate() {
                row.push(self.filled(table, column, fill, &source)?);
            }
            insert.rules.check(&row, &self.limits)?;
            done.extend(self.insert_row(insert, row, &mut touched)?);
        }
        self.done(format!("INSERT 0 {}", done.len()), &insert.returning, done)
    }

    /// The answer of a statement that has written rows. RETURNING gives them as they are now.
    fn done(&mut self, tag: String, returning: &Returning, rows: Vec<Row>) -> Result<Answer, Error> {
        Ok(match returning {
            Some((columns, items)) => {
                let rows = self.project(rows, items)?;
                self.answer(tag, Some(columns.clone()), rows)
            }
            None => self.answer(tag, None, Vec::new()),
        })
    }

    /// Inserts a row, or does what ON CONFLICT says, and gives the row that is there after it. `touched` has the
    /// rows that this statement has written, since it may not write one twice.
    fn insert_row(&mut self, insert: &Insert, row: Row, touched: &mut HashSet<u64>) -> Result<Option<Row>, Error> {
        let table = &insert.rules.table;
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
            let before = self.turn.db().mark(xid);
            match self.turn.db().insert(xid, number, copy_row(&row)) {
                Outcome::Row(id) => {
                    self.wrote(size_in_log(&row))?;
                    self.check_keys(table, &row, None);
                    touched.insert(id);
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
        let all: Vec<&Index> = table.indexes.iter().filter(|index| conflict.is_about(index)).collect();
        let db = self.turn.db();
        if !is_refused && all.iter().all(|index| holder(db, xid, table, index, row, None).is_none()) {
            return Ok(None);
        }
        let mut at = 0;
        while let Some(index) = all.get(at) {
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
                    let blocked = db.insert(xid, table.number, keys);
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
        touched: &mut HashSet<u64>,
    ) -> Result<Option<Option<Row>>, Error> {
        let table = &insert.rules.table;
        let Some((set, filter)) = &conflict.update else { return Ok(Some(None)) };
        if touched.contains(&id) {
            let message = "ON CONFLICT DO UPDATE command cannot affect row a second time";
            let hint = "Ensure that no rows proposed for insertion within the same command have duplicate \
                        constrained values.";
            return Err(Error::new("21000", message).hint(hint));
        }
        // Also if the condition isn't true, nobody else may change that row now.
        if !self.lock_row(table, id, &old)? {
            return Ok(None);
        }
        let mut both = copy_row(&old);
        both.extend(copy_row(row));
        if let Some(filter) = filter
            && !is_true(&filter.eval(&both, &self.limits)?)
        {
            return Ok(Some(None));
        }
        let new = self.changed(table, set, &old, &both)?;
        insert.rules.check(&new, &self.limits)?;
        let before = self.turn.db().mark(self.transaction.xid);
        match self.turn.update(self.transaction.xid, table.number, id, copy_row(&new)) {
            Outcome::Done => {
                self.wrote(size_in_log(&new))?;
                self.check_keys(table, &new, Some((id, &old)));
                touched.insert(id);
                Ok(Some(Some(new)))
            }
            Outcome::Missing => Ok(None),
            other => self.wait_or_fail(other, table, &new, Some(id), before).map(|_| None),
        }
    }

    /// The row with new values. They are worked out from `from`, which has the row and perhaps more.
    fn changed(&mut self, table: &Table, set: &[(usize, Fill)], row: &Row, from: &Row) -> Result<Row, Error> {
        let mut new = copy_row(row);
        for (column, fill) in set {
            new[*column] = self.filled(table, *column, fill, from)?;
        }
        Ok(new)
    }

    fn change(&mut self, change: &Change) -> Result<Answer, Error> {
        let conditions: Vec<&Condition> = change.conditions.iter().collect();
        let mut done = Vec::new();
        for (id, row) in self.fetch(&change.rules.table, &change.name, &conditions, 0)? {
            self.limits.check()?;
            done.extend(self.change_row(change, &conditions, id, row)?);
        }
        let what = if change.set.is_some() { "UPDATE" } else { "DELETE" };
        self.done(format!("{what} {}", done.len()), &change.returning, done)
    }

    /// Changes or deletes one row, and gives the new one, or the one that is gone. After a wait it looks at the
    /// row again. If that doesn't meet the condition any more, it stays as it is, and if it is gone, nothing happens.
    fn change_row(
        &mut self,
        change: &Change,
        conditions: &[&Condition],
        id: u64,
        mut row: Row,
    ) -> Result<Option<Row>, Error> {
        let table = &change.rules.table;
        let (xid, number) = (self.transaction.xid, table.number);
        loop {
            if self.waited {
                let Some(now) = self.turn.db().get(xid, number, id) else { return Ok(None) };
                if !passes(conditions, &now, &self.limits)? {
                    match self.lock_row(table, id, &now)? {
                        true => return Ok(None),
                        false => continue,
                    }
                }
                row = now;
            }
            let new = match &change.set {
                Some(set) => self.changed(table, set, &row, &row)?,
                None => copy_row(&row),
            };
            let before = self.turn.db().mark(xid);
            let outcome = if change.set.is_some() {
                change.rules.check(&new, &self.limits)?;
                self.turn.update(xid, number, id, copy_row(&new))
            } else {
                self.turn.db().delete(xid, number, id)
            };
            match outcome {
                Outcome::Done => {
                    self.wrote(if change.set.is_some() { size_in_log(&new) } else { GONE })?;
                    if change.set.is_some() {
                        self.check_keys(table, &new, Some((id, &row)));
                    }
                    return Ok(Some(new));
                }
                Outcome::Missing => return Ok(None),
                other => self.wait_or_fail(other, table, &new, Some(id), before)?,
            }
        }
    }

    /// Locks a row until the end of the transaction, also if that then leaves it as it is. `false` means that the row can
    /// be another one by now, or gone, and has to be looked at again.
    fn lock_row(&mut self, table: &Table, id: u64, row: &Row) -> Result<bool, Error> {
        loop {
            match self.turn.db().lock(self.transaction.xid, table.number, id, RowMode::NoKeyUpdate, true) {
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
        let (db, reader) = (self.turn.view(), self.turn.reader());
        let is_new = |index: &&Index| {
            old.is_none_or(|(_, old)| {
                let key = |row: &Row| index.columns.iter().map(|at| copy_value(&row[*at])).collect::<Row>();
                compare_rows(&key(old), &key(row)) != 1
            })
        };
        let own = old.map(|(id, _)| id);
        let mut indexes = table.indexes.iter().filter(|index| index.unique).filter(is_new);
        if indexes.any(|index| holder(db, reader, table, index, row, own).is_some()) {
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
                    return Err(duplicate(table, index, row));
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
        table.indexes.iter().filter(|index| index.unique).find(|index| {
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
        let tried = db.insert(probe, table.number, copy_row(keys));
        db.abort(probe);
        // If all of them were free, the engine keeps this row until the next VACUUM.
        self.transaction.written += usize::from(matches!(tried, Outcome::Row(_)));
        (tried, now)
    }

    /// Looks at what is there now. A transaction with a snapshot from before may not see what is in its way.
    fn look<T>(&mut self, at: impl Fn(&Db, u64) -> T) -> T {
        let db = self.turn.db();
        let xid = db.begin(false);
        let found = at(db, xid);
        db.abort(xid);
        found
    }
}

impl Insert<'_> {
    /// What EXPLAIN shows for the step that writes
    fn lines(&self) -> Vec<String> {
        let table = &self.rules.table;
        let mut lines = vec![format!("Insert on {}", table.name)];
        if let Some(conflict) = &self.conflict {
            let what = if conflict.update.is_some() { "UPDATE" } else { "NOTHING" };
            lines.push(format!("  Conflict Resolution: {what}"));
            let index = table.indexes.iter().find(|index| Some(index.number) == conflict.index);
            lines.extend(index.map(|index| format!("  Conflict Arbiter Indexes: {}", index.name)));
        }
        lines
    }
}

fn source(table: &Table, alias: Option<&Name>, first: usize) -> Source {
    let name = alias.map_or(&table.name, |alias| &alias.text).clone();
    Source { name, hidden: alias.map(|_| table.name.clone()), columns: columns_of(table), first }
}

/// The place of a column that a statement writes to
fn column_of(table: &Table, name: &Name) -> Result<usize, Error> {
    table.column(&name.text).ok_or_else(|| {
        let message = format!("column \"{}\" of relation \"{}\" does not exist", name.text, table.name);
        Error::new("42703", message).at(name.at)
    })
}

/// Whether as many values are there as columns. `places` is where the values are in the text.
fn check_count(insert: &ast::Insert, columns: usize, places: &[Option<usize>]) -> Result<(), Error> {
    if let Some(first) = places.get(columns) {
        return Err(Error { at: *first, ..Error::new("42601", "INSERT has more expressions than target columns") });
    }
    match insert.columns.get(places.len()) {
        Some(name) => Err(Error::new("42601", "INSERT has more target columns than expressions").at(name.at)),
        None => Ok(()),
    }
}

fn is_always(column: &str) -> String {
    format!("Column \"{column}\" is an identity column defined as GENERATED ALWAYS.")
}

/// GENERATED ALWAYS takes no value from a statement.
fn check_identity(table: &Table, column: usize) -> Result<(), Error> {
    let column = &table.columns[column];
    if column.identity != Some(Identity::Always) {
        return Ok(());
    }
    let name = &column.name.text;
    Err(Error::new("428C9", format!("cannot insert a non-DEFAULT value into column \"{name}\""))
        .detail(is_always(name))
        .hint("Use OVERRIDING SYSTEM VALUE to override."))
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
