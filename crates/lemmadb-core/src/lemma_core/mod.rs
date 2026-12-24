// Generated from engine/lemma_core/src/lib.rt by engine/tools/generate.py. Change it there.

//! Tables, transactions, indexes, a log and recovery, composed from the other crates.
//!
//! It is one process's engine. Whoever changes it has it alone, and calls that only read can
//! share it. A call that has to wait returns the transaction in its way, and the caller asks
//! again once that one has ended.

pub mod heap;
pub mod ops;
pub mod plan;
pub mod rowlock;

use crate::lemma_index::{Index, compare_bytes};
use crate::lemma_key::encode_key;
use crate::lemma_lock::{Held, deadlock, release_all, try_lock};
use crate::lemma_mvcc::{ABORTED, COMMITTED, RUNNING, Snapshot, horizon, removable};
use crate::lemma_row::{Value, check_row, compare_rows, copy_row, copy_value};
use crate::lemma_wal::append_frame;
use core::cmp::Ordering;
use core::mem;
use heap::{Record, Verdict, Version, find, holds_key, may_end, position, seen_version, state};
use ops::{Op, decode_ops, encode_ops, put_word};
use rowlock::{Locked, RowMode, free_rows, free_since, strength, try_row};
use std::collections::BTreeMap;

/// ROW EXCLUSIVE, which every write takes on its table.
const WRITING: u8 = 3;
/// SHARE, which building an index takes. It lets reads go on and stops writes.
const BUILDING: u8 = 5;
/// If at least as many versions of a row stay, their keys go into trees before others are cleaned away or taken back.
const MANY: usize = 32;
/// To make these trees takes as long as to compare some five versions with all that stay. So a few go without them.
const FEW: usize = 4;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Outcome {
    Done,
    /// The new row's id.
    Row(u64),
    /// Another transaction is in the way. Ask again once it has ended.
    Blocked(u64),
    /// Waiting would never end. The transaction has been rolled back or, if it has a mark, only stopped.
    Deadlock,
    /// PostgreSQL's "could not serialize access due to concurrent update". Rolled back or stopped.
    Conflict,
    /// A unique index has the key. Rolled back or stopped.
    Duplicate,
    /// No such row is visible.
    Missing,
    /// The transaction isn't running, or has failed and has to be ended.
    NoTransaction,
    /// COMMIT of a failed transaction.
    RolledBack,
    BadInput,
}

/// The keys of a row with many versions, as `first_keys` gives them, while its changes are taken back

struct Keys {
    table: usize,
    id: u64,
    first: Vec<Index>,
}

struct Keyed {
    columns: Vec<usize>,
    unique: bool,
    tree: Index,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Stage {
    /// A unique index first takes the rows that are there, and refuses two with one key.
    Live,
    /// Then it takes every version, as any other index does from the start.
    Every,
    Full,
    Refused,
}

/// How far a step of building an index came.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Growth {
    More,
    Complete,
    /// Two rows have one key, and the index is unique.
    Twice,
    /// The draft's transaction has ended, or has changed something.
    Ended,
}

/// An index that is being built. The database doesn't have it, so no query can use it.

pub struct Draft {
    /// It has the lock that keeps the table as it is.
    xid: u64,
    table: usize,
    columns: Vec<usize>,
    unique: bool,
    tree: Index,
    stage: Stage,
    /// In this stage it has every row below this id.
    next: u64,
}

struct Table {
    columns: usize,
    next_id: u64,
    records: Vec<Record>,
    indexes: Vec<Keyed>,
    // So a row is found by binary search.

    // Every `Index` is sorted, but its model doesn't say so by itself.

    // So an index scan misses nothing. An index is changed before the rows are, which keeps this true.

    // So the order of keys is the order of values, and a query may stop early in an index.
}

struct Active {
    xid: u64,
    repeatable: bool,
    /// READ COMMITTED reads through `snapshot` until this is taken back.
    held: bool,
    /// It has been rolled back.
    failed: bool,
    /// It has a mark to go back to, so a failure only stops it.
    marked: bool,
    /// It failed after a mark. What it did is still there, until `undo_to` or its end.
    stopped: bool,
    snapshot: Snapshot,
    ops: Vec<Op>,
    /// In the order in which it took them, each once.
    locked: Vec<Locked>,
}

pub struct Db {
    tables: Vec<Table>,
    status: Vec<u8>,
    active: Vec<Active>,
    locks: Vec<Held>,
    waits: Vec<(u64, u64)>,
    log: Vec<u8>,
    frames: u64,
    /// None of it is logged: a crash ends every transaction.
    row_locks: Vec<Vec<Vec<Held>>>,
}

// ---- Keys

/// The index's columns of a row. A column that the row lacks reads as NULL.
fn project(row: &[Value], columns: &[usize]) -> Vec<Value> {
    let mut key = Vec::new();
    for i in 0..columns.len() {
        if columns[i] < row.len() {
            key.push(copy_value(&row[columns[i]]));
        } else {
            key.push(Value::Null);
        }
    }
    key
}

fn has_null(key: &[Value]) -> bool {
    for i in 0..key.len() {
        if let Value::Null = &key[i] {
            return true;
        }
    }
    false
}

fn key_bytes(key: &[Value]) -> Vec<u8> {
    let mut ascending = Vec::new();
    for _i in 0..key.len() {
        ascending.push(false);
    }
    match encode_key(key, &ascending) {
        Some(bytes) => bytes,
        None => Vec::new(),
    }
}

/// The ids with exactly this key, in order. Nothing sorts between a key and the key with a zero byte.
fn ids_with(tree: &Index, key: &[u8]) -> Vec<u64> {
    let mut after = Vec::new();
    after.extend_from_slice(key);
    after.push(0);
    tree.range(key, Some(&after), tree.len())
}

fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    for i in 0..a.len() {
        if a[i] != b[i] {
            return false;
        }
    }
    true
}

// ---- One table

/// Whether a row may be stored under every unique index of its table.
fn unique_allows(status: &[u8], own: u64, table: &Table, id: Option<u64>, row: &[Value]) -> Verdict {
    'indexes: for i in 0..table.indexes.len() {
        let keyed = &table.indexes[i];
        let key = project(row, &keyed.columns);
        if keyed.unique && !has_null(&key) {
            let verdict = key_allows(status, own, table, id, &keyed.columns, &keyed.tree, &key_bytes(&key));
            if let Verdict::Free = verdict {
            } else {
                return verdict;
            }
        }
    }
    Verdict::Free
}

