//! What tables and indexes there are, as rows of the engine like any others.
//!
//! The text of a definition is the catalog, as in SQLite. The engine's table 0 has a row for each table and
//! each index. A transaction reads it under its own snapshot and writes to it like to any table, so that
//! CREATE TABLE and DROP TABLE are undone with the transaction that did them.
//!
//! The engine makes tables and indexes at once and can't drop them. So a name that is gone leaves a table
//! that nobody can find, and the next compaction leaves it out.

use super::ast::{Check, ColumnDef, CreateIndex, CreateTable, Drop, Name, Statement};
use super::bind::is_system;
use super::eval::{internal, is_null};
use super::parse::{free_name, key_name, parse};
use super::run::{GONE, Row, Work, failure, is_catalog, key_text, size_in_log};
use super::types::Type;
use crate::store::Turn;
use crate::{Answer, Error, Value};
use lemmadb_core::lemma_core::{Db, Outcome};
use lemmadb_core::lemma_row::{Value::Int, Value::Null, copy_row, copy_value, encode_row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The engine's table with the definitions, and the name that a query can read it by
pub const SCHEMA: usize = 0;
pub const SCHEMA_NAME: &str = "lemma_schema";
const SCHEMA_SQL: &str = "CREATE TABLE lemma_schema (kind text NOT NULL, name text NOT NULL, \
    parent text NOT NULL, number bigint NOT NULL, sql text)";
/// The hint for whoever asks PostgreSQL's catalog. Commands of psql such as \d do, and then their user sees this.
pub const SCHEMA_HINT: &str = "SELECT * FROM lemma_schema shows the tables and indexes.";
/// The indexes of that table: on the name, which is unique, and on the table that a row belongs to
const BY_NAME: usize = 0;
const BY_PARENT: usize = 1;

/// The engine's table with the counters of identity columns: a table, a column, and the next value
pub const COUNTERS: usize = 1;

/// PostgreSQL's limits
pub const MOST_COLUMNS: usize = 1600;
pub const MOST_KEYS: usize = 32;

/// What the sessions of a database share besides the engine. All of it can be read again from the engine.
#[derive(Default)]
pub struct Kept {
    /// Tables by the rows of the catalog that define them, so that no text is read twice
    pub tables: HashMap<Vec<u8>, Arc<Table>>,
    /// The next value of each identity column that was used, by the engine's number of the table and the column
    pub counters: HashMap<(usize, usize), i64>,
    /// Those that have moved since they were written to the log
    pub counted: Vec<(usize, usize)>,
    /// How long the log may get before anybody looks again whether it could be shorter
    pub look: usize,
}

#[derive(Debug)]
pub struct Table {
    pub name: String,
    /// The engine's number for it
    pub number: usize,
    pub columns: Vec<ColumnDef>,
    /// By name, which is the order in which PostgreSQL checks them
    pub checks: Vec<Check>,
    /// In the engine's order
    pub indexes: Vec<Index>,
}

#[derive(Debug)]
pub struct Index {
    pub name: String,
    /// The engine's number for it, among those of its table
    pub number: usize,
    pub columns: Vec<usize>,
    pub unique: bool,
    pub primary: bool,
}

/// One row of the catalog
pub fn entry(kind: &str, name: &str, parent: &str, number: usize, sql: Option<String>) -> Vec<Value> {
    let text = |text: &str| Value::Text(text.into());
    vec![text(kind), text(name), text(parent), Int(number as i64), sql.map_or(Null, |sql| text(&sql))]
}

/// The text in a column of a row of the catalog, or nothing for a NULL
pub fn text_at(row: &[Value], column: usize) -> &str {
    match &row[column] {
        Value::Text(bytes) => std::str::from_utf8(bytes).unwrap_or_default(),
        _ => "",
    }
}

pub fn number_at(row: &[Value], column: usize) -> usize {
    if let Int(number) = &row[column] { *number as usize } else { usize::MAX }
}

/// The rows of a table and of its indexes, the table first
pub fn rows_of(db: &Db, xid: u64, table: &str) -> Vec<(u64, Row)> {
    let mut rows = db.index_scan(xid, SCHEMA, BY_PARENT, &[Value::Text(table.into())]).unwrap_or_default();
    rows.sort_unstable_by_key(|(_, row)| (text_at(row, 0) != "table", number_at(row, 3)));
    rows
}

/// The row of a table or an index, whichever has this name
pub fn row_named(db: &Db, xid: u64, name: &str) -> Option<(u64, Vec<Value>)> {
    db.index_scan(xid, SCHEMA, BY_NAME, &[Value::Text(name.into())])?.pop()
}

impl Kept {
    /// The table with this name, if this transaction sees one
    pub fn table(&mut self, db: &Db, xid: u64, name: &str) -> Result<Option<Arc<Table>>, Error> {
        let mut rows = rows_of(db, xid, name);
        if name == SCHEMA_NAME {
            rows.push((0, entry("table", name, name, SCHEMA, Some(SCHEMA_SQL.into()))));
            rows.push((0, entry("index", "lemma_schema_name", name, BY_NAME, Some(index_on("name", "UNIQUE ")))));
            rows.push((0, entry("index", "lemma_schema_parent", name, BY_PARENT, Some(index_on("parent", "")))));
        }
        if rows.is_empty() { Ok(None) } else { self.read(&rows).map(Some) }
    }

    /// The table that these rows of the catalog define, its own first
    pub fn read(&mut self, rows: &[(u64, Row)]) -> Result<Arc<Table>, Error> {
        let key: Vec<u8> = rows.iter().filter_map(|(_, row)| encode_row(row)).flatten().collect();
        if let Some(table) = self.tables.get(&key) {
            return Ok(table.clone());
        }
        // Old definitions stay until there are many, and then all go.
        if self.tables.len() >= 1000 {
            self.tables.clear();
        }
        let table = Arc::new(Table::read(rows)?);
        self.tables.insert(key, table.clone());
        Ok(table)
    }
}

fn index_on(column: &str, unique: &str) -> String {
    format!("CREATE {unique}INDEX lemma_schema_{column} ON lemma_schema ({column})")
}

impl Table {
    /// Reads the definition from the rows of the catalog, the table's own first.
    pub fn read(rows: &[(u64, Row)]) -> Result<Table, Error> {
        let own = &rows[0].1;
        let name = text_at(own, 1);
        let wrong = || misfit(&format!("\"{name}\" has an index or a definition of another one"));
        let create = match statement(own)? {
            Some(Statement::CreateTable(create)) if create.name.text == name => create,
            _ => return Err(wrong()),
        };
        let place = |name: &Name| create.columns.iter().position(|column| column.name == *name);
        let mut indexes = Vec::new();
        for (_, row) in &rows[1..] {
            let index = text_at(row, 1);
            let key = create.keys.iter().find(|key| key.name.text == index);
            let (columns, unique) = match (key, statement(row)?) {
                (Some(key), None) => (key.columns.clone(), true),
                (None, Some(Statement::CreateIndex(made))) if made.table.text == name => (made.columns, made.unique),
                _ => return Err(wrong()),
            };
            let columns = columns.iter().map(place).collect::<Option<_>>().ok_or_else(wrong)?;
            let primary = key.is_some_and(|key| key.primary);
            indexes.push(Index { name: index.to_string(), number: number_at(row, 3), columns, unique, primary });
        }
        if create.keys.iter().any(|key| indexes.iter().all(|index| index.name != key.name.text)) {
            return Err(wrong());
        }
        let mut checks = create.checks;
        checks.sort_unstable_by(|one, other| one.name.text.cmp(&other.name.text));
        Ok(Table { name: name.to_string(), number: number_at(own, 3), columns: create.columns, checks, indexes })
    }

    pub fn column(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|column| column.name.text == name)
    }

    /// The columns of the primary key, or none
    pub fn key(&self) -> &[usize] {
        self.indexes.iter().find(|index| index.primary).map_or(&[], |index| &index.columns)
    }
}

