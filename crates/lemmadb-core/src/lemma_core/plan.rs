// Generated from engine/lemma_core/src/plan.rt by engine/tools/generate.py. Change it there.

//! Queries over one table: WHERE, ORDER BY and LIMIT, through an index if one helps.
//!
//! The choice changes how much is read and never the answer, which the contracts of `matching` and
//! `query` say. Whatever an index gives, the condition is looked at again on the row itself.

use super::heap::{Record, find, position, seen_version};
use super::{Db, Keyed, add_counts, key_bytes, project, same_bytes};
use crate::lemma_exec::{Pred, eval, top_k};
use crate::lemma_index::compare_bytes;
use crate::lemma_row::{Value, check_row, copy_row};
use core::slice::from_ref;

/// The operators of `Pred::Compare` that an index helps with. The other one is `<>`.
const EQUAL: u8 = 0;
const LESS: u8 = 2;
const AT_MOST: u8 = 3;
const GREATER: u8 = 4;
const AT_LEAST: u8 = 5;

/// NULL in a key. Every other value starts with a lower byte.
const NULL: u8 = 255;

/// The most rows for which `query` tries an index that has their order.
const SHORT: usize = 4096;

/// How many entries more than LIMIT the first try reads.
const SPARE: usize = 8;

/// How many ids of an index are worth looking up in a table with so many rows.
///
/// Looking up an id costs several times as much as passing a row in a full scan.
fn worth(records: usize) -> usize {
    records / 32 + 64
}

/// How many entries of an index with the right order `query` reads at most in one try.
///
/// All tries together read at most 4/3 of this. Where they find too little that is lost, since the full scan
/// has to follow.
fn worth_trying(records: usize) -> usize {
    records / 128 + 64
}

/// Reads the constants of a condition once and changes nothing. As with `check_row`, a proof can't see
/// their ranges otherwise.
fn check_pred(pred: &Pred) {
    match pred {
        Pred::Compare(_, _, value) => check_row(from_ref(value)),
        Pred::And(left, right) | Pred::Or(left, right) => {
            check_pred(left);
            check_pred(right);
        }
        Pred::Not(inner) => check_pred(inner),
        Pred::IsNull(_) => {}
    }
}

// ---- What a condition says of the keys of an index

fn is_null(value: &Value) -> bool {
    match value {
        Value::Null => true,
        _ => false,
    }
}

/// The key bytes of a column that has the same value in every row that meets the condition.
fn fixed(pred: &Pred, column: usize) -> Option<Vec<u8>> {
    match pred {
        Pred::IsNull(at) => {
            if *at == column {
                Some(key_bytes(from_ref(&Value::Null)))
            } else {
                None
            }
        }
        Pred::Compare(at, op, value) => {
            if *at == column && *op == EQUAL && !is_null(value) {
                Some(key_bytes(from_ref(value)))
            } else {
                None
            }
        }
        Pred::And(left, right) => match fixed(left, column) {
            Some(bytes) => Some(bytes),
            None => fixed(right, column),
        },
        _ => None,
    }
}

/// With more of these than columns follow, the bytes come after every key that starts with `bytes`.
fn with_nulls(bytes: Vec<u8>, count: usize) -> Vec<u8> {
    let mut out = bytes;
    for _i in 0..count {
        out.push(NULL);
    }
    out
}

fn larger(a: Vec<u8>, b: Vec<u8>) -> Vec<u8> {
    if compare_bytes(&a, &b) == 0 { b } else { a }
}

fn smaller(a: Vec<u8>, b: Vec<u8>) -> Vec<u8> {
    if compare_bytes(&b, &a) == 0 { b } else { a }
}

/// In a row that meets the condition, the key from this column on is never before these bytes. `after` is
/// how many columns the index has after it.
fn floor(pred: &Pred, column: usize, after: usize) -> Vec<u8> {
    match pred {
        Pred::Compare(at, op, value) => {
            if *at != column {
                return Vec::new();
            }
            match *op {
                GREATER => with_nulls(key_bytes(from_ref(value)), after + 1),
                AT_LEAST => key_bytes(from_ref(value)),
                _ => Vec::new(),
            }
        }
        Pred::And(left, right) => larger(floor(left, column, after), floor(right, column, after)),
        _ => Vec::new(),
    }
}

