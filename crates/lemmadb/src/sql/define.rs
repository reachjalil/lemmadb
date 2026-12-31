//! CREATE, ALTER, DROP and TRUNCATE, for tables and indexes. What sequences and views do then is in `sequence` and
//! `view`.
//!
//! What changes a table first changes its definition, which is a [`Table`]. Then `put` lets the engine and the catalog
//! follow. The engine gives a table a fixed number of columns, and it can add an index but not drop one. Where that
//! isn't enough, all rows go into a new table of the engine, which takes the name. The old one stays for those who
//! still see it, and for a ROLLBACK or a crash. It is gone with the next shorter log.

use super::ast::{
    Action, AlterTable, Check, ColumnDef, Counting, CreateIndex, CreateTable, CreateTableAs, Drop, Expr, Identity,
    IndexKey, Key, Name, Node,
};
use super::bind::{Binder, CASTS, is_system};
use super::catalog::{Index, SCHEMA, SCHEMA_NAME, Table, number_at, row_named, rows_of, sort_of, text_at};
use super::compact;
use super::eval::{Exp, Op, internal, is_null};
use super::lex::{LONGEST, clip};
use super::parse::SCHEMAS;
use super::run::{GONE, Row, Work, column_of, failure, is_catalog, size_in_log, sort, source};
use super::select::Query;
use super::sequence::{check_counts, not_for, not_sequence};
use super::types::{Style, Type};
use super::view::Used;
use crate::tables::Mode;
use crate::{Answer, Column, Error, Value};
use lemmadb_core::lemma_core::{Db, Outcome};
use lemmadb_core::lemma_row::{compare_rows, copy_row, encode_row};
use std::collections::HashSet;
use std::sync::Arc;

/// PostgreSQL's limits
const MOST_COLUMNS: usize = 1600;
const MOST_KEYS: usize = 32;

/// Rows of the catalog, each with its number in the engine
pub type Entries = Vec<(u64, Row)>;

pub fn exists(name: &str) -> Error {
    Error::new("42P07", format!("relation \"{}\" already exists", super::schema::bare(name)))
}

/// The same error as for a query, but PostgreSQL gives no place here.
pub fn no_relation(name: &str) -> Error {
    Error::new("42P01", format!("relation \"{name}\" does not exist"))
}

pub fn has_constraint(table: &Table, name: &str) -> Error {
    Error::new("42710", format!("constraint \"{name}\" for relation \"{}\" already exists", table.name))
}

/// PostgreSQL has no place for most of what ALTER TABLE finds.
pub fn unplaced(error: Error) -> Error {
    Error { at: None, ..error }
}

/// The name that PostgreSQL gives to a key, a check or an index without one: the table, the columns and a
/// label, with a number if that is taken. If it is too long, the longer of the first two gets shorter.
pub fn free_name(table: &str, columns: &str, label: &str, mut taken: impl FnMut(&str) -> bool) -> String {
    let schema = super::schema::of(table);
    let table = super::schema::bare(table);
    let gap = if columns.is_empty() { "" } else { "_" };
    let mut number = String::new();
    loop {
        let ending = format!("_{label}{number}");
        let (mut left, mut right) = (table.len(), columns.len());
        while left + gap.len() + right + ending.len() > LONGEST {
            if left > right { left -= 1 } else { right -= 1 }
        }
        let name = format!("{}{gap}{}{ending}", clip(table, left), clip(columns, right));
        let name = super::schema::join(schema, &name);
        if !taken(&name) {
            return name;
        }
        number = (number.parse().unwrap_or(0) + 1).to_string();
    }
}

/// The names of columns, as they stand in the name of an index
pub(super) fn joined(table: &Table, columns: &[usize]) -> String {
    columns.iter().map(|at| &table.columns[*at].name.text[..]).collect::<Vec<_>>().join("_")
}

/// Report the first spelling of the repeated key, including its decimal places.
pub(super) fn twice<'r>(table: &Table, rows: &'r [Row], index: &Index) -> Option<&'r Row> {
    let mut seen = std::collections::HashMap::new();
    for row in rows {
        if !index.includes(row) {
            continue;
        }
        if !index.nulls_equal && index.parts().iter().any(|at| is_null(&row[*at])) {
            continue;
        }
        let Some(key) = encode_row(&table.parts_of(index, row)) else { return Some(row) };
        if let Some(first) = seen.insert(key, row) {
            return Some(first);
        }
    }
    None
}

/// Refuses rows with the same key in a unique index.
pub(super) fn check_unique<'i>(
    table: &Table,
    indexes: impl IntoIterator<Item = &'i Index>,
    rows: &[Row],
    style: Style,
) -> Result<(), Error> {
    for index in indexes.into_iter().filter(|index| index.unique) {
        if let Some(row) = twice(table, rows, index) {
            if index.exclusion {
                let shown = index.detail(table, row, style);
                return Err(Error::new(
                    "23P01",
                    format!("could not create exclusion constraint \"{}\"", super::schema::bare(&index.name)),
                )
                .detail(format!("Key {shown} conflicts with key {shown}."))
                .constraint(&table.name, &index.name));
            }
            let message = format!("could not create unique index \"{}\"", super::schema::bare(&index.name));
            return Err(Error::new("23505", message)
                .detail(format!("Key {} is duplicated.", index.detail(table, row, style)))
                .constraint(&table.name, &index.name));
        }
    }
    Ok(())
}

/// A direct decimal index has its own comparison key.
fn check_scales(table: &Table, columns: &[usize], decimals: bool, at: Option<usize>) -> Result<(), Error> {
    if columns.iter().any(|&at| matches!(table.columns[at].kind, Type::Composite(_))) {
        return Err(Error::unsupported("an index on a composite column"));
    }
    if let Some(column) = columns
        .iter()
        .map(|at| &table.columns[*at])
        .find(|column| matches!(column.kind.each(), Type::Json | Type::Jsonpath))
    {
        let message = format!("data type {} has no default operator class", column.kind.name());
        let hint =
            "You must specify an operator class for the index or define a default operator class for the data type.";
        return Err(Error::new("42704", message + " for access method \"btree\"").hint(hint));
    }
    let Some(column) = columns
        .iter()
        .map(|at| &table.columns[*at])
        .find(|column| column.kind.has_twins() && !(decimals && column.kind.each() == super::types::NUMERIC))
    else {
        return Ok(());
    };
    let (kind, hint) = match column.kind.each() {
        Type::Char(_) => ("bpchar without a length", "Say how many characters it has, such as char(20)."),
        Type::Interval => ("interval", "Keep its seconds instead, such as 300 for 5 minutes."),
        Type::Jsonb => ("jsonb", "Keep what you look for in a column of its own, and index that."),
        _ => ("numeric without a scale", "Say how many digits it can have, such as numeric(20, 6)."),
    };
    let a = if column.kind.element().is_some() { "an array of" } else { ["a", "an"][usize::from(kind == "interval")] };
    let what = format!("an index on column \"{}\", {a} {kind},", column.name.text);
    Err(Error { at, ..Error::unsupported(what).hint(hint) })
}

fn check_not_system(name: &Name) -> Result<(), Error> {
    if is_system(&name.text) {
        let message = format!("column name \"{}\" conflicts with a system column name", name.text);
        return Err(Error::new("42701", message));
    }
    Ok(())
}

/// The number of something in the catalog follows from its name, so a table that kept one would be wrong after a RENAME.
fn check_kind(name: &Name, kind: Type) -> Result<(), Error> {
    if kind.each().is_reg() || matches!(kind.each(), Type::Enum(_) | Type::Composite(_)) || kind.is_vector() {
        return Err(Error::unsupported(format!("a column of type {kind}")).at(name.at));
    }
    Ok(())
}

/// Refuses too many columns, and two with the same name.
pub fn check_columns(table: &Table) -> Result<(), Error> {
    check_width(table.columns.len())?;
    let is_twice = |(at, column): &(usize, &ColumnDef)| table.column(&column.name.text) != Some(*at);
    match table.columns.iter().enumerate().find(is_twice) {
        Some((_, ColumnDef { name, .. })) => {
            Err(Error::new("42701", format!("column \"{}\" specified more than once", name.text)))
        }
        None => Ok(()),
    }
}