fn key_allows(
    status: &[u8],
    own: u64,
    table: &Table,
    id: Option<u64>,
    columns: &[usize],
    tree: &Index,
    key: &[u8],
) -> Verdict {
    let ids = ids_with(tree, key);
    'ids: for i in 0..ids.len() {
        let own_row = match id {
            Some(it) => it == ids[i],
            None => false,
        };
        if !own_row {
            if let Some(at) = find(&table.records, ids[i]) {
                let verdict = record_holds(status, own, &table.records[at].versions, columns, key);
                if let Verdict::Free = verdict {
                } else {
                    return verdict;
                }
            }
        }
    }
    Verdict::Free
}

fn record_holds(status: &[u8], own: u64, versions: &[Version], columns: &[usize], key: &[u8]) -> Verdict {
    'versions: for i in 0..versions.len() {
        if same_bytes(&key_bytes(&project(&versions[i].row, columns)), key) {
            let verdict = holds_key(status, own, &versions[i]);
            if let Verdict::Free = verdict {
            } else {
                return verdict;
            }
        }
    }
    Verdict::Free
}

/// Whether two rows have the same key in every unique index. A foreign key can't tell them apart then.
fn same_keys(indexes: &[Keyed], a: &[Value], b: &[Value]) -> bool {
    for i in 0..indexes.len() {
        let columns = &indexes[i].columns;
        if indexes[i].unique && !same_bytes(&key_bytes(&project(a, columns)), &key_bytes(&project(b, columns))) {
            return false;
        }
    }
    true
}

fn index_row(indexes: &mut Vec<Keyed>, id: u64, row: &[Value]) {
    for i in 0..indexes.len() {
        let key = key_bytes(&project(row, &indexes[i].columns));
        let _is_new = indexes[i].tree.insert(key, id);
    }
}

/// Drops the entry of a key that no remaining version of the row has. `first` may have their keys, as `first_keys` gives
/// them. Otherwise this makes them all again, for each version that goes.
fn unindex_row(indexes: &mut Vec<Keyed>, id: u64, gone: &[Value], left: &[Version], first: &[Index]) {
    for i in 0..indexes.len() {
        let key = key_bytes(&project(gone, &indexes[i].columns));
        let stays = if i < first.len() {
            starts_below(&ids_with(&first[i], &key), left.len())
        } else {
            any_with_key(left, &indexes[i].columns, &key)
        };
        if !stays {
            let _was_there = indexes[i].tree.remove(&key, id);
        }
    }
}

/// Whether one of the first `count` versions has a key, if these are its places in a tree of `first_keys`.
fn starts_below(places: &[u64], count: usize) -> bool {
    places.len() > 0 && places[0] < count as u64
}

/// For each index a tree with the keys of these versions, each with the place of the first version that has it
fn first_keys(indexes: &[Keyed], versions: &[Version]) -> Vec<Index> {
    let mut all = Vec::with_capacity(indexes.len());
    for i in 0..indexes.len() {
        all.push(firsts(&indexes[i].columns, versions));
    }
    all
}

fn firsts(columns: &[usize], versions: &[Version]) -> Index {
    let mut tree = Index::new();
    for i in 0..versions.len() {
        let key = key_bytes(&project(&versions[i].row, columns));
        if ids_with(&tree, &key).len() == 0 {
            let _is_new = tree.insert(key, i as u64);
        }
    }
    tree
}

fn any_with_key(versions: &[Version], columns: &[usize], key: &[u8]) -> bool {
    for i in 0..versions.len() {
        if same_bytes(&key_bytes(&project(&versions[i].row, columns)), key) {
            return true;
        }
    }
    false
}

/// Adds a version behind the others. A list with one version that grew by itself would get room for four.
fn add_version(versions: &mut Vec<Version>, version: Version) {
    if versions.len() == 1 {
        versions.reserve_exact(1);
    }
    versions.push(version);
}

/// How many versions no transaction can see any more
fn removable_in(status: &[u8], horizon: u64, versions: &[Version]) -> usize {
    let mut count = 0;
    for i in 0..versions.len() {
        if removable(status, horizon, versions[i].xmin, versions[i].xmax) {
            count += 1;
        }
    }
    count
}

/// Removes what no transaction can see any more, and gives how many versions went.
///
/// The versions that go are taken out together, and an index entry goes if no version that stays has its key.
/// So a row with one version left takes as many steps as it had versions.
fn vacuum_record(status: &[u8], horizon: u64, chain: &mut Record, indexes: &mut Vec<Keyed>) -> usize {
    let count = removable_in(status, horizon, &chain.versions);
    // Most rows have nothing to clean, and need no new list. The list of one whose changes were taken back can be too long.
    if count == 0 {
        chain.versions.shrink_to(2);
        return 0;
    }
    let versions = mem::take(&mut chain.versions);
    let left = versions.len().saturating_sub(count);
    // Most rows have one version from here on, and there are many rows. One that changed keeps room for its next change.
    chain.versions = Vec::with_capacity(if left == 1 { 2 } else { left });
    let mut gone = Vec::with_capacity(count);
    'versions: for version in versions {
        if removable(status, horizon, version.xmin, version.xmax) {
            gone.push(version);
        } else {
            chain.versions.push(version);
        }
    }
    let is_little = chain.versions.len() < MANY || gone.len() <= FEW;
    let first = if is_little { Vec::new() } else { first_keys(indexes, &chain.versions) };
    'gone: for i in 0..gone.len() {
        unindex_row(indexes, chain.id, &gone[i].row, &chain.versions, &first);
    }
    count
}

/// Cleans one row, if there is one with this id. It stays in the list, even if it has no version left.
fn vacuum_row(status: &[u8], horizon: u64, id: u64, table: &mut Table) -> usize {
    let Some(at) = find(&table.records, id) else {
        return 0;
    };
    vacuum_record(status, horizon, &mut table.records[at], &mut table.indexes)
}

/// Builds the list of rows anew, so the time doesn't depend on how many go.
fn vacuum_table(status: &[u8], horizon: u64, table: &mut Table) -> usize {
    let records = mem::take(&mut table.records);
    table.records.reserve(records.len());
    let mut gone = 0;
    'records: for chain in records {
        let mut chain = chain;
        let more = vacuum_record(status, horizon, &mut chain, &mut table.indexes);
        gone = add_counts(gone, more);
        if chain.versions.len() > 0 {
            table.records.push(chain);
        }
    }
    gone
}

/// The newest version that this transaction ended is open again.
fn reopen(versions: &mut Vec<Version>, xid: u64) {
    let mut left = versions.len();
    'back: while left > 0 {
        left -= 1;
        if versions[left].xmax == xid {
            versions[left].xmax = 0;
            return;
        }
    }
}

