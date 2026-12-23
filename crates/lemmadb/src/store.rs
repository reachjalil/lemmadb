//! One engine that several sessions share, and the log that makes it durable.
//!
//! The engine does one thing at a time, so a session takes a [`Turn`] for each statement. It
//! lets go while it waits for another transaction and while the log is flushed. Commits that
//! come in during a flush share the next one.
//!
//! No answer leaves before all that it rests on is durable. A read can see a commit that is
//! still on its way to the disk, so a read waits for that flush too.
//!
//! There is one mutex. Nobody keeps it while they sleep or flush, except to put a shorter log in place.
//! A second one has what `sql` remembers, and whoever wants both takes the engine first.
//!
//! A shorter log needs a moment without any open transaction, and under a steady load none would come. So there is
//! a gate where new transactions wait, for a second at most, while those that are open come to their end.

use crate::Error;
use crate::log::{BEFORE_COMMIT, Log, MOST};
use crate::sql::{Kept, half_an_index};
use crate::tables::Tables;
use lemmadb_core::lemma_core::{Db, Outcome};
use lemmadb_core::lemma_row::Value;
use lemmadb_core::lemma_wal;
use std::collections::HashMap;
use std::io;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, LockResult, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// What opening a log found.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Recovered {
    /// Bytes of whole commits
    pub good: u64,
    /// Bytes after them that were cut off: a write that a crash interrupted, or damage
    pub cut: u64,
    /// How many whole commits were found behind the first of these bytes. A crash seldom leaves any, so they speak for
    /// damage.
    pub behind: usize,
}

pub struct Store {
    engine: Mutex<Engine>,
    /// Told each time that a transaction ends or the gate opens, and when nobody can go on
    ended: Condvar,
    /// Told when somebody can go on who has waited for certain others, and when nobody can
    freed: Condvar,
    /// Told each time that a flush is over, however it went
    flushed: Condvar,
    /// Told when nobody can go on
    failed: Condvar,
    /// What `sql` remembers about the content, so that it reads no definition twice
    pub kept: Mutex<Kept>,
}

struct Engine {
    db: Db,
    /// `None` while a session writes to it, which it does without the engine
    log: Option<Box<dyn Log>>,
    /// The position of the log's first byte. A log that gets shorter moves it, so that positions only grow.
    base: u64,
    /// The position up to which the log is durable
    durable: u64,
    /// The last numbers of `serial` columns that were written, one behind the other, if their transactions are open
    numbers: Range<u64>,
    /// How many transactions are open
    open: usize,
    /// How many have ended, so that a waiter can tell that one did
    ends: u64,
    /// Until when the gate is shut, if a transaction stays open for so long. Whoever has shut it opens it again.
    shut: Option<Instant>,
    /// Until when nobody may shut it again
    rest: Option<Instant>,
    /// How long it is shut at most, which only tests change
    patience: Duration,
    /// Who writes to which table, and who waits for whom
    tables: Tables,
    /// Rows that were written since the last VACUUM, and how many versions that one left
    written: usize,
    left: usize,
    /// How often each row was updated since then, by its table and its number
    updated: HashMap<(usize, u64), usize>,
    /// How many old versions the next VACUUM has to step over, since it takes those of a row one by one
    steps: usize,
    /// Why nobody can go on. What is stored is then unknown until the log is read again.
    broken: Option<Error>,
}

impl Engine {
    fn end(&self) -> u64 {
        self.base + self.db.log().len() as u64
    }

    /// The position up to which the log has to be durable before anybody gets an answer. Numbers at its end can wait for
    /// the end of their transactions: a row that has one comes behind it, and so does every higher number.
    fn needed(&self) -> u64 {
        if self.numbers.end == self.end() { self.numbers.start } else { self.end() }
    }

    fn sound(&self) -> Result<(), Error> {
        self.broken.clone().map_or(Ok(()), Err)
    }

    /// Whether no transaction is open and nobody writes to the log.
    fn is_quiet(&self) -> bool {
        self.open == 0 && self.log.is_some()
    }

    /// Whether new transactions have to wait. The gate opens by itself if an open one doesn't end in time. If none is
    /// open, only a flush is on its way. Nobody gets an answer before that anyway, and a new commit would need one more.
    fn is_shut(&self) -> bool {
        self.shut.is_some_and(|end| self.open == 0 || Instant::now() < end)
    }

    /// Whether it is time for a VACUUM.
    fn is_due(&self) -> bool {
        self.written > FEW.max(self.left / 2) || self.steps > STEPS * FEW.max(self.left)
    }

    /// Counts from here on, since there was a VACUUM.
    fn count_anew(&mut self) {
        (self.written, self.left, self.steps) = (0, self.db.stored(), 0);
        self.updated.clear();
    }
}