/// .. and always before these. A comparison is never true of a NULL, nor with one.
fn ceiling(pred: &Pred, column: usize, after: usize) -> Vec<u8> {
    match pred {
        Pred::Compare(at, op, value) => {
            if *at != column {
                return with_nulls(Vec::new(), after + 2);
            }
            if is_null(value) {
                return Vec::new();
            }
            match *op {
                LESS => key_bytes(from_ref(value)),
                AT_MOST => with_nulls(key_bytes(from_ref(value)), after + 1),
                _ => with_nulls(Vec::new(), 1),
            }
        }
        Pred::Not(inner) => with_nulls(Vec::new(), if is_null_test(inner, column) { 1 } else { after + 2 }),
        Pred::And(left, right) => smaller(ceiling(left, column, after), ceiling(right, column, after)),
        _ => with_nulls(Vec::new(), after + 2),
    }
}

fn is_null_test(pred: &Pred, column: usize) -> bool {
    match pred {
        Pred::IsNull(at) => *at == column,
        _ => false,
    }
}

fn joined(front: &[u8], back: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(front);
    out.extend_from_slice(back);
    out
}

/// Every row that meets the condition has its key in this index from the first bytes on, and before the second.
/// The leading columns that the condition fixes give the start of both.
fn bounds(pred: &Pred, columns: &[usize]) -> (Vec<u8>, Vec<u8>) {
    let mut front = Vec::new();
    for i in 0..columns.len() {
        match fixed(pred, columns[i]) {
            Some(bytes) => front.extend_from_slice(&bytes),
            None => {
                let after = columns.len() - i - 1;
                let low = floor(pred, columns[i], after);
                let high = ceiling(pred, columns[i], after);
                return (joined(&front, &low), joined(&front, &high));
            }
        }
    }
    let high = joined(&front, &[NULL]);
    (front, high)
}

/// Whether the bounds leave out anything at all.
fn narrows(low: &[u8], high: &[u8], columns: usize) -> bool {
    low.len() > 0 || !same_bytes(high, &with_nulls(Vec::new(), columns + 1))
}

// ---- Rows by id

/// The ids that the condition leaves of an index, for the index where they are the fewest, if they are fewer
/// than `most`. Also how many entries it has read.
fn fewest(indexes: &[Keyed], pred: &Pred, most: usize) -> (Option<(usize, Vec<u64>)>, usize) {
    let mut best = None;
    let mut fewer = most;
    let mut reads: usize = 0;
    for i in 0..indexes.len() {
        let (low, high) = bounds(pred, &indexes[i].columns);
        if narrows(&low, &high, indexes[i].columns.len()) {
            let ids = indexes[i].tree.range(&low, Some(&high), fewer);
            reads = add_counts(reads, ids.len());
            if ids.len() < fewer {
                fewer = ids.len();
                best = Some((i, ids));
            }
        }
    }
    (best, reads)
}

/// In order, and each once. A row can have several versions in an index.
fn rising(ids: Vec<u64>) -> Vec<u64> {
    let mut sorted = ids;
    sorted.sort_unstable();
    let mut out: Vec<u64> = Vec::new();
    for i in 0..sorted.len() {
        if i == 0 || sorted[i - 1] != sorted[i] {
            out.push(sorted[i]);
        }
    }
    out
}

/// The rows with these ids that meet the condition.
fn rows_by(db: &Db, at: usize, table: usize, pred: &Pred, ids: &[u64]) -> Vec<(u64, Vec<Value>)> {
    let snapshot = db.snapshot_of(at);
    let records = &db.tables[table].records;
    let mut rows = Vec::new();
    for i in 0..ids.len() {
        if let Some(place) = find(records, ids[i]) {
            let versions = &records[place].versions;
            if let Some(seen) = seen_version(&db.status, &snapshot, versions) {
                if eval(pred, &versions[seen].row) == 1 {
                    rows.push((ids[i], copy_row(&versions[seen].row)));
                }
            }
        }
    }
    rows
}

/// The rows of these records that the transaction sees and that meet the condition.
fn rows_in(db: &Db, at: usize, pred: &Pred, records: &[Record]) -> Vec<(u64, Vec<Value>)> {
    let snapshot = db.snapshot_of(at);
    let mut rows = Vec::new();
    for i in 0..records.len() {
        if let Some(seen) = seen_version(&db.status, &snapshot, &records[i].versions) {
            if eval(pred, &records[i].versions[seen].row) == 1 {
                rows.push((records[i].id, copy_row(&records[i].versions[seen].row)));
            }
        }
    }
    rows
}

