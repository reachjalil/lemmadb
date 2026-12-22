// Generated from engine/lemma_core/src/heap.rt by engine/tools/generate.py. Change it there.

//! Row versions, and which of them a transaction may see or change.

use crate::lemma_mvcc::{ABORTED, COMMITTED, RUNNING, Snapshot, visible};
use crate::lemma_row::Value;

pub struct Version {
    pub xmin: u64,
    pub xmax: u64,
    pub row: Vec<Value>,
}

/// One row: its lasting id, and its versions from oldest to newest.

pub struct Record {
    pub id: u64,
    pub versions: Vec<Version>,
}

/// What stands between a transaction and a change.
#[derive(Clone, Copy)]
pub enum Verdict {
    Free,
    Wait(u64),
    TooLate,
}

/// The first position whose id is at least `id`.
pub fn position(records: &[Record], id: u64) -> usize {
    let mut low = 0;
    let mut high = records.len();
    'search: while low < high {
        let middle = low + (high - low) / 2;
        if records[middle].id < id {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low
}

pub fn find(records: &[Record], id: u64) -> Option<usize> {
    let at = position(records, id);
    if at < records.len() && records[at].id == id {
        Some(at)
    } else {
        None
    }
}

/// The version that the snapshot sees. The newest wins, though a sound heap has one at most.
pub fn seen_version(status: &[u8], snap: &Snapshot, versions: &[Version]) -> Option<usize> {
    let mut left = versions.len();
    'back: while left > 0 {
        left -= 1;
        if visible(status, snap, versions[left].xmin, versions[left].xmax) {
            return Some(left);
        }
    }
    None
}

pub fn state(status: &[u8], xid: u64) -> u8 {
    if xid < status.len() as u64 {
        status[xid as usize]
    } else {
        RUNNING
    }
}

/// Whether `own` may end a version that it sees. PostgreSQL's first updater wins.
pub fn may_end(status: &[u8], own: u64, xmax: u64) -> Verdict {
    if xmax == 0 || xmax == own {
        return Verdict::Free;
    }
    let state = state(status, xmax);
    if state == ABORTED {
        Verdict::Free
    } else if state == COMMITTED {
        Verdict::TooLate
    } else {
        Verdict::Wait(xmax)
    }
}

/// Whether a version with the same unique key rules out a new one. `TooLate` means that it does.
///
/// It asks what is true now, and not what a snapshot sees, as PostgreSQL's unique check does.
pub fn holds_key(status: &[u8], own: u64, version: &Version) -> Verdict {
    if version.xmin != own {
        let made = state(status, version.xmin);
        if made == ABORTED {
            return Verdict::Free;
        }
        if made != COMMITTED {
            return Verdict::Wait(version.xmin);
        }
    }
    if version.xmax == 0 {
        return Verdict::TooLate;
    }
    if version.xmax == own {
        return Verdict::Free;
    }
    let ended = state(status, version.xmax);
    if ended == ABORTED {
        Verdict::TooLate
    } else if ended == COMMITTED {
        Verdict::Free
    } else {
        Verdict::Wait(version.xmax)
    }
}