/// A panic in the middle of a statement can leave a half-made change, so nobody may go on after one.
fn checked(engine: LockResult<MutexGuard<'_, Engine>>) -> MutexGuard<'_, Engine> {
    engine.unwrap_or_else(|poisoned| {
        let mut engine = poisoned.into_inner();
        engine.broken.get_or_insert_with(|| {
            Error::new("XX000", "a statement stopped in the middle, so the database has to be opened again")
        });
        engine
    })
}

/// For a commit that is whole and that the engine can't use. That is no damage, so it may not be cut off.
fn newer(good: usize) -> Error {
    let message = format!(
        "the log has a whole commit that this version of LemmaDB can't use, behind {good} bytes of others. A newer \
         version may have written it, and that one can open the database. The log wasn't changed."
    );
    Error::new("0A000", message)
}

/// How many whole commits there are in what recovery couldn't use, if `last` is the number of the last good one.
fn commits_in(rest: &[u8], mut last: u64) -> usize {
    let (mut found, mut at, mut from) = (0, 0, 0);
    // Somebody's data can look like the beginning of a commit as often as it likes, so this ends after some work.
    let mut work = 4 * rest.len();
    while let Some(next) = rest[at..].windows(4).position(|bytes| bytes == b"LMW1") {
        at += next;
        // Those between the last one and this one had to have room for their heads at least.
        let most = last + 1 + ((at - from) / BEFORE_COMMIT) as u64;
        let Some((number, size)) = numbers(&rest[at..]).filter(|it| (last + 1..=most).contains(&it.0)) else {
            at += 1;
            continue;
        };
        let Some(left) = work.checked_sub(size) else { break };
        work = left;
        let commit = &rest[at..at + BEFORE_COMMIT + size];
        let mut same = Vec::new();
        if lemma_wal::append_frame(&mut same, number, &commit[BEFORE_COMMIT..]) && same == commit {
            (found, last, at) = (found + 1, number, at + commit.len());
            from = at;
        } else {
            at += 1;
        }
    }
    found
}

/// The number of the commit that begins here, and how many bytes it has behind its head, if they are all there
fn numbers(commit: &[u8]) -> Option<(u64, usize)> {
    let size = u32::from_be_bytes(commit.get(4..8)?.try_into().ok()?) as usize;
    let number = u64::from_be_bytes(commit.get(8..16)?.try_into().ok()?);
    (size <= commit.len().checked_sub(BEFORE_COMMIT)?).then_some((number, size))
}

/// How many of these bytes one write takes: as many commits as it can have, and one in any case
fn one_write(log: &[u8]) -> usize {
    let mut end = 0;
    while let Some((_, size)) = numbers(&log[end..]).filter(|it| end == 0 || end + BEFORE_COMMIT + it.1 <= MOST) {
        end += BEFORE_COMMIT + size;
    }
    end
}

/// New transactions wait at the gate for so long at most, since somebody can be idle in one that is open.
const PATIENCE: Duration = Duration::from_secs(1);
/// If that wasn't enough, the gate stays open for this many times as long.
const REST: u32 = 10;
/// Without threads nobody can end a transaction while another session waits.
const HAS_THREADS: bool = !cfg!(all(target_family = "wasm", not(target_feature = "atomics")));

/// VACUUM reads every row, so it waits until this many were written and as many as half of all.
const FEW: usize = 1000;
/// VACUUM can take this many steps over old versions in the time that it needs to read a row.
const STEPS: usize = 20;

impl Store {
    pub fn open(mut log: Box<dyn Log>) -> Result<(Store, Recovered), Error> {
        let bytes = log.read()?;
        let (mut db, mut good) = Db::recover(&bytes);
        let mut behind = 0;
        if good < bytes.len() {
            let (commits, end) = lemma_wal::recover(&bytes);
            if end > good {
                return Err(newer(good));
            }
            behind = commits_in(&bytes[good..], commits.len() as u64);
        }
        // CREATE INDEX happened as a whole or not at all, like any other statement.
        if let Some(before) = half_an_index(&mut db, &bytes[..good]) {
            // This one goes first, so that there are never two in memory.
            drop(db);
            (db, good) = Db::recover(&bytes[..before]);
        }
        let (whole, rest) = bytes.split_at(good);
        log.cut(whole, rest)?;
        let good = good as u64;
        let left = db.stored();
        let engine = Engine {
            db,
            log: Some(log),
            base: 0,
            durable: good,
            numbers: 0..0,
            open: 0,
            ends: 0,
            shut: None,
            rest: None,
            patience: PATIENCE,
            tables: Tables::default(),
            written: 0,
            left,
            updated: HashMap::new(),
            steps: 0,
            broken: None,
        };
        // Nobody looks for a shorter log before this one has grown, so whoever only reads never waits for a copy.
        let kept = Kept { look: good as usize, ..Kept::default() };
        let (engine, kept) = (Mutex::new(engine), Mutex::new(kept));
        let (ended, freed, flushed, failed) = Default::default();
        let store = Store { engine, ended, freed, flushed, failed, kept };
        Ok((store, Recovered { good, cut: rest.len() as u64, behind }))
    }

    /// Takes the engine, for one statement or a part of one.
    pub fn enter(&self) -> Result<Turn<'_>, Error> {
        let turn = Turn { store: self, engine: Some(checked(self.engine.lock())) };
        turn.engine().sound()?;
        Ok(turn)
    }

    /// Wakes everybody who waits for a transaction, since there is something new besides its end.
    fn wake_all(&self) {
        self.ended.notify_all();
        self.freed.notify_all();
    }

    /// Waits until nobody can go on, and says why.
    pub fn failure(&self) -> Error {
        let mut engine = checked(self.engine.lock());
        loop {
            match &engine.broken {
                Some(error) => return error.clone(),
                None => engine = checked(self.failed.wait(engine)),
            }
        }
    }

    pub fn log_bytes(&self) -> Result<Vec<u8>, Error> {
        let turn = self.enter()?;
        let bytes = turn.engine().db.log().to_vec();
        turn.finish()?;
        Ok(bytes)
    }
}

/// Stops the statement that a session is at, from any thread.
#[derive(Clone)]
pub struct CancelToken {
    store: Arc<Store>,
    asked: Arc<AtomicBool>,
}

impl CancelToken {
    /// The statement ends with an error as soon as it looks up from its work, and at once if it waits for another
    /// transaction. A commit that is on its way isn't stopped. If the session does nothing, this does nothing.
    pub fn cancel(&self) {
        self.asked.store(true, Ordering::Relaxed);
        // Whoever has the engine now either sees that, or sleeps by the time that this has the engine.
        drop(self.store.engine.lock());
        self.store.wake_all();
    }
}

/// What ends a statement before it is done: somebody asks for it, or its time is up.
#[derive(Clone, Default)]
pub struct Limits {
    asked: Arc<AtomicBool>,
    end: Option<Instant>,
    /// How long it may wait for others before it can write one row
    patience: Option<Duration>,
}

impl Limits {
    pub fn token(&self, store: &Arc<Store>) -> CancelToken {
        CancelToken { store: store.clone(), asked: self.asked.clone() }
    }

    /// Forgets a request that came too late for what it was about.
    pub fn forget(&self) {
        self.asked.store(false, Ordering::Relaxed);
    }

    /// Sets the time for the next statement, from now on.
    pub fn start(&mut self, time: Option<Duration>, patience: Option<Duration>) {
        self.end = time.map(|time| Instant::now() + time);
        self.patience = patience;
    }

    /// Whether the statement may go on. Most loops over rows ask this for each one. Reading a table, sorting and adding
    /// up don't ask, so a statement first finishes such a step.
    pub fn check(&self) -> Result<(), Error> {
        if self.asked.load(Ordering::Relaxed) {
            return Err(Error::new("57014", "canceling statement due to user request"));
        }
        if self.end.is_some_and(|end| Instant::now() >= end) {
            return Err(Error::new("57014", "canceling statement due to statement timeout"));
        }
        Ok(())
    }

    /// Whether it may wait for others, and until when at most. After that it asks again.
    fn wait(&self, since: &mut Option<Instant>) -> Result<Option<Instant>, Error> {
        self.check()?;
        let Some(patience) = self.patience else { return Ok(self.end) };
        let late = *since.get_or_insert_with(Instant::now) + patience;
        if Instant::now() >= late {
            return Err(Error::new("55P03", "canceling statement due to lock timeout"));
        }
        Ok(Some(self.end.map_or(late, |end| end.min(late))))
    }
}

/// The engine, while one session has it.
pub struct Turn<'a> {
    store: &'a Store,
    // `None` only while this session sleeps or flushes.
    engine: Option<MutexGuard<'a, Engine>>,
}

