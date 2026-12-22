//! A shorter log, with only what is still there.
//!
//! The log grows with every change. From time to time all that the catalog names is copied into a new engine
//! through the engine's own calls, and its log takes the place of the old one. Dropped tables and indexes
//! stay behind. Before that, the new log is read back as after a crash, and every row is compared.

use super::ast::Drop;
use super::catalog::{COUNTERS, Kept, SCHEMA, Table, has_index, number_at, prepare, row_named, rows_of, text_at};
use super::eval::internal;
use super::run::{Row, size_in_log};
use crate::store::{Limits, Store, Turn};
use crate::{Error, Value};
use lemmadb_core::lemma_core::ops::{Op, decode_ops};
use lemmadb_core::lemma_core::{Db, Outcome};
use lemmadb_core::lemma_row::compare_rows;
use lemmadb_core::lemma_wal;
use std::sync::{Arc, PoisonError};

/// A log that is shorter than this can stay as it is.
const LONG: usize = 64 << 20;
/// The bytes that the log puts before each commit
const HEAD: usize = 20;
/// How much a transaction of the copy writes. A frame of the log holds 64 MiB. Tests have little to copy.
const BATCH: usize = if cfg!(test) { 16 << 10 } else { 16 << 20 };

/// The length of the log, if it is long, much of it is probably old, and nobody is in the way
pub fn is_due(store: &Store, turn: &Turn) -> Option<usize> {
    let compacted = store.kept.lock().unwrap_or_else(PoisonError::into_inner).compacted;
    Some(turn.log_len()).filter(|len| turn.others() == 0 && *len > LONG.max(4 * compacted))
}

/// Shortens a log of this length after a commit. Each try copies the whole database while everybody waits. So if it
/// fails, perhaps because the disk is full, the next one comes when the log is four times as long.
pub fn compact_or_rest(store: &Store, len: usize) {
    if compact(store).is_err() {
        store.kept.lock().unwrap_or_else(PoisonError::into_inner).compacted = len;
    }
}

/// Writes the shorter log, if no transaction is open, and says whether it did.
pub fn compact(store: &Store) -> Result<bool, Error> {
    store.shorten(|db| {
        let xid = db.begin(false);
        rebuild(db, xid, &mut store.kept.lock().unwrap_or_else(PoisonError::into_inner))
    })
}

/// Another engine with all that the catalog names for this transaction, made from its own log. The transaction
/// is undone, so the old engine is as it was. It goes on if there is no room for the new log.
fn rebuild(old: &mut Db, xid: u64, kept: &mut Kept) -> Result<Db, Error> {
    let new = copy(old, xid, kept).and_then(|(new, tables)| {
        let (mut again, good) = Db::recover(new.log());
        let other = again.begin(false);
        let same = |(table, number): &Copied| is_same(old, xid, table.number, &again, other, *number);
        if good != new.log().len() || !tables.iter().all(same) {
            return Err(internal("the shorter log doesn't have the same rows, so the old one stays"));
        }
        again.abort(other);
        Ok(again)
    });
    old.abort(xid);
    if let Ok(new) = &new {
        // The new catalog has the numbers of the new engine, and the counters where they stand.
        *kept = Kept { compacted: new.log().len(), ..Kept::default() };
    }
    new
}

/// Whether two tables have the same rows in the same order
fn is_same(old: &Db, xid: u64, table: usize, new: &Db, other: u64, number: usize) -> bool {
    match (old.scan(xid, table), new.scan(other, number)) {
        (Some(old), Some(new)) => {
            old.len() == new.len() && old.iter().zip(&new).all(|(old, new)| compare_rows(&old.1, &new.1) == 1)
        }
        _ => false,
    }
}

/// A table, and its number in the new engine
type Copied = (Arc<Table>, usize);

/// The rows of a new engine, in transactions that are not too large for the log
struct Copy {
    db: Db,
    xid: u64,
    size: usize,
}

impl Copy {
    fn put(&mut self, table: usize, row: Row) -> Result<(), Error> {
        let size = size_in_log(&row);
        // A row that is larger than a batch gets a transaction of its own. It had room in one before.
        if self.size > 0 && self.size + size > BATCH {
            self.commit()?;
        }
        if !matches!(self.db.insert(self.xid, table, row), Outcome::Row(_)) {
            return Err(internal("a row can't be copied"));
        }
        self.size += size;
        Ok(())
    }

