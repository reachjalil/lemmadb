//! Advisory locks, which `pg_advisory_lock` and the like take. Each is only a number, and only the programs that use it
//! know what it stands for. Most tools that change a schema take one first, so that two of them never do it at once.
//!
//! A function that waits for a lock says nothing, so the answer of its query doesn't depend on it. LemmaDB works that
//! out first, and then the session waits. By then it has let go of the engine, and of its transaction too if no other
//! statement needs that one: a program can wait for days until it is its turn.

use super::Connection;
use super::eval::{Exp, Op, is_null, is_random};
use super::run::{Ready, Work};
use super::sequence::Phase;
use crate::tables::Lock;
use crate::{Error, Value};
use std::cell::{Cell, RefCell};
use std::iter;

/// What a function does with a lock. If the flag is set, the session keeps it, and otherwise its transaction does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hold {
    Take(bool),
    /// Takes it only if no other session has it
    Try(bool),
    /// Gives back one that the session keeps
    Leave,
    LeaveAll,
}

/// What a statement does with locks
#[derive(Default)]
pub struct Locks {
    /// Where the last of its functions for them stands, if it has one
    pub at: Option<usize>,
    /// Those that it has to wait for, in this order, and whether the session keeps them
    pub wanted: RefCell<Vec<(i64, bool)>>,
    /// How many the transaction has asked for
    pub count: Cell<u64>,
    /// The engine's transaction, if the statement has one of its own
    xid: Option<u64>,
    /// How often it wanted to give back one that the session doesn't have
    missed: Cell<usize>,
}

impl Locks {
    pub fn new(count: u64, xid: Option<u64>) -> Locks {
        Locks { count: count.into(), xid, ..Locks::default() }
    }

    /// What PostgreSQL says to whoever gives back a lock without having it
    pub fn notices(&self) -> impl Iterator<Item = Error> {
        let notice = || Error::new("01000", "you don't own a lock of type ExclusiveLock");
        iter::repeat_with(notice).take(self.missed.get())
    }
}

fn waits(part: &Exp) -> bool {
    matches!(part, Exp::Call(Op::Lock(Hold::Take(_)), _))
}

impl Work<'_> {
    /// Refuses such a function where it could run for more rows than in PostgreSQL, or in another order.
    pub fn check_hold(&mut self, phase: Phase, at: usize) -> Result<(), Error> {
        if phase != Phase::List {
            let place = "It can stand in the list of a query without ORDER BY and DISTINCT.";
            let hint = "Such a query can stand in FROM. Then the list around it can have the lock.";
            return Err(Error::unsupported("an advisory lock in this place").detail(place).hint(hint).at(at));
        }
        self.locks.at = Some(at);
        Ok(())
    }

    /// Refuses a statement that writes, and one whose answer would tell that it waits at its end and not in the middle.
    pub fn check_locks(&self, ready: &Ready) -> Result<(), Error> {
        let Some(at) = self.locks.at else { return Ok(()) };
        let what = match ready {
            Ready::Query(query) if query.lists(&waits) && query.lists(&|it| is_random(it) && !waits(it)) => {
                "a function that waits for a lock beside another one that changes something or tells the time"
            }
            Ready::Query(_) | Ready::Explain(..) => return Ok(()),
            _ => "an advisory lock in a statement that writes",
        };
        Err(Error::unsupported(what).hint("Use a statement for each.").at(at))
    }

    /// What such a function gives when a row asks for it
    pub fn hold(&self, hold: Hold, args: &[Value]) -> Result<Value, Error> {
        // EXPLAIN only shows how it would be done.
        if args.iter().any(is_null) || self.plan.borrow().is_some() {
            return Ok(Value::Null);
        }
        let (number, session) = (if let [Value::Int(number)] = args { *number } else { 0 }, self.context.login.session);
        Ok(match hold {
            Hold::Take(stays) => {
                self.locks.wanted.borrow_mut().push((number, stays));
                Value::Text(Vec::new())
            }
            Hold::Try(stays) => {
                let place = self.locks.count.replace(self.locks.count.get() + 1);
                let lock = Lock::new(number, stays, session, self.locks.xid, place);
                Value::Flag(self.turn.try_lock(lock)?)
            }
            Hold::Leave => {
                let is_held = self.turn.unlock(number, session);
                self.locks.missed.update(|missed| missed + usize::from(!is_held));
                Value::Flag(is_held)
            }
            Hold::LeaveAll => {
                self.turn.unlock_all(session, true, 0);
                Value::Text(Vec::new())
            }
        })
    }
}

impl Connection {
    /// Takes the locks that a statement has asked for, one after the other, and waits for each.
    pub(super) fn lock(&mut self, wanted: Vec<(i64, bool)>) -> Result<(), Error> {
        if wanted.is_empty() {
            return Ok(());
        }
        let (store, session) = (self.store.clone(), self.login.session);
        let (mut turn, xid) = (store.enter()?, self.transaction.as_ref().map(|transaction| transaction.xid));
        for (number, stays) in wanted {
            let lock = Lock::new(number, stays, session, xid, self.locks);
            // An error takes the transaction back, which then doesn't wait for this one any more either.
            self.locks += 1;
            turn.lock(lock, &self.limits)?;
        }
        Ok(())
    }

    /// Gives back the locks that the transaction has asked for since it had so many.
    pub(super) fn unlock(&mut self, since: u64) -> Result<(), Error> {
        if self.locks > since {
            self.locks = since;
            self.store.enter()?.unlock_all(self.login.session, false, since);
        }
        Ok(())
    }

    /// Gives back those that the session keeps.
    pub(super) fn unlock_session(&self) -> Result<(), Error> {
        self.store.enter()?.unlock_all(self.login.session, true, 0);
        Ok(())
    }
}