/// The same from the whole table.
fn rows_all(db: &Db, at: usize, table: usize, pred: &Pred) -> Vec<(u64, Vec<Value>)> {
    rows_in(db, at, pred, &db.tables[table].records)
}

/// The rows that meet the condition, by id, and how much was read: index entries, and rows looked at.
fn rows_met(db: &Db, at: usize, table: usize, pred: &Pred) -> (Vec<(u64, Vec<Value>)>, usize) {
    let from = &db.tables[table];
    let (few, reads) = fewest(&from.indexes, pred, worth(from.records.len()));
    match few {
        Some((_, ids)) => {
            let ids = rising(ids);
            (rows_by(db, at, table, pred, &ids), add_counts(reads, ids.len()))
        }
        None => (rows_all(db, at, table, pred), add_counts(reads, from.records.len())),
    }
}

/// The rows that a transaction sees and that meet the condition, with their ids and in the order of them.
/// `None` if it isn't running or there is no such table.
pub fn matching(db: &Db, xid: u64, table: usize, pred: &Pred) -> Option<Vec<(u64, Vec<Value>)>> {
    let at = db.reader(xid, table)?;
    check_pred(pred);
    // Only of a table that is looked at does a proof see what every table keeps.
    let _from = &db.tables[table];
    let (rows, _reads) = rows_met(db, at, table, pred);
    Some(rows)
}

// ---- A table in parts

/// How many of these records have `most` versions together, and one at least if there is one. A record can have
/// many versions, so it's them that a part has to count.
fn records_in(records: &[Record], most: usize) -> usize {
    let mut left = most;
    for i in 0..records.len() {
        let count = records[i].versions.len();
        if count >= left {
            return i + 1;
        }
        left -= count;
    }
    records.len()
}

/// A part of what `matching` gives, so that a large table needn't be read at once: the rows whose ids are at least
/// `from`, until it has looked at `most` versions. Also the id where the next part begins, or None after the last.
/// If an index leaves few rows, the first part has them all.
pub fn part(
    db: &Db,
    xid: u64,
    table: usize,
    pred: &Pred,
    from: u64,
    most: usize,
) -> Option<(Vec<(u64, Vec<Value>)>, Option<u64>)> {
    let at = db.reader(xid, table)?;
    check_pred(pred);
    let here = &db.tables[table];
    if from == 0 && fewest(&here.indexes, pred, worth(here.records.len())).0.is_some() {
        return Some((rows_met(db, at, table, pred).0, None));
    }
    let start = position(&here.records, from);
    let left = &here.records[start..here.records.len()];
    let count = records_in(left, most);
    let next = if count < left.len() { Some(left[count].id) } else { None };
    Some((rows_in(db, at, pred, &left[0..count]), next))
}

// ---- The same without copies: the rows are lent, so nothing can change the database while somebody has them.

/// What `rows_in` gives, lent
fn lent_in<'a>(db: &'a Db, at: usize, pred: &Pred, records: &'a [Record]) -> Vec<(u64, &'a Vec<Value>)> {
    let snapshot = db.snapshot_of(at);
    let mut rows = Vec::new();
    for i in 0..records.len() {
        if let Some(seen) = seen_version(&db.status, &snapshot, &records[i].versions) {
            if eval(pred, &records[i].versions[seen].row) == 1 {
                rows.push((records[i].id, &records[i].versions[seen].row));
            }
        }
    }
    rows
}

/// What `rows_by` gives, lent
fn lent_by<'a>(db: &'a Db, at: usize, table: usize, pred: &Pred, ids: &[u64]) -> Vec<(u64, &'a Vec<Value>)> {
    let snapshot = db.snapshot_of(at);
    let records = &db.tables[table].records;
    let mut rows = Vec::new();
    for i in 0..ids.len() {
        if let Some(place) = find(records, ids[i]) {
            let versions = &records[place].versions;
            if let Some(seen) = seen_version(&db.status, &snapshot, versions) {
                if eval(pred, &versions[seen].row) == 1 {
                    rows.push((ids[i], &versions[seen].row));
                }
            }
        }
    }
    rows
}

/// The rows of `rows_met`, lent
fn lent_met<'a>(db: &'a Db, at: usize, table: usize, pred: &Pred) -> Vec<(u64, &'a Vec<Value>)> {
    let from = &db.tables[table];
    let (few, _reads) = fewest(&from.indexes, pred, worth(from.records.len()));
    match few {
        Some((_, ids)) => {
            let ids = rising(ids);
            lent_by(db, at, table, pred, &ids)
        }
        None => lent_in(db, at, pred, &from.records),
    }
}