/// Takes back one change of a row: the version that it added goes, and the one that it ended is open again. `first` may
/// have the keys of its versions.
fn take_back(table: &mut Table, xid: u64, id: u64, added: bool, first: &[Index]) {
    let Some(at) = find(&table.records, id) else {
        return;
    };
    let count = table.records[at].versions.len();
    if added && count > 0 && table.records[at].versions[count - 1].xmin == xid {
        let version = table.records[at].versions.remove(count - 1);
        unindex_row(&mut table.indexes, id, &version.row, &table.records[at].versions, first);
    }
    reopen(&mut table.records[at].versions, xid);
}

/// Where `known` has the keys of the row that a change was made to, or its length. A row with many versions gets them
/// after a few changes of it are taken back. Each of those has an entry in `known`, without keys, so that the next one
/// can count them. `later` is how many changes go after this one. The keys pay from the ninth change of a row on, so if
/// no more than eight go in all, nothing is written down.
///
/// So a change that is taken back alone still looks at each version of its row once. A transaction that keeps
/// thousands of changes of one row, and then goes back over one more again and again, pays that each time.
fn known_at(known: &mut Vec<Keys>, places: &mut Index, tables: &[Table], op: &Op, later: u64) -> usize {
    let is_first = known.len() == 0;
    if is_first && later < 2 * FEW as u64 {
        return known.len();
    }
    let (table, id) = match op {
        Op::Put(table, id, _row) => (*table, *id),
        Op::Gone(table, id) => (*table, *id),
        _ => return known.len(),
    };
    if table >= tables.len() {
        return known.len();
    }
    let Some(at) = find(&tables[table].records, id) else {
        return known.len();
    };
    if tables[table].records[at].versions.len() < MANY {
        return known.len();
    }
    let mut row = Vec::new();
    put_word(&mut row, table as u64);
    put_word(&mut row, id);
    let found = ids_with(places, &row);
    if found.len() >= FEW {
        let i = found[0] as usize;
        if i < known.len() && known[i].table == table && known[i].id == id {
            if known[i].first.len() == 0 {
                known[i].first = first_keys(&tables[table].indexes, &tables[table].records[at].versions);
            }
            return i;
        }
    }
    let _is_new = places.insert(row, known.len() as u64);
    known.push(Keys { table, id, first: Vec::new() });
    known.len()
}

fn add_counts(a: usize, b: usize) -> usize {
    if a > usize::MAX - b {
        // No heap has room for this many versions. Asking for it stops the program, as `Vec` does.
        let mut room: Vec<u8> = Vec::new();
        room.reserve(usize::MAX);
    }
    a + b
}

// ---- Transactions

fn active_at(active: &[Active], xid: u64) -> Option<usize> {
    for i in 0..active.len() {
        if active[i].xid == xid {
            return Some(i);
        }
    }
    None
}

/// The transactions that are running, which a new snapshot has to leave out.
fn running(active: &[Active]) -> Vec<u64> {
    let mut xids = Vec::new();
    for i in 0..active.len() {
        if !active[i].failed {
            xids.push(active[i].xid);
        }
    }
    xids
}

/// What a snapshot keeps VACUUM from. Of the transactions that were running when it was taken, only those
/// that have committed since can have ended a row that it sees.
fn waited_for(status: &[u8], snapshot: &Snapshot) -> Snapshot {
    let mut running = Vec::new();
    for i in 0..snapshot.running.len() {
        let xid = snapshot.running[i];
        if state(status, xid) == COMMITTED {
            running.push(xid);
        }
    }
    Snapshot { own: 0, next: snapshot.next, running }
}

fn copy_xids(xids: &[u64]) -> Vec<u64> {
    let mut copy = Vec::new();
    copy.extend_from_slice(xids);
    copy
}

fn forget_waits(waits: &mut Vec<(u64, u64)>, xid: u64) {
    let mut i = 0;
    while i < waits.len() {
        if waits[i].0 == xid {
            waits.remove(i);
        } else {
            i += 1;
        }
    }
}

/// Drops the waits of this transaction and the waits for it.
fn forget_both(waits: &mut Vec<(u64, u64)>, xid: u64) {
    let mut i = 0;
    while i < waits.len() {
        if waits[i].0 == xid || waits[i].1 == xid {
            waits.remove(i);
        } else {
            i += 1;
        }
    }
}

impl Draft {
    /// The table that gets the index.
    pub fn table(&self) -> usize {
        self.table
    }
}

impl Db {
    pub fn new() -> Db {
        let mut status = Vec::new();
        status.push(ABORTED);
        Db {
            tables: Vec::new(),
            status,
            active: Vec::new(),
            locks: Vec::new(),
            waits: Vec::new(),
            log: Vec::new(),
            frames: 0,
            row_locks: Vec::new(),
        }
    }

    pub fn log(&self) -> &[u8] {
        &self.log
    }

    /// Gives the log since the last time to whoever writes it to the disk, and keeps none of it.
    pub fn hand_over(&mut self) -> Vec<u8> {
        mem::take(&mut self.log)
    }

    /// The number of the last frame of the log, also if it was handed over.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Goes on behind a file that was written anew and has this many frames. `log` is empty then, and the next
    /// frame gets the number after them. The file has to give back all that is committed now, and all indexes.
    pub fn cut_log(&mut self, frames: u64) {
        self.log = Vec::new();
        self.frames = frames;
    }

    fn fresh_snapshot(&self, xid: u64) -> Snapshot {
        Snapshot { own: xid, next: self.status.len() as u64, running: running(&self.active) }
    }

    /// What a call of this transaction sees. READ COMMITTED looks again for each one, unless it holds a snapshot.
    fn snapshot_of(&self, at: usize) -> Snapshot {
        if at >= self.active.len() {
            return self.fresh_snapshot(0);
        }
        let mine = &self.active[at];
        if !mine.repeatable && !mine.held {
            return self.fresh_snapshot(mine.xid);
        }
        Snapshot { own: mine.xid, next: mine.snapshot.next, running: copy_xids(&mine.snapshot.running) }
    }

    /// Starts a transaction, as REPEATABLE READ or as READ COMMITTED.
    pub fn begin(&mut self, repeatable: bool) -> u64 {
        let xid = self.status.len() as u64;
        let mut snapshot = self.fresh_snapshot(xid);
        snapshot.next = xid;
        self.status.push(RUNNING);
        let ops = Vec::new();
        let locked = Vec::new();
        self.active.push(Active {
            xid,
            repeatable,
            held: false,
            failed: false,
            marked: false,
            stopped: false,
            snapshot,
            ops,
            locked,
        });
        xid
    }