/// The statement in a row of the catalog. The index of a key has none, since its table's text has the key.
fn statement(row: &[Value]) -> Result<Option<Statement>, Error> {
    let unread = |error: Error| {
        let message = format!("the definition of \"{}\" can't be read by this version of LemmaDB", text_at(row, 1));
        let detail = format!("A newer version may have written it. This one says: {}", error.message);
        Error::new("0A000", message).detail(detail)
    };
    Ok(parse(text_at(row, 4)).map_err(unread)?.pop().map(|(_, statement)| statement))
}

/// The error for a log that LemmaDB can't have written
pub fn misfit(what: &str) -> Error {
    Error::new("XX001", format!("this log can't be used, since its catalog doesn't fit its tables: {what}"))
}

/// Makes the two tables of the catalog, or what a crash has left out of them. They are what every log begins with.
pub fn prepare(db: &mut Db) -> Result<(), Error> {
    let mut new = Db::new();
    let is_made = new.create_table(5) == Some(SCHEMA)
        && new.create_index(SCHEMA, vec![1], true) == Outcome::Done
        && new.create_index(SCHEMA, vec![2], false) == Outcome::Done
        && new.create_table(3) == Some(COUNTERS)
        && new.create_index(COUNTERS, vec![0, 1], true) == Outcome::Done;
    if !is_made {
        return Err(internal("the catalog can't be made"));
    }
    if new.log().starts_with(db.log()) {
        *db = new;
    } else if !db.log().starts_with(new.log()) {
        return Err(misfit("the catalog's own aren't the first ones"));
    }
    Ok(())
}

