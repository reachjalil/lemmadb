//! Who writes to which table, who has closed one, and who waits for whom.
//!
//! The engine locks rows and keys, and nobody can ask it for a whole table. DROP TABLE and CREATE INDEX need one
//! that nobody writes to. So each transaction says here what it is about to do to a table, and that holds until
//! it ends or goes back to a savepoint from before, as PostgreSQL's table locks do.
//!
//! The engine finds transactions that wait for each other in a circle, but it can't see a wait for a table. So
//! every wait is noted here, also one for a row, and a circle that goes through a table is found here.
//!
//! Advisory locks are here too, since a circle can go through one of those as well.

use crate::Error;
use lemmadb_core::lemma_lock::{conflicts, deadlock};
use std::collections::HashMap;

/// How many advisory locks there can be. Each one is looked for among all of them.
const MOST_LOCKS: usize = 10_000;

/// Internal catalog and uniqueness checks can exclude writers alone. Changing
/// the table itself also has to exclude ordinary reads.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Read,
    Rows,
    Build,
    Reindex,
    Close,
    Change,
    Lock(u8),
}

impl Mode {
    pub const WRITE: Self = Self::Lock(3);

    fn number(self) -> u8 {
        match self {
            Self::Read => 1,
            Self::Rows => 2,
            Self::Build | Self::Reindex => 5,
            Self::Close | Self::Change => 8,
            Self::Lock(mode) => mode,
        }
    }

    fn conflicts(self, other: Self) -> bool {
        use Mode::*;
        match (self, other) {
            (Read, Close) | (Close, Read) => false,
            // Rebuilding an index excludes queries that can use it.
            (Read, Reindex) | (Reindex, Read) => true,
            // Two builds cannot replace the same storage at once.
            (Build | Reindex, Build | Reindex) | (Rows, Reindex) | (Reindex, Rows) => true,
            _ => conflicts(self.number(), other.number()),
        }
    }
}

/// One table lock, granted or waiting
#[derive(Clone, Copy)]
struct Claim {
    xid: u64,
    table: usize,
    mode: Mode,
    /// Whether it may go on, or still waits for others
    holds: bool,
    /// How many claims there were before it
    number: u64,
}

impl Claim {
    fn blocks(&self, other: &Claim) -> bool {
        self.table == other.table && self.xid != other.xid && self.mode.conflicts(other.mode)
    }
}

/// An advisory lock, which is only a number. A session has it or waits for it.
pub struct Lock {
    pub number: i64,
    pub session: u64,
    /// The session's transaction of now, or a number that no transaction has if it has none
    who: u64,
    /// Whether the session keeps it until it gives it back. It can have another one that goes with its transaction.
    pub stays: bool,
    holds: bool,
    /// How often the session has to give it back
    times: u64,
    /// How many locks its transaction had asked for before
    place: u64,
}

