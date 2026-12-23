//! CREATE, ALTER, DROP and TRUNCATE, for tables and indexes.
//!
//! What changes a table first changes its definition, which is a [`Table`]. Then `put` lets the engine and the catalog
//! follow. The engine gives a table a fixed number of columns, and it can add an index but not drop one. Where that
//! isn't enough, all rows go into a new table of the engine, which takes the name. The old one stays for those who
//! still see it, and for a ROLLBACK or a crash. It is gone with the next shorter log.

use super::ast::{
    Action, AlterTable, Check, ColumnDef, CreateIndex, CreateTable, CreateTableAs, Drop, Expr, Key, Name, Node,
    Statement,
};
use super::bind::{Binder, CASTS, is_system};
use super::catalog::{Index, SCHEMA, SCHEMA_NAME, Table, row_named, rows_of, text_at};
use super::compact;
use super::eval::{Exp, internal, is_null};
use super::lex::{LONGEST, clip};
use super::parse::CATALOGS;
use super::run::{Fill, GONE, Row, Work, column_of, failure, is_catalog, key_text, size_in_log, source};
use super::select::Query;
use super::tagged;
use super::types::{Style, Type};
use crate::{Answer, Error, Value};
use lemmadb_core::lemma_core::{Db, Outcome};
use lemmadb_core::lemma_row::{compare_rows, copy_row, copy_value, encode_row};
use std::collections::HashSet;
use std::sync::Arc;

/// PostgreSQL's limits
const MOST_COLUMNS: usize = 1600;
const MOST_KEYS: usize = 32;

/// Rows of the catalog, each with its number in the engine
type Entries = Vec<(u64, Row)>;

fn exists(name: &str) -> Error {
    Error::new("42P07", format!("relation \"{name}\" already exists"))
}

/// The same error as for a query, but PostgreSQL gives no place here.
fn no_relation(name: &str) -> Error {
    Error::new("42P01", format!("relation \"{name}\" does not exist"))
}

fn has_constraint(table: &Table, name: &str) -> Error {
    Error::new("42710", format!("constraint \"{name}\" for relation \"{}\" already exists", table.name))
}

/// PostgreSQL has no place for most of what ALTER TABLE finds.
fn unplaced(error: Error) -> Error {
    Error { at: None, ..error }
}

/// The name that PostgreSQL gives to a key, a check or an index without one: the table, the columns and a
/// label, with a number if that is taken. If it is too long, the longer of the first two gets shorter.
fn free_name(table: &str, columns: &str, label: &str, mut taken: impl FnMut(&str) -> bool) -> String {
    let gap = if columns.is_empty() { "" } else { "_" };
    let mut number = String::new();
    loop {
        let ending = format!("_{label}{number}");
        let (mut left, mut right) = (table.len(), columns.len());
        while left + gap.len() + right + ending.len() > LONGEST {
            if left > right { left -= 1 } else { right -= 1 }
        }
        let name = format!("{}{gap}{}{ending}", clip(table, left), clip(columns, right));
        if !taken(&name) {
            return name;
        }
        number = (number.parse().unwrap_or(0) + 1).to_string();
    }
}

/// The names of columns, as they stand in the name of an index
fn joined(table: &Table, columns: &[usize]) -> String {
    columns.iter().map(|at| &table.columns[*at].name.text[..]).collect::<Vec<_>>().join("_")
}

/// A key that two of the rows have, if there is one. NULLs are never the same.
fn twice<'r>(rows: &'r [Row], columns: &[usize]) -> Option<&'r Row> {
    let mut seen = HashSet::new();
    let mut keys = rows.iter().filter(|row| columns.iter().all(|column| !is_null(&row[*column])));
    keys.find(|row| {
        let key: Row = columns.iter().map(|column| copy_value(&row[*column])).collect();
        !encode_row(&key).is_some_and(|key| seen.insert(key))
    })
}

/// Refuses rows with the same key in a unique index.
fn check_unique<'i>(
    table: &Table,
    indexes: impl IntoIterator<Item = &'i Index>,
    rows: &[Row],
    style: Style,
) -> Result<(), Error> {
    for index in indexes.into_iter().filter(|index| index.unique) {
        if let Some(row) = twice(rows, &index.columns) {
            let message = format!("could not create unique index \"{}\"", index.name);
            return Err(Error::new("23505", message)
                .detail(format!("Key {} is duplicated.", key_text(table, &index.columns, row, style)))
                .constraint(&table.name, &index.name));
        }
    }
    Ok(())
}

/// Refuses an index on a numeric without a scale. There 1.0 and 1.00 are equal but not kept alike, and an index only
/// knows what is alike. The same goes for a bpchar with and without a blank at its end.
fn check_scales(table: &Table, columns: &[usize]) -> Result<(), Error> {
    let Some(column) = columns.iter().map(|at| &table.columns[*at]).find(|column| column.kind.has_twins()) else {
        return Ok(());
    };
    let (kind, hint) = match column.kind.each() {
        Type::Char(_) => ("bpchar without a length", "Say how many characters it has, such as char(20)."),
        _ => ("numeric without a scale", "Say how many digits it can have, such as numeric(20, 6)."),
    };
    let a = if column.kind.element().is_some() { "an array of" } else { "a" };
    let what = format!("an index on column \"{}\", {a} {kind},", column.name.text);
    Err(Error::unsupported(what).hint(hint))
}

fn check_not_system(name: &Name) -> Result<(), Error> {
    if is_system(&name.text) {
        let message = format!("column name \"{}\" conflicts with a system column name", name.text);
        return Err(Error::new("42701", message));
    }
    Ok(())
}

fn check_width(columns: usize) -> Result<(), Error> {
    if columns > MOST_COLUMNS {
        return Err(Error::new("54011", format!("tables can have at most {MOST_COLUMNS} columns")));
    }
    Ok(())
}

fn check_keys(columns: usize) -> Result<(), Error> {
    if columns > MOST_KEYS {
        return Err(Error::new("54011", format!("cannot use more than {MOST_KEYS} columns in an index")));
    }
    Ok(())
}

