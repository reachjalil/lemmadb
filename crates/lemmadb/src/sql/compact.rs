//! A shorter log, with only what is still there.
//!
//! The log grows with every change. From time to time all that the catalog names is copied into a new engine
//! through the engine's own calls, and its log takes the place of the old one. Dropped tables and indexes
//! stay behind. Before that, the new log is read back as after a crash, and every row is compared. So for a
//! while all rows are in memory twice.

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
use std::sync::PoisonError;

/// The bytes that the log puts before each commit
const HEAD: usize = 20;
/// A log that is shorter than this can stay as it is. Tests have short ones.
const LONG: usize = if cfg!(test) { 16 << 10 } else { 64 << 20 };
/// How much a transaction of the copy writes. A frame of the log holds 64 MiB.
const BATCH: usize = LONG / 4;

/// Whether it is time to see if the log could be shorter. Only one session is told so, and the next one when the log is
/// twice as long. It is the same after an error, perhaps because the disk is full.
pub fn is_due(store: &Store, turn: &Turn) -> bool {
    let mut kept = store.kept.lock().unwrap_or_else(PoisonError::into_inner);
    let is_due = turn.others() == 0 && turn.log_len() > LONG.max(kept.look);
    if is_due {
        kept.look = 2 * turn.log_len();
    }
    is_due
}

/// Writes a shorter log if at least half of this one is old. While a database only grows there is nothing to gain,
/// and everybody would wait for the copy.
pub fn compact_if_worth(store: &Store) -> Result<(), Error> {
    let mut turn = store.enter()?;
    let is_worth = needed(turn.db()) <= turn.log_len() / 2;
    drop(turn);
    if is_worth { compact(store).map(drop) } else { Ok(()) }
}

/// How many bytes the log would have with only what is still there, but for a few for each table and each commit
fn needed(db: &mut Db) -> usize {
    let xid = db.begin(false);
    let size = |table| db.scan(xid, table).unwrap_or_default().iter().map(|(_, row)| size_in_log(row)).sum::<usize>();
    let catalog = db.scan(xid, SCHEMA).unwrap_or_default();
    let tables = catalog.iter().filter(|(_, row)| text_at(row, 0) == "table").map(|(_, row)| number_at(row, 3));
    let all = [SCHEMA, COUNTERS].into_iter().chain(tables).map(size).sum();
    db.abort(xid);
    all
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
    let new = copy(old, xid, kept).and_then(|(log, rows, tables)| {
        let (mut new, good) = Db::recover(&log);
        let is_whole = good == log.len() && new.stored() == rows;
        drop(log);
        let other = new.begin(true);
        if !is_whole || !tables.iter().all(|table| is_same(old, xid, &new, other, table)) {
            return Err(internal("the shorter log doesn't have the same rows, so the old one stays"));
        }
        new.abort(other);
        Ok(new)
    });
    old.abort(xid);
    if let Ok(new) = &new {
        // The new catalog has the numbers of the new engine, and the counters where they stand.
        *kept = Kept { look: 2 * new.log().len(), ..Kept::default() };
    }
    new
}

/// A table that was copied
struct Copied {
    /// Its numbers in the old engine and in the new one
    from: usize,
    to: usize,
    /// The numbers of its rows in the old engine. The new one counts them from 1.
    ids: Vec<u64>,
}

/// Whether a table has the same rows in both. It takes them one by one, since a whole table needs much memory.
fn is_same(old: &Db, xid: u64, new: &Db, other: u64, table: &Copied) -> bool {
    table.ids.iter().zip(1..).all(|(id, at)| match (old.get(xid, table.from, *id), new.get(other, table.to, at)) {
        (Some(old), Some(new)) => compare_rows(&old, &new) == 1,
        _ => false,
    })
}