/// The columns of a query as those of a new relation, the first of which can get other names
pub fn named_columns(names: &[Name], columns: &[Column], too_many: &str) -> Result<Vec<ColumnDef>, Error> {
    if names.len() > columns.len() {
        return Err(Error::new("42601", too_many));
    }
    let named = |(at, column): (usize, &Column)| {
        let own = || Name::new(&column.name, 0);
        ColumnDef::new(names.get(at).cloned().unwrap_or_else(own), column.kind)
    };
    Ok(columns.iter().enumerate().map(named).collect())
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

/// Puts another literal in the place of one, if there is one for where it stands.
pub fn put_literal(part: &mut Expr, rewritten: &[(usize, String)]) {
    let new = rewritten.iter().find(|(at, _)| *at == part.at && matches!(part.node, Node::Text(_)));
    new.into_iter().for_each(|(_, text)| part.node = Node::Text(text.clone()));
}

fn rewrite(expr: &mut Expr, rewritten: &[(usize, String)]) {
    expr.each(&mut |part| put_literal(part, rewritten));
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
        match settled.iter_mut().find(|other| {
            key.nulls_equal == other.nulls_equal
                && !key.exclusion
                && !other.exclusion
                && key.index.is_none()
                && other.columns == key.columns
        }) {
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
        check.name.text =
            free_name(super::schema::bare(&table.name), column, "check", |name| table.has_constraint(name));
    } else if table.has_constraint(&check.name.text) {
        return Err(has_constraint(table, &check.name.text));
    }
    table.checks.push(check);
    Ok(())
}

/// The error for a name that belongs to a relation of another sort
pub fn is_not(name: &str, what: &str, sort: &str) -> Error {
    let one = |sort: &str| format!("{} {sort}", if sort == "index" { "an" } else { "a" });
    Error::new("42809", format!("\"{name}\" is not {}", one(what))).hint(format!(
        "Use DROP {} to remove {}.",
        sort.to_uppercase(),
        one(sort)
    ))
}

/// A definition that is changing, and what its rows have to do with those of the old one
pub struct Draft {
    pub table: Table,
    /// What gives each column its value, from a row of the old table
    fills: Vec<Exp>,
    /// The names of the checks that the rows haven't passed yet
    fresh: HashSet<String>,
}

impl Draft {
    pub fn of(table: &Table) -> Draft {
        let fills = (0..table.columns.len()).map(Exp::Column).collect();
        Draft { table: table.clone(), fills, fresh: HashSet::new() }
    }

    /// Whether each column has the same values as the one in its place in the old table
    fn has_same_rows(&self, old: &Table) -> bool {
        self.fills.len() == old.columns.len()
            && self.fills.iter().enumerate().all(|(at, fill)| *fill == Exp::Column(at))
    }

    /// Whether PostgreSQL would leave the rows as they are. Then it finds two rows with the same key first, and
    /// otherwise last.
    fn keeps_rows(&self, old: &Table) -> bool {
        self.fills.iter().enumerate().all(|(at, fill)| match fill {
            Exp::Column(from) => old.columns[*from].kind.size() == self.table.columns[at].kind.size(),
            exp => exp.is_fixed(),
        })
    }

    /// Drops a column with all that it is in, as PostgreSQL does.
    fn drop_column(&mut self, at: usize) {
        let name = self.table.columns.remove(at).name.text;
        self.table.grants.retain(|grant| grant.column.as_ref() != Some(&name));
        self.fills.remove(at);
        self.table.checks.retain_mut(|check| !uses(&mut check.expr, &name));
        self.table.indexes.retain_mut(|index| {
            if let IndexKey::Filter(tests) | IndexKey::Expression(_, tests) = &mut index.key {
                for (test, _) in tests {
                    if *test == at {
                        return false;
                    }
                    if *test > at {
                        *test -= 1;
                    }
                }
            }
            if let IndexKey::Partial(test, ..) = &mut index.key {
                if *test == at {
                    return false;
                }
                if *test > at {
                    *test -= 1;
                }
            }
            !index.columns.contains(&at)
        });
        let places = self.table.indexes.iter_mut().flat_map(|index| &mut index.columns);
        places.filter(|place| **place > at).for_each(|place| *place -= 1);
    }

    fn drop_constraint(&mut self, name: &str) -> Result<(), Error> {
        let has_name = |own: &str| super::schema::bare(own) == name;
        if !self.table.has_constraint(name) {
            let message = format!("constraint \"{name}\" of relation \"{}\" does not exist", self.table.name);
            return Err(Error::new("42704", message));
        }
        self.table.checks.retain(|check| !has_name(&check.name.text));
        self.table.foreign.retain(|key| !has_name(&key.name.text));
        self.table.indexes.retain(|index| !index.is_key || !has_name(&index.name));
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
    pub fn skipped(&mut self, error: Error) {
        self.notices.push(skipping(error));
    }

    pub fn tagged(&mut self, tag: &str) -> Result<Answer, Error> {
        Ok(self.answer(tag.to_string(), None, Vec::new()))
    }

    /// Whether a relation has this name, in the catalog or in the new definition of this table
    pub fn is_taken(&mut self, table: &Table, name: &str) -> bool {
        let is_own = name == table.name || table.indexes.iter().any(|index| index.name == name);
        if table.temporary() {
            return is_own || self.known.temporary.taken(name);
        }
        let named = row_named(self.turn.db(), self.transaction.xid, name);
        is_own
            || name == SCHEMA_NAME
            || named.is_some_and(|(_, row)| text_at(&row, 2) != table.name)
            || self.is_composite(name)
            || table.counts_with(name).is_some()
            || self.implied(name).is_some_and(|other| other.name != table.name)
    }

    /// Adds a row to the catalog. Two transactions that take the same name wait for each other here.
    pub fn add_entry(&mut self, row: Row) -> Result<(), Error> {
        // All that has a name comes by here, so nothing can be the first in a database that has none itself.
        self.settle(false)?;
        loop {
            match self.turn.db().insert(self.transaction.xid, SCHEMA, copy_row(&row)) {
                Outcome::Row(_) => return self.wrote_definition(size_in_log(&row)),
                Outcome::Blocked(holder) => self.wait(holder)?,
                Outcome::Duplicate => return Err(exists(text_at(&row, 1))),
                other => return Err(failure(other)),
            }
        }
    }

    pub fn drop_entry(&mut self, id: u64) -> Result<(), Error> {
        match self.turn.db().delete(self.transaction.xid, SCHEMA, id) {
            Outcome::Done => self.wrote_definition(GONE),
            // An index that is newer than the snapshot of this transaction, which can't delete its row
            Outcome::Missing => Err(failure(Outcome::Conflict)),
            other => Err(failure(other)),
        }
    }

    /// Writes a definition to the catalog, in the place of these rows. Those that stay the same aren't touched.
    pub fn write_definition(&mut self, old: Entries, table: &Table) -> Result<(), Error> {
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
    pub fn make(&mut self, table: &mut Table) -> Result<(), Error> {
        let refused = || internal("the engine can't make a table");
        let db = self.turn.db();
        table.number = db.create_table(table.width()).ok_or_else(refused)?;
        for (columns, unique) in table.trees() {
            if db.create_index(table.number, columns, unique) != Outcome::Done {
                return Err(refused());
            }
        }
        Ok(())
    }

    /// Closes the table that has this name, or whose index has it, and gives its definition with the rows of the
    /// catalog. Without such a name there is none.
    pub fn close(&mut self, name: &str) -> Result<Option<(Arc<Table>, Entries)>, Error> {
        self.for_change(name, Mode::Close)
    }

    pub(super) fn for_change(&mut self, name: &str, mode: Mode) -> Result<Option<(Arc<Table>, Entries)>, Error> {
        while let Some((_, row)) = row_named(self.turn.db(), self.transaction.xid, name) {
            let entries = self.claim_mode(text_at(&row, 2), mode)?;
            if entries.iter().any(|(_, row)| text_at(row, 1) == name) {
                let table = self.kept().read(&entries)?;
                self.check_snapshot(&table)?;
                let operation = match mode {
                    Mode::Build => "CREATE INDEX",
                    Mode::Reindex => "REINDEX",
                    _ => "ALTER TABLE",
                };
                self.transaction.constraints.check_change(&table.name, operation)?;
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
    pub fn put(&mut self, old: &Table, entries: Entries, mut draft: Draft) -> Result<(), Error> {
        for fill in draft.fills.iter_mut().filter(|fill| fill.is_fixed()) {
            // What is the same for all rows is worked out once, also if there are none.
            *fill = Exp::value(fill.eval(&[], self)?);
        }
        draft.table.check_index_keys()?;
        check_width(draft.table.width())?;
        let shapes = |table: &Table| table.trees().collect::<Vec<_>>();
        let (had, has) = (shapes(old), shapes(&draft.table));
        // The engine makes an index at once and for everybody, so this has to be all that the transaction does.
        let can_add = self.is_alone
            && old.partition_key.is_none()
            && draft.table.bound.is_none()
            && draft.table.foreign == old.foreign
            && self.turn.can_add_index(old.number);
        let is_one_more = can_add && has.len() == had.len() + 1 && has.starts_with(&had);
        if draft.table.width() == old.width() && draft.has_same_rows(old) && (has == had || is_one_more) {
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
        if new.is_some_and(|index| index.nulls_equal) {
            check_unique(table, new, &self.rows(table), self.context.style.get())?;
        }
        self.write_definition(entries, table)?;
        let Some(index) = new else { return Ok(()) };
        // The index and its name are two commits. After a crash between them a start cuts the first one off if it is the
        // last of the log. Otherwise it needs room for a shorter log. So the counters that others have moved go before.
        self.write_counters()?;
        match self.turn.db().create_index(table.number, index.tree_columns().to_vec(), index.unique) {
            Outcome::Done => Ok(()),
            Outcome::Duplicate => check_unique(table, new, &self.rows(table), self.context.style.get())
                .and(Err(failure(Outcome::Duplicate))),
            other => Err(failure(other)),
        }
    }

    /// Makes a new table of the engine, with the rows as the definition wants them.
    fn put_rows(&mut self, old: &Table, entries: Entries, mut draft: Draft) -> Result<(), Error> {
        self.make(&mut draft.table)?;
        self.move_counters(old, &draft);
        let Draft { table, fills, .. } = &draft;
        let rules = self.rules(old, &draft)?;
        let keys_first = draft.keeps_rows(old);
        let mut rows = Vec::new();
        let xid = self.transaction.xid;
        let mut ids = self.turn.building(xid, old.number).then(Vec::new);
        for (id, row) in self.turn.db().scan(xid, old.number).unwrap_or_default() {
            if let Some(ids) = &mut ids {
                ids.push(id);
            }
            self.limits.check()?;
            let mut new = fills.iter().map(|fill| fill.eval(&row, self)).collect::<Result<Row, _>>()?;
            super::run::stored_zeros(table, &mut new);
            if !keys_first {
                rules.check(&new, self)?;
            }
            table.append_keys(&mut new);
            self.wrote(size_in_log(&new)).map_err(|error| Error {
                detail: Some(format!("This writes all rows of \"{}\" again.", old.name)),
                hint: Some("Make a new table, copy the rows in several transactions, and rename it.".into()),
                ..error
            })?;
            rows.push(new);
        }
        check_unique(table, &table.indexes, &rows, self.context.style.get())?;
        if keys_first {
            rows.iter().try_for_each(|row| rules.check(row, self))?;
        }
        rows.into_iter().try_for_each(|row| self.add_row(table.number, row))?;
        self.write_definition(entries, table)?;
        self.transaction.replacements.push((old.number, table.number));
        if let Some(ids) = ids {
            self.turn.copied(xid, old.number, table.number, ids);
        }
        Ok(())
    }

    /// Puts a row into a new table, which nobody else knows yet.
    pub(super) fn add_row(&mut self, table: usize, row: Row) -> Result<(), Error> {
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
            Exp::Column(from) => table.columns[*at].not_null && !old.columns[*from].not_null,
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
    fn move_counters(&mut self, old: &Table, Draft { table, fills, .. }: &Draft) {
        for sequence in (0..table.columns.len()).filter_map(|at| table.counting(at)) {
            self.goes_on(&sequence);
            let (new, at) = (sequence.counter, sequence.counter.1);
            let from = old.column(&table.columns[at].name.text);
            // A new column gets its numbers from its own counter, and has none to go on with.
            let Some(from) = from.filter(|_| !matches!(fills[at], Exp::Call(Op::Count(_), _))) else { continue };
            let mut kept = self.kept();
            if let Some(state) = kept.state(self.turn.view(), self.transaction.xid, (old.number, from)) {
                kept.count(new, state);
            }
            kept.identities.follow((old.number, from), new);
            self.transaction.moved.push((new, (old.number, from)));
        }
    }
}

/// The notice in place of an error if there is nothing to do
fn skipping(error: Error) -> Error {
    Error { message: format!("{}, skipping", error.message), ..error }
}

impl Work<'_> {
    /// CREATE EXTENSION plpgsql. Every database of PostgreSQL has that one, so what was written down there asks for it.
    pub fn create_extension(&mut self, if_not_exists: bool) -> Result<Answer, Error> {
        let there = Error::new("42710", "extension \"plpgsql\" already exists");
        if !if_not_exists {
            return Err(there);
        }
        self.skipped(there);
        self.tagged("CREATE EXTENSION")
    }

    /// DROP SCHEMA. Of `public` it drops what is in it, and the schema itself stays.
    pub fn drop_schema(&mut self, drop: &Drop) -> Result<Answer, Error> {
        self.guard_objects()?;
        for name in drop.names.iter().filter(|name| name.text != "public") {
            if SCHEMAS.split('|').any(|own| own == name.text) {
                return Err(Error::unsupported(format!("DROP SCHEMA {}", name.text)).at(name.at));
            }
            if let Some((id, _)) = row_named(self.turn.view(), self.transaction.xid, &super::schema::key(&name.text)) {
                self.require_schema_owner(&name.text)?;
                self.drop_everything(&name.text, drop.cascades)?;
                for (entry, row) in rows_of(self.turn.view(), self.transaction.xid, &super::schema::key(&name.text)) {
                    if matches!(text_at(&row, 0), "schema-usage" | "schema-create" | "schema-owner" | "schema-grant") {
                        self.drop_entry(entry)?;
                    }
                }
                self.drop_entry(id)?;
                continue;
            }
            let none = Error::new("3F000", format!("schema \"{}\" does not exist", name.text));
            if !drop.if_exists {
                return Err(none);
            }
            self.skipped(Error { code: "00000", ..none });
        }
        if drop.names.iter().any(|name| name.text == "public") {
            self.require_schema_owner("public")?;
            self.drop_everything("public", drop.cascades)?;
        }
        self.tagged("DROP SCHEMA")
    }

    /// The tables, sequences and views of the catalog, each with what it is, and the oldest one first
    pub(super) fn everything(&mut self, schema: &str) -> Vec<(&'static str, String)> {
        self.turn.read_definition((self.transaction.xid, u64::MAX));
        let mut rows = self.turn.view().scan(self.transaction.xid, SCHEMA).unwrap_or_default();
        rows.retain(|(_, row)| sort_of(row) != "index" && super::schema::of(text_at(row, 1)) == schema);
        rows.sort_unstable_by_key(|(_, row)| number_at(row, 3));
        rows.iter().map(|(_, row)| (sort_of(row), text_at(row, 1).to_string())).collect()
    }

    /// Drops all of that with CASCADE, and says so as PostgreSQL does.
    fn drop_everything(&mut self, schema: &str, cascades: bool) -> Result<(), Error> {
        if cascades {
            self.close_each(|work| Ok(work.everything(schema).into_iter().map(|(_, name)| name).collect()))?;
        }
        let mut all = self.everything(schema);
        // Each of these goes with its table, so nobody hears of it.
        let owned = self.owned_sequences();
        all.retain(|(_, name)| !owned.contains(name));
        let mut types = Vec::new();
        let mut triggers = Vec::new();
        let mut details = Vec::new();
        let mut shown = Vec::new();
        for (id, row) in self.turn.view().scan(self.transaction.xid, SCHEMA).unwrap_or_default() {
            let kind = text_at(&row, 0);
            let object = if kind == "composite" || super::domains::is_domain(kind) || super::enums::is_enum(kind) {
                let name = if kind == "composite" {
                    super::composite::definition(&row)?.name
                } else if super::domains::is_domain(kind) {
                    super::domains::definition(&row)?.0
                } else {
                    super::enums::definition(id, &row)?.name
                };
                if name.schema.as_deref().unwrap_or("public") != schema {
                    continue;
                }
                types.push(id);
                let object = format!("type {}", self.type_display(&name));
                details.push(format!("{object} depends on schema {schema}"));
                for (table, at) in self.type_columns(&name)? {
                    if super::schema::of(&table) != schema {
                        if cascades {
                            return Err(Error::unsupported("dropping a typed column in another schema"));
                        }
                        details.push(self.type_dependency(&name, &table, at)?);
                    }
                }
                shown.push(object);
                continue;
            } else if super::routines::is_function(kind) {
                let function = super::routines::definition(&row)?;
                if function.schema() != schema {
                    continue;
                }
                types.push(id);
                let object = format!("function {}", self.function_display(&function)?);
                details.push(format!("{object} depends on schema {schema}"));
                shown.push(object.clone());
                if function.trigger {
                    for (table, trigger) in self.trigger_users(&function.name)? {
                        if super::schema::of(&table) == schema {
                            continue;
                        }
                        let dependent = format!("trigger {trigger} on table {}", self.described(&table));
                        details.push(format!("{dependent} depends on {object}"));
                        shown.push(dependent);
                        triggers.push((table, trigger));
                    }
                }
                continue;
            } else if kind == "table" {
                let name = text_at(&row, 1);
                if super::schema::of(name) != schema || owned.contains(name) {
                    continue;
                }
                let what = sort_of(&row);
                // PostgreSQL names a partition separately only when its parent stays.
                if what == "table"
                    && let Ok(Some(table)) = self.kept().table(self.turn.view(), self.transaction.xid, name)
                    && table.bound.as_ref().is_some_and(|(_, b)| super::schema::of(&b.parent.text) == schema)
                {
                    continue;
                }
                format!("{what} {}", self.described(name))
            } else {
                continue;
            };
            details.push(format!("{object} depends on schema {schema}"));
            shown.push(object);
        }
        if !cascades && !details.is_empty() {
            let error = Error::new("2BP01", format!("cannot drop schema {schema} because other objects depend on it"));
            let error = error.detail(listed(&details, Clone::clone));
            return Err(error.hint("Use DROP ... CASCADE to drop the dependent objects too."));
        }
        // A view can be gone with another one by now, and PostgreSQL says nothing about that.
        let told = std::mem::take(&mut self.notices);
        for what in ["view", "table", "sequence"] {
            let names = all.iter().filter(|(sort, _)| *sort == what).map(|(_, name)| Name::known(name)).collect();
            self.drop_relations(&Drop { what, names, if_exists: true, cascades })?;
        }
        for (table, trigger) in triggers {
            if let Some((before, entries)) = self.close(&table)? {
                let mut after = Table::clone(&before);
                after.triggers.retain(|(item, _)| item.name != trigger);
                self.write_definition(entries, &after)?;
            }
        }
        for id in types {
            self.drop_entry(id)?;
        }
        self.notices = told;
        let each = listed(&shown, |one| format!("drop cascades to {one}"));
        self.notices.extend(match shown.len() {
            0 => None,
            1 => Some(Error::new("00000", each)),
            count => Some(Error::new("00000", format!("drop cascades to {count} other objects")).detail(each)),
        });
        Ok(())
    }
}

/// A line for each of these. As in PostgreSQL, a hundred are enough.
fn listed(all: &[String], line: impl Fn(&String) -> String) -> String {
    let mut lines: Vec<String> = all.iter().take(100).map(line).collect();
    match all.len() - lines.len() {
        0 => {}
        1 => lines.push("and 1 other object".to_string()),
        more => lines.push(format!("and {more} other objects")),
    }
    lines.join("\n")
}

/// CREATE and DROP
impl Work<'_> {
    /// Whether a relation has this name already, which is an error without IF NOT EXISTS
    pub fn is_there(&mut self, name: &Name, if_not_exists: bool) -> Result<bool, Error> {
        match self.path_names().first().map(String::as_str) {
            _ if name.schema.is_some() => {}
            Some("public") => {}
            Some(other) => return Err(Error::unsupported(format!("a table in {other}")).at(name.at)),
            None => return Err(Error::new("3F000", "no schema has been selected to create in").at(name.at)),
        }
        let name = &name.text[..];
        if let Some((_, row)) = row_named(self.turn.view(), self.transaction.xid, &super::enums::key(name))
            && text_at(&row, 0) != "composite"
        {
            let name = super::schema::bare(name);
            return Err(Error::new("42710", format!("type \"{name}\" already exists")).hint(
                "A relation has an associated type of the same name, so you must use a name that doesn't conflict with any existing type."
            ));
        }
        if !self.is_taken(&Table::default(), name) {
            return Ok(false);
        }
        if !if_not_exists {
            return Err(exists(name));
        }
        self.skipped(exists(name));
        Ok(true)
    }

    pub fn create_table(&mut self, create: &CreateTable) -> Result<Answer, Error> {
        let create = &CreateTable {
            name: self
                .for_create(&create.name)
                .map_err(|e| if e.code == "42501" { e.at(create.name.at) } else { e })?,
            ..create.clone()
        };
        if !self.is_there(&create.name, create.if_not_exists)? {
            let table = self.checked(create, false)?;
            self.put_new(table, Vec::new())?;
        }
        self.tagged("CREATE TABLE")
    }

    pub fn create_table_as(&mut self, create: &CreateTableAs, query: &Query) -> Result<Answer, Error> {
        let create = &CreateTableAs { name: self.for_create(&create.name)?, ..create.clone() };
        if self.is_there(&create.name, create.if_not_exists)? {
            return self.tagged("CREATE TABLE AS");
        }
        let too_many = "too many column names were specified";
        let mut columns = named_columns(&create.columns, &query.columns, too_many)?;
        for column in &mut columns {
            let name = match column.kind {
                Type::Enum(id) => self.labels(id)?.name,
                Type::Composite(id) => self.shape(id)?.name,
                _ => continue,
            };
            column.domain = Some(super::schema::qualified(&super::schema::physical(&name)));
            column.kind = Type::Unknown;
        }
        let (name, keys, checks) = (create.name.clone(), Vec::new(), Vec::new());
        let table = self.checked(
            &CreateTable { partition: None, name, if_not_exists: false, columns, keys, checks, foreign: Vec::new() },
            false,
        )?;
        let rows = if create.is_empty { Vec::new() } else { self.query(query)? };
        let count = rows.len();
        self.put_new(table, rows)?;
        self.tagged(&if create.is_empty { "CREATE TABLE AS".to_string() } else { format!("SELECT {count}") })
    }

    /// Makes a table with these rows.
    pub(super) fn put_new(&mut self, mut table: Table, rows: Vec<Row>) -> Result<(), Error> {
        self.make(&mut table)?;
        for mut row in rows {
            self.limits.check()?;
            super::run::stored_zeros(&table, &mut row);
            self.wrote(size_in_log(&row))?;
            self.add_row(table.number, row)?;
        }
        self.write_definition(Vec::new(), &table)
    }

    /// The definition of a new table, with names for all its keys and checks
    pub(super) fn checked(&mut self, create: &CreateTable, temporary: bool) -> Result<Table, Error> {
        if let Some(key) = create.keys.iter().find(|key| key.index.is_some()) {
            return Err(Error::new("0A000", "cannot use an existing index in CREATE TABLE").at(key.name.at));
        }
        check_width(create.columns.len())?;
        let (name, columns) = (create.name.text.clone(), create.columns.clone());
        let mut table = Table { name, columns, ..Table::default() };
        if !temporary {
            table.owner = self.creator();
        }
        if temporary {
            table.number = usize::MAX;
        }
        let keys = settled(&create.keys);
        // PostgreSQL looks at the columns of the keys before all else.
        keys.iter().try_for_each(|key| key_columns(&table, key).map(|_| ()))?;
        check_columns(&table)?;
        table.set_partition(create)?;
        table.columns.iter().try_for_each(|column| check_not_system(&column.name))?;
        table.columns.clear();
        create.columns.iter().try_for_each(|column| self.push_column(&mut table, column))?;
        (0..table.columns.len()).try_for_each(|at| self.settle_default(&mut table, at))?;
        if table.columns.iter().any(|c| c.generated.is_some()) {
            if !create.foreign.is_empty() {
                return Err(Error::unsupported("foreign keys on a table with generated columns"));
            }
            self.before(&table, &[])?;
        }
        for check in &create.checks {
            let twice = || Error::new("42710", format!("check constraint \"{}\" already exists", check.name.text));
            add_check(&mut table, check).map_err(|_| twice())?;
        }
        for at in 0..table.checks.len() {
            table.checks[at].not_valid = false;
            self.new_check(&mut table, at)?;
        }
        keys.iter().try_for_each(|key| self.add_key(&mut table, key))?;
        for index in &table.indexes {
            table.check_partition_index(index)?;
        }
        for key in &create.foreign {
            // A new table has no old rows to validate.
            self.add_foreign(&mut table, super::ast::ForeignKey { not_valid: false, ..key.clone() })?;
        }
        Ok(table)
    }

    /// Settles what the default of a column says, if that is new.
    pub fn new_default(&mut self, table: &mut Table, column: usize) -> Result<(), Error> {
        if matches!(table.columns[column].kind, Type::Composite(_))
            && table.columns[column].default.as_ref().is_some_and(|expr| !matches!(expr.node, Node::Null))
        {
            return Err(Error::unsupported("a composite column default"));
        }
        if matches!(table.columns[column].kind, Type::Enum(_)) {
            self.enum_default(&mut table.columns[column])?;
        }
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

    /// The times in a new definition that have to be written in another way, so that all sessions read the same
    pub fn rewritten(
        &mut self,
        bind: impl FnOnce(&mut Self) -> Result<(), Error>,
    ) -> Result<Vec<(usize, String)>, Error> {
        self.context.rewritten = Some(Vec::new());
        let result = bind(self);
        let rewritten = self.context.rewritten.take().unwrap_or_default();
        result.map(|()| rewritten)
    }

    /// Adds a column to a definition. The sequence of one that counts gets its name, and with options it also gets an
    /// entry in the catalog.
    fn push_column(&mut self, table: &mut Table, column: &ColumnDef) -> Result<(), Error> {
        check_kind(&column.name, column.kind)?;
        let mut new = ColumnDef { options: Vec::new(), label: None, ..column.clone() };
        if let Some(name) = &column.domain {
            if column.identity.is_some() {
                return Err(Error::unsupported("identity on a domain column"));
            }
            self.guard_objects()?;
            if let Some((_, resolved, domain)) = self.domain(name)? {
                new.kind = domain.base;
                check_kind(&column.name, new.kind)?;
                // Older readers need the inherited default stored on public domain columns.
                if new.default.is_none() && !super::enums::in_schema(&resolved) {
                    new.default = domain.default;
                }
                new.domain = Some(resolved);
            } else {
                self.named_column(&mut new, name)?;
            }
        }
        if column.identity.is_some() {
            let kind = (!column.options.is_empty()).then_some(Counting::As(column.kind));
            self.count_in(table, &mut new, &[&column.options[..], kind.as_slice()].concat())?;
        }
        table.columns.push(new);
        Ok(())
    }

    fn count_in(&mut self, table: &Table, column: &mut ColumnDef, options: &[Counting]) -> Result<(), Error> {
        let named = |option: &Counting| {
            if let Counting::Called(name) = option {
                Some(if name.schema.is_some() {
                    super::schema::physical(name)
                } else {
                    super::schema::join(super::schema::of(&table.name), &name.text)
                })
            } else {
                None
            }
        };
        let name = match options.iter().find_map(named) {
            Some(name) if self.is_taken(table, &name) => return Err(exists(&name)),
            Some(name) => name,
            None => free_name(&table.name, &column.name.text, "seq", |name| self.is_taken(table, name)),
        };
        if options.is_empty() {
            let usual = free_name(&table.name, &column.name.text, "seq", |_| false);
            column.label = Some(Name::new(name, 0)).filter(|name| name.text != usual);
        } else {
            let owner = Some((Name::new(&table.name, 0), column.name.clone()));
            self.new_sequence(&name, owner, options)?;
            column.options.push(Counting::Called(Name::new(name, 0)));
        }
        Ok(())
    }

    /// The engine builds indexes on a fresh table. Reuse the transactional rewrite so rollback
    /// keeps the original rows, indexes and sequence counters together.
    pub fn reindex(&mut self, index: &Name) -> Result<Answer, Error> {
        let resolved = self.sought(index);
        let name = resolved.as_str();
        if name == SCHEMA_NAME {
            return Err(is_catalog(name));
        }
        let (old, entries) = self.for_change(name, Mode::Reindex)?.ok_or_else(|| no_relation(&index.shown()))?;
        if !old.indexes.iter().any(|item| item.name == name) {
            return Err(Error::new("42809", format!("\"{name}\" is not an index")));
        }
        if old.partition_key.is_some() {
            if !self.is_alone {
                return Err(Error::new("25001", "REINDEX INDEX cannot run inside a transaction block"));
            }
            self.guard_objects()?;
            let parent = self.with_children(old, false)?;
            for child in &parent.children {
                let (table, entries) = self
                    .for_change(&child.name, Mode::Reindex)?
                    .ok_or_else(|| super::catalog::misfit("missing partition"))?;
                self.put_rows(&table, entries, Draft::of(&table))?;
            }
        } else {
            self.put_rows(&old, entries, Draft::of(&old))?;
        }
        self.tagged("REINDEX")
    }

    pub fn create_index(&mut self, create: &CreateIndex) -> Result<Answer, Error> {
        let resolved = self.sought(&create.table);
        let name = resolved.as_str();
        if name == SCHEMA_NAME {
            return Err(is_catalog(SCHEMA_NAME));
        }
        let (mut old, entries) = if let Some(table) = self.local_relation(&create.table) {
            if !matches!(create.key, IndexKey::Direct | IndexKey::Filter(_) | IndexKey::Expression(..)) {
                return Err(Error::unsupported("this index on a temporary table"));
            }
            (table, Vec::new())
        } else {
            self.for_change(name, Mode::Build)?
                .filter(|(table, _)| table.name == *name)
                .ok_or_else(|| no_relation(&create.table.shown()))?
        };
        self.require_owner(&old)?;
        if !old.temporary() {
            self.require_create(super::schema::of(&old.name))?;
        }
        if old.materialized {
            self.settle_view(&mut old)?;
        } else if old.sorts() != "tables" {
            let error = Error::new("42809", format!("cannot create index on relation \"{name}\""));
            return Err(error.detail(not_for(old.sorts())));
        }
        check_keys(create.columns.len() + create.include.len())?;
        let mut columns = Vec::new();
        for name in create.columns.iter().chain(&create.include) {
            let none = || Error::new("42703", format!("column \"{}\" does not exist", name.text)).at(name.at);
            columns.push(old.column(&name.text).ok_or_else(none)?);
        }
        for (i, &at) in columns.iter().enumerate() {
            if let Some(function) = create.key.function(i) {
                function.check(old.columns[at].kind)?;
            }
        }
        let expression = matches!(create.key, IndexKey::Expression(..));
        let decimals = expression || matches!(create.key, IndexKey::Direct | IndexKey::Filter(_));
        let compared = if create.unique || expression { &columns[..create.columns.len()] } else { &columns };
        check_scales(&old, compared, decimals && !old.materialized, Some(create.columns[0].at))?;
        let index_name =
            create.name.as_ref().map(|n| Name::new(super::schema::join(super::schema::of(&old.name), &n.text), n.at));
        let name = match &index_name {
            Some(name) if !self.is_taken(&old, &name.text) => name.text.clone(),
            Some(name) if create.if_not_exists => {
                self.skipped(exists(&name.text));
                return self.tagged("CREATE INDEX");
            }
            Some(name) => return Err(exists(&name.text)),
            None => {
                let part =
                    if expression { create.key.labels(&old, &columns).join("_") } else { joined(&old, &columns) };
                free_name(&old.name, &part, "idx", |name| self.is_taken(&old, name))
            }
        };
        let key = match &create.key {
            IndexKey::Direct => IndexKey::Direct,
            IndexKey::Expression(functions, tests) => IndexKey::Expression(functions.clone(), old.index_tests(tests)?),
            IndexKey::Hash => IndexKey::Hash,
            IndexKey::Filter(tests) => IndexKey::Filter(old.index_tests(tests)?),
            IndexKey::Partial(column, op, n) => {
                let missing =
                    || Error::new("42703", format!("column \"{}\" does not exist", column.text)).at(column.at);
                IndexKey::Partial(old.column(&column.text).ok_or_else(missing)?, *op, *n)
            }
        };
        let mut draft = Draft::of(&old);
        draft.table.indexes.push(Index {
            key,
            name,
            columns,
            descending: create.descending,
            included: create.include.len(),
            unique: create.unique,
            nulls_equal: create.nulls_equal,
            ..Index::default()
        });
        let index = draft.table.indexes.last().unwrap();
        if old.temporary() {
            if index.unique {
                let rows = self.known.temporary.rows(&old.name).map(|(_, r)| r).collect::<Vec<_>>();
                check_unique(&old, [index], &rows, self.context.style.get()).map_err(|e| old.local_error(e))?;
            }
            self.known.temporary.replace(draft.table);
            return self.tagged("CREATE INDEX");
        }
        old.check_partition_index(index)?;
        self.child_indexes(&old, index, true)?;
        self.put(&old, entries, draft)?;
        self.tagged("CREATE INDEX")
    }

    /// Each of these names once, with what to look for
    fn once<'n>(&self, names: &'n [Name]) -> Vec<(&'n Name, String)> {
        let mut seen = HashSet::new();
        names
            .iter()
            .map(|name| (name, self.sought(name)))
            .filter(|(name, sought)| seen.insert((&name.text, sought.clone())))
            .collect()
    }

    /// DROP INDEX in a transaction that does more. The rows go into a table without it.
    pub fn drop_index(&mut self, drop: &Drop) -> Result<Answer, Error> {
        let is_open = self.context.settings.borrow().is_open();
        for (own, resolved) in self.once(&drop.names) {
            let name = resolved.as_str();
            if self.drop_temp_index(own)? {
                continue;
            }
            let found = self.for_change(name, Mode::Change)?;
            if let Some((table, _)) = &found {
                self.require_owner(table)?;
            }
            let target = if name.is_empty() { own.clone() } else { Name::known(name) };
            let one = Drop { names: vec![target], ..drop.clone() };
            self.notices.extend(compact::named(self.turn.db(), self.transaction.xid, &one, is_open)?.1);
            let Some((mut old, entries)) = found else { continue };
            if old.materialized {
                self.settle_view(&mut old)?;
            }
            if let Some(index) = old.indexes.iter().find(|i| i.name == name) {
                let required = if let Some(parent) = &index.parent {
                    Some(format!("index {}", self.described(parent)))
                } else if index.is_key {
                    Some(format!("constraint {} on table {}", super::schema::bare(name), self.described(&old.name)))
                } else {
                    None
                };
                if let Some(what) = required {
                    let name = self.described(name);
                    let error = Error::new("2BP01", format!("cannot drop index {name} because {what} requires it"));
                    return Err(error.hint(format!("You can drop {what} instead.")));
                }
                self.child_indexes(&old, index, false)?;
            }
            let mut draft = Draft::of(&old);
            draft.table.indexes.retain(|index| index.name != name);
            self.put(&old, entries, draft)?;
        }
        self.tagged("DROP INDEX")
    }

    /// DROP TABLE, DROP SEQUENCE and DROP VIEW. This closes each of them first, since what others are writing to it
    /// would be gone without a word.
    pub fn drop_relations(&mut self, drop: &Drop) -> Result<Answer, Error> {
        if matches!(drop.what, "table" | "view") && self.remove_temp(&drop.names, drop.what, drop.cascades)? {
            return self.tagged(if drop.what == "view" { "DROP VIEW" } else { "DROP TABLE" });
        }
        let (mut sequences, mut gone, mut views) = (Vec::new(), Vec::new(), Vec::new());
        let names = if drop.what == "table" { self.with_partitions(&drop.names, &[])? } else { drop.names.clone() };
        let mut removed_leaves = Vec::new();
        let resolved_names = self.once(&names);
        for &(own, ref resolved) in &resolved_names {
            let name = resolved.as_str();
            self.limits.check()?;
            if name == SCHEMA_NAME {
                return Err(is_catalog(SCHEMA_NAME));
            }
            self.unfold_named(name, "")?;
            let rows = self.claim_mode(name, Mode::Change)?;
            if !rows.is_empty()
                && let Some(who) = self.creator()
                && !self.owns_schema(super::schema::of(name), &who)
            {
                let table = self.kept().read(&rows)?;
                self.require_owner(&table)?;
            }
            if rows.first().is_none_or(|(_, row)| sort_of(row) != drop.what) {
                self.no_such(own, drop.what, drop.if_exists)?;
            } else if drop.what == "sequence" {
                self.check_unlinked(name)?;
                sequences.push(name.to_string());
            } else {
                self.transaction.constraints.check_change(name, "DROP TABLE")?;
                if drop.what == "table"
                    && let Ok(table) = self.kept().read(&rows)
                    && let Some((_, bounds)) = &table.bound
                    && !resolved_names.iter().any(|(_, n)| *n == bounds.parent.text)
                {
                    removed_leaves.push((name, bounds.parent.text.clone()));
                }
                self.transaction.made.push(number_at(&rows[0].1, 3));
                rows.into_iter().try_for_each(|(id, _)| self.drop_entry(id))?;
                sequences.extend(self.close_owned(name, None)?);
                gone.push(name);
            }
        }
        for (name, parent) in removed_leaves {
            let lost = self.drop_references(&parent, drop.cascades)?;
            views.push(lost.into_iter().map(|(what, _)| (what, format!("table {}", self.described(name)))).collect());
        }
        for name in gone {
            if drop.what == "table" {
                views.push(self.drop_references(name, drop.cascades)?);
            }
            views.push(self.drop_readers(name, Used::Any, &format!("{} {}", drop.what, self.described(name)))?);
        }
        // PostgreSQL begins with those of the last one.
        let views = views.into_iter().rev().flatten().collect();
        let what = match &drop.names[..] {
            [name] => format!("{} {} because other objects depend on it", drop.what, self.described(&name.text)),
            _ => "desired object(s) because other objects depend on them".to_string(),
        };
        self.drop_sequences(&what, &sequences, views, drop.cascades, &mut Table::default())?;
        self.tagged(&format!("DROP {}", drop.what.to_uppercase()))
    }

    /// TRUNCATE. The engine can't empty a table, so one without rows takes the name.
    pub fn truncate(
        &mut self,
        names: &[Name],
        restarts: bool,
        cascades: bool,
        only: &[usize],
    ) -> Result<Answer, Error> {
        if self.context.settings.borrow().selected_role().is_some() {
            for name in names {
                let table = self.table(name)?;
                self.require(&table, "TRUNCATE")?;
            }
        }
        if self.remove_temp(names, "truncate", cascades)? {
            return self.tagged("TRUNCATE TABLE");
        }
        let names = self.with_partitions(names, only)?;
        let all = self.truncated(&names, cascades)?;
        let mut targets = Vec::new();
        for (own, resolved) in self.once(&all) {
            let name = resolved.as_str();
            self.limits.check()?;
            if name == SCHEMA_NAME {
                return Err(is_catalog(SCHEMA_NAME));
            }
            let entries = self.claim_mode(name, Mode::Change)?;
            if entries.first().is_none_or(|(_, row)| sort_of(row) != "table") {
                let other = Error::new("42809", format!("\"{name}\" is not a table"));
                return Err(if self.sort(name).is_some() { other } else { no_relation(&own.shown()) });
            }
            self.transaction.constraints.check_change(name, "TRUNCATE")?;
            let old = self.kept().read(&entries)?;
            self.require(&old, "TRUNCATE")?;
            targets.push((old, entries));
        }
        use super::triggers::Event;
        for (table, _) in &targets {
            self.fire_statement(table, Event::Truncate, true, &[], &[])?;
        }
        let mut after = Vec::new();
        for (old, entries) in targets {
            let name = old.name.as_str();
            let mut draft = Draft::of(&old);
            self.make(&mut draft.table)?;
            if restarts {
                let sequences = self.close_owned(name, None)?;
                if self.context.settings.borrow().selected_role().is_some() {
                    let inline = old.columns.iter().find_map(|column| column.sequence(name).map(|name| name.text));
                    if let Some(seq) = inline.as_ref().or_else(|| sequences.first()) {
                        return Err(Error::new("42501", format!("must be owner of sequence {seq}")));
                    }
                }
                sequences.iter().try_for_each(|sequence| self.tell(sequence, &[Counting::Restart(None)]))?;
            } else {
                self.move_counters(&old, &draft);
            }
            self.write_definition(entries, &draft.table)?;
            if old.has_statement_trigger(Event::Truncate) {
                after.push(old);
            }
        }
        for table in after {
            self.fire_statement(&table, Event::Truncate, false, &[], &[])?;
        }
        self.tagged("TRUNCATE TABLE")
    }

    /// Whether the relation with this name is a table, an index, a sequence or a view, if there is one
    fn sort(&mut self, name: &str) -> Option<&'static str> {
        let named = row_named(self.turn.view(), self.transaction.xid, name);
        named.map(|(_, row)| sort_of(&row)).or_else(|| self.implied(name).map(|_| "sequence"))
    }

    /// What DROP says about a name that no relation of its sort has
    fn no_such(&mut self, name: &Name, what: &str, if_exists: bool) -> Result<(), Error> {
        if self.is_composite(&self.sought(name)) {
            return Err(Error::new("42809", format!("\"{}\" is not a {what}", name.text))
                .hint("Use DROP TYPE to remove a type."));
        }
        let sort = self.sort(&self.sought(name));
        let name = &name.text;
        if let Some(sort) = sort.filter(|sort| *sort != what) {
            return Err(is_not(name, what, sort));
        }
        let none = |code| Error::new(code, format!("{what} \"{name}\" does not exist"));
        if !if_exists {
            return Err(none("42P01"));
        }
        self.skipped(none("00000"));
        Ok(())
    }

    /// Adds a key, or makes one of an index that is there. Whether the rows fit is seen later.
    fn add_key(&mut self, table: &mut Table, key: &Key) -> Result<(), Error> {
        let own = match &key.index {
            Some(index) => {
                Some(self.index_for(table, key, &super::schema::join(super::schema::of(&table.name), &index.text))?)
            }
            None => None,
        };
        let columns = own.map_or_else(|| key_columns(table, key), |at| Ok(table.indexes[at].columns.clone()))?;
        if key.primary && table.indexes.iter().any(|index| index.primary) {
            let message = format!("multiple primary keys for table \"{}\" are not allowed", table.name);
            return Err(Error::new("42P16", message));
        }
        check_keys(columns.len())?;
        check_scales(table, &columns, !key.exclusion, Some(key.name.at))?;
        let mut name = key.name.text.clone();
        if !name.is_empty() {
            name = super::schema::join(super::schema::of(&table.name), &name);
        }
        match own.map(|at| table.indexes[at].name.clone()) {
            Some(own) if name.is_empty() || name == own => name = own,
            None if name.is_empty() => {
                let (columns, label) = if key.primary {
                    (String::new(), "pkey")
                } else {
                    (joined(table, &columns), if key.exclusion { "excl" } else { "key" })
                };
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
        let index = Index {
            name,
            columns,
            unique: true,
            is_key: true,
            primary: key.primary,
            exclusion: key.exclusion,
            nulls_equal: key.nulls_equal,
            ..Index::default()
        };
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
            Some(index) if matches!(index.key, IndexKey::Expression(..)) => {
                Error::new("42809", format!("index \"{}\" contains expressions", super::schema::bare(name)))
                    .detail("Cannot create a primary key or unique constraint using such an index.")
            }
            Some(index) if index.included != 0 => {
                return Err(Error::unsupported("a constraint using an index with INCLUDE"));
            }
            Some(_) => return Ok(place.unwrap_or_default()),
            None => match row_named(self.turn.db(), self.transaction.xid, name) {
                Some((_, row)) if text_at(&row, 4).is_empty() => is_taken(),
                Some((_, row)) if super::catalog::is_index(&row) => {
                    Error::new("55000", format!("index \"{name}\" does not belong to table \"{}\"", table.name))
                }
                Some(_) => return Err(Error::new("42809", format!("\"{name}\" is not an index"))),
                None => Error::new("42704", format!("index \"{name}\" does not exist")),
            },
        }
        .at(key.name.at))
    }
}

/// ALTER TABLE, ALTER INDEX, ALTER SEQUENCE and ALTER VIEW
impl Work<'_> {
    pub fn alter(&mut self, alter: &AlterTable) -> Result<Answer, Error> {
        if let Some(table) = self.local_relation(&alter.name) {
            return self.alter_temp(&table, alter);
        }
        let (tag, name) = (format!("ALTER {}", alter.what.to_uppercase()), self.sought(&alter.name));
        let name = name.as_str();
        if name == SCHEMA_NAME {
            return Err(is_catalog(SCHEMA_NAME));
        }
        self.unfold_named(name, "")?;
        let Some((old, entries)) = self.for_change(name, Mode::Change)? else {
            if !alter.if_exists {
                return Err(no_relation(&alter.name.shown()));
            }
            self.skipped(Error { code: "00000", ..no_relation(&alter.name.text) });
            return self.tagged(&tag);
        };
        self.require_owner(&old)?;
        if let [Action::Owner(role)] = &alter.actions[..]
            && old.name == name
        {
            if alter.what == "sequence" && old.sequence.is_none() {
                return Err(not_sequence(name));
            }
            if alter.what == "materialized view" && !old.materialized {
                return Err(is_not(name, "materialized view", ""));
            }
            if alter.what == "view" && (old.view.is_none() || old.materialized) {
                return Err(is_not(name, "view", ""));
            }
            let mut table = (*old).clone();
            self.transfer(&mut table, role.as_ref())?;
            self.write_definition(entries, &table)?;
            return self.tagged(&tag);
        }
        if old.partition_key.is_none()
            || name != old.name
            || !alter.actions.iter().all(|action| match action {
                Action::Add(part) => {
                    !part.foreign.is_empty()
                        && part.keys.is_empty()
                        && part.checks.is_empty()
                        && part.columns.is_empty()
                }
                Action::DropConstraint(name, ..)
                | Action::ValidateConstraint(name)
                | Action::AlterConstraint(name, _) => old.foreign.iter().any(|k| k.name == *name),
                _ => false,
            })
        {
            old.require_plain()?;
        }
        for action in &alter.actions {
            if let Action::Add(part) = action
                && let Some(name) = part.columns.iter().find_map(|c| c.domain.as_ref())
            {
                if self.domain(name)?.is_none() {
                    if self.type_entry(name)?.is_some_and(|(_, row)| {
                        text_at(&row, 0) == "composite" || super::enums::is_enum(text_at(&row, 0))
                    }) {
                        continue;
                    }
                    return Err(Error::new("42704", format!("type \"{}\" does not exist", name.shown())).at(name.at));
                }
                return Err(Error::unsupported("ALTER TABLE with domain columns"));
            }
        }
        if old.materialized {
            return Err(Error::unsupported("ALTER of a materialized view"));
        }
        if old.columns.iter().any(|c| c.generated.is_some())
            || alter
                .actions
                .iter()
                .any(|action| matches!(action, Action::Add(part) if part.columns.iter().any(|c|c.generated.is_some())))
        {
            return Err(Error::unsupported("ALTER TABLE with generated columns"));
        }
        if old.columns.iter().any(|c| matches!(c.kind, Type::Enum(_) | Type::Composite(_))) {
            self.guard_objects()?;
            if alter.actions.iter().any(|action| matches!(action, Action::Type(..))) {
                return Err(Error::unsupported("changing column types on a table with enum or composite columns"));
            }
        }
        if old.columns.iter().any(|c| c.domain.is_some() && !matches!(c.kind, Type::Enum(_) | Type::Composite(_))) {
            return Err(Error::unsupported("ALTER TABLE with domain columns"));
        }
        self.protect_references(&old, &alter.actions)?;
        let mut draft = Draft::of(&old);
        let refused = |sort| Error::unsupported(format!("ALTER TABLE for {sort}, other than RENAME and OWNER TO,"));
        match (&old.sequence, &alter.actions[..]) {
            (Some(_), [Action::Rename(new)]) => {
                self.rename_sequence(&old, entries, &super::schema::join(super::schema::of(name), &new.text))?;
                return self.tagged(&tag);
            }
            (Some(sequence), [Action::Count(options)]) => {
                self.alter_sequence(sequence, entries, options)?;
                return self.tagged(&tag);
            }
            (Some(_), _) => return Err(refused("a sequence").at(alter.name.at)),
            (None, [Action::Count(_)]) => {
                return Err(not_sequence(name));
            }
            _ if alter.what == "sequence" => return Err(Error { hint: None, ..is_not(name, "sequence", "") }),
            _ if alter.what == "view" && (old.view.is_none() || old.name != *name) => {
                return Err(Error { hint: None, ..is_not(name, "view", "") });
            }
            (None, [Action::Rename(new)]) => self.rename(&mut draft.table, name, new)?,
            _ if old.name != *name => return Err(refused("an index").at(alter.name.at)),
            (None, [Action::RenameColumn(from, to)]) => rename_column(&mut draft.table, from, to)?,
            (None, [Action::RenameConstraint(from, to)]) => self.rename_constraint(&mut draft.table, from, to)?,
            (None, _) if old.view.is_some() => return Err(refused("a view").at(alter.name.at)),
            (None, actions) => self.redefine(&old, &mut draft, actions)?,
        }
        if let [Action::Rename(_) | Action::RenameColumn(..)] = &alter.actions[..] {
            self.follow(&old, &mut draft.table)?;
        }
        let new = draft.table.name.clone();
        let validate: Vec<_> = draft
            .table
            .foreign
            .iter()
            .filter(|key| draft.fresh.contains(&key.name.text))
            .map(|key| key.name.text.clone())
            .collect();
        if draft.table.foreign != old.foreign {
            self.copy_foreign(&draft.table)?;
        }
        self.put(&old, entries, draft)?;
        if !validate.is_empty() {
            self.validate_foreign(&new, &validate)?;
        }
        let gone =
            |action: &Action| if let Action::DropColumn(name, ..) = action { old.column(&name.text) } else { None };
        let gone: Vec<usize> = alter.actions.iter().filter_map(gone).collect();
        if old.name != new || !gone.is_empty() {
            self.keep_readers(&old.name, &new, &gone)?;
        }
        self.tagged(&tag)
    }

    /// Gives another name to a table or to one of its indexes, whichever has this one.
    fn rename(&mut self, table: &mut Table, name: &str, new: &Name) -> Result<(), Error> {
        let new = &Name::new(super::schema::join(super::schema::of(&table.name), &new.text), new.at);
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
            None => self.rename(table, &super::schema::join(super::schema::of(&table.name), &name.text), new)?,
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
        actions.iter().try_for_each(|action| self.take_away(old, draft, action))?;
        let change = |(name, kind, value)| self.change_type(old, draft, name, kind, value);
        let changed = casts.into_iter().map(change).collect::<Result<Vec<_>, _>>()?;
        // PostgreSQL makes the indexes of these columns again. So if a row has two keys that are taken, an error names
        // them last from now on.
        let rank = |index: &Index| {
            let first = changed.iter().position(|at| index.unique && index.columns.contains(at));
            first.map(|first| (!index.is_key, first))
        };
        sort(&mut draft.table.indexes, |one, other| rank(one).cmp(&rank(other)));
        let (mut keys, mut checks, mut foreign) = (Vec::new(), Vec::new(), Vec::new());
        for action in actions {
            let Action::Add(part) = action else { continue };
            if part.columns.is_empty() || self.add_column(draft, &part.columns[0], part.if_not_exists)? {
                keys.extend(settled(&part.keys));
                checks.extend(&part.checks);
                foreign.extend(part.foreign.iter().cloned());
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
        for key in foreign {
            self.add_foreign(&mut draft.table, key)?;
            if let Some(key) = draft.table.foreign.last().filter(|key| !key.not_valid) {
                draft.fresh.insert(key.name.text.clone());
            }
        }
        for check in checks {
            add_check(&mut draft.table, check)?;
            let last = draft.table.checks.len() - 1;
            self.new_check(&mut draft.table, last).map_err(unplaced)?;
            if !check.not_valid {
                draft.fresh.insert(draft.table.checks[last].name.text.clone());
            }
        }
        for action in actions {
            match action {
                Action::Default(name, Some(value)) => {
                    let at = column_to("alter", &draft.table, name)?;
                    self.unlink(&mut draft.table, at)?;
                    draft.table.columns[at].default = Some(value.clone());
                    self.settle_default(&mut draft.table, at).map_err(unplaced)?;
                }
                Action::Identify(name, identity, options) => {
                    self.identify(&mut draft.table, name, *identity, options)?
                }
                _ => {}
            }
        }
        for action in actions {
            match action {
                Action::Tell(name, identity, options) => {
                    self.change_identity(&mut draft.table, name, *identity, options)?;
                }
                Action::ValidateConstraint(name) => {
                    let table = &mut draft.table;
                    if let Some(key) = table.foreign.iter_mut().find(|key| key.name == *name) {
                        if key.not_valid {
                            draft.fresh.insert(name.text.clone());
                        }
                        key.not_valid = false;
                    } else if let Some(check) = table.checks.iter_mut().find(|check| check.name == *name) {
                        if check.not_valid {
                            draft.fresh.insert(name.text.clone());
                        }
                        check.not_valid = false;
                    } else if table
                        .indexes
                        .iter()
                        .any(|index| index.is_key && super::schema::bare(&index.name) == name.text)
                    {
                        let msg =
                            format!("cannot validate constraint \"{}\" of relation \"{}\"", name.text, table.name);
                        return Err(Error::new("42809", msg)
                            .detail("This operation is not supported for this type of constraint."));
                    } else if !table.has_constraint(&name.text)
                        && !super::system::not_null_constraint(table, &name.text)
                    {
                        return Err(Error::new(
                            "42704",
                            format!("constraint \"{}\" of relation \"{}\" does not exist", name.text, table.name),
                        ));
                    }
                }
                Action::AlterConstraint(name, timing) => {
                    let table = &mut draft.table;
                    let what = format!("constraint \"{}\" of relation \"{}\"", name.text, table.name);
                    if !table.has_constraint(&name.text) {
                        return Err(Error::new("42704", format!("{what} does not exist")));
                    }
                    let Some(key) = table.foreign.iter_mut().find(|key| key.name == *name) else {
                        return Err(Error::new("42809", format!("{what} is not a foreign key constraint")));
                    };
                    key.initially_deferred = *timing;
                }
                Action::Owner(role) => self.transfer(&mut draft.table, role.as_ref())?,
                _ => {}
            }
        }
        Ok(())
    }

    /// Ownership stays with the trusted login.
    fn transfer(&self, table: &mut Table, role: Option<&Name>) -> Result<(), Error> {
        let settings = self.context.settings.borrow();
        let target =
            role.map(|n| n.text.as_str()).or_else(|| settings.selected_role()).unwrap_or(&self.context.login.user);
        let owner = if target == "postgres" || !settings.restricted && target == self.context.login.user {
            None
        } else if super::roles::find(self.turn.view(), self.transaction.xid, target).is_some() {
            Some(target.to_owned())
        } else {
            return Err(Error::new("42704", format!("role \"{target}\" does not exist")));
        };
        if settings.selected_role().is_some() && table.owner != owner {
            return Err(Error::new("42501", format!("must be able to SET ROLE \"{target}\"")));
        }
        if table.owner != owner {
            // Grants issued by the owner follow the object. None records that grantor.
            for grant in &mut table.grants {
                if grant.grantor.is_some() && grant.grantor == owner {
                    grant.grantor = None;
                }
                if owner.as_deref() == Some(grant.role.as_str()) {
                    grant.option = false;
                }
            }
            table.grants.sort();
            table.grants.dedup();
            table.owner = owner;
        }
        Ok(())
    }

    /// ADD GENERATED .. AS IDENTITY
    fn identify(
        &mut self,
        table: &mut Table,
        name: &Name,
        identity: Identity,
        options: &[Counting],
    ) -> Result<(), Error> {
        let at = column_to("alter", table, name)?;
        let mut column = table.columns[at].clone();
        check_counts(column.kind)?;
        // The sequence comes first, as in PostgreSQL, so that its mistakes are the ones that are named.
        let options = [options, &[Counting::As(column.kind)][..]].concat();
        self.count_in(table, &mut column, &options)?;
        let wrong = if !column.not_null {
            "must be declared NOT NULL before identity can be added"
        } else if column.is_identity() {
            "is already an identity column"
        } else if super::system::is_filled(&column) {
            "already has a default value"
        } else {
            column.default = None;
            column.identity = Some(identity);
            table.columns[at] = column;
            return Ok(());
        };
        Err(Error::new("55000", format!("column \"{}\" of relation \"{}\" {wrong}", name.text, table.name)))
    }

    /// The place of an identity among the columns
    fn identity_at(&self, table: &Table, name: &Name) -> Result<usize, Error> {
        let at = column_to("alter", table, name)?;
        if table.columns[at].is_identity() {
            return Ok(at);
        }
        let what = format!("column \"{}\" of relation \"{}\"", name.text, table.name);
        Err(Error::new("55000", format!("{what} is not an identity column")))
    }

    /// SET GENERATED, RESTART, and SET with an option of the sequence behind an identity
    fn change_identity(
        &mut self,
        table: &mut Table,
        name: &Name,
        identity: Option<Identity>,
        options: &[Counting],
    ) -> Result<(), Error> {
        let at = self.identity_at(table, name)?;
        table.columns[at].identity = identity.or(table.columns[at].identity);
        if options.is_empty() {
            return Ok(());
        }
        self.unfold(table, at)?;
        table.columns[at].called().map_or(Ok(()), |sequence| self.tell(sequence, options))
    }

    /// DROP IDENTITY
    fn drop_identity(&mut self, table: &mut Table, name: &Name) -> Result<(), Error> {
        let at = self.identity_at(table, name)?;
        let sequence = table.columns[at].called().map(str::to_string);
        let column = &mut table.columns[at];
        (column.identity, column.label, column.options) = (None, None, Vec::new());
        let Some(sequence) = sequence else { return Ok(()) };
        let what = format!("sequence {} because other objects depend on it", self.described(&sequence));
        self.drop_sequences(&what, &[sequence], Vec::new(), false, table)
    }

    /// The actions that take something away
    fn take_away(&mut self, old: &Table, draft: &mut Draft, action: &Action) -> Result<(), Error> {
        let table = &mut draft.table;
        // The error that IF EXISTS turns into a notice
        let (result, excused) = match action {
            Action::DropColumn(name, if_exists, cascades) => {
                let found = column_to("drop", table, name);
                if let Ok(at) = found {
                    draft.drop_column(at);
                    let owned = self.close_owned(&old.name, Some(&name.text))?;
                    let own = format!("column {} of table {}", name.text, self.described(&old.name));
                    let place = old.column(&name.text).unwrap_or_default();
                    let mut dependencies = self.drop_readers(&old.name, Used::Column(place), &own)?;
                    draft.table.triggers.retain(|(trigger, _)| {
                        let depends = trigger.columns.iter().any(|column| column.text == name.text);
                        if depends {
                            let description =
                                format!("trigger {} on table {}", trigger.name.text, self.described(&old.name));
                            dependencies.push((description, own.clone()));
                        }
                        !depends
                    });
                    let what = format!("{own} because other objects depend on it");
                    self.drop_sequences(&what, &owned, dependencies, *cascades, &mut draft.table)?;
                }
                (found.map(|_| ()), if_exists.then_some("42703"))
            }
            Action::DropConstraint(name, if_exists, cascades) => {
                if let Some(index) =
                    table.indexes.iter().find(|index| index.is_key && super::schema::bare(&index.name) == name.text)
                {
                    let own = format!("constraint {} on table {}", name.text, self.described(&old.name));
                    let mut views =
                        if index.primary { self.drop_readers(&old.name, Used::Key, &own)? } else { Vec::new() };
                    views.extend(self.drop_key_references(table, &name.text, *cascades)?);
                    let what = format!("{own} because other objects depend on it");
                    self.drop_sequences(&what, &[], views, *cascades, table)?;
                }
                (draft.drop_constraint(&name.text), if_exists.then_some("42704"))
            }
            Action::DropIdentity(name, if_exists) => (self.drop_identity(table, name), if_exists.then_some("55000")),
            Action::Default(name, None) => {
                let at = column_to("alter", table, name)?;
                self.unlink(table, at).map_err(|error| match error.code {
                    "42601" => error.hint("Use ALTER TABLE ... ALTER COLUMN ... DROP IDENTITY instead."),
                    _ => error,
                })?;
                table.columns[at].default = None;
                return Ok(());
            }
            Action::NotNull(name, false) => {
                let at = column_to("alter", table, name)?;
                self.unlink(table, at)?;
                if table.key().contains(&at) {
                    return Err(Error::new("42P16", format!("column \"{}\" is in a primary key", name.text)));
                }
                table.columns[at].not_null = false;
                return Ok(());
            }
            _ => return Ok(()),
        };
        match result {
            Err(error) if excused == Some(error.code) => self.skipped(Error { code: "00000", ..error }),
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
        self.push_column(&mut draft.table, column)?;
        check_width(draft.table.columns.len())?;
        let at = draft.fills.len();
        self.settle_default(&mut draft.table, at).map_err(unplaced)?;
        draft.fills.push(self.default(&draft.table, at)?);
        Ok(true)
    }

    /// Makes a `serial` column one with a default, which can change. An identity can't.
    fn unlink(&mut self, table: &mut Table, at: usize) -> Result<(), Error> {
        let column = &table.columns[at];
        match column.identity {
            Some(Identity::Serial) => self.unfold(table, at),
            Some(_) => {
                let what = format!("column \"{}\" of relation \"{}\"", column.name.text, table.name);
                Err(Error::new("42601", format!("{what} is an identity column")))
            }
            None => Ok(()),
        }
    }

    /// The value for a column with another type, from a row of the old table
    fn bind_cast(&mut self, old: &Table, name: &Name, kind: Type, using: Option<&Expr>) -> Result<Exp, Error> {
        check_kind(name, kind)?;
        let sources = [source(old, None, 0)];
        let mut binder = Binder::new(&sources, self, CASTS);
        // PostgreSQL reads what stands behind USING before it looks for the column.
        let value = using.map(|using| binder.expr(using)).transpose()?;
        let place = |error: Error| if is_system(&name.text) { error.at(name.at) } else { error };
        if old.columns[column_to("alter", old, name).map_err(place)?].is_identity() {
            check_counts(kind)?;
        }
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
    fn change_type(
        &mut self,
        old: &Table,
        draft: &mut Draft,
        name: &Name,
        kind: Type,
        value: Exp,
    ) -> Result<usize, Error> {
        let at = column_to("alter", &draft.table, name)?;
        self.check_unread(&old.name, old.column(&name.text).unwrap_or_default(), &name.text)?;
        if let Some((trigger, _)) = draft
            .table
            .triggers
            .iter()
            .find(|(trigger, _)| trigger.columns.iter().any(|column| column.text == name.text))
        {
            let table = self.described(&old.name);
            let detail = format!("trigger {} on table {table} depends on column \"{}\".", trigger.name.text, name.text);
            return Err(
                Error::new("0A000", "cannot alter type of a column used in a trigger definition").detail(detail)
            );
        }
        if !matches!(draft.fills[at], Exp::Column(_)) {
            return Err(Error::new("0A000", format!("cannot alter type of column \"{}\" twice", name.text)));
        }
        draft.fills[at] = value;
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
        if check_counts(kind).is_err() {
            self.unlink(&mut draft.table, at)?;
        }
        if let Some(sequence) = draft.table.columns[at].called() {
            self.tell(sequence, &[Counting::As(kind)])?;
        }
        draft.table.columns[at].kind = kind;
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
        draft.table.indexes.iter().filter(is_there).try_for_each(|index| {
            let decimals = draft.table.decimal_index(index) || matches!(index.key, IndexKey::Expression(..));
            check_scales(&draft.table, index.tree_columns(), decimals, None)
        })?;
        Ok(at)
    }
}

fn rename_column(table: &mut Table, name: &Name, new: &Name) -> Result<(), Error> {
    if is_system(&name.text) {
        return Err(Error::new("0A000", format!("cannot rename system column \"{}\"", name.text)));
    }
    let none = || Error::new("42703", format!("column \"{}\" does not exist", name.text));
    let at = table.column(&name.text).ok_or_else(none)?;
    check_free(table, new)?;
    for grant in &mut table.grants {
        if grant.column.as_ref() == Some(&name.text) {
            grant.column = Some(new.text.clone());
        }
    }
    table.columns[at].name = new.clone();
    for (trigger, _) in &mut table.triggers {
        for column in &mut trigger.columns {
            if column.text == name.text {
                *column = new.clone();
            }
        }
    }
    for check in &mut table.checks {
        check.expr.each(&mut |part| match &mut part.node {
            Node::Column(_, column) if column == name => *column = new.clone(),
            _ => {}
        });
    }
    Ok(())
}
