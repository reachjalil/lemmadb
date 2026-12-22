//! One engine that several sessions share, and the log that makes it durable.
//!
//! The engine does one thing at a time, so a session takes a [`Turn`] for each statement. It
//! lets go while it waits for another transaction and while the log is flushed. Commits that
//! come in during a flush share the next one.
//!
//! No answer leaves before all that it rests on is durable. A read can see a commit that is
//! still on its way to the disk, so a read waits for that flush too.

use crate::Error;
use crate::log::Log;
use lemmadb_core::lemma_core::{Db, Outcome};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

/// What opening a log found.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Recovered {
    /// Bytes of whole commits
    pub good: u64,
    /// Bytes after them that no whole commit has: a write that a crash interrupted, or damage
    pub cut: u64,
}

pub struct Store {
    engine: Mutex<Engine>,
    /// Told each time that a transaction ends, and when the log breaks
    ended: Condvar,
    log: Mutex<Box<dyn Log>>,
    /// The position up to which the log is durable. It only grows.
    durable: AtomicU64,
}

struct Engine {
    db: Db,
    /// The position of the log's first byte. A log that gets shorter moves it, so that positions only grow.
    base: u64,
    /// How many transactions are open
    open: usize,
    /// How many have ended, so that a waiter can tell that one did
    ends: u64,
    /// Rows that were written since the last VACUUM, and how many versions that one left
    written: usize,
    left: usize,
    /// Why nothing more can be written. What is durable is then unknown until the log is read again.
    broken: Option<Error>,
}

impl Engine {
    fn end(&self) -> u64 {
        self.base + self.db.log().len() as u64
    }
}

/// VACUUM reads every row, so it waits until this many were written and as many as half of all.
const FEW: usize = 1000;

impl Store {
    pub fn open(mut log: Box<dyn Log>) -> Result<(Store, Recovered), Error> {
        let bytes = log.read()?;
        let (db, good) = Db::recover(&bytes);
        log.cut(good as u64, &bytes[good..])?;
        let left = db.stored();
        let engine = Engine { db, base: 0, open: 0, ends: 0, written: 0, left, broken: None };
        let recovered = Recovered { good: good as u64, cut: (bytes.len() - good) as u64 };
        let store = Store {
            engine: Mutex::new(engine),
            ended: Condvar::new(),
            log: Mutex::new(log),
            durable: AtomicU64::new(good as u64),
        };
        Ok((store, recovered))
    }

    /// Takes the engine, for one statement or a part of one.
    pub fn enter(&self) -> Result<Turn<'_>, Error> {
        let engine = self.lock();
        match &engine.broken {
            Some(error) => Err(error.clone()),
            None => Ok(Turn { store: self, engine: Some(engine) }),
        }
    }

    /// A panic in the middle of a statement can leave a half-made change, so nobody may go on after one.
    fn lock(&self) -> MutexGuard<'_, Engine> {
        self.engine.lock().unwrap_or_else(|poisoned: PoisonError<_>| {
            let mut engine = poisoned.into_inner();
            engine.broken.get_or_insert_with(|| {
                Error::new("XX000", "a statement stopped in the middle, so the database has to be opened again")
            });
            engine
        })
    }

    /// Returns once the log is durable up to this position. Whoever gets the log first writes for all.
    fn flush(&self, end: u64) -> Result<(), Error> {
        if self.durable.load(Ordering::Acquire) >= end {
            return Ok(());
        }
        let mut log = self.log.lock().unwrap_or_else(PoisonError::into_inner);
        let from = self.durable.load(Ordering::Acquire);
        if from >= end {
            return Ok(());
        }
        let (bytes, to) = {
            let engine = self.lock();
            if let Some(error) = &engine.broken {
                return Err(unknown(error));
            }
            (engine.db.log()[(from - engine.base) as usize..].to_vec(), engine.end())
        };
        if let Err(error) = log.append(&bytes) {
            return Err(unknown(&self.break_with(error)));
        }
        self.durable.store(to, Ordering::Release);
        Ok(())
    }

    fn break_with(&self, error: std::io::Error) -> Error {
        let mut engine = self.lock();
        let error = Error::new("58030", format!("could not write the log: {error}"))
            .hint("Open the database again to see what is stored.");
        let first = engine.broken.get_or_insert(error).clone();
        self.ended.notify_all();
        first
    }

    /// Puts a shorter log in place of this one, if no transaction is open, and says whether it did.
    ///
    /// `build` makes another engine with the same content. Commits that weren't durable yet are part
    /// of that content, so they are durable once the new log is.
    pub fn shorten(&self, build: impl FnOnce(&mut Db) -> Result<Db, Error>) -> Result<bool, Error> {
        // The log first and then the engine, as in `flush`. Nobody takes them the other way round.
        let mut log = self.log.lock().unwrap_or_else(PoisonError::into_inner);
        let mut engine = self.lock();
        if let Some(error) = &engine.broken {
            return Err(error.clone());
        }
        if engine.open > 0 {
            return Ok(false);
        }
        let db = build(&mut engine.db)?;
        if let Err(error) = log.replace(db.log()) {
            drop(engine);
            return Err(self.break_with(error));
        }
        engine.base = engine.end();
        engine.left = db.stored();
        engine.written = 0;
        engine.db = db;
        self.durable.store(engine.end(), Ordering::Release);
        Ok(true)
    }

    pub fn log_bytes(&self) -> Result<Vec<u8>, Error> {
        let turn = self.enter()?;
        let bytes = turn.engine().db.log().to_vec();
        turn.finish()?;
        Ok(bytes)
    }
}