/// Whether a column can get this name
fn check_free(table: &Table, name: &Name) -> Result<(), Error> {
    check_not_system(name)?;
    if table.column(&name.text).is_none() {
        return Ok(());
    }
    let message = format!("column \"{}\" of relation \"{}\" already exists", name.text, table.name);
    Err(Error::new("42701", message))
}

/// The place of a column that ALTER TABLE changes or drops
fn column_to(what: &str, table: &Table, name: &Name) -> Result<usize, Error> {
    if is_system(&name.text) {
        return Err(Error::new("0A000", format!("cannot {what} system column \"{}\"", name.text)));
    }
    column_of(table, name).map_err(unplaced)
}

/// Puts other literals in the place of those that stand at these places.
fn rewrite(expr: &mut Expr, rewritten: &[(usize, String)]) {
    expr.each(&mut |part| {
        let new = rewritten.iter().find(|(at, _)| *at == part.at && matches!(part.node, Node::Text(_)));
        new.into_iter().for_each(|(_, text)| part.node = Node::Text(text.clone()));
    });
}

/// Whether an expression has this column in it
fn uses(expr: &mut Expr, column: &str) -> bool {
    let mut found = false;
    expr.each(&mut |part| found |= matches!(&part.node, Node::Column(_, name) if name.text == column));
    found
}

/// Whether each expression means the same for a column with the second type as for one with the first. PostgreSQL has
/// settled long ago which type each part of a check has, and here that is done again.
fn is_alike(was: Type, kind: Type) -> bool {
    use Type::{Int2, Int4, Int8, Text, Varchar};
    let is_wider = matches!((was, kind), (Int2, Int4 | Int8) | (Int4, Int8));
    is_wider || was.plain() == kind.plain() || matches!((was, kind), (Text | Varchar(_), Text | Varchar(_)))
}

/// The columns of a key
fn key_columns(table: &Table, key: &Key) -> Result<Vec<usize>, Error> {
    let mut columns = Vec::new();
    for name in &key.columns {
        let none = || Error::new("42703", format!("column \"{}\" named in key does not exist", name.text));
        let column = table.column(&name.text).ok_or_else(|| none().at(key.name.at))?;
        if columns.contains(&column) {
            let what = if key.primary { "primary key" } else { "unique" };
            let message = format!("column \"{}\" appears twice in {what} constraint", name.text);
            return Err(Error::new("42701", message).at(key.name.at));
        }
        columns.push(column);
    }
    Ok(columns)
}

/// The keys of a CREATE TABLE or of a new column. The primary key comes first, and there is only one for the same
/// columns, with the first name that was given to one of them.
fn settled(keys: &[Key]) -> Vec<Key> {
    let mut settled: Vec<Key> = Vec::new();
    for key in keys.iter().filter(|key| key.primary).chain(keys.iter().filter(|key| !key.primary)) {
        match settled.iter_mut().find(|other| key.index.is_none() && other.columns == key.columns) {
            Some(other) if other.name.text.is_empty() => other.name = key.name.clone(),
            Some(_) => {}
            None => settled.push(key.clone()),
        }
    }
    settled
}

/// Adds a check, and gives it a name if it has none. The name has the column in it if there is only one.
fn add_check(table: &mut Table, check: &Check) -> Result<(), Error> {
    let mut check = check.clone();
    if check.name.text.is_empty() {
        let mut columns = Vec::new();
        check.expr.each(&mut |part| {
            if let Node::Column(_, name) = &part.node {
                columns.push(name.text.clone());
            }
        });
        columns.dedup();
        let column = if let [column] = &columns[..] { column } else { "" };
        check.name.text = free_name(&table.name, column, "check", |name| table.has_constraint(name));
    } else if table.has_constraint(&check.name.text) {
        return Err(has_constraint(table, &check.name.text));
    }
    table.checks.push(check);
    Ok(())
}

/// A definition that is changing, and what its rows have to do with those of the old one
struct Draft {
    table: Table,
    /// Where each column gets its value from in a row of the old table
    fills: Vec<Fill>,
    /// The names of the checks that the rows haven't passed yet
    fresh: HashSet<String>,
}

impl Draft {
    fn of(table: &Table) -> Draft {
        let fills = (0..table.columns.len()).map(|at| Fill::Value(Exp::Column(at))).collect();
        Draft { table: table.clone(), fills, fresh: HashSet::new() }
    }

    /// Whether each column has the same values as the one in its place in the old table
    fn has_same_rows(&self, old: &Table) -> bool {
        let is_same = |(at, fill): (usize, &Fill)| matches!(fill, Fill::Value(Exp::Column(from)) if *from == at);
        self.fills.len() == old.columns.len() && self.fills.iter().enumerate().all(is_same)
    }

    /// Whether PostgreSQL would leave the rows as they are. Then it finds two rows with the same key first, and
    /// otherwise last.
    fn keeps_rows(&self, old: &Table) -> bool {
        self.fills.iter().enumerate().all(|(at, fill)| match fill {
            Fill::Value(Exp::Column(from)) => old.columns[*from].kind.size() == self.table.columns[at].kind.size(),
            Fill::Value(exp) => exp.is_fixed(),
            Fill::Next => false,
        })
    }

    /// Drops a column with all that it is in, as PostgreSQL does.
    fn drop_column(&mut self, at: usize) {
        let name = self.table.columns.remove(at).name.text;
        self.fills.remove(at);
        self.table.checks.retain_mut(|check| !uses(&mut check.expr, &name));
        self.table.indexes.retain(|index| !index.columns.contains(&at));
        let places = self.table.indexes.iter_mut().flat_map(|index| &mut index.columns);
        places.filter(|place| **place > at).for_each(|place| *place -= 1);
    }

    fn drop_constraint(&mut self, name: &str) -> Result<(), Error> {
        let has_name = |own: &str| own == name;
        if !self.table.has_constraint(name) {
            let message = format!("constraint \"{name}\" of relation \"{}\" does not exist", self.table.name);
            return Err(Error::new("42704", message));
        }
        self.table.checks.retain(|check| !has_name(&check.name.text));
        self.table.indexes.retain(|index| !has_name(&index.name));
        Ok(())
    }
}

