//! Who writes to which table, who has closed one, and who waits for whom.
//!
//! The engine locks rows and keys, and nobody can ask it for a whole table. DROP TABLE and CREATE INDEX need one
//! that nobody writes to. So each transaction says here what it is about to do to a table, and that holds until
//! it ends or goes back to a savepoint from before, as PostgreSQL's table locks do.
//!
//! The engine finds transactions that wait for each other in a circle, but it can't see a wait for a table. So
//! every wait is noted here, also one for a row, and a circle that goes through a table is found here.

use lemmadb_core::lemma_lock::deadlock;

/// A transaction that writes to a table, or closes it for the others that do
#[derive(Clone, Copy)]
struct Claim {
    xid: u64,
    table: usize,
    closes: bool,
    /// Whether it may go on, or still waits for others
    holds: bool,
    /// How many claims there were before it
    number: u64,
}

#[derive(Default)]
pub struct Tables {
    /// In the order in which they came, which is the order in which they get their turn
    claims: Vec<Claim>,
    /// How many there have been
    count: u64,
    /// Who waits for whom to get a row or a key
    rows: Vec<(u64, u64)>,
    /// Transactions that have given up a claim before their end, each with the table. The engine lets nobody build an
    /// index on that before they end.
    left: Vec<(u64, usize)>,
}

impl Tables {
    /// Says that a transaction writes to a table, or closes it for the others. It may go on once `waits` is false.
    pub fn claim(&mut self, xid: u64, table: usize, closes: bool) {
        let is_own = |claim: &Claim| claim.xid == xid && claim.table == table;
        if self.claims.iter().any(|claim| is_own(claim) && (claim.closes || !closes)) {
            return;
        }
        // Those who wait to close a table that this one writes to wait for its end in any case. So it goes first.
        let writes = self.claims.iter().any(is_own);
        let next = self.claims.iter().position(|claim| writes && claim.table == table && claim.closes);
        let claim = Claim { xid, table, closes, holds: false, number: self.count };
        self.claims.insert(next.unwrap_or(self.claims.len()), claim);
        self.count += 1;
        self.let_in();
    }

    /// How many claims there have been, which is a place for `go_back`
    pub fn count(&self) -> u64 {
        self.count
    }

    /// Whether the engine still has a lock on this table for a transaction that has given up its claim
    pub fn is_left(&self, table: usize) -> bool {
        self.left.iter().any(|(_, left)| *left == table)
    }

    /// Says that a transaction waits for this other one, which has a row or a key that it wants.
    pub fn wait_for(&mut self, xid: u64, holder: u64) {
        self.rows.push((xid, holder));
    }

    /// Whether the transaction has to wait for another one.
    pub fn waits(&self, xid: u64) -> bool {
        self.rows.iter().any(|wait| wait.0 == xid) || self.claims.iter().any(|claim| claim.xid == xid && !claim.holds)
    }

    /// Forgets a transaction that has ended, and says whether somebody can go on now.
    pub fn end(&mut self, xid: u64) -> bool {
        self.left.retain(|(other, _)| *other != xid);
        self.free(xid, 0)
    }

    /// Gives up what a transaction has claimed since there were `count` claims, and says whether somebody can go on now.
    pub fn go_back(&mut self, xid: u64, count: u64) -> bool {
        for claim in self.claims.iter().filter(|claim| claim.xid == xid && claim.number >= count) {
            if !self.left.contains(&(xid, claim.table)) {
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

    /// Lets one writer go before those who still wait to close its table, and gives `false` if that can't help.
    ///
    /// A new writer waits behind them, or a busy table would never get closed. But if one of them waits for this
    /// writer in turn, through others, it goes first after all, as in PostgreSQL.
    pub fn let_pass(&mut self) -> bool {
        let waits = self.all_waits();
        for at in 0..self.claims.len() {
            let Claim { xid, table, closes, .. } = self.claims[at];
            let is_waiting = |other: &Claim| other.table == table && other.closes && !other.holds;
            let first = self.claims[..at].iter().position(is_waiting);
            if let Some(first) = first.filter(|_| !closes && deadlock(&waits, xid)) {
                self.claims[first..=at].rotate_right(1);
                self.let_in();
                return true;
            }
        }
        false
    }

    /// Those before the claim at this place that it can't go with: whoever closes the table, and all if it does so itself
    fn before(&self, at: usize) -> impl Iterator<Item = u64> {
        let Claim { xid, table, closes, .. } = self.claims[at];
        let is_in_the_way = move |other: &&Claim| other.table == table && other.xid != xid && (other.closes || closes);
        self.claims[..at].iter().filter(is_in_the_way).map(|other| other.xid)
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
        self.rows.iter().copied().chain(for_tables).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WRITES: bool = false;
    const CLOSES: bool = true;

    /// The transactions that wait, of the first nine
    fn waiting(tables: &Tables) -> Vec<u64> {
        (1..=9).filter(|xid| tables.waits(*xid)).collect()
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