    fn commit(&mut self) -> Result<(), Error> {
        if self.db.commit(self.xid) != Outcome::Done {
            return Err(internal("a copy can't be written"));
        }
        (self.xid, self.size) = (self.db.begin(false), 0);
        Ok(())
    }
}

/// Copies every table that the catalog names, and gives each with its new number.
fn copy(old: &Db, xid: u64, kept: &mut Kept) -> Result<(Db, Vec<Copied>), Error> {
    let mut db = Db::new();
    prepare(&mut db)?;
    let xid_of_copy = db.begin(false);
    let mut copy = Copy { db, xid: xid_of_copy, size: 0 };
    let mut tables = Vec::new();
    for (_, row) in old.scan(xid, SCHEMA).unwrap_or_default().iter().filter(|(_, row)| text_at(row, 0) == "table") {
        let name = text_at(row, 1);
        let table = kept.table(old, xid, name)?.ok_or_else(|| internal("a table has no definition"))?;
        let number = copy.db.create_table(table.columns.len()).ok_or_else(|| internal("a table can't be copied"))?;
        for index in &table.indexes {
            if copy.db.create_index(number, index.columns.clone(), index.unique) != Outcome::Done {
                return Err(internal("an index can't be copied"));
            }
        }
        // The first row is the table's own, and then the indexes come in the order in which they were just made.
        for (at, (_, row)) in rows_of(old, xid, name).into_iter().enumerate() {
            let [kind, name, parent, _, sql] = <[Value; 5]>::try_from(row).map_err(|_| internal("an odd row"))?;
            let number = if at == 0 { number } else { at - 1 };
            copy.put(SCHEMA, vec![kind, name, parent, Value::Int(number as i64), sql])?;
        }
        for (_, row) in old.scan(xid, table.number).unwrap_or_default() {
            copy.put(number, row)?;
        }
        for (column, next) in counters(old, xid, kept, &table) {
            copy.put(COUNTERS, vec![Value::Int(number as i64), Value::Int(column), Value::Int(next)])?;
        }
        tables.push((table, number));
    }
    // The catalog has no counters of its own, so the row for it can say how long this log is.
    let length = copy.db.log().len() + copy.size;
    copy.put(COUNTERS, vec![Value::Int(SCHEMA as i64), Value::Int(0), Value::Int(length as i64)])?;
    copy.commit()?;
    let last = copy.xid;
    copy.db.abort(last);
    Ok((copy.db, tables))
}

/// The identity columns of a table that have given a value, and the next one of each
fn counters(old: &Db, xid: u64, kept: &Kept, table: &Table) -> Vec<(i64, i64)> {
    let mut all = Vec::new();
    for (column, definition) in table.columns.iter().enumerate() {
        if definition.identity.is_some() {
            let key = [Value::Int(table.number as i64), Value::Int(column as i64)];
            let row = old.index_scan(xid, COUNTERS, 0, &key).and_then(|mut rows| rows.pop());
            let cached = kept.counters.get(&(table.number, column)).copied();
            let next = cached.or(row.map(|(_, row)| number_at(&row, 2) as i64));
            all.extend(next.map(|next| (column as i64, next)));
        }
    }
    all
}

/// Where the last commit of a log begins, if a crash came in the middle of CREATE INDEX. The engine's index has a
/// commit of its own, and the one with its name comes right behind it. An index without a name would go on refusing
/// rows if it is unique, and nobody could drop it.
pub fn half_an_index(db: &mut Db, log: &[u8]) -> Option<usize> {
    if !has_nameless(db) {
        return None;
    }
    let (commits, _) = lemma_wal::recover(log);
    let last = commits.last()?;
    matches!(decode_ops(last)?[..], [Op::AddIndex(..)]).then(|| log.len() - HEAD - last.len())
}

/// Whether the engine has an index that the catalog doesn't name.
fn has_nameless(db: &mut Db) -> bool {
    let xid = db.begin(false);
    let is_nameless = |row: &Row| {
        let rows = rows_of(db, xid, text_at(row, 1));
        let numbers: Vec<usize> = rows[1..].iter().map(|(_, row)| number_at(row, 3)).collect();
        let table = number_at(row, 3);
        (0..=numbers.len()).any(|index| !numbers.contains(&index) && has_index(db, xid, table, index))
    };
    let rows = db.scan(xid, SCHEMA).unwrap_or_default();
    let found = rows.iter().any(|(_, row)| text_at(row, 0) == "table" && is_nameless(row));
    db.abort(xid);
    found
}