    /// One snapshot for all the reads of a READ COMMITTED statement. `on` takes it now, and takes a new one
    /// if there is one already. From then on the transaction sees what was committed at this moment and its
    /// own changes, until `on` is false. A write in between is refused with `BadInput`: it has to check
    /// against the latest state, so let go first. REPEATABLE READ has one snapshot anyway, so nothing
    /// changes. A failed transaction gets `NoTransaction`. Nothing is logged.
    pub fn hold(&mut self, xid: u64, on: bool) -> Outcome {
        let Some(at) = active_at(&self.active, xid) else {
            return Outcome::NoTransaction;
        };
        if self.is_failed(at) {
            return Outcome::NoTransaction;
        }
        if self.active[at].repeatable {
            return Outcome::Done;
        }
        if on {
            let snapshot = self.fresh_snapshot(xid);
            self.active[at].snapshot = snapshot;
        }
        self.active[at].held = on;
        Outcome::Done
    }

    /// Ends the effects of a transaction at once, as PostgreSQL does at an error.
    fn undo(&mut self, xid: u64) {
        if xid < self.status.len() as u64 {
            self.status[xid as usize] = ABORTED;
        }
        release_all(&mut self.locks, xid);
        forget_waits(&mut self.waits, xid);
    }

    /// Rolls back. With a mark it only stops, so that `undo_to` finds what came before the mark.
    fn fail(&mut self, at: usize, outcome: Outcome) -> Outcome {
        if at < self.active.len() {
            let xid = self.active[at].xid;
            if self.active[at].marked {
                self.active[at].stopped = true;
                forget_waits(&mut self.waits, xid);
            } else {
                free_rows(&mut self.row_locks, xid, &self.active[at].locked);
                self.active[at].failed = true;
                self.active[at].ops = Vec::new();
                self.active[at].locked = Vec::new();
                self.undo(xid);
            }
        }
        outcome
    }

    /// Whether every call has to be refused but the end, or `undo_to` after a mark.
    fn is_failed(&self, at: usize) -> bool {
        at >= self.active.len() || self.active[at].failed || self.active[at].stopped
    }

    /// How far a transaction is: the changes that it has made and the rows that it has locked.
    fn reached(&self, at: usize) -> u64 {
        if at >= self.active.len() {
            return 0;
        }
        add_counts(self.active[at].ops.len(), self.active[at].locked.len()) as u64
    }

    /// Remembers this place in the transaction, for `undo_to`. The mark counts its changes and row locks so far.
    /// `None` if the transaction isn't running or has failed.
    pub fn mark(&mut self, xid: u64) -> Option<u64> {
        let at = active_at(&self.active, xid)?;
        if self.is_failed(at) {
            return None;
        }
        self.active[at].marked = true;
        Some(self.reached(at))
    }

