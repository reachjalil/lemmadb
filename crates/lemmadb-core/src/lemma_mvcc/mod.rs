// Generated from engine/lemma_mvcc/src/lib.rt by engine/tools/generate.py. Change it there.

//! Snapshots, the visibility of row versions, and when a version is dead.
//!
//! `status[xid]` says how a transaction ended. A snapshot sees what had committed when
//! it was taken, and its own changes. `specs/Lemmas` proves what follows from these
//! definitions: a snapshot never changes, and cleanup removes nothing that one can see.

pub const RUNNING: u8 = 0;
pub const COMMITTED: u8 = 1;
pub const ABORTED: u8 = 2;

/// Ids from `next` on had not started when it was taken, and those in `running` had not
/// finished. `own` is the transaction that took it, or 0.

pub struct Snapshot {
    pub own: u64,
    pub next: u64,
    pub running: Vec<u64>,
}

/// An id past the end of `status` has not finished.
fn state(status: &[u8], xid: u64) -> u8 {
    if xid < status.len() as u64 {
        status[xid as usize]
    } else {
        RUNNING
    }
}

fn has(xid: u64, ids: &[u64]) -> bool {
    for &id in ids {
        if xid == id {
            return true;
        }
    }
    false
}

pub fn seen(status: &[u8], snap: &Snapshot, xid: u64) -> bool {
    if xid == 0 {
        return false;
    }
    if xid == snap.own {
        return true;
    }
    if xid >= snap.next || state(status, xid) != COMMITTED {
        return false;
    }
    !has(xid, &snap.running)
}

/// Whether the snapshot sees a version that `xmin` inserted and `xmax` deleted.
pub fn visible(status: &[u8], snap: &Snapshot, xmin: u64, xmax: u64) -> bool {
    if !seen(status, snap, xmin) {
        return false;
    }
    xmax == 0 || !seen(status, snap, xmax)
}

fn smaller(a: u64, b: u64) -> u64 {
    if a < b { a } else { b }
}

fn least(low: u64, ids: &[u64]) -> u64 {
    let mut found = low;
    for &id in ids {
        found = smaller(id, found);
    }
    found
}

/// The smallest of `low` and every id that the snapshot may treat as unfinished.
fn oldest(snap: &Snapshot, low: u64) -> u64 {
    let own = if snap.own == 0 { low } else { smaller(snap.own, low) };
    least(smaller(snap.next, own), &snap.running)
}

/// The first id that some live snapshot may still treat as unfinished. `next` is the next
/// id to be given out.
pub fn horizon(snaps: &[Snapshot], next: u64) -> u64 {
    let mut low = next;
    let mut i = 0;
    while i < snaps.len() {
        low = oldest(&snaps[i], low);
        i += 1;
    }
    low
}

/// Whether no live or later snapshot can see the version, so that cleanup may remove it.
/// `horizon` covers the live snapshots, and a snapshot is live only while its own
/// transaction runs. As in PostgreSQL, a version whose insert is still running is kept.
pub fn removable(status: &[u8], horizon: u64, xmin: u64, xmax: u64) -> bool {
    if xmin == 0 || state(status, xmin) == ABORTED {
        return true;
    }
    xmax != 0 && xmax < horizon && state(status, xmax) == COMMITTED
}
