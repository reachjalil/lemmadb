// Generated from engine/lemma_core/src/plan.rt by engine/tools/generate.py. Change it there.

//! Queries over one table: WHERE, ORDER BY and LIMIT, through an index if one fits.
//!
//! The choice of an index changes the time and never the answer, which the contract of `query` says.

use super::heap::{find, seen_version};
use super::{Db, Keyed, has_null, key_bytes, project, same_bytes};
use crate::lemma_exec::{Pred, eval, filter, top_k};
use crate::lemma_row::{Value, copy_row, copy_value};

/// SQL's `=` among the operators of `Pred::Compare`.
const EQUALS: u8 = 0;

/// The most rows for which `query` tries the start of an index first.
const SHORT: usize = 4096;

/// The value that a column has to equal in every row that meets the condition, if the condition has one.
fn pinned(pred: &Pred, column: usize) -> Option<Value> {
    match pred {
        Pred::Compare(at, op, value) => {
            if *at == column && *op == EQUALS {
                Some(copy_value(value))
            } else {
                None
            }
        }
        Pred::And(left, right) => match pinned(left, column) {
            Some(value) => Some(value),
            None => pinned(right, column),
        },
        _ => None,
    }
}

/// The key to look up in an index on these columns. An index helps only if each column is pinned.
fn key_for(pred: &Pred, columns: &[usize]) -> Option<Vec<Value>> {
    let mut key = Vec::new();
    for i in 0..columns.len() {
        match pinned(pred, columns[i]) {
            Some(value) => key.push(value),
            None => return None,
        }
    }
    Some(key)
}

/// The first index that fits, with its key.
fn choose(db: &Db, table: usize, pred: &Pred) -> Option<(usize, Vec<Value>)> {
    if table >= db.tables.len() {
        return None;
    }
    let indexes = &db.tables[table].indexes;
    for i in 0..indexes.len() {
        if let Some(key) = key_for(pred, &indexes[i].columns) {
            return Some((i, key));
        }
    }
    None
}

fn without_ids(rows: Vec<(u64, Vec<Value>)>) -> Vec<Vec<Value>> {
    let mut out = Vec::new();
    'each: for pair in rows {
        let (_id, row) = pair;
        out.push(row);
    }
    out
}

/// The first index on this column alone. Its order is the order of the column, and then of the ids.
fn index_on(indexes: &[Keyed], column: usize) -> Option<usize> {
    for i in 0..indexes.len() {
        if indexes[i].columns.len() == 1 && indexes[i].columns[0] == column {
            return Some(i);
        }
    }
    None
}

/// The first rows in the order of an index, if its first `4 * limit + 64` entries are enough to know them.
///
/// Where the rows that meet the condition are rare, this gives up soon and the whole table is read. So it
/// can't go through an index for long to find little.
fn early(db: &Db, at: usize, table: usize, keyed: &Keyed, pred: &Pred, limit: usize) -> Option<Vec<Vec<Value>>> {
    let most = limit * 4 + 64;
    let snapshot = db.snapshot_of(at);
    let records = &db.tables[table].records;
    let entries = keyed.tree.first(most);
    let mut rows = Vec::new();
    for i in 0..entries.len() {
        if rows.len() >= limit {
            return Some(rows);
        }
        if let Some(place) = find(records, entries[i].1) {
            let versions = &records[place].versions;
            if let Some(seen) = seen_version(&db.status, &snapshot, versions) {
                let row = &versions[seen].row;
                // A version that nobody sees any more can have another key.
                if same_bytes(&key_bytes(&project(row, &keyed.columns)), &entries[i].0) && eval(pred, row) == 1 {
                    rows.push(copy_row(row));
                }
            }
        }
    }
    if rows.len() >= limit || keyed.tree.len() <= most { Some(rows) } else { None }
}

/// `early`, if the order is one that an index has. Where no index fits the condition, what it gives is the
/// answer of `query`.
fn try_early(
    db: &Db,
    xid: u64,
    table: usize,
    pred: &Pred,
    column: usize,
    desc: bool,
    limit: usize,
) -> Option<Vec<Vec<Value>>> {
    let at = db.reader(xid, table)?;
    if desc || limit > SHORT {
        return None;
    }
    let indexes = &db.tables[table].indexes;
    let index = index_on(indexes, column)?;
    early(db, at, table, &indexes[index], pred, limit)
}

/// The rows that a transaction sees and that meet the condition, with their ids and in the order of them.
/// `None` if it isn't running or there is no such table.
pub fn matching(db: &Db, xid: u64, table: usize, pred: &Pred) -> Option<Vec<(u64, Vec<Value>)>> {
    let rows = match choose(db, table, pred) {
        Some((index, key)) => db.index_scan(xid, table, index, &key)?,
        None => db.scan(xid, table)?,
    };
    let mut kept = Vec::new();
    for pair in rows {
        if eval(pred, &pair.1) == 1 {
            kept.push(pair);
        }
    }
    Some(kept)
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
    let rows = match choose(db, table, pred) {
        Some((index, key)) => db.index_scan(xid, table, index, &key)?,
        None => match try_early(db, xid, table, pred, column, desc, limit) {
            Some(first) => return Some(first),
            None => db.scan(xid, table)?,
        },
    };
    Some(top_k(filter(without_ids(rows), pred), column, desc, limit))
}

/// Whether `query` stops early in an index on the ORDER BY column, for EXPLAIN.
pub fn stops_early(db: &Db, xid: u64, table: usize, pred: &Pred, column: usize, desc: bool, limit: usize) -> bool {
    if choose(db, table, pred).is_some() {
        return false;
    }
    try_early(db, xid, table, pred, column, desc, limit).is_some()
}

/// The index that `query` uses to find the rows, for EXPLAIN.
pub fn uses_index(db: &Db, table: usize, pred: &Pred) -> Option<usize> {
    match choose(db, table, pred) {
        Some((index, key)) => {
            if has_null(&key) {
                None
            } else {
                Some(index)
            }
        }
        None => None,
    }
}