    /// Takes back every change since the mark, the newest first, and frees the rows locked since, also after a
    /// failure. What came before stays, and the mark can be used again. Marks that were made later no longer mean anything: forget them.
    ///
    /// The rows are free for others again, so whoever waits for this transaction has to ask again now, as at
    /// its end. The lock on a table stays. Tables and indexes don't belong to a transaction, and stay too.
    /// A snapshot of `hold` ends. `BadInput` if there is no such mark, `NoTransaction` if nothing is left.
    pub fn undo_to(&mut self, xid: u64, mark: u64) -> Outcome {
        let Some(at) = active_at(&self.active, xid) else {
            return Outcome::NoTransaction;
        };
        if self.active[at].failed {
            return Outcome::NoTransaction;
        }
        if !self.active[at].marked || mark > self.reached(at) {
            return Outcome::BadInput;
        }
        free_since(&mut self.row_locks, xid, &mut self.active[at].locked, mark);
        let first = mark - self.active[at].locked.len() as u64;
        let mut known = Vec::new();
        let mut places = Index::new();
        'newest: while self.active[at].ops.len() as u64 > first {
            let last = self.active[at].ops.len() - 1;
            let op = self.active[at].ops.remove(last);
            let i = known_at(&mut known, &mut places, &self.tables, &op, last as u64 - first);
            if i < known.len() {
                self.undo_op(xid, &op, &known[i].first);
            } else {
                self.undo_op(xid, &op, &[]);
            }
        }
        self.active[at].stopped = false;
        self.active[at].held = false;
        forget_both(&mut self.waits, xid);
        Outcome::Done
    }

    fn undo_op(&mut self, xid: u64, op: &Op, first: &[Index]) {
        match op {
            Op::Put(table, id, _row) => {
                if *table < self.tables.len() {
                    take_back(&mut self.tables[*table], xid, *id, true, first);
                }
            }
            Op::Gone(table, id) => {
                if *table < self.tables.len() {
                    take_back(&mut self.tables[*table], xid, *id, false, first);
                }
            }
            _ => {}
        }
    }

    /// Records the wait, or finds that it would never end.
    fn wait(&mut self, at: usize, xid: u64, holder: u64) -> Outcome {
        self.waits.push((xid, holder));
        if deadlock(&self.waits, xid) {
            return self.fail(at, Outcome::Deadlock);
        }
        Outcome::Blocked(holder)
    }

    /// The transaction's place, if it can go on with a write to this table. Its last wait is over.
    fn writer(&mut self, xid: u64, table: usize) -> Result<usize, Outcome> {
        let Some(at) = active_at(&self.active, xid) else {
            return Err(Outcome::NoTransaction);
        };
        if self.is_failed(at) {
            return Err(Outcome::NoTransaction);
        }
        if self.active[at].held || table >= self.tables.len() {
            return Err(Outcome::BadInput);
        }
        forget_waits(&mut self.waits, xid);
        match try_lock(&mut self.locks, xid, table as u64, WRITING) {
            None => Ok(at),
            Some(holder) => Err(self.wait(at, xid, holder)),
        }
    }

    /// Notes a lock on a row, or gives a transaction in the way: one that holds a conflicting lock, which is
    /// also what an UPDATE or DELETE holds until its end.
    fn take_row(&mut self, at: usize, xid: u64, table: usize, id: u64, mode: RowMode) -> Option<u64> {
        let mode = strength(mode);
        let (blocker, is_new) = try_row(&mut self.row_locks, xid, table, id, mode);
        if is_new && at < self.active.len() {
            let before = self.active[at].ops.len();
            self.active[at].locked.push(Locked { table, id, mode, before });
        }
        blocker
    }

    /// Whether the transaction may lock the row that it sees, or `None` if it sees none. A row that has changed
    /// since the snapshot is lost to it, unless it only wants the key to stay and the key is still the same.
    fn may_lock(&self, at: usize, xid: u64, table: usize, id: u64, mode: RowMode) -> Option<Verdict> {
        let place = find(&self.tables[table].records, id)?;
        let versions = &self.tables[table].records[place].versions;
        let seen = seen_version(&self.status, &self.snapshot_of(at), versions)?;
        if let RowMode::KeyShare = mode {
            if let Some(now) = seen_version(&self.status, &self.fresh_snapshot(xid), versions) {
                if same_keys(&self.tables[table].indexes, &versions[seen].row, &versions[now].row) {
                    return Some(Verdict::Free);
                }
            }
        }
        Some(may_end(&self.status, xid, versions[seen].xmax))
    }

    /// The transaction's place, if it can go on with a row lock. This is `writer` without its lock on the table,
    /// since building an index doesn't have to wait for a row lock.
    fn locker(&mut self, xid: u64, table: usize) -> Result<usize, Outcome> {
        let Some(at) = active_at(&self.active, xid) else {
            return Err(Outcome::NoTransaction);
        };
        if self.is_failed(at) {
            return Err(Outcome::NoTransaction);
        }
        if self.active[at].held || table >= self.tables.len() {
            return Err(Outcome::BadInput);
        }
        forget_waits(&mut self.waits, xid);
        Ok(at)
    }

    /// Locks a row that the transaction sees until its end, or until `undo_to` goes back past it. It writes
    /// nothing, so for others the row is the same as before.
    ///
    /// The answers are those of a write. `Conflict` means that the row has really changed since the snapshot,
    /// never that somebody had locked it. With `wait` off, `Blocked` is only an answer and no wait is noted.
    pub fn lock(&mut self, xid: u64, table: usize, id: u64, mode: RowMode, wait: bool) -> Outcome {
        let at = match self.locker(xid, table) {
            Ok(at) => at,
            Err(outcome) => return outcome,
        };
        let blocker = match self.may_lock(at, xid, table, id, mode) {
            None => return Outcome::Missing,
            Some(Verdict::TooLate) => return self.fail(at, Outcome::Conflict),
            Some(Verdict::Wait(holder)) => Some(holder),
            Some(Verdict::Free) => self.take_row(at, xid, table, id, mode),
        };
        match blocker {
            None => Outcome::Done,
            Some(holder) => {
                if wait {
                    self.wait(at, xid, holder)
                } else {
                    Outcome::Blocked(holder)
                }
            }
        }
    }

    pub fn insert(&mut self, xid: u64, table: usize, row: Vec<Value>) -> Outcome {
        let at = match self.writer(xid, table) {
            Ok(at) => at,
            Err(outcome) => return outcome,
        };
        if row.len() != self.tables[table].columns || self.tables[table].next_id == u64::MAX {
            return Outcome::BadInput;
        }
        match unique_allows(&self.status, xid, &self.tables[table], None, &row) {
            Verdict::Free => {}
            Verdict::Wait(holder) => return self.wait(at, xid, holder),
            Verdict::TooLate => return self.fail(at, Outcome::Duplicate),
        }
        check_row(&row);
        let into = &mut self.tables[table];
        let id = into.next_id;
        into.next_id = id + 1;
        index_row(&mut into.indexes, id, &row);
        self.active[at].ops.push(Op::Put(table, id, copy_row(&row)));
        // Most rows never get a second version, and `Vec::new` would make room for four.
        let mut versions = Vec::with_capacity(1);
        versions.push(Version { xmin: xid, xmax: 0, row });
        into.records.push(Record { id, versions });
        Outcome::Row(id)
    }

    /// The version of this row that the transaction may end, or why it can't.
    fn target(&mut self, at: usize, xid: u64, table: usize, id: u64) -> Result<(usize, usize), Outcome> {
        let snapshot = self.snapshot_of(at);
        let Some(place) = find(&self.tables[table].records, id) else {
            return Err(Outcome::Missing);
        };
        let versions = &self.tables[table].records[place].versions;
        let Some(seen) = seen_version(&self.status, &snapshot, versions) else {
            return Err(Outcome::Missing);
        };
        match may_end(&self.status, xid, versions[seen].xmax) {
            Verdict::Free => Ok((place, seen)),
            Verdict::Wait(holder) => Err(self.wait(at, xid, holder)),
            Verdict::TooLate => Err(self.fail(at, Outcome::Conflict)),
        }
    }

    pub fn update(&mut self, xid: u64, table: usize, id: u64, row: Vec<Value>) -> Outcome {
        let at = match self.writer(xid, table) {
            Ok(at) => at,
            Err(outcome) => return outcome,
        };
        if row.len() != self.tables[table].columns {
            return Outcome::BadInput;
        }
        let (place, seen) = match self.target(at, xid, table, id) {
            Ok(found) => found,
            Err(outcome) => return outcome,
        };
        let old = &self.tables[table].records[place].versions[seen].row;
        let keeps = same_keys(&self.tables[table].indexes, old, &row);
        let mode = if keeps { RowMode::NoKeyUpdate } else { RowMode::Update };
        if let Some(holder) = self.take_row(at, xid, table, id, mode) {
            return self.wait(at, xid, holder);
        }
        match unique_allows(&self.status, xid, &self.tables[table], Some(id), &row) {
            Verdict::Free => {}
            Verdict::Wait(holder) => return self.wait(at, xid, holder),
            Verdict::TooLate => return self.fail(at, Outcome::Duplicate),
        }
        check_row(&row);
        let into = &mut self.tables[table];
        index_row(&mut into.indexes, id, &row);
        self.active[at].ops.push(Op::Put(table, id, copy_row(&row)));
        into.records[place].versions[seen].xmax = xid;
        add_version(&mut into.records[place].versions, Version { xmin: xid, xmax: 0, row });
        Outcome::Done
    }

    pub fn delete(&mut self, xid: u64, table: usize, id: u64) -> Outcome {
        let at = match self.writer(xid, table) {
            Ok(at) => at,
            Err(outcome) => return outcome,
        };
        let (place, seen) = match self.target(at, xid, table, id) {
            Ok(found) => found,
            Err(outcome) => return outcome,
        };
        if let Some(holder) = self.take_row(at, xid, table, id, RowMode::Update) {
            return self.wait(at, xid, holder);
        }
        self.tables[table].records[place].versions[seen].xmax = xid;
        self.active[at].ops.push(Op::Gone(table, id));
        Outcome::Done
    }

    fn reader(&self, xid: u64, table: usize) -> Option<usize> {
        let at = active_at(&self.active, xid)?;
        if self.is_failed(at) || table >= self.tables.len() { None } else { Some(at) }
    }

    /// Every row that the transaction sees, by id. `None` if it isn't running or there is no such table.
    pub fn scan(&self, xid: u64, table: usize) -> Option<Vec<(u64, Vec<Value>)>> {
        let at = self.reader(xid, table)?;
        let snapshot = self.snapshot_of(at);
        let records = &self.tables[table].records;
        let mut rows = Vec::new();
        'records: for i in 0..records.len() {
            if let Some(seen) = seen_version(&self.status, &snapshot, &records[i].versions) {
                rows.push((records[i].id, copy_row(&records[i].versions[seen].row)));
            }
        }
        Some(rows)
    }

    /// The row with this id, if the transaction sees it. It is the entry with this id in what `scan` gives.
    pub fn get(&self, xid: u64, table: usize, id: u64) -> Option<Vec<Value>> {
        let at = self.reader(xid, table)?;
        let records = &self.tables[table].records;
        let place = find(records, id)?;
        let versions = &records[place].versions;
        let seen = seen_version(&self.status, &self.snapshot_of(at), versions)?;
        Some(copy_row(&versions[seen].row))
    }

    /// The rows whose indexed columns equal `key`, found through the index. SQL's `=` never matches a NULL.
    ///
    /// The index has entries for versions that this transaction can't see, so each row is checked again.
    pub fn index_scan(&self, xid: u64, table: usize, index: usize, key: &[Value]) -> Option<Vec<(u64, Vec<Value>)>> {
        let at = self.reader(xid, table)?;
        let from = &self.tables[table];
        if index >= from.indexes.len() || from.indexes[index].columns.len() != key.len() {
            return None;
        }
        let mut rows = Vec::new();
        if has_null(key) {
            return Some(rows);
        }
        let snapshot = self.snapshot_of(at);
        let keyed = &from.indexes[index];
        let bytes = key_bytes(key);
        let ids = ids_with(&keyed.tree, &bytes);
        'ids: for i in 0..ids.len() {
            if let Some(place) = find(&from.records, ids[i]) {
                let versions = &from.records[place].versions;
                if let Some(seen) = seen_version(&self.status, &snapshot, versions) {
                    if same_bytes(&key_bytes(&project(&versions[seen].row, &keyed.columns)), &bytes) {
                        rows.push((ids[i], copy_row(&versions[seen].row)));
                    }
                }
            }
        }
        Some(rows)
    }

    /// Writes the log first and makes the changes visible after, so what anyone saw can be recovered.
    pub fn commit(&mut self, xid: u64) -> Outcome {
        let Some(at) = active_at(&self.active, xid) else {
            return Outcome::NoTransaction;
        };
        free_rows(&mut self.row_locks, xid, &self.active[at].locked);
        if self.is_failed(at) || (self.active[at].ops.len() > 0 && !self.write_log(at)) {
            self.undo(xid);
            let _ended = self.active.remove(at);
            return Outcome::RolledBack;
        }
        if xid < self.status.len() as u64 {
            self.status[xid as usize] = COMMITTED;
        }
        release_all(&mut self.locks, xid);
        forget_waits(&mut self.waits, xid);
        let _ended = self.active.remove(at);
        Outcome::Done
    }

    fn write_log(&mut self, at: usize) -> bool {
        match encode_ops(&self.active[at].ops) {
            Some(payload) => self.append(&payload),
            None => false,
        }
    }

    fn append(&mut self, payload: &[u8]) -> bool {
        if self.frames == u64::MAX || !append_frame(&mut self.log, self.frames + 1, payload) {
            return false;
        }
        self.frames += 1;
        true
    }

    pub fn abort(&mut self, xid: u64) -> Outcome {
        let Some(at) = active_at(&self.active, xid) else {
            return Outcome::NoTransaction;
        };
        free_rows(&mut self.row_locks, xid, &self.active[at].locked);
        self.undo(xid);
        let _ended = self.active.remove(at);
        Outcome::Done
    }

    /// The oldest transaction that a snapshot in use may still take for unfinished. What an older one ended or
    /// rolled back can go. A READ COMMITTED transaction that holds no snapshot keeps nothing back, however old it is.
    pub fn oldest(&self) -> u64 {
        let mut snapshots = Vec::new();
        for i in 0..self.active.len() {
            let mine = &self.active[i];
            if !mine.failed && (mine.repeatable || mine.held) {
                snapshots.push(waited_for(&self.status, &mine.snapshot));
            }
        }
        horizon(&snapshots, self.status.len() as u64)
    }

    /// Cleans only these rows, as `vacuum` does, and gives how many versions went. An id may come twice or be
    /// unknown. A row without versions stays in the list until `drop_empty`, since taking it out moves all after it.
    pub fn vacuum_rows(&mut self, table: usize, ids: &[u64]) -> usize {
        if table >= self.tables.len() {
            return 0;
        }
        let oldest = self.oldest();
        let mut gone = 0;
        'rows: for i in 0..ids.len() {
            let more = vacuum_row(&self.status, oldest, ids[i], &mut self.tables[table]);
            gone = add_counts(gone, more);
        }
        gone
    }

    /// Takes out the rows of a table that have no version left, and gives how many rows remain.
    pub fn drop_empty(&mut self, table: usize) -> usize {
        if table >= self.tables.len() {
            return 0;
        }
        let records = mem::take(&mut self.tables[table].records);
        self.tables[table].records.reserve(records.len());
        'records: for chain in records {
            if chain.versions.len() > 0 {
                self.tables[table].records.push(chain);
            }
        }
        self.tables[table].records.len()
    }

    /// Frees what no running or later transaction can see, and gives how many versions went.
    pub fn vacuum(&mut self) -> usize {
        let oldest = self.oldest();
        let mut gone = 0;
        'tables: for t in 0..self.tables.len() {
            let more = vacuum_table(&self.status, oldest, &mut self.tables[t]);
            gone = add_counts(gone, more);
        }
        gone
    }

    /// How many row versions are stored, dead ones too.
    pub fn stored(&self) -> usize {
        let mut count = 0;
        for t in 0..self.tables.len() {
            for i in 0..self.tables[t].records.len() {
                count = add_counts(count, self.tables[t].records[i].versions.len());
            }
        }
        count
    }

    pub fn tables(&self) -> usize {
        self.tables.len()
    }

    /// Whether these two rows differ in a unique key.
    pub fn moves_key(&self, table: usize, old: &[Value], new: &[Value]) -> bool {
        if table >= self.tables.len() {
            return false;
        }
        let indexes = &self.tables[table].indexes;
        for i in 0..indexes.len() {
            let columns = &indexes[i].columns;
            if indexes[i].unique && compare_rows(&project(old, columns), &project(new, columns)) != 1 {
                return true;
            }
        }
        false
    }

    pub fn has_unique(&self, table: usize) -> bool {
        if table >= self.tables.len() {
            return false;
        }
        let indexes = &self.tables[table].indexes;
        for i in 0..indexes.len() {
            if indexes[i].unique {
                return true;
            }
        }
        false
    }

    /// How many rows a table holds, whoever sees them. A deleted row counts until a vacuum takes it out.
    ///
    /// `None` if there is no such table. It costs the same for a table of any size.
    pub fn rows_stored(&self, table: usize) -> Option<usize> {
        if table >= self.tables.len() {
            return None;
        }
        Some(self.tables[table].records.len())
    }

    /// How many entries an index has: for each row, one for every key that its stored versions have.
    /// If it was built in parts and a VACUUM came between two of them, it also has the keys of what went then.
    /// No answer has a row for such a key, and a new start leaves them out.
    ///
    /// `None` if there is no such table or index.
    pub fn entries_in(&self, table: usize, index: usize) -> Option<usize> {
        if table >= self.tables.len() || index >= self.tables[table].indexes.len() {
            return None;
        }
        Some(self.tables[table].indexes[index].tree.len())
    }

    // ---- Tables and indexes, which commit by themselves

    pub fn create_table(&mut self, columns: usize) -> Option<usize> {
        let mut ops = Vec::new();
        ops.push(Op::AddTable(columns));
        let payload = encode_ops(&ops)?;
        if !self.append(&payload) {
            return None;
        }
        self.tables.push(Table { columns, next_id: 1, records: Vec::new(), indexes: Vec::new() });
        Some(self.tables.len() - 1)
    }

    /// Builds an index over every version, so older snapshots can use it too.
    pub fn create_index(&mut self, table: usize, columns: Vec<usize>, unique: bool) -> Outcome {
        if table >= self.tables.len() || columns.len() == 0 {
            return Outcome::BadInput;
        }
        for i in 0..columns.len() {
            if columns[i] >= self.tables[table].columns {
                return Outcome::BadInput;
            }
        }
        // No transaction owns this lock, so nothing is left to release.
        match try_lock(&mut self.locks, 0, table as u64, BUILDING) {
            None => release_all(&mut self.locks, 0),
            Some(holder) => return Outcome::Blocked(holder),
        }
        let mut tree = Index::new();
        let mut ops = Vec::new();
        if unique && !fill_unique(&self.status, &self.tables[table].records, &columns, &mut tree) {
            return Outcome::Duplicate;
        }
        fill(&self.tables[table].records, &columns, &mut tree);
        let mut logged = Vec::new();
        logged.extend_from_slice(&columns);
        ops.push(Op::AddIndex(table, unique, logged));
        match encode_ops(&ops) {
            Some(payload) => {
                if !self.append(&payload) {
                    return Outcome::BadInput;
                }
            }
            None => return Outcome::BadInput,
        }
        self.tables[table].indexes.push(Keyed { columns, unique, tree });
        Outcome::Done
    }

    // ---- An index that is built in parts, so that others run in between

    /// Whether the transaction can go on, has changed nothing and has no mark. Then it has nothing to take back.
    fn is_idle(&self, at: usize) -> bool {
        !self.is_failed(at) && !self.active[at].marked && self.active[at].ops.len() == 0
    }

    fn has_columns(&self, table: usize, columns: &[usize]) -> bool {
        if table >= self.tables.len() || columns.len() == 0 {
            return false;
        }
        for i in 0..columns.len() {
            if columns[i] >= self.tables[table].columns {
                return false;
            }
        }
        true
    }

    /// Whether the draft's transaction still keeps the table as it is.
    fn may_go_on(&self, draft: &Draft) -> bool {
        let Some(at) = active_at(&self.active, draft.xid) else {
            return false;
        };
        self.is_idle(at)
            && self.has_columns(draft.table, &draft.columns)
            && has_lock(&self.locks, draft.xid, draft.table as u64, BUILDING)
    }

    /// Begins an index. From here until the transaction ends, nobody can write to the table, and everybody can read it.
    ///
    /// The transaction must have changed nothing and have no mark, so give each index one of its own.
    /// `create_index` builds an index in one step, and needs no transaction.
    pub fn start_index(&mut self, xid: u64, table: usize, columns: Vec<usize>, unique: bool) -> Result<Draft, Outcome> {
        let Some(at) = active_at(&self.active, xid) else {
            return Err(Outcome::NoTransaction);
        };
        if self.is_failed(at) {
            return Err(Outcome::NoTransaction);
        }
        if !self.is_idle(at) || !self.has_columns(table, &columns) {
            return Err(Outcome::BadInput);
        }
        forget_waits(&mut self.waits, xid);
        match try_lock(&mut self.locks, xid, table as u64, BUILDING) {
            None => {
                let stage = if unique { Stage::Live } else { Stage::Every };
                Ok(Draft { xid, table, columns, unique, tree: Index::new(), stage, next: 0 })
            }
            Some(holder) => Err(self.wait(at, xid, holder)),
        }
    }

    /// Takes the next `count` rows into the draft. A unique index goes through the table twice.
    pub fn grow_index(&self, draft: &mut Draft, count: usize) -> Growth {
        if !self.may_go_on(draft) {
            return Growth::Ended;
        }
        let records = &self.tables[draft.table].records;
        let from = position(records, draft.next);
        let until = if records.len() - from <= count { records.len() } else { from + count };
        match draft.stage {
            Stage::Live => {
                if !fill_unique(&self.status, &records[from..until], &draft.columns, &mut draft.tree) {
                    draft.stage = Stage::Refused;
                    return Growth::Twice;
                }
            }
            Stage::Every => fill(&records[from..until], &draft.columns, &mut draft.tree),
            Stage::Full => return Growth::Complete,
            Stage::Refused => return Growth::Twice,
        }
        if until < records.len() {
            draft.next = records[until].id;
            return Growth::More;
        }
        draft.next = 0;
        if draft.stage == Stage::Live {
            draft.stage = Stage::Every;
            return Growth::More;
        }
        draft.stage = Stage::Full;
        Growth::Complete
    }

    /// Adds a full draft to its table as the last index. It has to be a draft of this database.
    pub fn finish_index(&mut self, draft: Draft) -> Outcome {
        if draft.stage != Stage::Full || !self.may_go_on(&draft) {
            return Outcome::BadInput;
        }
        let table = draft.table;
        let mut logged = Vec::new();
        logged.extend_from_slice(&draft.columns);
        let mut ops = Vec::new();
        ops.push(Op::AddIndex(table, draft.unique, logged));
        match encode_ops(&ops) {
            Some(payload) => {
                if !self.append(&payload) {
                    return Outcome::BadInput;
                }
            }
            None => return Outcome::BadInput,
        }
        self.tables[table].indexes.push(Keyed { columns: draft.columns, unique: draft.unique, tree: draft.tree });
        Outcome::Done
    }

    /// Takes the last index of a table away, so the others keep their numbers.
    ///
    /// The next index gets the number that is free now. A plan that names it from before is out of date.
    ///
    /// The log gets an entry that LemmaDB 0.1.0 can't read. It would take that for damage and cut the log off there, with
    /// every commit behind it. So whoever keeps the log in a file has to give that a newer form first, which 0.1.0
    /// refuses to open.
    pub fn drop_last_index(&mut self, table: usize) -> Outcome {
        if table >= self.tables.len() || self.tables[table].indexes.len() == 0 {
            return Outcome::BadInput;
        }
        let mut ops = Vec::new();
        ops.push(Op::DropIndex(table));
        match encode_ops(&ops) {
            Some(payload) => {
                if !self.append(&payload) {
                    return Outcome::BadInput;
                }
            }
            None => return Outcome::BadInput,
        }
        let _dropped = self.tables[table].indexes.pop();
        Outcome::Done
    }

    // ---- Recovery

    /// The database that a log describes, and how much of the log is good. `hand_over` gives that part again.
    ///
    /// It keeps one version of each row, made by transaction 1, which stands for everyone before.
    pub fn recover(log: &[u8]) -> (Db, usize) {
        let (payloads, _good) = crate::lemma_wal::recover(log);
        let mut db = Db::new();
        db.status.push(COMMITTED);
        // The rows of each table. They only go into it once the log has ended.
        let mut rows: Vec<BTreeMap<u64, Vec<Value>>> = Vec::new();
        'frames: for i in 0..payloads.len() {
            let Some(ops) = decode_ops(&payloads[i]) else {
                break 'frames;
            };
            if !can_apply_all(&db.tables, &ops) || !db.append(&payloads[i]) {
                break 'frames;
            }
            'ops: for op in ops {
                note(&mut db.tables, &mut rows, op);
            }
        }
        finish_all(&mut db.tables, rows);
        let good = db.log.len();
        (db, good)
    }
}