/// What `matching` gives, lent
pub fn matching_lent<'a>(db: &'a Db, xid: u64, table: usize, pred: &Pred) -> Option<Vec<(u64, &'a Vec<Value>)>> {
    let at = db.reader(xid, table)?;
    check_pred(pred);
    // Only of a table that is looked at does a proof see what every table keeps.
    let _from = &db.tables[table];
    let rows = lent_met(db, at, table, pred);
    Some(rows)
}

/// What `part` gives, lent
pub fn part_lent<'a>(
    db: &'a Db,
    xid: u64,
    table: usize,
    pred: &Pred,
    from: u64,
    most: usize,
) -> Option<(Vec<(u64, &'a Vec<Value>)>, Option<u64>)> {
    let at = db.reader(xid, table)?;
    check_pred(pred);
    let here = &db.tables[table];
    if from == 0 && fewest(&here.indexes, pred, worth(here.records.len())).0.is_some() {
        return Some((lent_met(db, at, table, pred), None));
    }
    let start = position(&here.records, from);
    let left = &here.records[start..here.records.len()];
    let count = records_in(left, most);
    let next = if count < left.len() { Some(left[count].id) } else { None };
    Some((lent_in(db, at, pred, &left[0..count]), next))
}

// ---- Rows in the order of an index

/// Whether the rows that meet the condition are in the index in the order of this column: it is the last
/// column of the index, and the condition fixes each one before it.
fn in_order(pred: &Pred, columns: &[usize], column: usize) -> bool {
    for i in 0..columns.len() {
        if i + 1 == columns.len() {
            return columns[i] == column;
        }
        if fixed(pred, columns[i]).is_none() {
            return false;
        }
    }
    false
}

/// Of the indexes that have the order of the column, the one on the most columns. The condition says what all the
/// others are, and each of them leaves fewer entries to read.
fn index_for(indexes: &[Keyed], pred: &Pred, column: usize) -> Option<usize> {
    let mut best = None;
    let mut width = 0;
    for i in 0..indexes.len() {
        let columns = &indexes[i].columns;
        if columns.len() > width && in_order(pred, columns, column) {
            best = Some(i);
            width = columns.len();
        }
    }
    best
}

/// How many of the first entries have the key of the very first.
fn ties(entries: &[(Vec<u8>, u64)]) -> usize {
    for i in 0..entries.len() {
        if !same_bytes(&entries[i].0, &entries[0].0) {
            return i;
        }
    }
    entries.len()
}

/// The rows of the entries from place `from` on, in the same order. A row counts at the entry that has its
/// key, since an older version can have left others.
fn walk(
    db: &Db,
    at: usize,
    table: usize,
    columns: &[usize],
    pred: &Pred,
    entries: &[(Vec<u8>, u64)],
    from: usize,
) -> Vec<Vec<Value>> {
    let snapshot = db.snapshot_of(at);
    let records = &db.tables[table].records;
    let mut rows = Vec::new();
    for i in from..entries.len() {
        if let Some(place) = find(records, entries[i].1) {
            let versions = &records[place].versions;
            if let Some(seen) = seen_version(&db.status, &snapshot, versions) {
                let row = &versions[seen].row;
                if same_bytes(&key_bytes(&project(row, columns)), &entries[i].0) && eval(pred, row) == 1 {
                    rows.push(copy_row(row));
                }
            }
        }
    }
    rows
}

/// The first rows in the order of an index, from at most `most` entries of it, if these are enough to know them.
/// Also how much was read.
///
/// A descending order reads the last entries. Rows that tie have to come by rising ids, and the first of the
/// entries may have others before it with the same key. So unless these are all, that key doesn't count.
fn page(
    db: &Db,
    at: usize,
    table: usize,
    index: usize,
    pred: &Pred,
    column: usize,
    desc: bool,
    limit: usize,
    most: usize,
) -> (Option<Vec<Vec<Value>>>, usize) {
    let keyed = &db.tables[table].indexes[index];
    let (low, high) = bounds(pred, &keyed.columns);
    let entries = if desc { keyed.tree.last_in(&low, &high, most) } else { keyed.tree.first_in(&low, &high, most) };
    let whole = entries.len() < most;
    let from = if desc && !whole { ties(&entries) } else { 0 };
    let rows = walk(db, at, table, &keyed.columns, pred, &entries, from);
    let reads = add_counts(entries.len(), entries.len() - from);
    if whole || rows.len() >= limit { (Some(top_k(rows, column, desc, limit)), reads) } else { (None, reads) }
}

/// Reads a little of an index that has the order of the column, and then four times as much, until it has the
/// answer or it isn't worth more. As much is spent on ids that a condition leaves of any index. If these turn out
/// to be few, it gives them, and all rows that meet the condition are among them.
fn tries(
    db: &Db,
    at: usize,
    table: usize,
    pred: &Pred,
    column: usize,
    desc: bool,
    limit: usize,
) -> (Option<Vec<Vec<Value>>>, Option<Vec<u64>>, usize) {
    let from = &db.tables[table];
    if limit > SHORT {
        return (None, None, 0);
    }
    let index = match index_for(&from.indexes, pred, column) {
        Some(index) => index,
        None => return (None, None, 0),
    };
    let enough = worth_trying(from.records.len());
    let mut reads: usize = 0;
    let mut most = limit + SPARE;
    'more: while most < enough {
        let (few, read) = fewest(&from.indexes, pred, most);
        reads = add_counts(reads, read);
        if let Some((_, ids)) = few {
            return (None, Some(ids), reads);
        }
        let (rows, read) = page(db, at, table, index, pred, column, desc, limit, most);
        reads = add_counts(reads, read);
        if let Some(rows) = rows {
            return (Some(rows), None, reads);
        }
        most *= 4;
    }
    (None, None, reads)
}