/// Whether the commits that waited for this flush are stored, nobody can say before the next start.
fn unknown(error: &Error) -> Error {
    let mut error = error.clone();
    error.detail = Some("Whether this transaction was committed is unknown.".to_string());
    error
}

/// The engine, while one session has it.
pub struct Turn<'a> {
    store: &'a Store,
    // `None` only while `wait` hands it over.
    engine: Option<MutexGuard<'a, Engine>>,
}

impl Turn<'_> {
    fn engine(&self) -> &Engine {
        self.engine.as_ref().expect("a turn has the engine")
    }

    fn engine_mut(&mut self) -> &mut Engine {
        self.engine.as_mut().expect("a turn has the engine")
    }

    /// Transactions begin and end through the turn, so that others hear of it. All else goes through this.
    pub fn db(&mut self) -> &mut Db {
        &mut self.engine_mut().db
    }

    pub fn begin(&mut self, repeatable: bool) -> u64 {
        let engine = self.engine_mut();
        engine.open += 1;
        engine.db.begin(repeatable)
    }

    /// Commits, and `finish` then makes it durable. `written` is how many rows the transaction wrote.
    pub fn commit(&mut self, xid: u64, written: usize) -> Outcome {
        let outcome = self.engine_mut().db.commit(xid);
        self.ended(written);
        outcome
    }

    /// Ends a transaction that is open. Also after an error of the engine, which has undone it by then.
    pub fn abort(&mut self, xid: u64, written: usize) {
        self.engine_mut().db.abort(xid);
        self.ended(written);
    }

    fn ended(&mut self, written: usize) {
        let engine = self.engine_mut();
        engine.open -= 1;
        engine.ends += 1;
        engine.written += written;
        if engine.written > FEW.max(engine.left / 2) {
            self.vacuum();
        }
        self.store.ended.notify_all();
    }

    /// Frees what nobody can see any more, and gives how many versions that were.
    pub fn vacuum(&mut self) -> usize {
        let engine = self.engine_mut();
        let gone = engine.db.vacuum();
        engine.written = 0;
        engine.left = engine.db.stored();
        gone
    }

    /// Lets the others work until a transaction has ended. The engine finds deadlocks before anyone waits.
    pub fn wait(&mut self) -> Result<(), Error> {
        let before = self.engine().ends;
        while self.engine().ends == before {
            if let Some(error) = &self.engine().broken {
                return Err(error.clone());
            }
            let engine = self.engine.take().expect("a turn has the engine");
            let engine = self.store.ended.wait(engine);
            self.engine = Some(engine.unwrap_or_else(PoisonError::into_inner));
        }
        Ok(())
    }

    /// How long the log is, for whoever decides whether it is time for a shorter one.
    pub fn log_len(&self) -> usize {
        self.engine().db.log().len()
    }

    /// How many transactions are open.
    pub fn others(&self) -> usize {
        self.engine().open
    }

    /// Lets go of the engine, and returns once all that this turn has done or seen is durable.
    pub fn finish(mut self) -> Result<(), Error> {
        let end = self.engine().end();
        let store = self.store;
        self.engine = None;
        store.flush(end)
    }
}
