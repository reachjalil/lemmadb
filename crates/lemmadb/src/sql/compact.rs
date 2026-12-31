//! A shorter log, with only what is still there.
//!
//! The log grows with every change. From time to time all that the catalog names is copied into a new engine
//! through the engine's own calls, and its log takes the place of the old one. Dropped tables and indexes
//! stay behind. Before that, the new log is read back as after a crash, and every row is compared. So for a
//! while all rows are in memory twice.

use super::ast::{Drop, Name};
use super::bind::Login;
use super::catalog::{COUNTERS, Kept, SCHEMA, first, number_at, row_named, rows_of, sort_of, text_at};
use super::check::check;
use super::define::is_not;
use super::eval::internal;
use super::run::{Row, size_in_log};
use crate::store::{Limits, Store, Turn};
use crate::{Error, Value};
use lemmadb_core::lemma_core::{Db, Outcome};
use lemmadb_core::lemma_row::compare_rows;
use std::sync::PoisonError;

/// A log that is shorter than this can stay as it is. Tests have short ones.
const LONG: usize = if cfg!(test) { 16 << 10 } else { 64 << 20 };
/// How much a transaction of the copy writes. A frame of the log holds 64 MiB.
const BATCH: usize = LONG / 4;

/// Whether it is time to see if the log could be shorter. Only one session is told so, and the next one when the log is
/// twice as long.
pub fn is_due(store: &Store, turn: &Turn) -> bool {
    let mut kept = store.kept.lock().unwrap_or_else(PoisonError::into_inner);
    let is_due = turn.log_len() > LONG.max(kept.look);
    if is_due {
        kept.look = 2 * turn.log_len();
    }
    is_due
}