/// What the rows of a table haven't had to meet before
struct Rules<'t> {
    table: &'t Table,
    not_null: Vec<usize>,
    checks: Vec<(&'t str, Exp)>,
}

impl Rules<'_> {
    fn check(&self, row: &[Value], work: &Work) -> Result<(), Error> {
        let table = &self.table.name;
        if let Some(at) = self.not_null.iter().find(|at| is_null(&row[**at])) {
            let name = &self.table.columns[*at].name.text;
            let message = format!("column \"{name}\" of relation \"{table}\" contains null values");
            return Err(Error::new("23502", message).column(table, name));
        }
        for (name, exp) in &self.checks {
            if let Value::Flag(false) = exp.eval(row, work)? {
                let message = format!("check constraint \"{name}\" of relation \"{table}\" is violated by some row");
                return Err(Error::new("23514", message).constraint(table, name));
            }
        }
        Ok(())
    }
}

/// The steps that all definitions share
impl Work<'_> {
    /// Notes that there was nothing to do.
    fn skipped(&mut self, error: Error) {
        self.notices.push(skipping(error));
    }

    fn tagged(&mut self, tag: &str) -> Result<Answer, Error> {
        Ok(self.answer(tag.to_string(), None, Vec::new()))
    }

    /// Whether a relation has this name, in the catalog or in the new definition of this table
    fn is_taken(&mut self, table: &Table, name: &str) -> bool {
        let is_own = name == table.name || table.indexes.iter().any(|index| index.name == name);
        let named = row_named(self.turn.db(), self.transaction.xid, name);
        is_own || name == SCHEMA_NAME || named.is_some_and(|(_, row)| text_at(&row, 2) != table.name)
    }

    /// Adds a row to the catalog. Two transactions that take the same name wait for each other here.
    fn add_entry(&mut self, row: Row) -> Result<(), Error> {
        loop {
            match self.turn.db().insert(self.transaction.xid, SCHEMA, copy_row(&row)) {
                Outcome::Row(_) => return self.wrote_definition(size_in_log(&row)),
                Outcome::Blocked(holder) => self.wait(holder)?,
                Outcome::Duplicate => return Err(exists(text_at(&row, 1))),
                other => return Err(failure(other)),
            }
        }
    }

    fn drop_entry(&mut self, id: u64) -> Result<(), Error> {
        match self.turn.db().delete(self.transaction.xid, SCHEMA, id) {
            Outcome::Done => self.wrote_definition(GONE),
            // An index that is newer than the snapshot of this transaction, which can't delete its row
            Outcome::Missing => Err(failure(Outcome::Conflict)),
            other => Err(failure(other)),
        }
    }

    /// Writes a definition to the catalog, in the place of these rows. Those that stay the same aren't touched.
    fn write_definition(&mut self, old: Entries, table: &Table) -> Result<(), Error> {
        let mut new: Entries = table.entries().into_iter().map(|row| (0, row)).collect();
        // Nobody could use a table that can't be read again.
        self.kept().read(&new)?;
        for (id, row) in old {
            match new.iter().position(|(_, other)| compare_rows(other, &row) == 1) {
                Some(at) => drop(new.remove(at)),
                None => self.drop_entry(id)?,
            }
        }
        new.into_iter().try_for_each(|(_, row)| self.add_entry(row))?;
        self.transaction.made.push(table.number);
        Ok(())
    }

    /// Makes a table of the engine for this definition, with its indexes and no rows.
    fn make(&mut self, table: &mut Table) -> Result<(), Error> {
        let refused = || internal("the engine can't make a table");
        let db = self.turn.db();
        table.number = db.create_table(table.columns.len()).ok_or_else(refused)?;
        for index in &table.indexes {
            if db.create_index(table.number, index.columns.clone(), index.unique) != Outcome::Done {
                return Err(refused());
            }
        }
        Ok(())
    }

    /// Closes the table that has this name, or whose index has it, and gives its definition with the rows of the
    /// catalog. Without such a name there is none.
    fn close(&mut self, name: &str) -> Result<Option<(Arc<Table>, Entries)>, Error> {
        while let Some((_, row)) = row_named(self.turn.db(), self.transaction.xid, name) {
            let entries = self.claim(text_at(&row, 2), true)?;
            if entries.iter().any(|(_, row)| text_at(row, 1) == name) {
                let table = self.kept().read(&entries)?;
                self.check_snapshot(&table)?;
                return Ok(Some((table, entries)));
            }
            // After a wait the name can belong to something else, but a snapshot goes on showing who had it.
            if self.transaction.repeatable {
                break;
            }
        }
        Ok(None)
    }

    /// Refuses a table that isn't as this transaction sees it. Its snapshot can lack rows that others have committed
    /// since, and a new table made of what it has would lose them.
    fn check_snapshot(&mut self, table: &Table) -> Result<(), Error> {
        if !self.transaction.repeatable || self.transaction.made.contains(&table.number) {
            return Ok(());
        }
        let view = |db: &Db, xid| {
            let entries = rows_of(db, xid, &table.name).into_iter();
            let all = entries.chain(db.scan(xid, table.number).unwrap_or_default());
            all.map(|(id, row)| (id, encode_row(&row))).collect::<Vec<_>>()
        };
        if view(self.turn.db(), self.transaction.xid) == self.look(view) {
            return Ok(());
        }
        let what = "another definition for a table that has changed since this REPEATABLE READ transaction began";
        Err(Error::unsupported(what))
    }

    /// Puts a new definition in the place of the old one, with its rows.
    fn put(&mut self, old: &Table, entries: Entries, mut draft: Draft) -> Result<(), Error> {
        for fill in &mut draft.fills {
            // What is the same for all rows is worked out once, also if there are none.
            if let Fill::Value(exp) = fill
                && exp.is_fixed()
            {
                *exp = Exp::value(exp.eval(&[], self)?);
            }
        }
        let shapes = |table: &Table| -> Vec<(Vec<usize>, bool)> {
            table.indexes.iter().map(|index| (index.columns.clone(), index.unique)).collect()
        };
        let (had, has) = (shapes(old), shapes(&draft.table));
        // The engine makes an index at once and for everybody, so this has to be all that the transaction does.
        let is_one_more = self.is_alone && has.len() == had.len() + 1 && has.starts_with(&had);
        if draft.has_same_rows(old) && (has == had || is_one_more) {
            self.put_in_place(old, entries, &draft)
        } else {
            self.put_rows(old, entries, draft)
        }
    }

    /// Leaves the rows where they are. They may have to meet something new and get one more index.
    fn put_in_place(&mut self, old: &Table, entries: Entries, draft: &Draft) -> Result<(), Error> {
        let table = &draft.table;
        let new = table.indexes.get(old.indexes.len());
        let rules = self.rules(old, draft)?;
        if !rules.not_null.is_empty() || !rules.checks.is_empty() {
            let rows = self.rows(table);
            let result = rows.iter().try_for_each(|row| rules.check(row, self));
            if result.is_err() && draft.keeps_rows(old) {
                check_unique(table, new, &rows, self.context.style.get())?;
            }
            result?;
        }
        self.write_definition(entries, table)?;
        let Some(index) = new else { return Ok(()) };
        // The index and its name are two commits. After a crash between them a start cuts the first one off if it is the
        // last of the log. Otherwise it needs room for a shorter log. So the counters that others have moved go before.
        self.write_counters()?;
        match self.turn.db().create_index(table.number, index.columns.clone(), index.unique) {
            Outcome::Done => Ok(()),
            Outcome::Duplicate => check_unique(table, new, &self.rows(table), self.context.style.get())
                .and(Err(failure(Outcome::Duplicate))),
            other => Err(failure(other)),
        }
    }

    /// Makes a new table of the engine, with the rows as the definition wants them.
    fn put_rows(&mut self, old: &Table, entries: Entries, mut draft: Draft) -> Result<(), Error> {
        self.make(&mut draft.table)?;
        let Draft { table, fills, .. } = &draft;
        self.move_counters(old, table, fills);
        let fills: Vec<(usize, &Fill)> = fills.iter().enumerate().collect();
        let rules = self.rules(old, &draft)?;
        let keys_first = draft.keeps_rows(old);
        let mut rows = Vec::new();
        for row in self.rows(old) {
            self.limits.check()?;
            let new = self.filled_row(table, &fills, &row)?;
            if !keys_first {
                rules.check(&new, self)?;
            }
            self.wrote(size_in_log(&new)).map_err(|error| Error {
                detail: Some(format!("This writes all rows of \"{}\" again.", old.name)),
                hint: Some("Make a new table, copy the rows in several transactions, and rename it.".to_string()),
                ..error
            })?;
            rows.push(new);
        }
        check_unique(table, &table.indexes, &rows, self.context.style.get())?;
        if keys_first {
            rows.iter().try_for_each(|row| rules.check(row, self))?;
        }
        rows.into_iter().try_for_each(|row| self.add_row(table.number, row))?;
        self.write_definition(entries, table)
    }

    /// Puts a row into a new table, which nobody else knows yet.
    fn add_row(&mut self, table: usize, row: Row) -> Result<(), Error> {
        match self.turn.db().insert(self.transaction.xid, table, row) {
            Outcome::Row(_) => Ok(()),
            other => Err(failure(other)),
        }
    }

    fn rows(&mut self, table: &Table) -> Vec<Row> {
        let rows = self.turn.db().scan(self.transaction.xid, table.number).unwrap_or_default();
        rows.into_iter().map(|(_, row)| row).collect()
    }

    /// What is new for the rows of the old table
    fn rules<'d>(&mut self, old: &Table, draft: &'d Draft) -> Result<Rules<'d>, Error> {
        let table = &draft.table;
        let is_new = |at: &usize| match &draft.fills[*at] {
            Fill::Value(Exp::Column(from)) => table.columns[*at].not_null && !old.columns[*from].not_null,
            _ => table.columns[*at].not_null,
        };
        let not_null = (0..table.columns.len()).filter(is_new).collect();
        let fresh: Vec<&Check> = table.checks.iter().filter(|check| draft.fresh.contains(&check.name.text)).collect();
        let exps = self.bind_checks(table, fresh.iter().copied()).map_err(unplaced)?;
        let checks = fresh.iter().map(|check| &check.name.text[..]).zip(exps).collect();
        Ok(Rules { table, not_null, checks })
    }

    /// Lets the columns that count go on in a new table. Their old counters move along from now on, since a ROLLBACK
    /// goes back to those, and no number is given twice.
    fn move_counters(&mut self, old: &Table, new: &Table, fills: &[Fill]) {
        for (at, column) in new.columns.iter().enumerate().filter(|(_, column)| column.identity.is_some()) {
            let Some(from) = old.column(&column.name.text).filter(|_| matches!(fills[at], Fill::Value(_))) else {
                continue;
            };
            let mut kept = self.kept();
            if let Some(next) = kept.next(self.turn.db(), (old.number, from)) {
                kept.count((new.number, at), next);
            }
            self.transaction.moved.push(((new.number, at), (old.number, from)));
        }
    }
}