fn has_lock(locks: &[Held], owner: u64, object: u64, mode: u8) -> bool {
    for i in 0..locks.len() {
        if locks[i].owner == owner && locks[i].object == object && locks[i].mode == mode {
            return true;
        }
    }
    false
}

/// The live rows go in first, and two with one key are refused.
fn fill_unique(status: &[u8], records: &[Record], columns: &[usize], tree: &mut Index) -> bool {
    for i in 0..records.len() {
        for j in 0..records[i].versions.len() {
            let version = &records[i].versions[j];
            let key = project(&version.row, columns);
            if !has_null(&key) {
                if let Verdict::TooLate = holds_key(status, 0, version) {
                    let bytes = key_bytes(&key);
                    let others = ids_with(tree, &bytes);
                    if others.len() > 0 {
                        return false;
                    }
                    let _is_new = tree.insert(bytes, records[i].id);
                }
            }
        }
    }
    true
}

/// Sorted keys always go to the last page, which is several times faster than finding the page of each.
/// In a sorted tree the order they come in makes no difference to the result.
fn fill(records: &[Record], columns: &[usize], tree: &mut Index) {
    let mut entries = index_entries(records, columns);
    entries.sort_unstable_by(|a, b| compare_entries(a, b));
    'each: for entry in entries {
        let (key, id) = entry;
        let _is_new = tree.insert(key, id);
    }
}