/// Writes a shorter log if at least half of this one is old. While a database only grows there is nothing to gain,
/// and everybody would wait for the copy. If somebody is idle in a transaction or the disk is full, the next try comes
/// when the log is half as long again.
pub fn compact_if_worth(store: &Store, limits: &Limits) -> Result<(), Error> {
    let mut turn = store.enter()?;
    let length = turn.log_len();
    let is_worth = needed(turn.db()) <= length / 2;
    drop(turn);
    if is_worth && compact(store, limits) != Ok(true) {
        store.kept.lock().unwrap_or_else(PoisonError::into_inner).look = length + length / 2;
    }
    Ok(())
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

/// Writes the shorter log, and says whether it did. It can't beside a transaction that doesn't end.
pub fn compact(store: &Store, limits: &Limits) -> Result<bool, Error> {
    let mut turn = store.enter()?;
    let is_alone = turn.try_alone(limits, &mut None)?;
    if is_alone {
        let mut numbers = std::collections::HashMap::new();
        turn.shorten(|db| {
            let xid = db.begin(false);
            rebuild(db, xid, &mut store.kept.lock().unwrap_or_else(PoisonError::into_inner), &mut numbers)
        })?;
        turn.renumber(&numbers);
    }
    Ok(is_alone)
}

/// Another engine with all that the catalog names for this transaction, made from its own log. The transaction
/// is undone, so the old engine is as it was. It goes on if there is no room for the new log.
fn rebuild(
    old: &mut Db,
    xid: u64,
    kept: &mut Kept,
    numbers: &mut std::collections::HashMap<usize, usize>,
) -> Result<Db, Error> {
    let new = copy(old, xid, kept).and_then(|(log, rows, tables)| {
        numbers.extend(tables.iter().map(|table| (table.from, table.to)));
        read_back(old, xid, log, rows, &tables)
    });
    old.abort(xid);
    if let Ok(new) = &new {
        // The new catalog has the numbers of the new engine, and the counters where they stand.
        let identities = kept.identities.renumber(numbers);
        *kept = Kept { identities, look: 2 * new.log().len(), ..Kept::default() };
    }
    new
}

/// What a start would make of the log of a copy, if that has all that the old engine has.
fn read_back(old: &Db, xid: u64, log: Vec<u8>, rows: usize, tables: &[Copied]) -> Result<Db, Error> {
    let (mut new, good) = Db::recover(&log);
    let is_whole = good == log.len() && new.stored() == rows;
    drop(log);
    // A start refuses a catalog that doesn't fit the tables. Here the old log is still there.
    let is_fit = check(&mut new) == Ok(false);
    let other = new.begin(true);
    if !is_whole || !is_fit || !tables.iter().all(|table| is_same(old, xid, &new, other, table)) {
        return Err(internal("the shorter log doesn't have the same rows, so the old one stays"));
    }
    new.abort(other);
    Ok(new)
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
    let mut db = first()?;
    let xid_of_copy = db.begin(false);
    let mut copy = Copy { db, xid: xid_of_copy, size: 0, rows: 0 };
    let mut tables = Vec::new();
    let mut catalog = old.scan(xid, SCHEMA).unwrap_or_default();
    // They keep their order, in which messages name views that depend on each other.
    for (_, row) in catalog.iter().filter(|(_, row)| {
        matches!(
            text_at(row, 0),
            "enum"
                | "ordered-enum"
                | "schema-enum"
                | "schema-ordered-enum"
                | "composite"
                | "function"
                | "function-signature"
                | "function-read"
                | "domain"
                | "schema-domain"
                | "role"
                | "role-noinherit"
                | "login-role"
                | "login-noinherit"
                | "membership"
                | "admin-membership"
                | "role-password"
                | "namespace"
                | "schema-usage"
                | "schema-create"
                | "schema-owner"
                | "schema-grant"
        )
    }) {
        copy.put(SCHEMA, lemmadb_core::lemma_row::copy_row(row))?;
    }
    catalog.sort_unstable_by_key(|(_, row)| number_at(row, 3));
    for (_, row) in catalog.iter().filter(|(_, row)| text_at(row, 0) == "table") {
        let name = text_at(row, 1);
        let table = kept.table(old, xid, name)?.ok_or_else(|| internal("a table has no definition"))?;
        let number = copy.db.create_table(table.width()).ok_or_else(|| internal("a table can't be copied"))?;
        for (columns, unique) in table.trees() {
            if copy.db.create_index(number, columns, unique) != Outcome::Done {
                return Err(internal("an index can't be copied"));
            }
        }
        // The first row is the table's own, and then the indexes come in the order in which they were just made.
        for (at, (_, row)) in rows_of(old, xid, name).into_iter().enumerate() {
            if let tag @ ("enum-column" | "composite-column") = text_at(&row, 0) {
                // Copying the catalog assigns fresh row numbers to the type definitions.
                let (kind, _) = super::enums::bound(&row)?;
                let key = super::enums::key(&super::schema::physical(&kind));
                let (id, _) = row_named(&copy.db, copy.xid, &key).ok_or_else(|| internal("missing type"))?;
                copy.put(SCHEMA, super::enums::binding(tag, name, number_at(&row, 3), &kind, id as u32))?;
                continue;
            }
            if matches!(
                text_at(&row, 0),
                "transition-trigger"
                    | "after-row"
                    | "before-row"
                    | "statement-trigger"
                    | "column-trigger"
                    | "domain-column"
                    | "schema-domain-column"
                    | "partition-index"
                    | "relation-owner"
                    | "partition-fk"
                    | "hash-child"
                    | "list-child"
                    | "range-child"
                    | "schema-child"
                    | "reader"
                    | "table-grant"
                    | "delegated-grant"
                    | "column-grant"
                    | "sequence-grant"
                    | "deferred-key"
                    | "constraint-options"
            ) {
                copy.put(SCHEMA, row)?;
                continue;
            }
            let [kind, name, parent, _, sql] = <[Value; 5]>::try_from(row).map_err(|_| internal("an odd row"))?;
            let number = if at == 0 { number } else { at - 1 };
            copy.put(SCHEMA, vec![kind, name, parent, Value::Int(number as i64), sql])?;
        }
        let mut ids = Vec::new();
        for (id, row) in old.scan(xid, table.number).unwrap_or_default() {
            copy.put(number, row)?;
            ids.push(id);
        }
        for column in table.counters() {
            let Some((next, is_fresh)) = kept.state(old, xid, (table.number, column)) else { continue };
            let flag = is_fresh.then_some((!column, 1));
            for (column, says) in [(column, next)].into_iter().chain(flag) {
                let key = [number, column].map(|part| Value::Int(part as i64));
                copy.put(COUNTERS, key.into_iter().chain([Value::Int(says)]).collect())?;
            }
        }
        tables.push(Copied { from: table.number, to: number, ids });
    }
    copy.commit()?;
    Ok((copy.db.hand_over(), copy.rows, tables))
}

/// DROP INDEX, with its notices, if that is all that a transaction does. The engine can't drop one, so this writes the
/// log anew without it. That has to wait until no transaction is open.
pub fn drop_index(
    store: &Store,
    drop: &Drop,
    login: &Login,
    path: &[String],
    limits: &Limits,
) -> Result<Option<Vec<Error>>, Error> {
    let look = |db: &mut Db| {
        let xid = db.begin(false);
        let mut drop = drop.clone();
        for name in &mut drop.names {
            if name.schema.is_some() {
                name.text = super::schema::physical(name);
            } else if let Some(key) = path
                .iter()
                .map(|n| if n == "$user" { login.user.as_str() } else { n.as_str() })
                .map(|schema| super::schema::join(schema, &name.text))
                .find(|key| row_named(db, xid, key).is_some())
            {
                *name = Name::known(&key);
            }
        }
        let found = named(db, xid, &drop, false);
        db.abort(xid);
        found
    };
    let mut turn = store.enter()?;
    let mut found = look(turn.db());
    if found.as_ref().is_ok_and(|(rows, _)| !rows.is_empty()) {
        let ready = login.settle(true).and_then(|_| turn.alone(limits, &mut None));
        if let Err(error) = ready {
            // That it has come so far tells of the index.
            turn.finish()?;
            return Err(error);
        }
        // Another session can have dropped it meanwhile.
        found = look(turn.db());
    }
    match found {
        Ok((rows, notices)) if !rows.is_empty() => {
            // Removing a computed key changes the stored width. Use the transactional rewrite for that.
            let db = turn.db();
            let xid = db.begin(false);
            let mut parents = Vec::new();
            let rewrite = rows.iter().any(|id| {
                db.get(xid, SCHEMA, *id).is_some_and(|row| {
                    // The transactional path identifies the parent index or constraint that depends on a key.
                    if text_at(&row, 4).is_empty()
                        || rows_of(db, xid, text_at(&row, 2)).iter().any(|(_, entry)| {
                            matches!(
                                text_at(entry, 0),
                                "hash-child"
                                    | "list-child"
                                    | "range-child"
                                    | "schema-child"
                                    | "partition-index"
                                    | "partition-fk"
                            )
                        })
                    {
                        return true;
                    }
                    if let Some((_, parent)) = row_named(db, xid, text_at(&row, 2)) {
                        parents.push(number_at(&parent, 3));
                    }
                    matches!(
                        text_at(&row, 0),
                        super::catalog::DECIMAL_INDEX
                            | super::catalog::DECIMAL_UNIQUE
                            | super::catalog::INCLUDE_UNIQUE
                            | super::catalog::MATERIALIZED_INDEX
                    ) || matches!(super::catalog::statement(&row),
                    Ok(Some(super::ast::Statement::CreateIndex(index))) if index.key != super::ast::IndexKey::Direct)
                })
            });
            db.abort(xid);
            // Readers between statements can hold table locks without an open
            // engine transaction. The transactional path queues behind them.
            if rewrite || parents.iter().any(|&table| turn.claimed(table)) {
                turn.finish()?;
                return Ok(None);
            }
            let mut numbers = std::collections::HashMap::new();
            turn.shorten(|db| {
                let xid = db.begin(false);
                if !rows.iter().all(|id| db.delete(xid, SCHEMA, *id) == Outcome::Done) {
                    db.abort(xid);
                    return Err(internal("the catalog can't be changed"));
                }
                rebuild(db, xid, &mut store.kept.lock().unwrap_or_else(PoisonError::into_inner), &mut numbers)
            })?;
            turn.renumber(&numbers);
            Ok(Some(notices))
        }
        nothing => {
            turn.finish()?;
            nothing.map(|(_, notices)| Some(notices))
        }
    }
}

/// The rows of the catalog for the indexes that DROP INDEX names, and a notice for each that isn't there. Unless the
/// search_path `is_open`, a name without a schema finds none.
pub fn named(db: &Db, xid: u64, drop: &Drop, is_open: bool) -> Result<(Vec<u64>, Vec<Error>), Error> {
    let (mut rows, mut notices) = (Vec::new(), Vec::new());
    for Name { text: name, schema, .. } in &drop.names {
        let Some((id, row)) = row_named(db, xid, name).filter(|_| is_open || schema.is_some()) else {
            if !drop.if_exists {
                return Err(Error::new("42704", format!("index \"{name}\" does not exist")));
            }
            notices.push(Error::new("00000", format!("index \"{name}\" does not exist, skipping")));
            continue;
        };
        if text_at(&row, 0) == "table" {
            return Err(is_not(name, "index", sort_of(&row)));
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
    use crate::log::Memory;
    use crate::sql::catalog::entry;
    use lemmadb_core::lemma_core::ops::{Op, decode_ops, encode_ops};
    use lemmadb_core::lemma_wal;
    use std::sync::Barrier;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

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
        let insert = "CREATE TABLE t (n int UNIQUE); INSERT INTO t VALUES (1), (2), (3); DELETE FROM t WHERE n = 2";
        db.connect().run(insert).unwrap();
        let mut turn = db.store.enter().unwrap();
        let xid = turn.db().begin(true);
        let (log, rows, tables) = copy(turn.db(), xid, &mut Kept::default()).unwrap();
        let number = tables[0].to;
        let index = |at| entry("index", "t_n_key", "t", at, None);
        let row = |n| vec![Value::Int(n)];
        for (table, id, row, is_right) in [
            (number, 2, row(3), true),
            (number, 2, row(4), false),
            (SCHEMA, 2, index(0), true),
            (SCHEMA, 2, index(1), false),
        ] {
            let (mut new, _) = Db::recover(&log);
            let other = new.begin(false);
            assert_eq!(new.update(other, table, id, row), Outcome::Done);
            assert_eq!(new.commit(other), Outcome::Done);
            assert_eq!(read_back(turn.db(), xid, new.log().to_vec(), rows, &tables).is_ok(), is_right, "{table} {id}");
        }
        let short = lemma_wal::recover(&log).0.last().unwrap().len();
        assert!(read_back(turn.db(), xid, log[..log.len() - short].to_vec(), rows, &tables).is_err());
        assert!(read_back(turn.db(), xid, log, rows + 1, &tables).is_err());
    }

    #[test]
    fn whoever_only_reads_writes_no_shorter_log() {
        let db = Database::memory();
        let mut me = db.connect();
        me.run("CREATE TABLE t (n int); INSERT INTO t SELECT 0 FROM generate_series(1, 100)").unwrap();
        db.store.kept.lock().unwrap().look = usize::MAX;
        for _ in 0..20 {
            me.run("UPDATE t SET n = n + 1").unwrap();
        }
        let log = db.log_bytes().unwrap();
        let db = Database::on(Memory(log.clone())).unwrap();
        let mut me = db.connect();
        for sql in ["SELECT n FROM t", "BEGIN; SELECT n FROM t; COMMIT", "DELETE FROM t WHERE n = 0"] {
            me.run(sql).unwrap();
            assert!(db.log_bytes().unwrap() == log, "{sql}");
        }
        me.run("INSERT INTO t VALUES (0)").unwrap();
        assert!(db.log_bytes().unwrap().len() < log.len() / 4);
    }

    /// An INSERT uses up a number and writes that down, also if no row comes of it.
    #[test]
    fn numbers_that_are_used_up_make_no_long_log() {
        let db = Database::memory();
        let mut me = db.connect();
        me.run("CREATE TABLE t (id serial, k int UNIQUE); INSERT INTO t (k) VALUES (1)").unwrap();
        for _ in 0..500 {
            me.run("INSERT INTO t (k) VALUES (1) ON CONFLICT DO NOTHING").unwrap();
            assert!(db.log_bytes().unwrap().len() < 2 * LONG);
        }
        for _ in 0..500 {
            assert!(me.run("INSERT INTO t (k) VALUES (1)").is_err());
            me.run("SELECT 1").unwrap();
            assert!(db.log_bytes().unwrap().len() < 2 * LONG);
        }
        for _ in 0..500 {
            me.run("BEGIN; INSERT INTO t (k) VALUES (2); ROLLBACK; SELECT 1").unwrap();
            assert!(db.log_bytes().unwrap().len() < 2 * LONG);
        }
        let last = me.run("INSERT INTO t (k) VALUES (2) RETURNING id").unwrap();
        assert_eq!(last[0].text(0, 0).unwrap(), "1502");
    }

    #[test]
    fn old_versions_of_rows_go_without_a_vacuum_command() {
        let db = Database::memory();
        let mut me = db.connect();
        me.run("CREATE TABLE t (n int); INSERT INTO t SELECT 0 FROM generate_series(1, 3000)").unwrap();
        // A shorter log would do away with them too.
        db.store.kept.lock().unwrap().look = usize::MAX;
        for end in ["COMMIT", "ROLLBACK", "COMMIT", "ROLLBACK"] {
            me.run(&format!("BEGIN; UPDATE t SET n = n + 1; {end}")).unwrap();
            assert!(db.store.enter().unwrap().db().stored() < 3100, "{end} left them");
        }
    }

    /// Does `work` while eight sessions have short transactions, of which one is open at any time. They go on until it
    /// is done, but not for longer than 20 seconds. Then it wasn't done, and this fails.
    fn beside_others(db: &Database, work: impl FnOnce()) {
        let rows = "INSERT INTO busy SELECT n, 0 FROM generate_series(1, 8) n";
        db.connect().run(&format!("CREATE TABLE busy (id int PRIMARY KEY, n int); {rows}")).unwrap();
        let (all_are_open, is_done, start) = (Barrier::new(9), AtomicBool::new(false), Instant::now());
        let is_late = || start.elapsed() > Duration::from_secs(20);
        thread::scope(|scope| {
            for id in 1..=8 {
                let (mut me, all_are_open, is_done) = (db.connect(), &all_are_open, &is_done);
                scope.spawn(move || {
                    let update = format!("BEGIN; UPDATE busy SET n = n + 1 WHERE id = {id}");
                    me.run(&update).unwrap();
                    all_are_open.wait();
                    while !is_done.load(Ordering::Relaxed) && !is_late() {
                        thread::sleep(Duration::from_millis(2));
                        me.run("COMMIT").unwrap();
                        me.run(&update).unwrap();
                    }
                });
            }
            all_are_open.wait();
            work();
            is_done.store(true, Ordering::Relaxed);
        });
        assert!(!is_late(), "it never got a moment without the others");
    }

    #[test]
    fn a_steady_load_gets_its_shorter_log() {
        let db = Database::memory();
        beside_others(&db, || {
            let (mut last, start) = (0, Instant::now());
            while start.elapsed() < Duration::from_secs(21) {
                let now = db.log_bytes().unwrap().len();
                if now < last {
                    return;
                }
                last = now;
                thread::sleep(Duration::from_millis(1));
            }
        });
    }

    #[test]
    fn vacuum_and_drop_index_come_to_their_end_beside_a_steady_load() {
        let db = Database::memory();
        let mut me = db.connect();
        me.run("CREATE TABLE t (n int); INSERT INTO t VALUES (1); CREATE UNIQUE INDEX one ON t (n)").unwrap();
        beside_others(&db, || {
            assert!(me.run("VACUUM").unwrap()[0].notices.is_empty());
            me.run("DROP INDEX one").unwrap();
        });
        me.run("INSERT INTO t VALUES (1)").unwrap();
    }

    /// A program with one thread can't end one transaction while the other session waits for that.
    #[test]
    fn beside_an_idle_transaction_the_next_try_comes_much_later() {
        let db = Database::memory();
        let (mut me, mut idle) = (db.connect(), db.connect());
        me.run("CREATE TABLE t (n int); INSERT INTO t SELECT 0 FROM generate_series(1, 100)").unwrap();
        idle.run("BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT n FROM t").unwrap();
        let mut update = || {
            me.run("UPDATE t SET n = n + 1").unwrap();
            db.log_bytes().unwrap().len()
        };
        let one = update();
        let one = update() - one;
        let look = || db.store.kept.lock().unwrap().look;
        while look() == 0 {
            update();
        }
        let tried = look() / 3 * 2;
        let mut last = tried;
        while last + one <= look() {
            let now = update();
            assert!(now > last, "it got shorter beside an open transaction");
            last = now;
        }
        assert!(last > tried + tried / 3 && last < tried + tried / 2 + one);
        idle.run("COMMIT").unwrap();
        assert!(update() < LONG);
    }
}