/// The notice in place of an error if there is nothing to do
fn skipping(error: Error) -> Error {
    Error { message: format!("{}, skipping", error.message), ..error }
}

/// CREATE SCHEMA public, which is always there, and DROP SCHEMA with names that no schema has. The rest is refused.
pub fn schema(statement: &Statement) -> Result<Answer, Error> {
    let Statement::DropSchema(drop) = statement else {
        let there = Error::new("42P06", "schema \"public\" already exists");
        let is_lenient = *statement == Statement::CreateSchema(true);
        return if is_lenient { Ok(tagged("CREATE SCHEMA", Some(skipping(there)))) } else { Err(there) };
    };
    let mut answer = tagged("DROP SCHEMA", None);
    for name in &drop.names {
        if name.text == "public" || CATALOGS.contains(&&name.text[..]) {
            return Err(Error::unsupported(format!("DROP SCHEMA {}", name.text)).at(name.at));
        }
        let none = Error::new("3F000", format!("schema \"{}\" does not exist", name.text));
        if !drop.if_exists {
            return Err(none);
        }
        answer.notices.push(Error { code: "00000", ..skipping(none) });
    }
    Ok(answer)
}

/// CREATE and DROP
impl Work<'_> {
    /// Whether a relation has this name already, which is an error without IF NOT EXISTS
    fn is_there(&mut self, name: &Name, if_not_exists: bool) -> Result<bool, Error> {
        match self.context.settings.borrow().path().first() {
            _ if name.schema.is_some() => {}
            Some(&"public") => {}
            Some(other) => return Err(Error::unsupported(format!("a table in {other}")).at(name.at)),
            None => return Err(Error::new("3F000", "no schema has been selected to create in").at(name.at)),
        }
        let name = &name.text[..];
        if name != SCHEMA_NAME && row_named(self.turn.db(), self.transaction.xid, name).is_none() {
            return Ok(false);
        }
        if !if_not_exists {
            return Err(exists(name));
        }
        self.skipped(exists(name));
        Ok(true)
    }

    pub fn create_table(&mut self, create: &CreateTable) -> Result<Answer, Error> {
        if !self.is_there(&create.name, create.if_not_exists)? {
            let table = self.checked(create)?;
            self.put_new(table, Vec::new())?;
        }
        self.tagged("CREATE TABLE")
    }

    pub fn create_table_as(&mut self, create: &CreateTableAs, query: &Query) -> Result<Answer, Error> {
        if self.is_there(&create.name, create.if_not_exists)? {
            return self.tagged("CREATE TABLE AS");
        }
        if create.columns.len() > query.columns.len() {
            return Err(Error::new("42601", "too many column names were specified"));
        }
        let columns = query.columns.iter().enumerate().map(|(at, column)| {
            let own = || Name::new(column.name.clone(), 0);
            let name = create.columns.get(at).cloned().unwrap_or_else(own);
            ColumnDef { name, kind: column.kind, not_null: false, default: None, identity: None }
        });
        let (name, columns) = (create.name.clone(), columns.collect());
        let table = CreateTable { name, if_not_exists: false, columns, keys: Vec::new(), checks: Vec::new() };
        let table = self.checked(&table)?;
        let rows = if create.is_empty { Vec::new() } else { self.query(query)? };
        let count = rows.len();
        self.put_new(table, rows)?;
        self.tagged(&if create.is_empty { "CREATE TABLE AS".to_string() } else { format!("SELECT {count}") })
    }

    /// Makes a table with these rows.
    fn put_new(&mut self, mut table: Table, rows: Vec<Row>) -> Result<(), Error> {
        self.settle(false)?;
        self.make(&mut table)?;
        for row in rows {
            self.limits.check()?;
            self.wrote(size_in_log(&row))?;
            self.add_row(table.number, row)?;
        }
        self.write_definition(Vec::new(), &table)
    }

    /// The definition of a new table, with names for all its keys and checks
    fn checked(&mut self, create: &CreateTable) -> Result<Table, Error> {
        if let Some(key) = create.keys.iter().find(|key| key.index.is_some()) {
            return Err(Error::new("0A000", "cannot use an existing index in CREATE TABLE").at(key.name.at));
        }
        check_width(create.columns.len())?;
        let mut table = Table { name: create.name.text.clone(), columns: create.columns.clone(), ..Table::default() };
        let keys = settled(&create.keys);
        // PostgreSQL looks at the columns of the keys before all else.
        keys.iter().try_for_each(|key| key_columns(&table, key).map(|_| ()))?;
        for (at, ColumnDef { name, .. }) in table.columns.iter().enumerate() {
            if table.column(&name.text) != Some(at) {
                return Err(Error::new("42701", format!("column \"{}\" specified more than once", name.text)));
            }
        }
        table.columns.iter().try_for_each(|column| check_not_system(&column.name))?;
        (0..table.columns.len()).try_for_each(|at| self.new_default(&mut table, at))?;
        for check in &create.checks {
            let twice = || Error::new("42710", format!("check constraint \"{}\" already exists", check.name.text));
            add_check(&mut table, check).map_err(|_| twice())?;
        }
        (0..table.checks.len()).try_for_each(|at| self.new_check(&mut table, at))?;
        keys.iter().try_for_each(|key| self.add_key(&mut table, key))?;
        Ok(table)
    }

    /// Settles what the default of a column says, if that is new.
    fn new_default(&mut self, table: &mut Table, column: usize) -> Result<(), Error> {
        let rewritten = self.rewritten(|work| work.default(table, column).map(|_| ()))?;
        table.columns[column].default.iter_mut().for_each(|default| rewrite(default, &rewritten));
        Ok(())
    }

    /// The same for a check
    fn new_check(&mut self, table: &mut Table, check: usize) -> Result<(), Error> {
        let rewritten = self.rewritten(|work| work.bind_checks(table, [&table.checks[check]]).map(|_| ()))?;
        rewrite(&mut table.checks[check].expr, &rewritten);
        Ok(())
    }

    /// The times in a new definition that have to be written in another way, so that sessions in all zones read the same
    fn rewritten(&mut self, bind: impl FnOnce(&mut Self) -> Result<(), Error>) -> Result<Vec<(usize, String)>, Error> {
        self.context.rewritten = Some(Vec::new());
        let result = bind(self);
        let rewritten = self.context.rewritten.take().unwrap_or_default();
        result.map(|()| rewritten)
    }

    pub fn create_index(&mut self, create: &CreateIndex) -> Result<Answer, Error> {
        let name = self.sought(&create.table);
        if name == SCHEMA_NAME {
            return Err(is_catalog());
        }
        let found = self.close(name)?.filter(|(table, _)| table.name == *name);
        let (old, entries) = found.ok_or_else(|| no_relation(&create.table.shown()))?;
        check_keys(create.columns.len())?;
        let mut columns = Vec::new();
        for name in &create.columns {
            let none = || Error::new("42703", format!("column \"{}\" does not exist", name.text));
            columns.push(old.column(&name.text).ok_or_else(none)?);
        }
        check_scales(&old, &columns).map_err(|error| error.at(create.columns[0].at))?;
        let name = match &create.name {
            Some(name) if !self.is_taken(&old, &name.text) => name.text.clone(),
            Some(name) if create.if_not_exists => {
                self.skipped(exists(&name.text));
                return self.tagged("CREATE INDEX");
            }
            Some(name) => return Err(exists(&name.text)),
            None => free_name(&old.name, &joined(&old, &columns), "idx", |name| self.is_taken(&old, name)),
        };
        let mut draft = Draft::of(&old);
        draft.table.indexes.push(Index { name, columns, unique: create.unique, ..Index::default() });
        self.put(&old, entries, draft)?;
        self.tagged("CREATE INDEX")
    }

    /// Each of these names once, with what to look for
    fn once<'n>(&self, names: &'n [Name]) -> Vec<(&'n Name, &'n str)> {
        let mut seen = HashSet::new();
        let all = names.iter().map(|name| (name, self.sought(name)));
        all.filter(|(name, sought)| seen.insert((&name.text, *sought))).collect()
    }

    /// DROP INDEX in a transaction that does more. The rows go into a table without it.
    pub fn drop_index(&mut self, drop: &Drop) -> Result<Answer, Error> {
        let is_open = self.context.settings.borrow().is_open();
        for (own, name) in self.once(&drop.names) {
            let found = self.close(name)?;
            let one = Drop { names: vec![own.clone()], if_exists: drop.if_exists };
            self.notices.extend(compact::named(self.turn.db(), self.transaction.xid, &one, is_open)?.1);
            let Some((old, entries)) = found else { continue };
            let mut draft = Draft::of(&old);
            draft.table.indexes.retain(|index| index.name != name);
            self.put(&old, entries, draft)?;
        }
        self.tagged("DROP INDEX")
    }

    /// DROP TABLE. It closes each table first, since what others are writing to it would be gone without a word.
    pub fn drop_table(&mut self, drop: &Drop) -> Result<Answer, Error> {
        for (own, name) in self.once(&drop.names) {
            self.limits.check()?;
            if name == SCHEMA_NAME {
                return Err(is_catalog());
            }
            let rows = self.claim(name, true)?;
            if rows.is_empty() {
                self.no_table(own, drop.if_exists)?;
            }
            rows.into_iter().try_for_each(|(id, _)| self.drop_entry(id))?;
        }
        self.tagged("DROP TABLE")
    }

    /// TRUNCATE. The engine can't empty a table, so one without rows takes the name.
    pub fn truncate(&mut self, names: &[Name], restarts: bool) -> Result<Answer, Error> {
        for (own, name) in self.once(names) {
            self.limits.check()?;
            if name == SCHEMA_NAME {
                return Err(is_catalog());
            }
            let entries = self.claim(name, true)?;
            if entries.is_empty() {
                let is_there = row_named(self.turn.db(), self.transaction.xid, name).is_some();
                let other = Error::new("42809", format!("\"{name}\" is not a table"));
                return Err(if is_there { other } else { no_relation(&own.shown()) });
            }
            let old = self.kept().read(&entries)?;
            let mut draft = Draft::of(&old);
            self.make(&mut draft.table)?;
            if !restarts {
                self.move_counters(&old, &draft.table, &draft.fills);
            }
            self.write_definition(entries, &draft.table)?;
        }
        self.tagged("TRUNCATE TABLE")
    }

    fn no_table(&mut self, name: &Name, if_exists: bool) -> Result<(), Error> {
        let sought = self.sought(name);
        let named = row_named(self.turn.db(), self.transaction.xid, sought);
        let name = &name.text;
        if named.is_some_and(|(_, row)| text_at(&row, 0) == "index") {
            let error = Error::new("42809", format!("\"{name}\" is not a table"));
            return Err(error.hint("Use DROP INDEX to remove an index."));
        }
        if !if_exists {
            return Err(Error::new("42P01", format!("table \"{name}\" does not exist")));
        }
        self.skipped(Error::new("00000", format!("table \"{name}\" does not exist")));
        Ok(())
    }

    /// Adds a key, or makes one of an index that is there. Whether the rows fit is seen later.
    fn add_key(&mut self, table: &mut Table, key: &Key) -> Result<(), Error> {
        let own = match &key.index {
            Some(index) => Some(self.index_for(table, key, &index.text)?),
            None => None,
        };
        let columns = own.map_or_else(|| key_columns(table, key), |at| Ok(table.indexes[at].columns.clone()))?;
        if key.primary && table.indexes.iter().any(|index| index.primary) {
            let message = format!("multiple primary keys for table \"{}\" are not allowed", table.name);
            return Err(Error::new("42P16", message));
        }
        check_keys(columns.len())?;
        check_scales(table, &columns).map_err(|error| error.at(key.name.at))?;
        let mut name = key.name.text.clone();
        match own.map(|at| table.indexes[at].name.clone()) {
            Some(own) if name.is_empty() || name == own => name = own,
            None if name.is_empty() => {
                let (columns, label) =
                    if key.primary { (String::new(), "pkey") } else { (joined(table, &columns), "key") };
                name = free_name(&table.name, &columns, label, |name| {
                    self.is_taken(table, name) || table.has_constraint(name)
                });
            }
            own => {
                if let Some(own) = own {
                    let what = "ALTER TABLE / ADD CONSTRAINT USING INDEX will rename index";
                    self.notices.push(Error::new("00000", format!("{what} \"{own}\" to \"{name}\"")));
                }
                if self.is_taken(table, &name) {
                    return Err(exists(&name));
                }
            }
        }
        if table.has_constraint(&name) {
            return Err(has_constraint(table, &name));
        }
        if key.primary {
            columns.iter().for_each(|at| table.columns[*at].not_null = true);
        }
        let index = Index { name, columns, unique: true, is_key: true, primary: key.primary, ..Index::default() };
        match own {
            Some(at) => table.indexes[at] = index,
            None => table.indexes.push(index),
        }
        Ok(())
    }

    /// The place of the index that USING INDEX names
    fn index_for(&mut self, table: &Table, key: &Key, name: &str) -> Result<usize, Error> {
        let place = table.indexes.iter().position(|index| index.name == name);
        let is_taken = || Error::new("55000", format!("index \"{name}\" is already associated with a constraint"));
        Err(match place.map(|at| &table.indexes[at]) {
            Some(index) if index.is_key => is_taken(),
            Some(index) if !index.unique => Error::new("42809", format!("\"{name}\" is not a unique index"))
                .detail("Cannot create a primary key or unique constraint using such an index."),
            Some(_) => return Ok(place.unwrap_or_default()),
            None => match row_named(self.turn.db(), self.transaction.xid, name) {
                Some((_, row)) if text_at(&row, 4).is_empty() => is_taken(),
                Some((_, row)) if text_at(&row, 0) == "index" => {
                    Error::new("55000", format!("index \"{name}\" does not belong to table \"{}\"", table.name))
                }
                Some(_) => return Err(Error::new("42809", format!("\"{name}\" is not an index"))),
                None => Error::new("42704", format!("index \"{name}\" does not exist")),
            },
        }
        .at(key.name.at))
    }
}

