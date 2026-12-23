// Generated from engine/lemma_core/src/rowlock.rt by engine/tools/generate.py. Change it there.

//! Row locks: who holds which row, and what a transaction gives back.
//!
//! They are in memory only. A crash ends every transaction, and with it what it held.

use crate::lemma_lock::{Held, release, release_all, try_lock};

/// PostgreSQL's four row locks. An UPDATE that keeps the row's key in every unique index takes `NoKeyUpdate`.
/// Any other UPDATE and every DELETE takes `Update`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum RowMode {
    KeyShare,
    Share,
    NoKeyUpdate,
    Update,
}

/// A row that a transaction has locked, and how many changes it had made by then.

pub struct Locked {
    pub table: usize,
    pub id: u64,
    pub mode: u8,
    pub before: usize,
}

/// The locks of a table are spread over this many lists by the row's id, since a transaction can hold many.
const WAYS: u64 = 1024;

/// These four of the table locks conflict with each other exactly as PostgreSQL's row locks do.
pub fn strength(mode: RowMode) -> u8 {
    match mode {
        RowMode::KeyShare => 1,
        RowMode::Share => 2,
        RowMode::NoKeyUpdate => 7,
        RowMode::Update => 8,
    }
}

fn way_of(id: u64) -> usize {
    (id % WAYS) as usize
}

/// Takes a lock on a row, or gives a transaction in the way. Also gives whether the lock is a new one.
pub fn try_row(all: &mut Vec<Vec<Vec<Held>>>, xid: u64, table: usize, id: u64, mode: u8) -> (Option<u64>, bool) {
    let way = way_of(id);
    'tables: while all.len() <= table {
        all.push(Vec::new());
    }
    let ways = &mut all[table];
    'ways: while ways.len() <= way {
        ways.push(Vec::new());
    }
    let held = &mut ways[way];
    let before = held.len();
    let blocker = try_lock(held, xid, id, mode);
    (blocker, held.len() > before)
}

fn free_row(all: &mut Vec<Vec<Vec<Held>>>, xid: u64, it: &Locked) {
    let way = way_of(it.id);
    if it.table < all.len() && way < all[it.table].len() {
        release(&mut all[it.table][way], xid, it.id, it.mode);
    }
}

/// Frees every row that a transaction has locked.
pub fn free_rows(all: &mut Vec<Vec<Vec<Held>>>, xid: u64, locked: &[Locked]) {
    'locked: for i in 0..locked.len() {
        let table = locked[i].table;
        let way = way_of(locked[i].id);
        if table < all.len() && way < all[table].len() {
            release_all(&mut all[table][way], xid);
        }
    }
}

/// Frees the rows that a transaction has locked since a mark, the newest first. A mark counts the changes
/// and the locks before it.
pub fn free_since(all: &mut Vec<Vec<Vec<Held>>>, xid: u64, locked: &mut Vec<Locked>, mark: u64) {
    'locked: while locked.len() > 0 {
        let last = locked.len() - 1;
        if (last as u64) < mark && (locked[last].before as u64) < mark - last as u64 {
            return;
        }
        let it = locked.remove(last);
        free_row(all, xid, &it);
    }
}