/// The entries that an index on these columns has for these rows.
fn index_entries(records: &[Record], columns: &[usize]) -> Vec<(Vec<u8>, u64)> {
    let mut entries = Vec::with_capacity(records.len());
    for i in 0..records.len() {
        for j in 0..records[i].versions.len() {
            entries.push((key_bytes(&project(&records[i].versions[j].row, columns)), records[i].id));
        }
    }
    entries
}

/// The order of an index. `fill` is right with any order, and only fast with this one.
fn compare_entries(a: &(Vec<u8>, u64), b: &(Vec<u8>, u64)) -> Ordering {
    match compare_bytes(&a.0, &b.0) {
        0 => Ordering::Less,
        1 => a.1.cmp(&b.1),
        _ => Ordering::Greater,
    }
}

// ---- Replay

/// Whether each operation makes sense after those before it, so that a frame applies whole or not at all.
fn can_apply_all(tables: &[Table], ops: &[Op]) -> bool {
    // Only a table's own frame makes it, so the tables at the start are all that the others can name.
    for i in 0..ops.len() {
        if !can_apply(tables, &ops[i]) {
            return false;
        }
    }
    true
}

fn can_apply(tables: &[Table], op: &Op) -> bool {
    match op {
        Op::AddTable(_columns) => true,
        Op::AddIndex(table, _unique, columns) => {
            if *table >= tables.len() {
                return false;
            }
            for i in 0..columns.len() {
                if columns[i] >= tables[*table].columns {
                    return false;
                }
            }
            true
        }
        Op::Put(table, id, row) => {
            *table < tables.len() && row.len() == tables[*table].columns && *id > 0 && *id < u64::MAX
        }
        Op::Gone(table, _id) => *table < tables.len(),
        Op::DropIndex(table) => *table < tables.len(),
    }
}