/// ALTER TABLE and ALTER INDEX
impl Work<'_> {
    pub fn alter_table(&mut self, alter: &AlterTable) -> Result<Answer, Error> {
        let tag = if alter.is_index { "ALTER INDEX" } else { "ALTER TABLE" };
        let name = self.sought(&alter.name);
        if name == SCHEMA_NAME {
            return Err(is_catalog());
        }
        let Some((old, entries)) = self.close(name)? else {
            if !alter.if_exists {
                return Err(no_relation(&alter.name.shown()));
            }
            self.skipped(Error { code: "00000", ..no_relation(&alter.name.text) });
            return self.tagged(tag);
        };
        let mut draft = Draft::of(&old);
        match &alter.actions[..] {
            [Action::Rename(new)] => self.rename(&mut draft.table, name, new)?,
            _ if old.name != *name => {
                return Err(Error::unsupported("ALTER TABLE for an index, other than RENAME TO,").at(alter.name.at));
            }
            [Action::RenameColumn(from, to)] => rename_column(&mut draft.table, from, to)?,
            [Action::RenameConstraint(from, to)] => self.rename_constraint(&mut draft.table, from, to)?,
            actions => self.redefine(&old, &mut draft, actions)?,
        }
        self.put(&old, entries, draft)?;
        self.tagged(tag)
    }

    /// Gives another name to a table or to one of its indexes, whichever has this one.
    fn rename(&mut self, table: &mut Table, name: &str, new: &Name) -> Result<(), Error> {
        if self.is_taken(table, &new.text) {
            return Err(exists(&new.text));
        }
        match table.indexes.iter().position(|index| index.name == name) {
            Some(at) if table.indexes[at].is_key && table.has_constraint(&new.text) => {
                return Err(has_constraint(table, &new.text));
            }
            Some(at) => table.indexes[at].name = new.text.clone(),
            None => table.name = new.text.clone(),
        }
        Ok(())
    }

    fn rename_constraint(&mut self, table: &mut Table, name: &Name, new: &Name) -> Result<(), Error> {
        if !table.has_constraint(&name.text) {
            let message = format!("constraint \"{}\" for table \"{}\" does not exist", name.text, table.name);
            return Err(Error::new("42704", message));
        }
        match table.checks.iter().position(|check| check.name == *name) {
            Some(_) if table.has_constraint(&new.text) => return Err(has_constraint(table, &new.text)),
            Some(at) => table.checks[at].name = new.clone(),
            None => self.rename(table, &name.text, new)?,
        }
        Ok(())
    }

    /// Does what ALTER TABLE says, in PostgreSQL's order and not in that of the text.
    fn redefine(&mut self, old: &Table, draft: &mut Draft, actions: &[Action]) -> Result<(), Error> {
        // The values of a new type come first of all, since they are made of the old columns.
        let mut casts = Vec::new();
        for action in actions {
            if let Action::Type(name, kind, using) = action {
                casts.push((name, *kind, self.bind_cast(old, name, *kind, using.as_ref())?));
            }
        }
        actions.iter().try_for_each(|action| self.take_away(draft, action))?;
        let change = |(name, kind, value)| self.change_type(draft, name, kind, value);
        let changed = casts.into_iter().map(change).collect::<Result<Vec<_>, _>>()?;
        // PostgreSQL makes the indexes of these columns again. So if a row has two keys that are taken, an error names
        // them last from now on.
        draft.table.indexes.sort_by_key(|index| {
            let first = changed.iter().position(|at| index.unique && index.columns.contains(at));
            first.map(|first| (!index.is_key, first))
        });
        let (mut keys, mut checks) = (Vec::new(), Vec::new());
        for action in actions {
            let Action::Add(part) = action else { continue };
            if part.columns.is_empty() || self.add_column(draft, &part.columns[0], part.if_not_exists)? {
                keys.extend(settled(&part.keys));
                checks.extend(&part.checks);
            }
        }
        for action in actions {
            if let Action::NotNull(name, true) = action {
                let at = column_to("alter", &draft.table, name)?;
                draft.table.columns[at].not_null = true;
            }
        }
        // PostgreSQL makes the columns of a primary key NOT NULL before it looks at any key.
        let mut not_null = keys.iter().filter(|key| key.primary).flat_map(|key| &key.columns);
        not_null.try_for_each(|name| column_to("alter", &draft.table, name).map(|_| ()))?;
        for key in &keys {
            let is_missing = |error: &Error| error.code == "42703";
            let result = self.add_key(&mut draft.table, key);
            result.map_err(|error| if is_missing(&error) { unplaced(error) } else { error })?;
        }
        for check in checks {
            add_check(&mut draft.table, check)?;
            let last = draft.table.checks.len() - 1;
            self.new_check(&mut draft.table, last).map_err(unplaced)?;
            draft.fresh.extend(draft.table.checks.last().map(|check| check.name.text.clone()));
        }
        for action in actions {
            if let Action::Default(name, Some(value)) = action {
                let at = column_to("alter", &draft.table, name)?;
                check_counts(&draft.table.columns[at], "a default")?;
                draft.table.columns[at].default = Some(value.clone());
                self.new_default(&mut draft.table, at).map_err(unplaced)?;
            }
        }
        Ok(())
    }

    /// The actions that take something away
    fn take_away(&mut self, draft: &mut Draft, action: &Action) -> Result<(), Error> {
        let table = &mut draft.table;
        let (result, if_exists) = match action {
            Action::DropColumn(name, if_exists) => {
                (column_to("drop", table, name).map(|at| draft.drop_column(at)), *if_exists)
            }
            Action::DropConstraint(name, if_exists) => (draft.drop_constraint(&name.text), *if_exists),
            Action::Default(name, None) => {
                let at = column_to("alter", table, name)?;
                table.columns[at].default = None;
                (check_counts(&table.columns[at], "no number of its own"), false)
            }
            Action::NotNull(name, false) => {
                let at = column_to("alter", table, name)?;
                if table.key().contains(&at) {
                    return Err(Error::new("42P16", format!("column \"{}\" is in a primary key", name.text)));
                }
                table.columns[at].not_null = false;
                (check_counts(&table.columns[at], "NULL"), false)
            }
            _ => return Ok(()),
        };
        match result {
            Err(error) if if_exists && error.code != "0A000" => self.skipped(Error { code: "00000", ..error }),
            other => other?,
        }
        Ok(())
    }

    /// Adds a column, and says whether it did. If it is there already, IF NOT EXISTS makes a notice of that.
    fn add_column(&mut self, draft: &mut Draft, column: &ColumnDef, if_not_exists: bool) -> Result<bool, Error> {
        if let Err(error) = check_free(&draft.table, &column.name) {
            if !if_not_exists || is_system(&column.name.text) {
                return Err(error);
            }
            self.skipped(error);
            return Ok(false);
        }
        draft.table.columns.push(column.clone());
        check_width(draft.table.columns.len())?;
        let at = draft.fills.len();
        self.new_default(&mut draft.table, at).map_err(unplaced)?;
        draft.fills.push(self.default(&draft.table, at)?);
        Ok(true)
    }

    /// The value for a column with another type, from a row of the old table
    fn bind_cast(&mut self, old: &Table, name: &Name, kind: Type, using: Option<&Expr>) -> Result<Exp, Error> {
        let sources = [source(old, None, 0)];
        let mut binder = Binder::new(&sources, self, CASTS);
        // PostgreSQL reads what stands behind USING before it looks for the column.
        let value = using.map(|using| binder.expr(using)).transpose()?;
        column_to("alter", old, name).map_err(|error| if is_system(&name.text) { error.at(name.at) } else { error })?;
        let own = Expr { node: Node::Column(None, name.clone()), at: name.at };
        let it = value.map_or_else(|| binder.expr(&own), Ok)?;
        binder.assign(it, "", kind, "").map_err(|error| {
            let what = format!("cannot be cast automatically to type {}", kind.name());
            match (error.code, using) {
                ("42804", Some(_)) => {
                    Error::new("42804", format!("result of USING clause for column \"{}\" {what}", name.text))
                        .hint("You might need to add an explicit cast.")
                }
                ("42804", None) => Error::new("42804", format!("column \"{}\" {what}", name.text))
                    .hint(format!("You might need to specify \"USING {name}::{kind}\".")),
                _ => error,
            }
        })
    }

    /// Gives a column another type, and says which one it is.
    fn change_type(&mut self, draft: &mut Draft, name: &Name, kind: Type, value: Exp) -> Result<usize, Error> {
        let at = column_to("alter", &draft.table, name)?;
        if !matches!(draft.fills[at], Fill::Value(Exp::Column(_))) {
            return Err(Error::new("0A000", format!("cannot alter type of column \"{}\" twice", name.text)));
        }
        draft.fills[at] = Fill::Value(value);
        let was = draft.table.columns[at].kind;
        let mut checks = draft.table.checks.clone();
        for check in checks.iter_mut().filter_map(|check| uses(&mut check.expr, &name.text).then_some(&*check)) {
            self.context.converts = false;
            self.bind_checks(&draft.table, [check])?;
            if self.context.converts && !is_alike(was, kind) {
                let what = format!("another type for column \"{}\" beside \"{}\"", name.text, check.name.text);
                let hint = "Drop the constraint, and add it again. One ALTER TABLE can do all three.";
                return Err(Error::unsupported(what).hint(hint));
            }
            draft.fresh.insert(check.name.text.clone());
        }
        draft.table.columns[at].kind = kind;
        if !matches!(kind, Type::Int2 | Type::Int4 | Type::Int8) {
            check_counts(&draft.table.columns[at], "another type than an integer")?;
        }
        if let Some(default) = &mut draft.table.columns[at].default {
            // It gives what it says, even if the old type had no room for that. Only a quoted literal has got its type
            // from the column.
            if matches!(default.node, Node::Text(_)) {
                *default = Expr { at: 0, node: Node::Cast(Box::new(default.clone()), was.plain()) };
            }
            self.default(&draft.table, at).map_err(|error| match error.code {
                "42804" => {
                    let what = format!("cannot be cast automatically to type {}", kind.name());
                    Error::new("42804", format!("default for column \"{}\" {what}", name.text))
                }
                _ => unplaced(error),
            })?;
        }
        let is_there = |index: &&Index| index.columns.contains(&at);
        draft.table.indexes.iter().filter(is_there).try_for_each(|index| check_scales(&draft.table, &index.columns))?;
        Ok(at)
    }
}

/// Refuses something for a column that counts its rows. For PostgreSQL a `serial` is one with a default, and an identity
/// is one with its own rules, and the definition doesn't say which of the two it was.
fn check_counts(column: &ColumnDef, what: &str) -> Result<(), Error> {
    if column.identity.is_none() {
        return Ok(());
    }
    Err(Error::unsupported(format!("{what} for column \"{}\", which counts its rows,", column.name.text)))
}

fn rename_column(table: &mut Table, name: &Name, new: &Name) -> Result<(), Error> {
    if is_system(&name.text) {
        return Err(Error::new("0A000", format!("cannot rename system column \"{}\"", name.text)));
    }
    let none = || Error::new("42703", format!("column \"{}\" does not exist", name.text));
    let at = table.column(&name.text).ok_or_else(none)?;
    check_free(table, new)?;
    table.columns[at].name = new.clone();
    for check in &mut table.checks {
        check.expr.each(&mut |part| match &mut part.node {
            Node::Column(_, column) if column == name => *column = new.clone(),
            _ => {}
        });
    }
    Ok(())
}