/// DROP INDEX, with its notices. The engine can't drop one, so this writes the log anew without it. That has to
/// wait until no transaction is open.
pub fn drop_index(store: &Store, drop: &Drop, limits: &Limits) -> Result<Vec<Error>, Error> {
    let mut since = None;
    loop {
        let mut turn = store.enter()?;
        let xid = turn.db().begin(false);
        let found = named(turn.db(), xid, drop);
        turn.db().abort(xid);
        if turn.others() > 0 && found.is_ok() {
            turn.wait(limits, &mut since)?;
        }
        turn.finish()?;
        let (rows, notices) = found?;
        if rows.is_empty() {
            return Ok(notices);
        }
        let is_done = store.shorten(|db| {
            let xid = db.begin(false);
            let rows = named(db, xid, drop).map(|(rows, _)| rows);
            let gone = rows.map(|rows| rows.into_iter().all(|id| db.delete(xid, SCHEMA, id) == Outcome::Done));
            if gone != Ok(true) {
                db.abort(xid);
                gone?;
                return Err(internal("the catalog can't be changed"));
            }
            rebuild(db, xid, &mut store.kept.lock().unwrap_or_else(PoisonError::into_inner))
        })?;
        if is_done {
            return Ok(notices);
        }
    }
}

/// The rows of the catalog for the indexes that DROP INDEX names, and a notice for each that isn't there
fn named(db: &Db, xid: u64, drop: &Drop) -> Result<(Vec<u64>, Vec<Error>), Error> {
    let (mut rows, mut notices) = (Vec::new(), Vec::new());
    for name in &drop.names {
        let name = &name.text;
        let Some((id, row)) = row_named(db, xid, name) else {
            if !drop.if_exists {
                return Err(Error::new("42704", format!("index \"{name}\" does not exist")));
            }
            notices.push(Error::new("00000", format!("index \"{name}\" does not exist, skipping")));
            continue;
        };
        if text_at(&row, 0) == "table" {
            let error = Error::new("42809", format!("\"{name}\" is not an index"));
            return Err(error.hint("Use DROP TABLE to remove a table."));
        }
        // The index of a key has no text of its own.
        if text_at(&row, 4).is_empty() {
            let what = format!("constraint {name} on table {}", text_at(&row, 2));
            let error = Error::new("2BP01", format!("cannot drop index {name} because {what} requires it"));
            return Err(error.hint(format!("You can drop {what} instead.")));
        }
        if !rows.contains(&id) {
            rows.push(id);
        }
    }
    Ok((rows, notices))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Database;
    use lemmadb_core::lemma_core::ops::encode_ops;

    #[test]
    fn the_size_of_a_row_is_known_before_it_is_written() {
        let text = |length| Value::Text(vec![b'x'; length]);
        let mut rows = vec![vec![Value::Flag(true)], vec![Value::Int(-1), Value::Null, text(0)]];
        rows.extend([0, 1, 8, 9, 16, 17].map(|columns| Row::from_iter((0..columns).map(|_| Value::Null))));
        rows.extend([1, 127, 128, 16_383, 16_384, 2_097_151, 2_097_152].map(|length| vec![text(length)]));
        for row in rows {
            let size = size_in_log(&row);
            assert_eq!(encode_ops(&[Op::Put(7, 1, row)]).unwrap().len(), size);
        }
    }

    /// A row with one boolean takes 31 bytes in the log, and only 6 of them are its own.
    #[test]
    fn no_commit_of_a_copy_is_too_large() {
        let db = Database::memory();
        let mut me = db.connect();
        me.run("CREATE TABLE vote (yes bool); INSERT INTO vote SELECT true FROM generate_series(1, 3000)").unwrap();
        me.run("CREATE TABLE note (body text)").unwrap();
        for length in [BATCH / 2, BATCH - 100, BATCH + 1, 1, BATCH / 2] {
            let insert = format!("INSERT INTO note SELECT string_agg('x', '') FROM generate_series(1, {length})");
            me.run(&insert).unwrap();
        }
        me.run("VACUUM").unwrap();
        let (commits, _) = lemma_wal::recover(&db.log_bytes().unwrap());
        let large = Vec::from_iter(commits.iter().filter(|commit| commit.len() > BATCH));
        assert_eq!(large.len(), 1);
        assert_eq!(decode_ops(large[0]).unwrap().len(), 1, "others share a commit with a row that fills one");
        assert_eq!(me.run("SELECT count(*) FROM vote").unwrap()[0].text(0, 0).unwrap(), "3000");
    }
}