/// Applies one operation. A row goes into its table's map, and an index stays empty for now.
fn note(tables: &mut Vec<Table>, rows: &mut Vec<BTreeMap<u64, Vec<Value>>>, op: Op) {
    match op {
        Op::AddTable(columns) => {
            tables.push(Table { columns, next_id: 1, records: Vec::new(), indexes: Vec::new() });
            rows.push(BTreeMap::new());
        }
        Op::AddIndex(table, unique, columns) => {
            if table < tables.len() {
                tables[table].indexes.push(Keyed { columns, unique, tree: Index::new() });
            }
        }
        Op::Put(table, id, row) => {
            if table < tables.len() {
                check_row(&row);
                let _before = rows[table].insert(id, row);
                if tables[table].next_id <= id && id < u64::MAX {
                    tables[table].next_id = id + 1;
                }
            }
        }
        Op::Gone(table, id) => {
            if table < tables.len() {
                let _before = rows[table].remove(&id);
            }
        }
        Op::DropIndex(table) => {
            if table < tables.len() {
                let _dropped = tables[table].indexes.pop();
            }
        }
    }
}

/// Puts the rows that a replay found into their tables.
fn finish_all(tables: &mut Vec<Table>, rows: Vec<BTreeMap<u64, Vec<Value>>>) {
    let mut t = 0;
    'tables: for found in rows {
        finish(&mut tables[t], found);
        t += 1;
    }
}

/// The same for one table, which then gets its indexes.
fn finish(table: &mut Table, rows: BTreeMap<u64, Vec<Value>>) {
    let records = records_of(rows);
    for i in 0..table.indexes.len() {
        let mut tree = Index::new();
        fill(&records, &table.indexes[i].columns, &mut tree);
        table.indexes[i].tree = tree;
    }
    table.records = records;
}

/// One version of each row, made by transaction 1.
fn records_of(rows: BTreeMap<u64, Vec<Value>>) -> Vec<Record> {
    let mut records = Vec::with_capacity(rows.len());
    'each: for pair in rows {
        let (id, row) = pair;
        let mut versions = Vec::with_capacity(1);
        versions.push(Version { xmin: 1, xmax: 0, row });
        records.push(Record { id, versions });
    }
    records
}