// ---- Queries

fn without_ids(rows: Vec<(u64, Vec<Value>)>) -> Vec<Vec<Value>> {
    let mut out = Vec::new();
    'each: for pair in rows {
        let (_id, row) = pair;
        out.push(row);
    }
    out
}

/// The rows that a transaction sees and that meet the condition, in order, and at most `limit` of them.
/// Rows that tie keep the order of their ids.
pub fn query(
    db: &Db,
    xid: u64,
    table: usize,
    pred: &Pred,
    column: usize,
    desc: bool,
    limit: usize,
) -> Option<Vec<Vec<Value>>> {
    let (rows, _reads) = query_counted(db, xid, table, pred, column, desc, limit);
    rows
}

/// `query`, and how much it has read: the entries that it took from indexes, and the rows that it looked at.
/// Finding the place of each by halving comes on top, and isn't counted.
pub fn query_counted(
    db: &Db,
    xid: u64,
    table: usize,
    pred: &Pred,
    column: usize,
    desc: bool,
    limit: usize,
) -> (Option<Vec<Vec<Value>>>, usize) {
    let at = match db.reader(xid, table) {
        Some(at) => at,
        None => return (None, 0),
    };
    check_pred(pred);
    let _from = &db.tables[table];
    let (rows, ids, reads) = tries(db, at, table, pred, column, desc, limit);
    if let Some(rows) = rows {
        return (Some(rows), reads);
    }
    let (rows, read) = match ids {
        Some(ids) => {
            let ids = rising(ids);
            (rows_by(db, at, table, pred, &ids), ids.len())
        }
        None => rows_met(db, at, table, pred),
    };
    (Some(top_k(without_ids(rows), column, desc, limit)), add_counts(reads, read))
}

/// What `query` gives, if an index in the order of the column has it at its start, and else `None`. Then the
/// caller can read a large table in parts.
pub fn early(
    db: &Db,
    xid: u64,
    table: usize,
    pred: &Pred,
    column: usize,
    desc: bool,
    limit: usize,
) -> Option<Vec<Vec<Value>>> {
    match db.reader(xid, table) {
        Some(at) => tries(db, at, table, pred, column, desc, limit).0,
        None => None,
    }
}

/// Whether `query` reads the first rows from an index in the order of the ORDER BY column, for EXPLAIN.
pub fn stops_early(db: &Db, xid: u64, table: usize, pred: &Pred, column: usize, desc: bool, limit: usize) -> bool {
    match db.reader(xid, table) {
        Some(at) => tries(db, at, table, pred, column, desc, limit).0.is_some(),
        None => false,
    }
}

/// Where it doesn't: the index that leaves the fewest rows to look at, for EXPLAIN.
pub fn uses_index(db: &Db, table: usize, pred: &Pred) -> Option<usize> {
    if table >= db.tables.len() {
        return None;
    }
    let from = &db.tables[table];
    match fewest(&from.indexes, pred, worth(from.records.len())).0 {
        Some((index, _ids)) => Some(index),
        None => None,
    }
}