/// The next value of an identity column as the log has it, if there is one yet
pub fn stored(db: &mut Db, table: usize, column: usize) -> Option<i64> {
    let xid = db.begin(false);
    let found = db.index_scan(xid, COUNTERS, 0, &[Int(table as i64), Int(column as i64)]);
    db.abort(xid);
    found?.pop().map(|(_, row)| number_at(&row, 2) as i64)
}

/// The next value for an identity column. As in PostgreSQL it is used up, whatever becomes of the statement.
pub fn next_value(db: &mut Db, kept: &mut Kept, table: &Table, column: usize) -> Result<i64, Error> {
    let key = (table.number, column);
    let next = kept.counters.get(&key).copied().or_else(|| stored(db, table.number, column)).unwrap_or(1);
    let most = match table.columns[column].kind {
        Type::Int2 => i16::MAX.into(),
        Type::Int4 => i32::MAX.into(),
        _ => i64::MAX - 1,
    };
    if next > most {
        let name = format!("{}_{}_seq", table.name, table.columns[column].name.text);
        let message = format!("nextval: reached maximum value of sequence \"{name}\" ({most})");
        return Err(Error::new("2200H", message));
    }
    kept.counters.insert(key, next + 1);
    if !kept.counted.contains(&key) {
        kept.counted.push(key);
    }
    Ok(next)
}

/// Writes the counters that have moved. Every statement does this at its end, so a value is in the log before
/// anyone can commit a row with it. It is a transaction of its own, so a ROLLBACK doesn't take it back.
/// The result is how many it has written.
pub fn write_counters(turn: &mut Turn, kept: &mut Kept) -> Result<usize, Error> {
    let moved = std::mem::take(&mut kept.counted);
    for &(table, column) in &moved {
        let key = || vec![Int(table as i64), Int(column as i64)];
        let mut new = key();
        new.extend(kept.counters.get(&(table, column)).map(|next| Int(*next)));
        let xid = turn.db().begin(false);
        let written = match turn.db().index_scan(xid, COUNTERS, 0, &key()).and_then(|mut rows| rows.pop()) {
            Some((id, _)) => turn.update(xid, COUNTERS, id, new),
            None => turn.db().insert(xid, COUNTERS, new),
        };
        if !matches!((written, turn.commit_number(xid)), (Outcome::Done | Outcome::Row(_), Outcome::Done)) {
            return Err(internal("a counter can't be written"));
        }
    }
    // A long transaction can take many numbers from one counter, and none of its old versions is needed any more.
    turn.tidy();
    Ok(moved.len())
}