/// The rows of a new engine, in transactions that are not too large for the log
struct Copy {
    db: Db,
    xid: u64,
    size: usize,
    rows: usize,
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
        self.rows += 1;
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

/// Copies every table that the catalog names. It gives the log of the copy, how many rows are in it, and the tables.
/// The copy itself is gone by then, since the log is read back into one more engine.
fn copy(old: &Db, xid: u64, kept: &mut Kept) -> Result<(Vec<u8>, usize, Vec<Copied>), Error> {
    let mut db = Db::new();
    prepare(&mut db)?;
    let xid_of_copy = db.begin(false);
    let mut copy = Copy { db, xid: xid_of_copy, size: 0, rows: 0 };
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
        let mut ids = Vec::new();
        for (id, row) in old.scan(xid, table.number).unwrap_or_default() {
            copy.put(number, row)?;
            ids.push(id);
        }
        for (column, next) in counters(old, xid, kept, &table) {
            copy.put(COUNTERS, vec![Value::Int(number as i64), Value::Int(column), Value::Int(next)])?;
        }
        tables.push(Copied { from: table.number, to: number, ids });
    }
    copy.commit()?;
    Ok((copy.db.log().to_vec(), copy.rows, tables))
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

    #[test]
    fn a_log_gets_shorter_by_itself_when_much_of_it_is_old() {
        let db = Database::memory();
        let mut me = db.connect();
        me.run("CREATE TABLE t (n int)").unwrap();
        let mut log = db.log_bytes().unwrap();
        for _ in 0..20 {
            me.run("INSERT INTO t SELECT 0 FROM generate_series(1, 100)").unwrap();
            let longer = db.log_bytes().unwrap();
            assert!(longer.starts_with(&log), "it was written anew though all of it is needed");
            log = longer;
            // If it was time to look, this commit has done that.
            assert!(!is_due(&db.store, &db.store.enter().unwrap()));
        }
        assert!(log.len() > 4 * LONG);
        for _ in 0..20 {
            me.run("UPDATE t SET n = n + 1").unwrap();
            // Nobody looks before it is twice as long, and then it is two updates longer at most.
            assert!(db.log_bytes().unwrap().len() < 4 * log.len());
        }
        assert_eq!(me.run("SELECT sum(n) FROM t").unwrap()[0].text(0, 0).unwrap(), "40000");
    }

    #[test]
    fn a_copy_with_one_wrong_row_is_noticed() {
        let db = Database::memory();
        let insert = "CREATE TABLE t (n int); INSERT INTO t VALUES (1), (2), (3); DELETE FROM t WHERE n = 2";
        db.connect().run(insert).unwrap();
        let mut turn = db.store.enter().unwrap();
        let xid = turn.db().begin(true);
        let (log, _, tables) = copy(turn.db(), xid, &mut Kept::default()).unwrap();
        for (row, is_right) in [(3, true), (4, false)] {
            let (mut new, _) = Db::recover(&log);
            let other = new.begin(false);
            assert_eq!(new.update(other, tables[0].to, 2, vec![Value::Int(row)]), Outcome::Done);
            assert_eq!(is_same(turn.db(), xid, &new, other, &tables[0]), is_right);
        }
    }

    #[test]
    fn whoever_only_reads_writes_no_shorter_log() {
        let db = Database::memory();
        let mut me = db.connect();
        me.run("CREATE TABLE t (n int); INSERT INTO t SELECT 0 FROM generate_series(1, 100)").unwrap();
        let look = |len| db.store.kept.lock().unwrap().look = len;
        look(usize::MAX);
        for _ in 0..20 {
            me.run("UPDATE t SET n = n + 1").unwrap();
        }
        look(0);
        let log = db.log_bytes().unwrap();
        for sql in ["SELECT n FROM t", "BEGIN; SELECT n FROM t; COMMIT", "DELETE FROM t WHERE n = 0"] {
            me.run(sql).unwrap();
            assert!(db.log_bytes().unwrap() == log, "{sql}");
        }
        me.run("INSERT INTO t VALUES (0)").unwrap();
        assert!(db.log_bytes().unwrap().len() < log.len() / 4);
    }
}
