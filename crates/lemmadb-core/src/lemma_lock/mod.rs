// Generated from engine/lemma_lock/src/lib.rt by engine/tools/generate.py. Change it there.

//! PostgreSQL's eight table lock modes, a table of the locks that are held, and the
//! deadlock check.
//!
//! `specs/Lemmas` proves what follows from these contracts. If no two owners hold
//! conflicting modes on one object, neither a request nor a release changes that.

#[derive(Copy, Clone)]
pub struct Held {
    pub owner: u64,
    pub object: u64,
    pub mode: u8,
}

/// Modes 1 to 8 are ACCESS SHARE, ROW SHARE, ROW EXCLUSIVE, SHARE UPDATE EXCLUSIVE, SHARE,
/// SHARE ROW EXCLUSIVE, EXCLUSIVE and ACCESS EXCLUSIVE. Anything else conflicts with all.
pub fn conflicts(a: u8, b: u8) -> bool {
    if a < 1 || a > 8 || b < 1 || b > 8 {
        return true;
    }
    // The weakest mode that conflicts with `a`. Every stronger one does too, except that
    // SHARE does not conflict with itself.
    let least = match a {
        1 => 8,
        2 => 7,
        3 => 5,
        4 => 4,
        5 => 3,
        6 => 3,
        7 => 2,
        _ => 1,
    };
    b >= least && !(a == 5 && b == 5)
}

/// The owner of the first entry that stands in the way, if there is one.
fn blocker(table: &[Held], owner: u64, object: u64, mode: u8) -> Option<u64> {
    for &held in table {
        if held.owner != owner && held.object == object && conflicts(held.mode, mode) {
            return Some(held.owner);
        }
    }
    None
}

fn holds(table: &[Held], owner: u64, object: u64, mode: u8) -> bool {
    for &held in table {
        if held.owner == owner && held.object == object && held.mode == mode {
            return true;
        }
    }
    false
}

/// Takes the lock and returns `None`, or changes nothing and returns an owner in the way.
/// An owner is never in its own way, and a lock that it already holds isn't recorded again.
pub fn try_lock(table: &mut Vec<Held>, owner: u64, object: u64, mode: u8) -> Option<u64> {
    if let Some(other) = blocker(table, owner, object, mode) {
        return Some(other);
    }
    if !holds(table, owner, object, mode) {
        table.push(Held { owner, object, mode });
    }
    None
}

/// Drops every lock of an owner. The other owners' entries keep their order.
pub fn release_all(table: &mut Vec<Held>, owner: u64) {
    *table = without(table, owner);
}

fn without(table: &[Held], owner: u64) -> Vec<Held> {
    let mut kept = Vec::new();
    for &held in table {
        if held.owner != owner {
            kept.push(held);
        }
    }
    kept
}

/// Drops one lock of an owner, if it has it. The other entries keep their order.
pub fn release(table: &mut Vec<Held>, owner: u64, object: u64, mode: u8) {
    *table = without_lock(table, owner, object, mode);
}

fn without_lock(table: &[Held], owner: u64, object: u64, mode: u8) -> Vec<Held> {
    let mut kept = Vec::new();
    for &held in table {
        if held.owner != owner || held.object != object || held.mode != mode {
            kept.push(held);
        }
    }
    kept
}

/// Whether a path of one or more waits, each from its waiter to its holder, leads from
/// `start` back to it.
pub fn deadlock(waits: &[(u64, u64)], start: u64) -> bool {
    let reached = reach(waits, start);
    has(start, &reached)
}

/// Every id that has a path from `start`, each once.
fn reach(waits: &[(u64, u64)], start: u64) -> Vec<u64> {
    let mut reached = Vec::new();
    let mut left = waits.len();
    // A path needs no more waits than there are, so neither does the search need more passes.
    while left > 0 {
        let before = reached.len();
        pass(waits, start, &mut reached);
        if reached.len() == before {
            return reached;
        }
        left -= 1;
    }
    reached
}

/// Follows each wait once.
fn pass(waits: &[(u64, u64)], start: u64, reached: &mut Vec<u64>) {
    for &wait in waits {
        if leads(start, reached, wait.0, wait.1) {
            reached.push(wait.1);
        }
    }
}

/// Whether this wait leads from the start, or from an id that was reached, to a new one.
fn leads(start: u64, reached: &[u64], waiter: u64, holder: u64) -> bool {
    if waiter != start && !has(waiter, reached) {
        return false;
    }
    !has(holder, reached)
}

fn has(id: u64, ids: &[u64]) -> bool {
    for &other in ids {
        if id == other {
            return true;
        }
    }
    false
}