// ---- CREATE and DROP

fn exists(name: &str) -> Error {
    Error::new("42P07", format!("relation \"{name}\" already exists"))
}

/// Finds a name that is there twice, and says so with these words.
fn check_twice(names: &[Name], what: &str) -> Result<(), Error> {
    let mut seen = HashSet::new();
    match names.iter().find(|name| !seen.insert(&name.text[..])) {
        Some(name) => Err(Error::new("42701", format!("column \"{}\" {what}", name.text))),
        None => Ok(()),
    }
}

/// A key that two of the rows have, if there is one. NULLs are never the same.
fn twice(rows: &[(u64, Row)], columns: &[usize]) -> Option<Row> {
    let mut seen = HashSet::new();
    let mut keys = rows.iter().filter(|(_, row)| columns.iter().all(|column| !is_null(&row[*column])));
    let is_known = |(_, row): &&(u64, Row)| {
        let key: Row = columns.iter().map(|column| copy_value(&row[*column])).collect();
        !encode_row(&key).is_some_and(|key| seen.insert(key))
    };
    keys.find(is_known).map(|(_, row)| copy_row(row))
}

impl Work<'_> {
    fn is_taken(&mut self, name: &str) -> bool {
        name == SCHEMA_NAME || row_named(self.turn.db(), self.transaction.xid, name).is_some()
    }

    fn skip(&mut self, tag: &str, error: Error) -> Answer {
        self.notices.push(Error { message: format!("{}, skipping", error.message), ..error });
        self.answer(tag.to_string(), None, Vec::new())
    }

    /// Adds a row to the catalog. Two transactions that take the same name wait for each other here.
    fn add_entry(&mut self, row: Row) -> Result<(), Error> {
        loop {
            match self.turn.db().insert(self.transaction.xid, SCHEMA, copy_row(&row)) {
                Outcome::Row(_) => return self.wrote(size_in_log(&row)),
                Outcome::Blocked(holder) => self.wait(holder)?,
                Outcome::Duplicate => return Err(exists(text_at(&row, 1))),
                other => return Err(failure(other)),
            }
        }
    }

    pub fn create_table(&mut self, create: &CreateTable) -> Result<Answer, Error> {
        let name = &create.name.text;
        if self.is_taken(name) {
            return if create.if_not_exists { Ok(self.skip("CREATE TABLE", exists(name))) } else { Err(exists(name)) };
        }
        let keys = self.check_table(create)?;
        let create = self.name_keys(create);
        let number = self.turn.db().create_table(create.columns.len());
        let number = number.ok_or_else(|| internal("the engine can't make a table"))?;
        let definition = Statement::CreateTable(create.clone()).to_string();
        self.add_entry(entry("table", name, name, number, Some(definition)))?;
        for (at, (key, columns)) in create.keys.iter().zip(keys).enumerate() {
            if self.is_taken(&key.name.text) {
                return Err(exists(&key.name.text));
            }
            if self.turn.db().create_index(number, columns, true) != Outcome::Done {
                return Err(internal("the engine can't make an index"));
            }
            self.add_entry(entry("index", &key.name.text, name, at, None))?;
        }
        self.transaction.made.push(number);
        Ok(self.answer("CREATE TABLE".to_string(), None, Vec::new()))
    }

    /// The same table, but a key gets another name if an index of another table has the one that the parser chose.
    fn name_keys(&mut self, create: &CreateTable) -> CreateTable {
        let mut create = CreateTable { if_not_exists: false, ..create.clone() };
        let (db, xid) = (self.turn.db(), self.transaction.xid);
        let exists = |name: &str| row_named(db, xid, name).is_some();
        for at in 0..create.keys.len() {
            let (table, key) = (&create.name.text, &create.keys[at]);
            if exists(&key.name.text) && key.name.text == key_name(table, key, |_| false) {
                let taken = |name: &str| exists(name) || create.keys.iter().any(|key| key.name.text == name);
                create.keys[at].name.text = key_name(table, key, taken);
            }
        }
        create
    }

    /// Finds what is wrong with a definition, and gives the columns of each key.
    fn check_table(&mut self, create: &CreateTable) -> Result<Vec<Vec<usize>>, Error> {
        let names: Vec<Name> = create.columns.iter().map(|column| column.name.clone()).collect();
        if names.len() > MOST_COLUMNS {
            return Err(Error::new("54011", format!("tables can have at most {MOST_COLUMNS} columns")));
        }
        check_twice(&names, "specified more than once")?;
        if let Some(name) = names.iter().find(|name| is_system(&name.text)) {
            let message = format!("column name \"{}\" conflicts with a system column name", name.text);
            return Err(Error::new("42701", message));
        }
        let constraints: Vec<&Name> =
            create.keys.iter().map(|key| &key.name).chain(create.checks.iter().map(|check| &check.name)).collect();
        for (at, name) in constraints.iter().enumerate() {
            if constraints[..at].iter().any(|other| other.text == name.text) {
                let what = format!("constraint \"{}\" for relation \"{}\"", name.text, create.name.text);
                return Err(Error::new("42710", format!("{what} already exists")));
            }
        }
        let table = Table {
            name: create.name.text.clone(),
            number: SCHEMA,
            columns: create.columns.clone(),
            checks: create.checks.clone(),
            indexes: Vec::new(),
        };
        self.bind_defaults(&table)?;
        self.bind_checks(&table)?;
        let mut keys = Vec::new();
        for key in &create.keys {
            let what = if key.primary { "primary key" } else { "unique" };
            let twice = check_twice(&key.columns, &format!("appears twice in {what} constraint"));
            twice.map_err(|error| error.at(key.name.at))?;
            let mut columns = Vec::new();
            for name in &key.columns {
                let none = || Error::new("42703", format!("column \"{}\" named in key does not exist", name.text));
                columns.push(table.column(&name.text).ok_or_else(|| none().at(key.name.at))?);
            }
            check_width(columns.len())?;
            check_scales(&table, &columns, key.name.at)?;
            keys.push(columns);
        }
        Ok(keys)
    }

    /// DROP TABLE. It closes each table first, since what others are writing to it would be gone without a word.
    pub fn drop_table(&mut self, drop: &Drop) -> Result<Answer, Error> {
        let mut seen = HashSet::new();
        for Name { text: name, .. } in &drop.names {
            self.limits.check()?;
            if !seen.insert(&name[..]) {
                continue;
            }
            if name == SCHEMA_NAME {
                return Err(is_catalog());
            }
            let rows = self.claim(name, true)?;
            if rows.is_empty() {
                self.no_table(name, drop.if_exists)?;
            }
            for (id, _) in rows {
                match self.turn.db().delete(self.transaction.xid, SCHEMA, id) {
                    Outcome::Done => self.wrote(GONE)?,
                    // An index that is newer than the snapshot of this transaction, which can't delete its row
                    Outcome::Missing => return Err(failure(Outcome::Conflict)),
                    other => return Err(failure(other)),
                }
            }
        }
        Ok(self.answer("DROP TABLE".to_string(), None, Vec::new()))
    }

    fn no_table(&mut self, name: &str, if_exists: bool) -> Result<(), Error> {
        let named = row_named(self.turn.db(), self.transaction.xid, name);
        if named.is_some_and(|(_, row)| text_at(&row, 0) == "index") {
            let error = Error::new("42809", format!("\"{name}\" is not a table"));
            return Err(error.hint("Use DROP INDEX to remove an index."));
        }
        if !if_exists {
            return Err(Error::new("42P01", format!("table \"{name}\" does not exist")));
        }
        self.notices.push(Error::new("00000", format!("table \"{name}\" does not exist, skipping")));
        Ok(())
    }

    /// CREATE INDEX. The engine makes an index at once and for everybody, so this has to be the only statement
    /// of its transaction, or its table one that nobody else can see yet.
    pub fn create_index(&mut self, create: &CreateIndex) -> Result<Answer, Error> {
        let name = &create.table.text;
        if name == SCHEMA_NAME {
            return Err(is_catalog());
        }
        if !self.is_alone
            && let Some((_, row)) = self.defined(name).first()
            && !self.transaction.made.contains(&number_at(row, 3))
        {
            let error = Error::new("25001", "CREATE INDEX cannot run inside a transaction block");
            return Err(error.hint("LemmaDB only does that for a table that the same transaction has made."));
        }
        // The engine builds an index only from rows that nobody is changing.
        let rows = self.claim(name, true)?;
        if rows.is_empty() {
            // PostgreSQL gives no place for this one.
            return Err(Error::new("42P01", format!("relation \"{name}\" does not exist")));
        }
        let table = self.kept().read(&rows)?;
        let (name, columns) = match self.check_index(create, &table)? {
            Ok(checked) => checked,
            Err(answer) => return Ok(answer),
        };
        let named = CreateIndex { name: Some(name.clone()), if_not_exists: false, ..create.clone() };
        let definition = Statement::CreateIndex(named).to_string();
        self.add_entry(entry("index", &name.text, &table.name, table.indexes.len(), Some(definition)))?;
        // The index and its name are two commits. After a crash between them a start cuts the first one off if it is the
        // last of the log. Otherwise it needs room for a shorter log. So the counters that others have moved go before.
        self.write_counters()?;
        match self.turn.db().create_index(table.number, columns.clone(), create.unique) {
            Outcome::Done => {}
            Outcome::Duplicate => return Err(self.not_unique(&table, &name.text, &columns)),
            Outcome::Blocked(holder) if holder == self.transaction.xid => {
                self.remake(&table, &name.text, columns, create.unique)?;
            }
            other => return Err(failure(other)),
        }
        Ok(self.answer("CREATE INDEX".to_string(), None, Vec::new()))
    }

    /// The name and the columns of a new index, or the answer if there is nothing to do.
    fn check_index(
        &mut self,
        create: &CreateIndex,
        table: &Table,
    ) -> Result<Result<(Name, Vec<usize>), Answer>, Error> {
        check_width(create.columns.len())?;
        let mut columns = Vec::new();
        for name in &create.columns {
            let none = || Error::new("42703", format!("column \"{}\" does not exist", name.text));
            columns.push(table.column(&name.text).ok_or_else(none)?);
        }
        check_scales(table, &columns, create.columns[0].at)?;
        if let Some(name) = &create.name {
            return match self.is_taken(&name.text) {
                true if create.if_not_exists => Ok(Err(self.skip("CREATE INDEX", exists(&name.text)))),
                true => Err(exists(&name.text)),
                false => Ok(Ok((name.clone(), columns))),
            };
        }
        let of: Vec<&str> = create.columns.iter().map(|name| &name.text[..]).collect();
        let (db, xid) = (self.turn.db(), self.transaction.xid);
        let taken = |name: &str| row_named(db, xid, name).is_some();
        let text = free_name(&table.name, &of.join("_"), "idx", taken);
        Ok(Ok((Name { text, at: 0 }, columns)))
    }

    fn not_unique(&mut self, table: &Table, index: &str, columns: &[usize]) -> Error {
        let rows = self.turn.db().scan(self.transaction.xid, table.number).unwrap_or_default();
        let message = format!("could not create unique index \"{index}\"");
        let error = Error::new("23505", message).constraint(&table.name, index);
        match twice(&rows, columns) {
            Some(row) => error.detail(format!("Key {} is duplicated.", key_text(table, columns, &row))),
            None => error,
        }
    }

    /// Gives an index to a table that this transaction has made and written to. The engine can't do that while
    /// the rows aren't committed, so they go into a new table, which takes the name.
    fn remake(&mut self, table: &Table, name: &str, columns: Vec<usize>, unique: bool) -> Result<(), Error> {
        let xid = self.transaction.xid;
        let rows = self.turn.db().scan(xid, table.number).unwrap_or_default();
        if unique && twice(&rows, &columns).is_some() {
            return Err(self.not_unique(table, name, &columns));
        }
        let refused = || internal("the engine can't make a table");
        let number = self.turn.db().create_table(table.columns.len()).ok_or_else(refused)?;
        let indexes = table.indexes.iter().map(|index| (index.columns.clone(), index.unique));
        for (columns, unique) in indexes.chain([(columns, unique)]) {
            if self.turn.db().create_index(number, columns, unique) != Outcome::Done {
                return Err(refused());
            }
        }
        for (_, row) in rows {
            let size = size_in_log(&row);
            match self.turn.db().insert(xid, number, row) {
                Outcome::Row(_) => self.wrote(size)?,
                other => return Err(failure(other)),
            }
        }
        let (id, row) = row_named(self.turn.db(), xid, &table.name).ok_or_else(refused)?;
        let new = entry("table", &table.name, &table.name, number, Some(text_at(&row, 4).to_string()));
        let size = size_in_log(&new);
        if self.turn.update(xid, SCHEMA, id, new) != Outcome::Done {
            return Err(refused());
        }
        self.wrote(size)?;
        // The counters go on where they are.
        let mut kept = self.kept();
        for column in 0..table.columns.len() {
            if let Some(next) = kept.counters.remove(&(table.number, column)) {
                kept.counters.insert((number, column), next);
                kept.counted.push((number, column));
            }
        }
        self.transaction.made.push(number);
        Ok(())
    }
}

