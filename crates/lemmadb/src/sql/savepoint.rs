//! SAVEPOINT, ROLLBACK TO and RELEASE.
//!
//! The engine can take back the rows that a transaction has written since a place in it. What else belongs to the
//! transaction goes back here: its settings, the tables that nobody else may change, and what the protocol has opened.
//!
//! As in PostgreSQL, an error takes back at once all that came behind the newest savepoint. So others can go on while
//! the client still has to say how it does.

use super::ast::Name;
use super::eval::internal;
use super::run::{Place, Transaction};
use super::{Connection, Settings, State, tagged};
use crate::store::Turn;
use crate::{Answer, Error};
use std::sync::Arc;

struct Savepoint {
    name: String,
    /// Which one it is of all that this session has set, counted from 1
    number: u64,
    settings: Arc<Settings>,
    temporary: super::temporary::Temporary,
    events: usize,
    /// How many advisory locks the transaction had asked for
    locks: u64,
    /// Where the engine's transaction was, once there is one
    place: Option<Place>,
}

/// The savepoints of a transaction
#[derive(Default)]
pub(crate) struct Savepoints {
    /// The newest is the last.
    all: Vec<Savepoint>,
    /// How many this session has set so far
    pub count: u64,
    /// The number of a savepoint, if all that was opened behind it is gone, and 0 if that is all there was. Whoever has
    /// opened something takes this.
    pub closed: Option<u64>,
}

impl Savepoints {
    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// Forgets them all, since their transaction has ended.
    pub fn end(&mut self) {
        self.all.clear();
        self.close(0);
    }

    pub fn close(&mut self, number: u64) {
        self.closed = Some(self.closed.map_or(number, |closed| closed.min(number)));
    }

    /// The engine's transaction has only just begun, so all of them are at its beginning.
    pub fn begin(&mut self, transaction: &Transaction, turn: &mut Turn) {
        if !self.is_empty() {
            let place = Place::of(transaction, turn);
            self.all.iter_mut().for_each(|savepoint| savepoint.place = place.clone());
        }
    }
}

impl Connection {
    pub(super) fn set_savepoint(&mut self, name: &Name) -> Result<Answer, Error> {
        self.check_block("SAVEPOINT")?;
        let place = match &self.transaction {
            Some(transaction) => Place::of(transaction, &mut self.store.enter()?),
            None => None,
        };
        self.savepoints.count += 1;
        let (name, number, settings) = (name.text.clone(), self.savepoints.count, self.settings.clone());
        self.savepoints.all.push(Savepoint {
            name,
            number,
            settings,
            temporary: self.known.temporary.clone(),
            events: self.known.events.borrow().len(),
            locks: self.locks,
            place,
        });
        Ok(tagged("SAVEPOINT", None))
    }

    /// Forgets a savepoint and those behind it. What was done since then belongs to the one before, or to the whole. Only
    /// a READ ONLY ends with it.
    pub(super) fn release(&mut self, name: &Name) -> Result<Answer, Error> {
        let at = self.find_savepoint("RELEASE SAVEPOINT", name)?;
        self.set_read_only(self.savepoints.all[at].settings.read_only);
        self.savepoints.all.truncate(at);
        Ok(tagged("RELEASE", None))
    }

    /// Takes back all that was done behind a savepoint, which stays. The transaction goes on, also after an error.
    pub(super) fn rollback_to(&mut self, name: &Name) -> Result<Answer, Error> {
        let at = self.find_savepoint("ROLLBACK TO SAVEPOINT", name)?;
        self.savepoints.all.truncate(at + 1);
        self.go_back()?;
        self.state = State::Open;
        Ok(tagged("ROLLBACK", None))
    }

    fn check_block(&self, what: &str) -> Result<(), Error> {
        if matches!(self.state, State::Open | State::Failed) {
            return Ok(());
        }
        Err(Error::new("25P01", format!("{what} can only be used in transaction blocks")))
    }

    /// Where the newest savepoint with this name is
    fn find_savepoint(&self, what: &str, name: &Name) -> Result<usize, Error> {
        self.check_block(what)?;
        let found = self.savepoints.all.iter().rposition(|savepoint| savepoint.name == name.text);
        found.ok_or_else(|| Error::new("3B001", format!("savepoint \"{}\" does not exist", name.text)))
    }

    /// Goes back to the newest savepoint.
    pub(super) fn go_back(&mut self) -> Result<(), Error> {
        let Some(savepoint) = self.savepoints.all.last() else { return Ok(()) };
        self.settings = self.settings.back_to(&savepoint.settings);
        self.known.temporary = savepoint.temporary.clone();
        self.known.events.get_mut().truncate(savepoint.events);
        let (number, locks) = (savepoint.number, savepoint.locks);
        self.savepoints.close(number);
        self.known.cursors.rollback_to(number);
        if self.transaction.is_some() {
            let store = self.store.clone();
            let mut turn = store.enter()?;
            self.go_back_in(&mut turn)?;
            turn.answer()?;
        }
        self.unlock(locks)
    }

    /// Takes back what the engine's transaction has done behind the newest savepoint.
    pub(super) fn go_back_in(&mut self, turn: &mut Turn) -> Result<(), Error> {
        let Some(transaction) = self.transaction.take() else { return Ok(()) };
        let place = self.savepoints.all.last().and_then(|savepoint| savepoint.place.as_ref());
        let place = place.ok_or_else(|| internal("a savepoint has no place in its transaction"));
        match place.and_then(|place| place.go_back(&transaction, turn)) {
            Ok(transaction) => self.keep(turn, transaction, true),
            Err(error) => {
                // Nobody may commit what is left of it as if that were all.
                turn.abort(transaction.xid, transaction.written);
                self.savepoints.end();
                Err(error)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::Database;

    /// Tools set one before each statement of a long transaction.
    #[test]
    fn a_released_savepoint_leaves_nothing() {
        let mut me = Database::memory().connect();
        me.run("CREATE TABLE t (id int); BEGIN; SAVEPOINT first").unwrap();
        for _ in 0..1000 {
            me.run("SAVEPOINT s; INSERT INTO t VALUES (1); SAVEPOINT s; RELEASE s; RELEASE s").unwrap();
            me.run("SAVEPOINT s; INSERT INTO t VALUES (2); ROLLBACK TO s; RELEASE s").unwrap();
        }
        assert_eq!(me.savepoints.all.len(), 1);
        assert_eq!(me.run("SELECT sum(id) FROM t").unwrap()[0].text(0, 0), Some("1000".to_string()));
        assert_eq!(me.run("ROLLBACK TO first; SELECT count(*) FROM t").unwrap()[1].text(0, 0), Some("0".to_string()));
    }
}