impl Lock {
    pub fn new(number: i64, stays: bool, session: u64, xid: Option<u64>, place: u64) -> Lock {
        Lock { number, session, who: xid.unwrap_or(!session), stays, holds: false, times: 1, place }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum RowAction {
    Lock,
    KeepKey,
    ChangeKey,
}

struct First {
    number: u64,
    keeps_key: bool,
    changed: Option<u64>,
}

#[derive(Default)]
pub struct Tables {
    /// In the order in which they came, which is the order in which they get their turn
    claims: Vec<Claim>,
    /// How many there have been
    count: u64,
    /// The advisory locks, in the order in which they get their turn too
    locks: Vec<Lock>,
    /// Who waits for whom to get a row or a key
    rows: Vec<(u64, u64)>,
    /// For each writer and row, the place and kind of the first update or FOR UPDATE.
    first: HashMap<u64, HashMap<(usize, u64), First>>,
    /// A key can change and then change back. Keep its last commit position while
    /// an older snapshot or a waiting key-share reader can still see the old row.
    watching: HashMap<u64, u64>,
    changed: HashMap<(usize, u64), u64>,
    prune_at: usize,
    /// Transactions that have given up a claim before their end, each with the table. The engine lets nobody build an
    /// index on that before they end.
    left: Vec<(u64, usize)>,
}

impl Tables {
    /// Requests a mode until transaction end or rollback to an earlier savepoint.
    pub fn claim(&mut self, xid: u64, table: usize, mode: Mode) {
        let own = |claim: &Claim| claim.xid == xid && claim.table == table && claim.holds;
        if self.claims.iter().any(|claim| own(claim) && claim.mode == mode) {
            return;
        }
        // An upgrade goes before the first waiter blocked by a mode we already hold.
        // Granted locks still count even when they stand later in the queue.
        let next = self.claims.iter().position(|waiter| {
            waiter.table == table
                && !waiter.holds
                && self.claims.iter().any(|claim| own(claim) && claim.mode.conflicts(waiter.mode))
        });
        let at = next.unwrap_or(self.claims.len());
        self.claims.insert(at, Claim { xid, table, mode, holds: false, number: self.count });
        self.count += 1;
        let holds = self.before(at).next().is_none();
        self.claims[at].holds = holds;
    }

    /// NOWAIT never leaves a request in the queue.
    pub fn try_claim(&mut self, xid: u64, table: usize, mode: Mode) -> bool {
        let place = self.count;
        self.claim(xid, table, mode);
        if !self.waits(xid) {
            return true;
        }
        self.claims.retain(|claim| claim.number < place);
        false
    }

    pub fn building(&self, xid: u64, table: usize) -> bool {
        self.claims.iter().any(|c| c.xid == xid && c.table == table && c.mode == Mode::Build)
    }

    pub fn row_readers(&self, table: usize) -> Vec<u64> {
        self.claims.iter().filter(|c| c.table == table && c.holds && c.mode == Mode::Rows).map(|c| c.xid).collect()
    }

    pub fn next_place(&mut self) -> u64 {
        let place = self.count;
        self.count += 1;
        place
    }

    pub fn claimed(&self, table: usize) -> bool {
        self.claims.iter().any(|claim| claim.table == table)
    }

    pub fn excludes_readers(&self) -> bool {
        self.claims.iter().any(|claim| matches!(claim.mode, Mode::Lock(8) | Mode::Change | Mode::Reindex))
    }

    /// How many claims there have been, which is a place for `go_back`
    pub fn count(&self) -> u64 {
        self.count
    }

    /// Whether the engine still has a lock on this table for a transaction that has given up its claim
    pub fn is_left(&self, table: usize) -> bool {
        self.left.iter().any(|(_, left)| *left == table)
    }

    pub fn note_row(&mut self, xid: u64, table: usize, id: u64, action: RowAction) {
        let first = self.first.entry(xid).or_default().entry((table, id)).or_insert_with(|| {
            let number = self.count;
            self.count += 1;
            First { number, keeps_key: action == RowAction::KeepKey, changed: None }
        });
        if action == RowAction::ChangeKey && first.changed.is_none() {
            first.changed = Some(self.count);
            self.count += 1;
        }
    }

    pub fn watch(&mut self, xid: u64, end: u64) {
        self.watching.entry(xid).or_insert(end);
    }

    pub fn key_changed(&self, table: usize, id: u64, since: u64) -> bool {
        self.changed.get(&(table, id)).is_some_and(|&end| end > since)
    }

    pub fn committed(&mut self, xid: u64, end: u64) {
        if self.watching.is_empty() {
            return;
        }
        let Some(rows) = self.first.get(&xid) else { return };
        for (&row, first) in rows {
            if first.changed.is_some() {
                self.changed.insert(row, end);
            }
        }
        // With overlapping readers there may never be a last one. Reclaim
        // entries when the map doubles, without scanning it on every commit.
        if self.changed.len() >= self.prune_at.max(64) {
            if let Some(&oldest) = self.watching.values().min() {
                self.changed.retain(|_, at| *at > oldest);
            }
            self.prune_at = 2 * self.changed.len();
        }
    }

    /// A key-share lock can pass a non-key update of the visible row. It must then
    /// follow the new version even if the writer has since locked it more strongly.
    pub fn follows(&self, holder: u64, table: usize, id: u64) -> bool {
        self.first.get(&holder).and_then(|rows| rows.get(&(table, id))).is_some_and(|first| first.keeps_key)
    }

    /// Says that a transaction waits for this other one, which has a row or a key that it wants.
    pub fn wait_for(&mut self, xid: u64, holder: u64) {
        self.rows.push((xid, holder));
    }

    /// Whether the transaction has to wait for another one.
    pub fn waits(&self, xid: u64) -> bool {
        self.rows.iter().any(|wait| wait.0 == xid)
            || self.claims.iter().any(|claim| claim.xid == xid && !claim.holds)
            || self.locks.iter().any(|lock| lock.who == xid && !lock.holds)
    }

    /// Asks for an advisory lock. It is there once `waits` is false for who wants it, and the result is who that is.
    pub fn lock(&mut self, new: Lock) -> Result<u64, Error> {
        let who = new.who;
        let is_same = |own: &&mut Lock| (own.session, own.number, own.stays) == (new.session, new.number, new.stays);
        if let Some(own) = self.locks.iter_mut().find(is_same) {
            own.times += 1;
        } else if self.locks.len() == MOST_LOCKS {
            let hint = format!("There can be {MOST_LOCKS} of them at once.");
            return Err(Error::new("53200", "too many advisory locks").hint(hint));
        } else {
            self.locks.push(new);
            self.hand_on();
        }
        Ok(who)
    }

    /// Whether no other session has the lock with this number
    pub fn is_free(&self, number: i64, session: u64) -> bool {
        !self.locks.iter().any(|lock| lock.number == number && lock.holds && lock.session != session)
    }

    /// Gives back a lock that a session has or waits for, once, and says whether somebody can go on now. `None` if it
    /// has none.
    pub fn unlock(&mut self, number: i64, session: u64, stays: bool) -> Option<bool> {
        let is_it = |lock: &Lock| (lock.number, lock.session, lock.stays) == (number, session, stays);
        let at = self.locks.iter().position(is_it)?;
        self.locks[at].times -= 1;
        if self.locks[at].times > 0 {
            return Some(false);
        }
        self.locks.remove(at);
        Some(self.hand_on())
    }

    /// Gives back all locks of a session that stay, or those that its transaction has asked for since it had so many.
    /// The result is whether somebody can go on now.
    pub fn unlock_all(&mut self, session: u64, stays: bool, since: u64) -> bool {
        self.locks.retain(|lock| lock.session != session || lock.stays != stays || lock.place < since);
        self.hand_on()
    }

    /// Lets each session have the lock that it waits for if no other one has that, and says whether there was one.
    fn hand_on(&mut self) -> bool {
        let mut any = false;
        for at in 0..self.locks.len() {
            let Lock { number, session, holds, .. } = self.locks[at];
            if !holds && self.is_free(number, session) {
                self.locks[at].holds = true;
                any = true;
            }
        }
        any
    }

    /// Says which transaction a session has now. Whoever waits for one of its locks waits for that one.
    pub fn begin(&mut self, session: u64, xid: u64) {
        self.locks.iter_mut().filter(|lock| lock.session == session).for_each(|lock| lock.who = xid);
        self.claims.iter_mut().filter(|claim| claim.xid == !session).for_each(|claim| claim.xid = xid);
    }

    /// A committed rewrite keeps both granted table locks and their waiting order.
    pub fn replace(&mut self, old: usize, new: usize) {
        for claim in &mut self.claims {
            if claim.table == old {
                claim.table = new;
            }
        }
    }

    /// After a shorter log replaces the old one, any reads between snapshots follow
    /// the new table numbers. A dropped table no longer has a number to lock.
    pub fn renumber(&mut self, numbers: &std::collections::HashMap<usize, usize>) {
        self.claims.retain_mut(|claim| {
            let Some(number) = numbers.get(&claim.table) else { return false };
            claim.table = *number;
            true
        });
    }

    /// Forgets a transaction that has ended, and says whether somebody can go on now.
    pub fn end(&mut self, xid: u64) -> bool {
        self.locks.iter_mut().filter(|lock| lock.who == xid).for_each(|lock| lock.who = !lock.session);
        self.first.remove(&xid);
        if self.watching.remove(&xid).is_some() && self.watching.is_empty() {
            self.changed = HashMap::new();
            self.prune_at = 0;
        }
        self.left.retain(|(other, _)| *other != xid);
        self.free(xid, 0)
    }

    /// Gives up what a transaction has claimed since there were `count` claims, and says whether somebody can go on now.
    pub fn go_back(&mut self, xid: u64, count: u64) -> bool {
        if let Some(rows) = self.first.get_mut(&xid) {
            rows.retain(|_, first| {
                first.changed = first.changed.filter(|&at| at < count);
                first.number < count
            });
        }
        for claim in self.claims.iter().filter(|claim| claim.xid == xid && claim.number >= count) {
            if matches!(claim.mode, Mode::WRITE | Mode::Close | Mode::Build | Mode::Reindex | Mode::Change)
                && !self.left.contains(&(xid, claim.table))
            {
                self.left.push((xid, claim.table));
            }
        }
        self.free(xid, count)
    }

    /// Whoever waits for a row of this transaction has to ask again, since that can be free now.
    fn free(&mut self, xid: u64, count: u64) -> bool {
        let is_wanted = self.rows.iter().any(|wait| wait.1 == xid);
        self.rows.retain(|wait| wait.0 != xid && wait.1 != xid);
        self.claims.retain(|claim| claim.xid != xid || claim.number < count);
        self.let_in() || is_wanted
    }

    /// Whether a transaction waits for itself in the end, through others.
    pub fn is_stuck(&self, xid: u64) -> bool {
        deadlock(&self.all_waits(), xid)
    }

    /// A cycle through the queue can be broken if a waiter can go ahead right now.
    pub fn let_pass(&mut self) -> bool {
        let waits = self.all_waits();
        for at in 0..self.claims.len() {
            let claim = self.claims[at];
            if claim.holds || !deadlock(&waits, claim.xid) {
                continue;
            }
            let blocks = |other: &Claim| claim.blocks(other);
            if self.claims.iter().any(|other| other.holds && blocks(other)) {
                continue;
            }
            if let Some(first) = self.claims[..at].iter().position(blocks) {
                self.claims[first..=at].rotate_right(1);
                self.let_in();
                return true;
            }
        }
        false
    }

    /// Conflicting holders and earlier waiters, excluding the transaction's own locks.
    fn before(&self, at: usize) -> impl Iterator<Item = u64> {
        let claim = self.claims[at];
        self.claims
            .iter()
            .enumerate()
            .filter_map(move |(i, other)| ((i < at || other.holds) && other.blocks(&claim)).then_some(other.xid))
    }

    /// Lets everybody go on who has nobody in the way any more, and says whether there was one.
    fn let_in(&mut self) -> bool {
        let mut any = false;
        for at in 0..self.claims.len() {
            if !self.claims[at].holds && self.before(at).next().is_none() {
                self.claims[at].holds = true;
                any = true;
            }
        }
        any
    }

    /// Everybody who waits, each with everybody that it waits for
    fn all_waits(&self) -> Vec<(u64, u64)> {
        let waiting = (0..self.claims.len()).filter(|at| !self.claims[*at].holds);
        let for_tables = waiting.flat_map(|at| self.before(at).map(move |other| (self.claims[at].xid, other)));
        let for_locks = self.locks.iter().filter(|lock| !lock.holds).flat_map(|lock| {
            let holders = self.locks.iter().filter(|other| other.holds && other.number == lock.number);
            holders.map(|other| (lock.who, other.who))
        });
        self.rows.iter().copied().chain(for_tables).chain(for_locks).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WRITES: Mode = Mode::WRITE;
    const CLOSES: Mode = Mode::Close;

    /// The transactions that wait, of the first nine
    fn waiting(tables: &Tables) -> Vec<u64> {
        (1..=9).filter(|xid| tables.waits(*xid)).collect()
    }

    #[test]
    fn key_changes_expire_with_the_last_reader_of_the_old_version() {
        let mut tables = Tables::default();
        tables.watch(1, 10);
        for id in 0..64 {
            tables.note_row(2, 0, id, RowAction::ChangeKey);
        }
        tables.committed(2, 20);
        tables.end(2);
        tables.watch(3, 20);
        assert!(tables.key_changed(0, 1, 10));
        assert!(!tables.key_changed(0, 1, 20));
        tables.end(1);

        for id in 64..128 {
            tables.note_row(4, 0, id, RowAction::ChangeKey);
        }
        tables.committed(4, 30);
        tables.end(4);
        assert_eq!(tables.changed.len(), 64);
        assert!(tables.key_changed(0, 64, 20));
        tables.end(3);
        assert!(tables.changed.is_empty());
    }

    #[test]
    fn writers_go_together_and_whoever_closes_the_table_goes_alone() {
        let mut tables = Tables::default();
        tables.claim(1, 5, WRITES);
        tables.claim(2, 5, WRITES);
        tables.claim(3, 5, CLOSES);
        tables.claim(4, 5, WRITES);
        tables.claim(4, 6, WRITES);
        assert_eq!(waiting(&tables), [3, 4]);
        // Those who were there before go on.
        tables.claim(1, 5, WRITES);
        assert_eq!(waiting(&tables), [3, 4]);
        assert!(!tables.end(1), "nobody can go on before the second has ended too");
        assert!(tables.end(2));
        assert_eq!(waiting(&tables), [4]);
        // It may write to what it has closed.
        tables.claim(3, 5, WRITES);
        assert!(tables.end(3));
        assert_eq!(waiting(&tables), []);
        assert!(!tables.end(4));
        assert!(tables.claims.is_empty());
    }

    #[test]
    fn a_writer_can_close_its_table_before_others_who_wait_for_that() {
        let mut tables = Tables::default();
        tables.claim(1, 5, WRITES);
        tables.claim(2, 5, CLOSES);
        tables.claim(1, 5, CLOSES);
        assert_eq!(waiting(&tables), [2]);
        assert!(!tables.is_stuck(2));
        assert!(tables.end(1));
        assert_eq!(waiting(&tables), []);
    }

    #[test]
    fn two_writers_who_both_close_the_table_are_stuck() {
        let mut tables = Tables::default();
        tables.claim(1, 5, WRITES);
        tables.claim(2, 5, WRITES);
        tables.claim(1, 5, CLOSES);
        assert!(!tables.is_stuck(1));
        tables.claim(2, 5, CLOSES);
        assert!(tables.is_stuck(2) && !tables.let_pass());
        assert!(tables.end(2));
        assert_eq!(waiting(&tables), []);
    }

    /// A table that was only closed behind the savepoint is one that the transaction writes to again.
    #[test]
    fn whoever_goes_back_gives_up_the_later_claims_alone() {
        let mut tables = Tables::default();
        tables.claim(1, 5, WRITES);
        let place = tables.count();
        tables.claim(1, 5, CLOSES);
        tables.claim(1, 6, WRITES);
        tables.claim(2, 5, WRITES);
        tables.claim(3, 6, CLOSES);
        tables.claim(4, 5, CLOSES);
        assert_eq!(waiting(&tables), [2, 3, 4]);
        assert!(tables.go_back(1, place));
        assert_eq!(waiting(&tables), [4]);
        assert!(!tables.go_back(1, place) && tables.is_left(6), "the engine still has its lock on the table");
        assert!(!tables.end(2));
        assert!(tables.end(1) && !tables.is_left(6));
        assert_eq!(waiting(&tables), []);
    }

    /// Asks for a lock as a session that has no transaction, and says whether it has to wait.
    fn waits_for(tables: &mut Tables, session: u64, number: i64, stays: bool, place: u64) -> bool {
        let who = tables.lock(Lock::new(number, stays, session, None, place)).unwrap();
        tables.waits(who)
    }

    #[test]
    fn an_advisory_lock_goes_to_whoever_came_first() {
        let mut tables = Tables::default();
        assert!(!waits_for(&mut tables, 1, 7, true, 0) && !waits_for(&mut tables, 1, 7, true, 1));
        // The session has it, so it can have it for its transaction too.
        assert!(!waits_for(&mut tables, 1, 7, false, 2) && !tables.is_free(7, 2) && tables.is_free(7, 1));
        assert!(waits_for(&mut tables, 2, 7, true, 0) && waits_for(&mut tables, 3, 7, false, 0));
        // It was taken twice, and the one of the transaction is still there after that.
        assert_eq!([(); 3].map(|()| tables.unlock(7, 1, true)), [Some(false), Some(false), None]);
        assert!(tables.waits(!2) && tables.unlock_all(1, false, 2));
        assert!(!tables.waits(!2) && tables.waits(!3));
        // Whoever gives up doesn't stand in the way of the next one.
        assert!(!tables.unlock_all(3, false, 0));
        assert!(waits_for(&mut tables, 1, 7, false, 0));
        assert!(tables.unlock_all(2, true, 0));
        assert!(!tables.waits(!1) && tables.unlock(7, 1, true).is_none());
        tables.unlock_all(1, false, 1);
        assert!(!tables.is_free(7, 2), "it is from before");
        tables.unlock_all(1, false, 0);
        assert!(tables.locks.is_empty());
    }

    #[test]
    fn there_is_a_limit_for_advisory_locks() {
        let mut tables = Tables::default();
        for number in 0..MOST_LOCKS as i64 {
            tables.locks.push(Lock::new(number, true, 1, None, 0));
        }
        assert_eq!(tables.lock(Lock::new(-1, true, 1, None, 0)).unwrap_err().code, "53200");
        assert!(tables.lock(Lock::new(0, true, 1, None, 0)).is_ok(), "this one is there already");
    }

    #[test]
    fn a_circle_can_go_through_an_advisory_lock() {
        let mut tables = Tables::default();
        assert!(!waits_for(&mut tables, 1, 7, true, 0) && !waits_for(&mut tables, 2, 8, true, 0));
        // The first session has a transaction now, and that one waits for the second.
        tables.begin(1, 5);
        tables.wait_for(5, 6);
        tables.begin(2, 6);
        assert!(!tables.is_stuck(5));
        let who = tables.lock(Lock::new(7, false, 2, Some(6), 1)).unwrap();
        assert!(tables.is_stuck(who) && tables.is_stuck(5) && !tables.let_pass());
        // A transaction that ends takes none of the locks that stay along.
        assert!(tables.end(6));
        assert!(!tables.is_free(8, 1) && !tables.is_stuck(5));
    }

    #[test]
    fn a_circle_can_go_through_a_row() {
        let mut tables = Tables::default();
        tables.claim(1, 5, CLOSES);
        tables.claim(2, 5, WRITES);
        assert!(!tables.is_stuck(2));
        tables.wait_for(1, 2);
        assert!(tables.is_stuck(1) && !tables.let_pass());
        // Somebody who only waits for them isn't stuck.
        tables.wait_for(3, 1);
        assert!(!tables.is_stuck(3));
    }

    /// 1 writes to the table, 2 waits to close it, and 3 and 4 wait behind 2. Now 1 needs a row that 3 has.
    #[test]
    fn a_writer_passes_if_all_would_wait_for_each_other_otherwise() {
        let mut tables = Tables::default();
        tables.claim(1, 5, WRITES);
        tables.claim(2, 5, CLOSES);
        tables.claim(3, 5, WRITES);
        tables.claim(4, 5, WRITES);
        tables.wait_for(1, 3);
        assert!(tables.is_stuck(1) && tables.let_pass() && !tables.is_stuck(1));
        assert_eq!(waiting(&tables), [1, 2, 4]);
        assert!(tables.end(3));
        assert!(tables.end(1));
        assert_eq!(waiting(&tables), [4]);
    }
}