fn check_width(columns: usize) -> Result<(), Error> {
    if columns <= MOST_KEYS {
        return Ok(());
    }
    Err(Error::new("54011", format!("cannot use more than {MOST_KEYS} columns in an index")))
}

/// Refuses an index on a numeric without a scale. There 1.0 and 1.00 are equal but not kept alike, and an index only
/// knows what is alike. The same goes for a bpchar with and without a blank at its end.
fn check_scales(table: &Table, columns: &[usize], at: usize) -> Result<(), Error> {
    let Some(column) = columns.iter().map(|at| &table.columns[*at]).find(|column| column.kind.has_twins()) else {
        return Ok(());
    };
    let (kind, hint) = match column.kind {
        Type::Char(_) => ("bpchar without a length", "Say how many characters it has, such as char(20)."),
        _ => ("numeric without a scale", "Say how many digits it can have, such as numeric(20, 6)."),
    };
    let what = format!("an index on column \"{}\", a {kind},", column.name.text);
    Err(Error::unsupported(what).hint(hint).at(at))
}

#[cfg(test)]
mod tests {
    use crate::Database;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn a_long_transaction_leaves_few_versions_of_a_counter() {
        let db = Database::memory();
        let mut me = db.connect();
        me.run("CREATE TABLE t (id serial, n int); BEGIN").unwrap();
        for _ in 0..1000 {
            me.run("INSERT INTO t (n) VALUES (1)").unwrap();
        }
        // The rows themselves are 1000.
        assert!(db.store.enter().unwrap().db().stored() < 1300);
    }

    /// If one that waits did anything, it could wake the other one, and then the other one it, without end.
    #[test]
    fn two_indexes_that_wait_do_nothing() {
        let db = Database::memory();
        let mut me = db.connect();
        me.run("CREATE TABLE t (a int)").unwrap();
        me.run("BEGIN; INSERT INTO t VALUES (1)").unwrap();
        let next_transaction = || {
            let mut turn = db.store.enter().unwrap();
            let xid = turn.begin(false);
            turn.abort(xid, 0);
            xid
        };
        let first = next_transaction();
        thread::scope(|scope| {
            for name in ["one", "two"] {
                let mut other = db.connect();
                scope.spawn(move || other.run(&format!("CREATE INDEX {name} ON t (a)")).unwrap());
            }
            thread::sleep(Duration::from_millis(50));
            assert!(next_transaction() <= first + 3, "each has begun one, and this is another");
            me.run("COMMIT").unwrap();
        });
    }
}