impl Turn<'_> {
    fn engine(&self) -> &Engine {
        self.engine.as_ref().expect("a turn has the engine")
    }

    fn engine_mut(&mut self) -> &mut Engine {
        self.engine.as_mut().expect("a turn has the engine")
    }

    /// The engine, for whoever only reads
    pub fn view(&self) -> &Db {
        &self.engine().db
    }

    /// Transactions begin and end through the turn, so that others hear of it, and it counts the updates. All else
    /// goes through this.
    pub fn db(&mut self) -> &mut Db {
        &mut self.engine_mut().db
    }

    /// Changes a row. The old version stays until the next VACUUM, and whoever looks for the row steps over it.
    /// So a row that changes all the time, such as a counter, needs that VACUUM long before the others do.
    pub fn update(&mut self, xid: u64, table: usize, id: u64, row: Vec<Value>) -> Outcome {
        let engine = self.engine_mut();
        let outcome = engine.db.update(xid, table, id, row);
        if outcome == Outcome::Done {
            let times = engine.updated.entry((table, id)).or_default();
            engine.steps += *times;
            *times += 1;
        }
        outcome
    }

    /// Begins a transaction. If it can stay open after this turn, `pass` comes before.
    pub fn begin(&mut self, repeatable: bool) -> u64 {
        let engine = self.engine_mut();
        engine.open += 1;
        engine.db.begin(repeatable)
    }

    /// Commits, and `finish` then makes it durable. `written` is how many rows the transaction wrote.
    pub fn commit(&mut self, xid: u64, written: usize) -> Outcome {
        let outcome = self.engine_mut().db.commit(xid);
        self.ended(xid, outcome, written);
        outcome
    }

    /// Commits the number of a `serial` column that was used, before its transaction ends. If the program stops before
    /// that, it can be given again, as in PostgreSQL.
    pub fn commit_number(&mut self, xid: u64) -> Outcome {
        let engine = self.engine_mut();
        let start = engine.needed();
        let outcome = engine.db.commit(xid);
        engine.numbers = start..engine.end();
        outcome
    }

    /// Ends a transaction that is open, also one that the engine has undone after an error. Others may
    /// wait for it, so it is better done at the error than at the ROLLBACK that follows.
    pub fn abort(&mut self, xid: u64, written: usize) {
        let outcome = self.engine_mut().db.abort(xid);
        self.ended(xid, outcome, written);
    }

    fn ended(&mut self, xid: u64, outcome: Outcome, written: usize) {
        // It had ended before.
        if outcome == Outcome::NoTransaction {
            return;
        }
        let engine = self.engine_mut();
        engine.open -= 1;
        engine.ends += 1;
        engine.written += written;
        if written > 0 {
            // It can have taken numbers, and those are stored with its end.
            engine.numbers = 0..0;
        }
        if engine.tables.end(xid) {
            self.store.freed.notify_all();
        }
        self.tidy();
        self.store.ended.notify_all();
    }

    /// Runs a VACUUM if it is time for one.
    pub fn tidy(&mut self) {
        if self.engine().is_due() {
            self.vacuum();
        }
    }

    /// Frees what nobody can see any more, and gives how many versions that were.
    pub fn vacuum(&mut self) -> usize {
        let engine = self.engine_mut();
        let gone = engine.db.vacuum();
        engine.count_anew();
        gone
    }

    /// Says that a transaction writes to a table, or closes it for all others that write. Either holds until it ends.
    /// This waits as long as others are in the way, and gives whether it had to.
    ///
    /// `since` is when the first wait for the same thing began, and this sets it if that is this one.
    pub fn claim(
        &mut self,
        xid: u64,
        table: usize,
        closes: bool,
        limits: &Limits,
        since: &mut Option<Instant>,
    ) -> Result<bool, Error> {
        self.engine_mut().tables.claim(xid, table, closes);
        let is_late = self.engine().tables.waits(xid);
        if is_late {
            self.give_way(xid, limits, since)?;
        }
        Ok(is_late)
    }

    /// Waits until this other transaction has ended, which has a row or a key that is wanted.
    pub fn wait_for(
        &mut self,
        xid: u64,
        holder: u64,
        limits: &Limits,
        since: &mut Option<Instant>,
    ) -> Result<(), Error> {
        self.engine_mut().tables.wait_for(xid, holder);
        self.give_way(xid, limits, since)
    }

    /// Lets the others work until this transaction waits for nobody any more.
    fn give_way(&mut self, xid: u64, limits: &Limits, since: &mut Option<Instant>) -> Result<(), Error> {
        while self.engine().tables.is_stuck(xid) {
            if !self.engine_mut().tables.let_pass() {
                return Err(Error::new("40P01", "deadlock detected"));
            }
            self.store.freed.notify_all();
        }
        let store = self.store;
        while self.engine().tables.waits(xid) {
            self.doze(&store.freed, None, limits, since)?;
        }
        Ok(())
    }

    /// Lets the others work until any transaction has ended.
    pub fn wait(&mut self, limits: &Limits, since: &mut Option<Instant>) -> Result<(), Error> {
        let store = self.store;
        let before = self.engine().ends;
        while self.engine().ends == before {
            self.doze(&store.ended, None, limits, since)?;
        }
        Ok(())
    }

    /// Waits while the gate is shut.
    pub fn pass(&mut self, limits: &Limits, since: &mut Option<Instant>) -> Result<(), Error> {
        let store = self.store;
        while self.engine().is_shut() {
            let end = self.engine().shut.filter(|_| self.engine().open > 0);
            self.doze(&store.ended, end, limits, since)?;
        }
        Ok(())
    }

    /// Waits until no transaction is open and nobody writes to the log, however long that takes. From then on this
    /// turn can change what all of them rest on. The session can't have one open itself.
    pub fn alone(&mut self, limits: &Limits, since: &mut Option<Instant>) -> Result<(), Error> {
        while !self.try_alone(limits, since)? {
            // As long as none of them has ended there is no use in trying it again.
            self.wait(limits, since)?;
        }
        Ok(())
    }

    /// Like `alone`, but this waits only for as long as the gate can be shut, and says whether that was enough. If it
    /// wasn't, the gate stays open for a while, and until then this gives up at once if a transaction is open.
    pub fn try_alone(&mut self, limits: &Limits, since: &mut Option<Instant>) -> Result<bool, Error> {
        // Another session may have shut it for a reason of its own.
        self.pass(limits, since)?;
        if self.engine().is_quiet() || !HAS_THREADS {
            return Ok(self.engine().is_quiet());
        }
        let start = Instant::now();
        if self.engine().open > 0 && self.engine().rest.is_some_and(|rest| start < rest) {
            return Ok(false);
        }
        let end = start + self.engine().patience;
        self.engine_mut().shut = Some(end);
        let is_alone = self.quiet(end, limits, since);
        self.engine_mut().shut = None;
        if is_alone != Ok(true) {
            self.engine_mut().rest = Some(Instant::now() + REST * start.elapsed());
        }
        self.store.ended.notify_all();
        is_alone
    }

    /// Waits for the transactions that are open, but not beyond `end`, and then for the flush that is on its way.
    fn quiet(&mut self, end: Instant, limits: &Limits, since: &mut Option<Instant>) -> Result<bool, Error> {
        let store = self.store;
        while !self.engine().is_quiet() {
            if self.engine().open == 0 {
                // A flush comes to its end by itself.
                self.doze(&store.flushed, None, limits, since)?;
            } else if Instant::now() < end {
                self.doze(&store.ended, Some(end), limits, since)?;
            } else {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Sleeps until `until` is told, but not beyond `end`, and not for longer than the statement may wait.
    fn doze(
        &mut self,
        until: &Condvar,
        end: Option<Instant>,
        limits: &Limits,
        since: &mut Option<Instant>,
    ) -> Result<(), Error> {
        if !HAS_THREADS {
            return Err(Error::new("55P03", "canceling statement due to lock timeout")
                .detail("There are no threads here, so the other transaction can't end while this one waits."));
        }
        match [end, limits.wait(since)?].into_iter().flatten().min() {
            Some(end) => self.sleep_until(until, end),
            None => self.sleep(until),
        }
        self.engine().sound()
    }

    fn sleep(&mut self, until: &Condvar) {
        let engine = self.engine.take().expect("a turn has the engine");
        self.engine = Some(checked(until.wait(engine)));
    }

    fn sleep_until(&mut self, until: &Condvar, end: Instant) {
        let engine = self.engine.take().expect("a turn has the engine");
        let woken = until.wait_timeout(engine, end.saturating_duration_since(Instant::now()));
        self.engine = Some(checked(woken.map(|it| it.0).map_err(|it| PoisonError::new(it.into_inner().0))));
    }

    /// How long the log is, for whoever decides whether it is time for a shorter one.
    pub fn log_len(&self) -> usize {
        self.engine().db.log().len()
    }

    /// Puts a shorter log in place of this one. The turn has to be alone.
    ///
    /// `build` makes another engine with the same content, and leaves this one as it is. Commits that weren't
    /// durable yet are part of that content, so they are durable once the new log is. After most errors the
    /// old log and the old engine go on.
    pub fn shorten(&mut self, build: impl FnOnce(&mut Db) -> Result<Db, Error>) -> Result<(), Error> {
        let engine = self.engine_mut();
        assert!(engine.is_quiet(), "the others would go on with the old engine");
        let db = build(&mut engine.db)?;
        let log = engine.log.as_mut().expect("nobody writes to the log");
        let old = &engine.db.log()[..(engine.durable - engine.base) as usize];
        // The same bytes needn't be written again. So if the log reads as the old one below, it is that one.
        if db.log() != old
            && let Err(error) = log.replace(db.log())
        {
            // A disk without room for a second log is no reason to stop, if the old one is still in place.
            let is_old = log.read().is_ok_and(|now| now == old);
            return Err(if is_old { error.into() } else { self.break_with(error) });
        }
        engine.base = engine.end();
        engine.db = db;
        engine.count_anew();
        engine.durable = engine.end();
        Ok(())
    }

    /// Lets go of the engine, and returns once all that this turn has done or seen is durable. Call it
    /// before any answer. An error is one too: "duplicate key" tells of a row.
    pub fn finish(mut self) -> Result<(), Error> {
        let store = self.store;
        let end = self.engine().needed();
        while self.engine().durable < end {
            if let Err(error) = self.engine().sound() {
                // Nobody can say before the next start which of the commits that waited are stored.
                return Err(error.detail("Whether this transaction was committed is unknown."));
            }
            match self.engine_mut().log.take() {
                Some(log) => self.flush(log),
                None => self.sleep(&store.flushed),
            }
        }
        Ok(())
    }

    /// Writes what isn't durable yet, for everybody who waits for it. The others work meanwhile.
    fn flush(&mut self, mut log: Box<dyn Log>) {
        let engine = self.engine.take().expect("a turn has the engine");
        let late = &engine.db.log()[(engine.durable - engine.base) as usize..];
        let bytes = late[..one_write(late)].to_vec();
        let end = engine.durable + bytes.len() as u64;
        drop(engine);
        // A log that panics has left nobody knows what, as one that fails.
        let done = catch_unwind(AssertUnwindSafe(|| log.append(&bytes)))
            .unwrap_or_else(|_| Err(io::Error::other("the program stopped in the middle of it")));
        self.engine = Some(checked(self.store.engine.lock()));
        self.engine_mut().log = Some(log);
        match done {
            Ok(()) => self.engine_mut().durable = end,
            Err(error) => drop(self.break_with(error)),
        }
        self.store.flushed.notify_all();
    }

    /// After a write that failed nobody can know what is stored, so nobody goes on.
    fn break_with(&mut self, error: io::Error) -> Error {
        let error = Error::from(error);
        let error = Error { message: format!("could not write the log: {}", error.message), ..error }
            .hint("Open the database again to see what is stored.");
        self.store.wake_all();
        self.store.failed.notify_all();
        self.engine_mut().broken.get_or_insert(error).clone()
    }
}

impl Drop for Turn<'_> {
    /// After a panic, those who wait for a transaction have to hear that nobody can go on.
    fn drop(&mut self) {
        self.engine = None;
        if self.store.engine.is_poisoned() {
            self.store.wake_all();
            self.store.failed.notify_all();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::sync::Arc;
    use std::sync::mpsc::{Receiver, channel};
    use std::thread;
    use std::time::Duration;

    /// A disk that a test can look at, hold up and break
    #[derive(Default)]
    struct Disk {
        bytes: Vec<u8>,
        /// How many of them are left after a power cut
        durable: usize,
        flushes: usize,
        /// It breaks once it has taken this many more bytes. If that was all of a write, only the flush fails.
        room: Option<usize>,
        /// It panics where it would give an error.
        panics: bool,
        /// Writes wait while this is set.
        held: bool,
        broken: bool,
        /// Writes after one that failed. There must be none.
        late: usize,
    }

    impl Disk {
        /// How many of the bytes fit, and whether the write works.
        fn take(&mut self, size: usize) -> (usize, bool) {
            self.late += usize::from(self.broken);
            self.broken |= self.room.is_some_and(|room| room <= size);
            let fits = if self.broken { self.room.unwrap_or(0) } else { size };
            self.room = self.room.map(|room| room - fits);
            (fits, !self.broken)
        }

        fn after_a_power_cut(&self) -> Vec<i64> {
            numbers(&mut Db::recover(&self.bytes[..self.durable]).0)
        }
    }

    /// The log of a store, on a disk that the test has too
    #[derive(Clone, Default)]
    struct Shared(Arc<(Mutex<Disk>, Condvar)>);

    impl Shared {
        fn disk(&self) -> MutexGuard<'_, Disk> {
            self.0.0.lock().unwrap()
        }

        fn hold(&self, held: bool) {
            self.disk().held = held;
            self.0.1.notify_all();
        }

        fn result(&self, works: bool) -> io::Result<()> {
            let panics = self.disk().panics;
            assert!(works || !panics, "the test wants this panic");
            if works { Ok(()) } else { Err(io::Error::new(io::ErrorKind::StorageFull, "the disk is full")) }
        }
    }

    impl Log for Shared {
        fn read(&mut self) -> io::Result<Vec<u8>> {
            Ok(self.disk().bytes.clone())
        }

        fn cut(&mut self, log: &[u8], rest: &[u8]) -> io::Result<()> {
            let mut disk = self.disk();
            assert_eq!(disk.bytes.split_off(log.len()), rest);
            assert_eq!(disk.bytes, log);
            disk.durable = log.len();
            Ok(())
        }

        fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
            let mut disk = self.0.1.wait_while(self.disk(), |disk| disk.held).unwrap();
            let (fits, works) = disk.take(bytes.len());
            disk.bytes.extend_from_slice(&bytes[..fits]);
            if works {
                disk.durable = disk.bytes.len();
                disk.flushes += 1;
            }
            drop(disk);
            self.result(works)
        }

        /// Without room for all of it, the old log stays and the disk goes on. If only the last flush
        /// fails, the new log is there and nobody can know it.
        fn replace(&mut self, bytes: &[u8]) -> io::Result<()> {
            let mut disk = self.disk();
            if disk.room.is_some_and(|room| room < bytes.len()) {
                return Err(io::Error::new(io::ErrorKind::StorageFull, "no room for a second log"));
            }
            let (fits, works) = disk.take(bytes.len());
            disk.bytes = bytes.to_vec();
            disk.durable = fits;
            drop(disk);
            self.result(works)
        }
    }

    /// Longer than any test takes
    const HOUR: Duration = Duration::from_secs(3600);

    /// A store on this disk, with one table of numbers. Its gate doesn't open only because the machine is slow.
    fn open(disk: &Shared) -> Arc<Store> {
        let (store, found) = Store::open(Box::new(disk.clone())).unwrap();
        let mut turn = store.enter().unwrap();
        turn.engine_mut().patience = HOUR;
        if found.good == 0 {
            turn.db().create_table(1).unwrap();
        }
        turn.finish().unwrap();
        Arc::new(store)
    }

    /// What is there after a new start. The disk works again, as one that was full and has been emptied.
    fn reopen(disk: &Shared) -> Arc<Store> {
        let bytes = disk.disk().bytes.clone();
        *disk.disk() = Disk { bytes, ..Disk::default() };
        open(disk)
    }

    fn commit(turn: &mut Turn, number: i64) {
        let xid = turn.begin(false);
        assert!(matches!(turn.db().insert(xid, 0, vec![Value::Int(number)]), Outcome::Row(_)));
        assert_eq!(turn.commit(xid, 1), Outcome::Done);
    }

    fn insert(store: &Store, number: i64) -> Result<(), Error> {
        let mut turn = store.enter()?;
        turn.pass(&Limits::default(), &mut None)?;
        commit(&mut turn, number);
        turn.finish()
    }

    /// A transaction that stays open
    fn begin(store: &Store) -> u64 {
        store.enter().unwrap().begin(false)
    }

    fn numbers(db: &mut Db) -> Vec<i64> {
        let xid = db.begin(false);
        let rows = db.scan(xid, 0).unwrap_or_default();
        db.abort(xid);
        rows.iter().map(|(_, row)| number(row)).collect()
    }

    fn number(row: &[Value]) -> i64 {
        let Value::Int(number) = row[0] else { panic!("the tables have numbers only") };
        number
    }

    fn read(store: &Store) -> Result<Vec<i64>, Error> {
        let mut turn = store.enter()?;
        let seen = numbers(turn.db());
        turn.finish()?;
        Ok(seen)
    }

    /// Runs a session on a thread of its own. The answer comes through the channel, if it comes.
    fn session<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Receiver<T> {
        let (tell, answer) = channel();
        thread::spawn(move || tell.send(work()));
        answer
    }

    fn soon<T>(answer: &Receiver<T>) -> T {
        answer.recv_timeout(Duration::from_secs(20)).expect("the session has to end")
    }

    fn waits<T>(answer: &Receiver<T>) -> bool {
        answer.recv_timeout(Duration::from_millis(50)).is_err()
    }

    /// A start writes the last of these writes again, so none may have more than that.
    #[test]
    fn one_write_has_whole_commits_and_not_too_many() {
        let half = MOST / 2 - BEFORE_COMMIT;
        let cases: [(&[usize], usize); 5] = [
            (&[0, 5, 0], 3),
            (&[half, half, 0], 2),
            (&[half, half + 1, 0], 1),
            (&[MOST - BEFORE_COMMIT, 0], 1),
            (&[0, MOST - BEFORE_COMMIT], 1),
        ];
        for (sizes, count) in cases {
            let mut log = Vec::new();
            for size in sizes {
                log.extend([&b"LMW1"[..], &(*size as u32).to_be_bytes(), &[0; 12]].concat());
                log.resize(log.len() + size, 0);
            }
            assert_eq!(one_write(&log), sizes[..count].iter().map(|size| BEFORE_COMMIT + size).sum());
        }
    }

    #[test]
    fn a_write_can_stop_at_any_byte() {
        let mut whole = 0;
        for room in 0.. {
            let disk = Shared::default();
            let store = open(&disk);
            disk.disk().room = Some(room);
            let done = (1..=5).take_while(|n| insert(&store, *n).is_ok()).count() as i64;
            if done == 5 {
                break;
            }
            assert_eq!(read(&store).unwrap_err().code, "53100");
            assert_eq!(insert(&store, 9).unwrap_err().message, "could not write the log: the disk is full");
            assert_eq!(disk.disk().late, 0);

            let store = reopen(&disk);
            let found = read(&store).unwrap();
            // The commit in doubt is there if all its bytes were written, and only the flush failed.
            whole += usize::from(found.len() as i64 == done + 1);
            assert!(found == Vec::from_iter(1..=done) || found == Vec::from_iter(1..=done + 1));
            insert(&store, 100).unwrap();
            assert_eq!(read(&reopen(&disk)).unwrap(), [&found[..], &[100]].concat());
        }
        assert_eq!(whole, 5);
    }

    /// Waits until the engine has this many rows, durable or not.
    fn until(store: &Store, rows: usize) {
        while numbers(store.enter().unwrap().db()).len() < rows {
            thread::yield_now();
        }
    }

    #[test]
    fn commits_that_come_during_a_flush_share_the_next() {
        let disk = Shared::default();
        let store = open(&disk);
        let before = disk.disk().flushes;
        disk.hold(true);
        let sessions = Vec::from_iter((0..8).map(|n| {
            let (store, disk) = (store.clone(), disk.clone());
            session(move || {
                insert(&store, n).unwrap();
                disk.disk().after_a_power_cut().contains(&n)
            })
        }));
        until(&store, 8);
        assert!(sessions.iter().all(waits), "acknowledged before the flush was over");
        disk.hold(false);
        assert!(sessions.iter().all(soon), "acknowledged before it was durable");
        assert_eq!(disk.disk().flushes - before, 2);
    }

    #[test]
    fn a_reader_waits_until_what_it_saw_is_durable() {
        for breaks in [false, true] {
            let disk = Shared::default();
            let store = open(&disk);
            disk.hold(true);
            let (one, other) = (store.clone(), store.clone());
            let writer = session(move || insert(&one, 7));
            until(&store, 1);
            let reader = session(move || read(&other));
            assert!(waits(&reader), "it told of a commit that a power cut could undo");
            disk.disk().room = breaks.then_some(10);
            disk.hold(false);
            assert_eq!(soon(&writer).is_err(), breaks);
            assert_eq!(soon(&reader).ok(), (!breaks).then_some(vec![7]));
        }
    }

    /// Whoever takes numbers can have seen what others have committed before, and only waits for that.
    #[test]
    fn nobody_waits_for_a_number() {
        let disk = Shared::default();
        let store = open(&disk);
        let take = |store: Arc<Store>| {
            session(move || {
                let mut turn = store.enter()?;
                for number in [8, 9] {
                    let xid = turn.db().begin(false);
                    assert!(matches!(turn.db().insert(xid, 0, vec![Value::Int(number)]), Outcome::Row(_)));
                    assert_eq!(turn.commit_number(xid), Outcome::Done);
                }
                turn.finish()
            })
        };
        disk.hold(true);
        assert_eq!(soon(&take(store.clone())), Ok(()));
        let (one, two) = (store.clone(), store.clone());
        // Everything else is waited for, whatever it is.
        let table = session(move || {
            let mut turn = one.enter()?;
            turn.db().create_table(1);
            turn.finish()
        });
        assert!(waits(&table));
        let writer = session(move || insert(&two, 1));
        until(&store, 3);
        let late = take(store.clone());
        assert!(waits(&late), "it could tell of a commit that a power cut could undo");
        disk.hold(false);
        assert_eq!((soon(&table), soon(&writer), soon(&late)), (Ok(()), Ok(()), Ok(())));
        assert_eq!(disk.disk().after_a_power_cut()[..3], [8, 9, 1]);
    }

    /// One session holds a row, one waits for it, one flushes, and one waits for that flush. One has shut the gate for
    /// a shorter log, and one waits there. Gives the store, and what the last five get once the disk goes on.
    fn six_sessions(disk: &Shared) -> (Arc<Store>, [Receiver<Result<(), Error>>; 5]) {
        let store = open(disk);
        insert(&store, 1).unwrap();
        let mut turn = store.enter().unwrap();
        let holder = turn.begin(false);
        assert_eq!(turn.db().delete(holder, 0, 1), Outcome::Done);
        turn.finish().unwrap();
        disk.hold(true);
        let [one, two, three, four, five] = [(); 5].map(|_| store.clone());
        let waiter = session(move || {
            let mut turn = one.enter()?;
            let xid = turn.begin(false);
            while turn.db().delete(xid, 0, 1) == Outcome::Blocked(holder) {
                turn.wait_for(xid, holder, &Limits::default(), &mut None)?;
            }
            Ok(())
        });
        assert!(waits(&waiter));
        let flusher = session(move || insert(&two, 2));
        until(&store, 2);
        let follower = session(move || insert(&three, 3));
        until(&store, 3);
        assert!(waits(&follower));
        let shorter = session(move || shorten(&four).map(drop));
        until_shut(&store);
        let late = session(move || insert(&five, 4));
        assert!(waits(&late));
        (store, [waiter, flusher, follower, shorter, late])
    }

    fn until_shut(store: &Store) {
        while store.enter().unwrap().engine().shut.is_none() {
            thread::yield_now();
        }
    }

    #[test]
    fn after_a_failed_write_everybody_gets_an_error() {
        for panics in [false, true] {
            let disk = Shared::default();
            let (store, waiting) = six_sessions(&disk);
            (disk.disk().room, disk.disk().panics) = (Some(5), panics);
            disk.hold(false);
            let code = if panics { "58030" } else { "53100" };
            assert_eq!(waiting.each_ref().map(|it| soon(it).unwrap_err().code), [code; 5]);
            assert_eq!(insert(&store, 4).unwrap_err().code, code);
            assert_eq!(read(&store).unwrap_err().code, code);
            assert_eq!(shorten(&store).unwrap_err().code, code);
            assert_eq!(disk.disk().late, 0);
            assert_eq!(read(&reopen(&disk)).unwrap(), [1]);
        }
    }

    #[test]
    fn a_panic_in_a_statement_wakes_those_who_wait() {
        let disk = Shared::default();
        let (store, [waiter, flusher, follower, shorter, late]) = six_sessions(&disk);
        let other = store.clone();
        let panics = session(move || {
            let _turn = other.enter().unwrap();
            panic!("the test wants this panic");
        });
        assert!(panics.recv().is_err());
        assert_eq!([waiter, shorter, late].map(|it| soon(&it).unwrap_err().code), ["XX000"; 3]);
        assert_eq!(read(&store).unwrap_err().code, "XX000");
        // This commit was whole before the panic, so its flush counts.
        disk.hold(false);
        soon(&flusher).unwrap();
        assert_eq!(soon(&follower).unwrap_err().code, "XX000");
        assert_eq!(read(&reopen(&disk)).unwrap(), [1, 2]);
    }

    /// Another engine with the same rows, and with the same ids if none was deleted
    fn rebuild(db: &mut Db) -> Result<Db, Error> {
        let mut new = Db::new();
        let (from, to) = (db.begin(false), new.begin(false));
        for table in 0.. {
            let Some(rows) = db.scan(from, table) else { break };
            new.create_table(1).unwrap();
            for (_, row) in rows {
                assert!(matches!(new.insert(to, table, row), Outcome::Row(_)));
            }
        }
        db.abort(from);
        assert_eq!(new.commit(to), Outcome::Done);
        Ok(new)
    }

    /// As VACUUM does it
    fn shorten(store: &Store) -> Result<bool, Error> {
        let mut turn = store.enter()?;
        let is_alone = turn.try_alone(&Limits::default(), &mut None)?;
        if is_alone {
            turn.shorten(rebuild)?;
        }
        Ok(is_alone)
    }

    #[test]
    fn a_shorter_log_has_what_was_not_durable_yet() {
        let disk = Shared::default();
        let store = open(&disk);
        for n in 1..=50 {
            insert(&store, n).unwrap();
        }
        let mut turn = store.enter().unwrap();
        let long = turn.log_len();
        let xid = turn.begin(false);
        for id in 1..=48 {
            assert_eq!(turn.db().delete(xid, 0, id), Outcome::Done);
        }
        turn.engine_mut().patience = Duration::ZERO;
        drop(turn);
        assert_eq!(shorten(&store), Ok(false), "a transaction was open");

        // Nobody has flushed these two.
        let mut turn = store.enter().unwrap();
        assert_eq!(turn.commit(xid, 48), Outcome::Done);
        commit(&mut turn, 51);
        turn.abort(xid, 0);
        assert_eq!(turn.engine().open, 0, "a transaction can end only once");
        drop(turn);
        assert_eq!(disk.disk().after_a_power_cut().len(), 50);
        assert_eq!(shorten(&store), Ok(true));
        assert_eq!(disk.disk().after_a_power_cut(), [49, 50, 51]);
        assert!(store.enter().unwrap().log_len() < long / 5);

        // The positions go on from there.
        let flushes = disk.disk().flushes;
        assert_eq!(read(&store).unwrap(), [49, 50, 51]);
        assert_eq!(disk.disk().flushes, flushes);
        insert(&store, 52).unwrap();
        assert_eq!(disk.disk().flushes, flushes + 1);
        assert_eq!(disk.disk().after_a_power_cut(), [49, 50, 51, 52]);
        assert_eq!(store.log_bytes().unwrap(), disk.disk().bytes);

        // The second time there is nothing to write, so it needs no room.
        assert_eq!(shorten(&store), Ok(true));
        disk.disk().room = Some(0);
        assert_eq!(shorten(&store), Ok(true));
        disk.disk().room = None;
        insert(&store, 53).unwrap();
        assert_eq!(disk.disk().after_a_power_cut(), [49, 50, 51, 52, 53]);
    }

    #[test]
    fn a_log_can_get_shorter_while_sessions_wait_for_a_flush() {
        // Who gets the engine first after the flush is up to the system, so this tries it often.
        for _ in 0..50 {
            let disk = Shared::default();
            let store = open(&disk);
            disk.hold(true);
            let (one, two, three) = (store.clone(), store.clone(), store.clone());
            let flusher = session(move || insert(&one, 1));
            until(&store, 1);
            let follower = session(move || insert(&two, 2));
            until(&store, 2);
            let shorter = session(move || shorten(&three));
            thread::sleep(Duration::from_millis(1));
            disk.hold(false);
            assert_eq!((soon(&flusher), soon(&follower), soon(&shorter)), (Ok(()), Ok(()), Ok(true)));
            assert_eq!(disk.disk().after_a_power_cut(), [1, 2]);
        }
    }

    #[test]
    fn a_shorter_log_can_fail_and_the_old_one_goes_on() {
        let mut broken = 0;
        for room in 0.. {
            let disk = Shared::default();
            let store = open(&disk);
            for n in 1..=3 {
                insert(&store, n).unwrap();
            }
            // Nobody has flushed this one.
            commit(&mut store.enter().unwrap(), 4);
            disk.disk().room = Some(room);
            let done = shorten(&store);
            if done == Ok(true) {
                break;
            }
            assert_eq!(done.unwrap_err().code, "53100");
            disk.disk().room = None;
            let went_on = insert(&store, 5).is_ok();
            broken += usize::from(!went_on);
            assert_eq!(disk.disk().late, 0);
            assert_eq!(read(&reopen(&disk)).unwrap(), Vec::from_iter(1..=if went_on { 5 } else { 4 }));
        }
        assert_eq!(broken, 1, "only a flush that fails after the change leaves doubt");
    }

    #[test]
    fn new_transactions_wait_until_the_open_ones_have_ended() {
        let disk = Shared::default();
        let store = open(&disk);
        let xid = begin(&store);
        let (one, two) = (store.clone(), store.clone());
        let shorter = session(move || shorten(&one));
        until_shut(&store);
        let late = session(move || insert(&two, 2));
        assert!(waits(&shorter) && waits(&late));
        // Nothing holds up the one that is open.
        let mut turn = store.enter().unwrap();
        assert!(matches!(turn.db().insert(xid, 0, vec![Value::Int(1)]), Outcome::Row(_)));
        assert_eq!(turn.commit(xid, 1), Outcome::Done);
        turn.finish().unwrap();
        assert_eq!((soon(&shorter), soon(&late)), (Ok(true), Ok(())));
        assert_eq!(disk.disk().after_a_power_cut(), [1, 2]);
    }

    #[test]
    fn an_idle_transaction_holds_up_the_others_only_for_a_while() {
        let store = open(&Shared::default());
        let xid = begin(&store);
        let patience = Duration::from_millis(30);
        store.enter().unwrap().engine_mut().patience = patience;
        let (start, one) = (Instant::now(), store.clone());
        assert_eq!(soon(&session(move || shorten(&one))), Ok(false));
        assert!(start.elapsed() >= patience);
        insert(&store, 1).unwrap();
        // It opens in time even if the one that has shut it is late.
        store.enter().unwrap().engine_mut().shut = Some(Instant::now() + patience);
        let two = store.clone();
        soon(&session(move || insert(&two, 2))).unwrap();

        // Then it stays open for longer than it was shut, and until then the next one doesn't wait at all.
        let mut turn = store.enter().unwrap();
        turn.engine_mut().shut = None;
        assert!(turn.engine().rest.unwrap() >= start + (1 + REST) * patience);
        (turn.engine_mut().rest, turn.engine_mut().patience) = (Some(Instant::now() + HOUR), HOUR);
        drop(turn);
        let (three, four) = (store.clone(), store.clone());
        assert_eq!(soon(&session(move || shorten(&three))), Ok(false));
        store.enter().unwrap().abort(xid, 0);
        assert_eq!(soon(&session(move || shorten(&four))), Ok(true));
    }

    #[test]
    fn whoever_has_to_be_alone_waits_until_it_is() {
        let store = open(&Shared::default());
        let (first, second) = (begin(&store), begin(&store));
        store.enter().unwrap().engine_mut().patience = Duration::from_millis(1);
        let other = store.clone();
        let alone = session(move || {
            let mut turn = other.enter()?;
            turn.alone(&Limits::default(), &mut None).map(|()| turn.engine().open)
        });
        for xid in [first, second] {
            assert!(waits(&alone));
            store.enter().unwrap().abort(xid, 0);
        }
        assert_eq!(soon(&alone), Ok(0));
    }

    #[test]
    fn whoever_has_to_be_alone_waits_for_a_slow_flush() {
        let disk = Shared::default();
        let store = open(&disk);
        let mut turn = store.enter().unwrap();
        // It doesn't matter here that the gate was shut in vain a moment ago.
        (turn.engine_mut().patience, turn.engine_mut().rest) = (Duration::from_millis(1), Some(Instant::now() + HOUR));
        drop(turn);
        disk.hold(true);
        let (one, two, three, four) = (store.clone(), store.clone(), store.clone(), store.clone());
        let writer = session(move || insert(&one, 1));
        until(&store, 1);
        // No transaction is open any more, so none will tell them of its end.
        let shorter = session(move || shorten(&two));
        let alone = session(move || three.enter()?.alone(&Limits::default(), &mut None));
        assert!(waits(&shorter) && waits(&alone));
        // With new commits there would be one flush after the other.
        let late = session(move || insert(&four, 2));
        assert!(waits(&late));
        assert_eq!(numbers(store.enter().unwrap().db()), [1], "the gate has to stay shut");
        disk.hold(false);
        assert_eq!((soon(&writer), soon(&shorter), soon(&alone), soon(&late)), (Ok(()), Ok(true), Ok(()), Ok(())));
    }

    #[test]
    fn whoever_waits_at_the_gate_can_be_stopped() {
        let short = Some(Duration::from_millis(100));
        for (time, patience, code) in [(None, None, "57014"), (short, None, "57014"), (None, short, "55P03")] {
            let store = open(&Shared::default());
            begin(&store);
            let stoppable = |work: fn(&mut Turn, &Limits) -> Result<(), Error>| {
                let mut limits = Limits::default();
                limits.start(time, patience);
                let (token, store) = (limits.token(&store), store.clone());
                (token, session(move || work(&mut store.enter()?, &limits)))
            };
            let stopped = |(token, waiting): (CancelToken, Receiver<Result<(), Error>>)| {
                if time.or(patience).is_none() {
                    token.cancel();
                }
                assert_eq!(soon(&waiting).unwrap_err().code, code);
            };
            // The one that has shut it opens it again, and tells those who wait there.
            let holder = stoppable(|turn, limits| turn.alone(limits, &mut None));
            thread::sleep(Duration::from_millis(20));
            let other = store.clone();
            let late = session(move || insert(&other, 1));
            thread::sleep(Duration::from_millis(20));
            stopped(holder);
            soon(&late).unwrap();
            assert!(store.enter().unwrap().engine().shut.is_none());

            store.enter().unwrap().engine_mut().shut = Some(Instant::now() + HOUR);
            stopped(stoppable(|turn, limits| turn.pass(limits, &mut None)));
        }
    }

    /// The most versions that are there while one row changes 5,000 times, with this many others that stay as they are
    fn most_versions(others: i64) -> usize {
        let store = open(&Shared::default());
        let mut turn = store.enter().unwrap();
        let xid = turn.begin(false);
        for n in 0..=others {
            assert!(matches!(turn.db().insert(xid, 0, vec![Value::Int(n)]), Outcome::Row(_)));
        }
        assert_eq!(turn.commit(xid, 0), Outcome::Done);
        let most = (0..5000).map(|n| {
            let xid = turn.begin(false);
            assert_eq!(turn.update(xid, 0, 1, vec![Value::Int(n)]), Outcome::Done);
            assert_eq!(turn.commit(xid, 1), Outcome::Done);
            turn.db().stored()
        });
        most.max().unwrap()
    }

    #[test]
    fn a_row_that_changes_all_the_time_gets_its_vacuum_early() {
        // The time that both an update and a VACUUM take grows with the old versions of a row.
        assert!(most_versions(0) < 250);
        // With more rows a VACUUM takes longer, so it comes less often.
        assert!((300..400).contains(&(most_versions(3000) - 3000)));
    }

    #[test]
    fn opening_makes_durable_what_a_killed_program_had_only_written() {
        let disk = Shared::default();
        insert(&open(&disk), 1).unwrap();
        // As if the kill had come between the write and the flush
        disk.disk().durable = 0;
        assert_eq!(read(&open(&disk)).unwrap(), [1]);
        assert_eq!(disk.disk().after_a_power_cut(), [1]);
    }

    #[test]
    fn a_damaged_log_gives_a_beginning_of_the_history() {
        let disk = Shared::default();
        let store = open(&disk);
        let mut history = vec![(0, vec![]), (store.log_bytes().unwrap().len(), vec![])];
        let mut then = |store: &Store| history.push((store.log_bytes().unwrap().len(), read(store).unwrap()));
        for n in 1..=4 {
            insert(&store, n).unwrap();
            then(&store);
        }
        let mut turn = store.enter().unwrap();
        assert_eq!(turn.db().create_index(0, vec![0], true), Outcome::Done);
        turn.finish().unwrap();
        then(&store);
        let mut turn = store.enter().unwrap();
        let xid = turn.begin(false);
        assert_eq!(turn.update(xid, 0, 2, vec![Value::Int(20)]), Outcome::Done);
        assert_eq!(turn.db().delete(xid, 0, 3), Outcome::Done);
        assert_eq!(turn.commit(xid, 2), Outcome::Done);
        turn.finish().unwrap();
        then(&store);
        assert_eq!(history.last().unwrap().1, [1, 20, 4]);

        let bytes = store.log_bytes().unwrap();
        // The bytes before `sound` are as they were, and the one there isn't.
        let check = |damaged: &[u8], sound: usize| {
            let (end, rows) = history.iter().rfind(|(end, _)| *end <= sound).unwrap();
            // If only one byte is wrong, those behind its commit are all whole.
            let is_one = damaged.len() == bytes.len() && damaged[sound..].iter().any(|byte| *byte != 0);
            let behind = history.iter().skip_while(|(end, _)| *end <= sound).skip(1).count();
            let disk = Shared::default();
            disk.disk().bytes = damaged.to_vec();
            let (store, found) = Store::open(Box::new(disk.clone())).unwrap();
            assert_eq!((found.good, found.cut), (*end as u64, (damaged.len() - end) as u64));
            assert_eq!(found.behind, if is_one { behind } else { 0 });
            assert_eq!(read(&store).unwrap(), *rows, "the log is good up to byte {sound}");
            assert_eq!(disk.disk().bytes, bytes[..*end]);
        };
        for at in 0..bytes.len() {
            check(&bytes[..at], at);
            // A power cut can also leave the first bytes of a commit with zeros in the place of the others.
            let same = bytes[at..].iter().take_while(|byte| **byte == 0).count();
            check(&[&bytes[..at], &[0; 1000]].concat(), at + same);
            for other in (0..=255).filter(|other| *other != bytes[at]) {
                let mut damaged = bytes.clone();
                damaged[at] = other;
                check(&damaged, at);
            }
        }
        check(&bytes, bytes.len());
    }

    /// The commits behind the damage are counted, however many bytes of them look like the beginning of another.
    #[test]
    fn a_search_for_commits_behind_the_damage_ends() {
        let log = |all: &[(u64, &[u8])]| {
            let mut log = Vec::new();
            all.iter().for_each(|(number, commit)| assert!(lemma_wal::append_frame(&mut log, *number, commit)));
            log
        };
        let damage = [b'?'; 45];
        for (rest, behind) in [
            (log(&[]), 0),
            // Two are lost in the damage at most, since each has a head of 20 bytes.
            (log(&[(8, b"one")]), 1),
            (log(&[(9, b"one")]), 0),
            (log(&[(5, b"an old one")]), 0),
            (log(&[(7, b"one"), (8, b""), (9, b"LMW1")]), 3),
            // One in the text of another doesn't count.
            (log(&[(6, &log(&[(7, b"one")]))]), 1),
            // Each of these beginnings promises a commit up to the end, and only the first few are looked at.
            (log(&[(6, &[&beginnings(3)[..], b"text"].concat()), (7, b"")]), 2),
            ([beginnings(3), log(&[(6, b"")])].concat(), 1),
            ([beginnings(100), log(&[(6, b"")])].concat(), 0),
        ] {
            assert_eq!(commits_in(&[&damage[..], &rest].concat(), 5), behind, "{}", rest.escape_ascii());
        }
    }

    /// So many heads of commits with a wrong checksum, each of which has the rest behind it as its own
    fn beginnings(many: u32) -> Vec<u8> {
        let head = |left: u32| [b"LMW1", &(20 * left).to_be_bytes()[..], &6u64.to_be_bytes(), &[0; 4]].concat();
        (0..many).rev().flat_map(head).collect()
    }

    /// Whoever goes back to an older version must not lose what a newer one has written.
    #[test]
    fn a_commit_of_a_newer_version_is_not_cut_off() {
        let store = open(&Shared::default());
        insert(&store, 1).unwrap();
        insert(&store, 2).unwrap();
        let log = store.log_bytes().unwrap();
        let last = lemma_wal::recover(&log).0.pop().unwrap();
        // The last commit adds a row. Its first byte says so, byte 25 is the version of the row, and byte 29 the kind
        // of its value. The first of these changes nothing, which shows that the rest of the commit is right.
        for (at, byte) in [(0, last[0]), (0, 9), (25, 2), (29, 7)] {
            let (mut bytes, mut newer) = (log.clone(), last.clone());
            newer[at] = byte;
            assert!(lemma_wal::append_frame(&mut bytes, 4, &newer) && lemma_wal::append_frame(&mut bytes, 5, &last));
            let disk = Shared::default();
            disk.disk().bytes = bytes.clone();
            let opened = Store::open(Box::new(disk.clone())).map(|(_, found)| found.good);
            if newer == last {
                assert_eq!(opened, Ok(bytes.len() as u64));
                continue;
            }
            let error = opened.unwrap_err();
            assert_eq!(error.code, "0A000");
            assert!(error.message.contains(&format!("behind {} bytes of others", log.len())), "{}", error.message);
            // `cut` would have made something durable.
            let disk = disk.disk();
            assert_eq!((&disk.bytes, disk.durable), (&bytes, 0));
        }
    }

    /// Any number for each call, the same ones each time
    struct Random(u64);

    impl Random {
        fn below(&mut self, limit: u64) -> u64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 33) % limit
        }
    }

    const ACCOUNTS: u64 = 4;

    /// Moves one unit between two accounts, in two statements, and notes the transfer in table 1.
    /// The note says which it was: a number of its own, and the two accounts.
    fn transfer(store: &Store, note: i64) -> Result<(), Error> {
        let (from, to) = ((note as u64) % ACCOUNTS + 1, (note as u64) / ACCOUNTS % ACCOUNTS + 1);
        'again: loop {
            let mut turn = store.enter()?;
            turn.pass(&Limits::default(), &mut None)?;
            let xid = turn.begin(false);
            for (id, change) in [(from, -1), (to, 1)] {
                loop {
                    let balance = number(&turn.db().get(xid, 0, id).unwrap());
                    match turn.update(xid, 0, id, vec![Value::Int(balance + change)]) {
                        Outcome::Done => break,
                        Outcome::Blocked(holder) => turn.wait_for(xid, holder, &Limits::default(), &mut None)?,
                        Outcome::Deadlock => {
                            turn.abort(xid, 1);
                            continue 'again;
                        }
                        other => panic!("{other:?}"),
                    }
                }
                turn.finish()?;
                turn = store.enter()?;
            }
            assert!(matches!(turn.db().insert(xid, 1, vec![Value::Int(note)]), Outcome::Row(_)));
            assert_eq!(turn.commit(xid, 3), Outcome::Done);
            return turn.finish();
        }
    }

    /// Four sessions move money until the disk breaks. Then exactly the transfers that are noted have
    /// happened, all that were acknowledged are among them, and at most one more of each session.
    #[test]
    fn sessions_move_money_on_a_disk_that_breaks() {
        let mut shorter = 0;
        for seed in 1..=60 {
            let mut random = Random(seed);
            let disk = Shared::default();
            let store = open(&disk);
            let mut turn = store.enter().unwrap();
            turn.db().create_table(1).unwrap();
            for _ in 0..ACCOUNTS {
                commit(&mut turn, 0);
            }
            turn.finish().unwrap();
            disk.disk().room = Some(random.below(15_000) as usize);
            let sessions = Vec::from_iter((0..4).map(|s| {
                let (store, mut random) = (store.clone(), Random(seed * 100 + s));
                session(move || {
                    let (mut acknowledged, mut shorter) = (Vec::new(), 0);
                    loop {
                        // The session and the place in it make the number its own.
                        let place = (acknowledged.len() as u64 * 4 + s) * ACCOUNTS * ACCOUNTS;
                        let note = (place + random.below(ACCOUNTS * ACCOUNTS)) as i64;
                        if transfer(&store, note).is_err() {
                            return (acknowledged, note, shorter);
                        }
                        acknowledged.push(note);
                        if random.below(5) == 0 {
                            shorter += usize::from(shorten(&store) == Ok(true));
                        }
                    }
                })
            }));
            let ends = Vec::from_iter(sessions.iter().map(soon));
            assert_eq!(disk.disk().late, 0, "seed {seed}");

            let store = reopen(&disk);
            let mut turn = store.enter().unwrap();
            let xid = turn.begin(false);
            let mut table = |at| Vec::from_iter(turn.db().scan(xid, at).unwrap().iter().map(|(_, row)| number(row)));
            let (balances, notes) = (table(0), table(1));
            let mut expected = [0; ACCOUNTS as usize];
            for note in &notes {
                expected[*note as usize % 4] -= 1;
                expected[*note as usize / 4 % 4] += 1;
            }
            assert_eq!(balances, expected, "seed {seed}");
            let mut left = BTreeSet::from_iter(notes);
            for (acknowledged, doubt, times) in ends {
                assert!(acknowledged.iter().all(|note| left.remove(note)), "seed {seed} lost a transfer");
                left.remove(&doubt);
                shorter += times;
            }
            assert!(left.is_empty(), "seed {seed} has transfers that nobody made");
        }
        assert!(shorter > 0, "no log got shorter, so this has not tested it");
    }
}
