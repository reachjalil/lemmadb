//! One engine that several sessions share, and the log that makes it durable.
//!
//! A session takes a [`Turn`] for each statement: together with others if it only reads, and else alone. It lets go
//! while it waits for another transaction and while the log is flushed. Commits that come in during a flush share
//! the next one.
//!
//! **No answer leaves before the disk has all that it rests on, and most don't wait for more.** An answer rests on
//! the engine as it was when somebody looked. If the disk keeps the whole log of that moment, no crash can take the
//! answer back (`acknowledged_rows` in `engine/lemma_core/specs/Lemmas/DiskKeeps.antt`). So the store decides which
//! moment that is.
//!
//! The engine shows a commit before it is on the disk. So the store keeps two transactions that never end, the readers.
//! When a flush begins, one of them takes a snapshot, and once the flush is over, that snapshot is exactly what the
//! disk has. Then they change places, before anybody hears that a commit is stored. So a read that starts after the
//! answer to a COMMIT sees that commit. An answer waits for this:
//!
//! - A read outside a transaction, or in a READ COMMITTED one that hasn't written, uses the reader and waits for nothing.
//!   Whatever anybody has heard of is in there already.
//! - A read in a transaction that has written sees the newest state. If the reader finds other rows, or if there are more
//!   than a hundred, the answer waits for the whole log. Under REPEATABLE READ it waits only for what was in the log when
//!   the snapshot was taken. During a flush the other reader has to find the same rows too: one commit can take back
//!   what another one did, and the flush may have only the first of them.
//! - UPDATE, DELETE and INSERT wait like that for the rows that they find, and for whoever has just freed a key that
//!   they take.
//! - All else waits for the whole log: a statement that waited for another transaction, one outside a transaction that
//!   could have written, ON CONFLICT, CREATE and DROP, and an error of anyone who saw the newest state, since "duplicate
//!   key" tells of a row. So does EXPLAIN: a plan rests on the indexes and on how many rows there are, and no snapshot
//!   has those.
//! - A number of a sequence waits for the end of its transaction, whether that is a COMMIT, a ROLLBACK or an error. A row
//!   that has it comes behind it in the log, and so does every higher number. So the whole log is all but the numbers at
//!   its end. Only what tells of a sequence itself waits for those too, such as the error that it has none left.
//! - An advisory lock tells nothing of what is in the log, so whoever has waited for one waits for no more. A transaction
//!   gives back its own ones once its end is durable.
//! - COMMIT waits for its own bytes, and so for all before them. Without any it waits for nothing.
//!
//! The engine is behind a lock that readers share. If others wait to have it alone, a read that begins later first lets
//! one of them in. So sessions that read all the time leave room for those that write, and the other way round.
//!
//! Three mutexes come after the engine, and nobody waits for the engine while they have one. The first has what `sql`
//! remembers. Then comes the one that says how far the log is durable, and on that everybody sleeps who waits for a flush
//! or for another transaction. The last one is only for those who let somebody else go first.
//!
//! A shorter log needs a moment without any open transaction, and under a steady load none would come. So there is
//! a gate where new transactions wait, for a second at most, while those that are open come to their end. The readers
//! don't count, so nobody who only reads outside a transaction waits there.

use crate::Error;
use crate::log::{BEFORE_COMMIT, Log, MOST};
use crate::sql::{Kept, half_an_index};
use crate::tables::{Lock, Mode, RowAction, Tables};
use lemmadb_core::lemma_core::{Db, Outcome, rowlock::RowMode};
use lemmadb_core::lemma_row::Value;
use lemmadb_core::lemma_wal;
use std::cell::Cell;
use std::collections::HashMap;
use std::io;
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{
    Arc, Condvar, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError,
};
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
    engine: RwLock<Engine>,
    /// The position after the last commit that changed a definition
    defined: AtomicU64,
    /// How many sessions there have been
    sessions: AtomicU64,
    /// How many wait for the engine alone. A session that reads all the time would have it again before one of them is
    /// awake, so whoever only reads first lets one of them in.
    waiting: AtomicUsize,
    /// Nobody asks for anything else while they have this.
    aside: Mutex<Aside>,
    /// Told when one of them has come in, if somebody sleeps until then
    came_in: Condvar,
    /// Whoever wants both takes the engine first, and nobody waits for the engine while they have this.
    progress: Mutex<Progress>,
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
    pub(crate) notifications: crate::sql::notify::Hub,
}

/// Those who only read and let somebody go first
#[derive(Default)]
struct Aside {
    /// How many have come in after they had to wait for the engine alone
    let_in: u64,
    /// How many sleep until the next one has
    asleep: usize,
}

/// A transactional index build copies rows into a new table. Earlier row locks
/// still refer to the original IDs, which need not be consecutive.
struct OldRows {
    old: usize,
    new: usize,
    ids: Vec<u64>,
    building: Option<(u64, u64)>,
    readers: Vec<u64>,
}

struct Engine {
    db: Db,
    old_rows: Vec<OldRows>,
    /// Two transactions that never end. One sees what is durable, and the other what the flush makes durable that
    /// is under way.
    readers: [u64; 2],
    /// The position of the first byte that is stored. A log that gets shorter moves it, so that positions only grow.
    start: u64,
    /// The position of the first byte that the engine still has. It hands its log over to whoever writes it.
    base: u64,
    /// The last numbers of sequences that were written, one behind the other, if nothing came after them
    numbers: Range<u64>,
    /// How many transactions are open
    open: usize,
    /// How many have ended, so that a waiter can tell that one did
    ends: u64,
    /// End of the last committed change to rows or definitions. Taking a sequence number does not count.
    last_change: u64,
    /// Until when the gate is shut, if a transaction stays open for so long. Whoever has shut it opens it again.
    shut: Option<Instant>,
    /// Until when nobody may shut it again
    rest: Option<Instant>,
    /// How long it is shut at most, which only tests change
    patience: Duration,
    /// Who writes to which table, and who waits for whom. An expression can take an advisory lock.
    tables: Mutex<Tables>,
    /// Rows that were written since the last VACUUM, and how many versions that one left
    written: usize,
    left: usize,
    /// Updates since the last full or partial sweep, by table and row number
    updated: HashMap<(usize, u64), usize>,
    /// How many old versions the next VACUUM has to step over, since it takes those of a row one by one
    steps: usize,
}

/// How far the others are, for those who wait without the engine
struct Progress {
    /// `None` while a session writes to it or reads it. Only who has the engine alone takes it.
    log: Option<Box<dyn Log>>,
    /// Whether a session is about to do that, and waits for the engine
    is_next: bool,
    /// The position up to which the log is durable
    durable: u64,
    /// Which of the two readers sees that
    current: usize,
    /// Why nobody can go on. What is stored is then unknown until the log is read again.
    broken: Option<Error>,
}

impl Progress {
    fn sound(&self) -> Result<(), Error> {
        self.broken.clone().map_or(Ok(()), Err)
    }

    /// Whether somebody sees to the next flush, or has the log
    fn is_busy(&self) -> bool {
        self.is_next || self.log.is_none()
    }
}

/// A transaction that sees all that this engine has now
fn reader(db: &mut Db) -> u64 {
    let xid = db.begin(false);
    assert_eq!(db.hold(xid, true), Outcome::Done);
    xid
}

impl Engine {
    fn end(&self) -> u64 {
        self.base + self.db.log().len() as u64
    }

    /// The position up to which the log has to be durable for whoever has seen all of it. Numbers at its end can wait for
    /// the end of their transactions: a row that has one comes behind it, and so does every higher number.
    fn needed(&self) -> u64 {
        if self.numbers.end == self.end() { self.numbers.start } else { self.end() }
    }

    /// Takes the log from the engine, and gives what comes behind this position. The disk has all before it.
    fn take_log(&mut self, durable: u64) -> Vec<u8> {
        let stored = (durable - self.base) as usize;
        self.base = self.end();
        let mut log = self.db.hand_over();
        log.drain(..stored);
        log
    }

    /// Whether new transactions have to wait. The gate opens by itself if an open one doesn't end in time. If none is
    /// open, only a flush is on its way. A new commit would have to wait for that one too, and then for one more.
    fn is_shut(&self) -> bool {
        self.shut.is_some_and(|end| self.open == 0 || Instant::now() < end)
    }

    /// Whether it is time for a VACUUM.
    fn is_due(&self) -> bool {
        self.full_due() || self.steps > STEPS * self.left.clamp(FEW, 4 * FEW)
    }

    fn full_due(&self) -> bool {
        self.written > FEW.max(self.left / 2)
    }

    /// Repeated updates can make one chain expensive long before a scan of all rows pays off.
    fn sweep_updates(&mut self) {
        let mut rows = HashMap::<usize, Vec<u64>>::new();
        for ((table, id), _) in self.updated.drain() {
            rows.entry(table).or_default().push(id);
        }
        for (table, ids) in rows {
            self.db.vacuum_rows(table, &ids);
        }
        // Inserts, deletes and versions held by readers still count towards the next full sweep.
        self.steps = 0;
    }

    /// Puts a new reader in the place of this one. It sees what is there now.
    fn renew(&mut self, at: usize) {
        self.db.abort(self.readers[at]);
        self.readers[at] = reader(&mut self.db);
    }

    /// Counts from here on, since there was a VACUUM.
    fn count_anew(&mut self) {
        (self.written, self.left, self.steps) = (0, self.db.stored(), 0);
        // After an update of many rows, an empty map would keep its room.
        self.updated = HashMap::new();
    }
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

/// Writes these commits, and returns once they are all durable.
fn append(log: &mut dyn Log, mut late: &[u8]) -> io::Result<u64> {
    let mut stored = 0;
    while !late.is_empty() {
        let (now, rest) = late.split_at(one_write(late));
        if now.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "incomplete log frame"));
        }
        log.append(now)?;
        stored += now.len() as u64;
        late = rest;
    }
    Ok(stored)
}

/// Does this with a log. One that panics has left nobody knows what, as one that fails.
fn without_panic<T>(work: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    catch_unwind(AssertUnwindSafe(work))
        .unwrap_or_else(|_| Err(io::Error::other("the program stopped in the middle of it")))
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
/// A list of more rows than this isn't looked up a second time.
const MANY: usize = 100;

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
            old_rows: Vec::new(),
            readers: [reader(&mut db), reader(&mut db)],
            db,
            start: 0,
            base: 0,
            numbers: 0..0,
            open: 0,
            ends: 0,
            last_change: 0,
            shut: None,
            rest: None,
            patience: PATIENCE,
            tables: Mutex::default(),
            written: 0,
            left,
            updated: HashMap::new(),
            steps: 0,
        };
        // Nobody looks for a shorter log before this one has grown, so whoever only reads never waits for a copy.
        let kept = Kept { look: good as usize, ..Kept::default() };
        let progress = Progress { log: Some(log), is_next: false, durable: good, current: 0, broken: None };
        let (engine, progress, kept) = (RwLock::new(engine), Mutex::new(progress), Mutex::new(kept));
        let (ended, freed, flushed, failed) = Default::default();
        let (waiting, aside, came_in) = Default::default();
        let (defined, sessions) = Default::default();
        let store = Store {
            engine,
            defined,
            sessions,
            waiting,
            aside,
            came_in,
            progress,
            ended,
            freed,
            flushed,
            failed,
            kept,
            notifications: Default::default(),
        };
        Ok((store, Recovered { good, cut: rest.len() as u64, behind }))
    }

    fn progress(&self) -> MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// When a definition was changed last, as a position in the log
    pub fn defined(&self) -> u64 {
        self.defined.load(Ordering::Relaxed)
    }

    /// A number for a session that nobody else has
    pub fn next_session(&self) -> u64 {
        self.sessions.fetch_add(1, Ordering::Relaxed)
    }

    /// The engine for one session alone
    fn alone(&self) -> Held<'_> {
        // If it is free, nobody has to hear of this.
        if let Ok(engine) = self.engine.try_write() {
            return Held::Alone(engine);
        }
        self.waiting.fetch_add(1, Ordering::Relaxed);
        let engine = self.engine.write().unwrap_or_else(|poisoned| {
            self.stopped();
            poisoned.into_inner()
        });
        self.come_in();
        Held::Alone(engine)
    }

    /// One of those who waited has the engine now.
    fn come_in(&self) {
        self.waiting.fetch_sub(1, Ordering::Relaxed);
        let mut aside = self.aside.lock().unwrap_or_else(PoisonError::into_inner);
        aside.let_in += 1;
        self.wake_one(aside);
    }

    /// Waits until one of those who wait for the engine alone has it, if there are any. It is one and no more, or many
    /// of them could keep the others out for ever.
    fn step_aside(&self) {
        if self.waiting.load(Ordering::Relaxed) == 0 {
            return;
        }
        let mut aside = self.aside.lock().unwrap_or_else(PoisonError::into_inner);
        let before = aside.let_in;
        aside.asleep += 1;
        let is_early = |aside: &mut Aside| aside.let_in == before && self.waiting.load(Ordering::Relaxed) > 0;
        aside = self.came_in.wait_while(aside, is_early).unwrap_or_else(PoisonError::into_inner);
        aside.asleep -= 1;
        // One wakes the next. All of them at once would keep the processors from whoever has just come in.
        self.wake_one(aside);
    }

    /// If nobody sleeps, this saves a call of the system.
    fn wake_one(&self, aside: MutexGuard<'_, Aside>) {
        let is_awaited = aside.asleep > 0;
        drop(aside);
        if is_awaited {
            self.came_in.notify_one();
        }
    }

    /// A panic in the middle of a change can leave half of it, so nobody may go on after one. One in a turn that shares
    /// the engine can't have changed it. That ends only its own session, which rolls back what it had open.
    fn stopped(&self) {
        let error = Error::new("XX000", "a statement stopped in the middle, so the database has to be opened again");
        self.progress().broken.get_or_insert(error);
        self.wake_all();
        self.flushed.notify_all();
    }

    /// Takes the engine alone, for one statement or a part of one.
    pub fn enter(&self) -> Result<Turn<'_>, Error> {
        self.turn(self.alone())
    }

    /// Takes the engine together with others who only read.
    pub fn look(&self) -> Result<Turn<'_>, Error> {
        self.step_aside();
        let held = self.engine.read().unwrap_or_else(|poisoned| {
            self.stopped();
            poisoned.into_inner()
        });
        self.turn(Held::Shared(held))
    }

    fn turn<'a>(&'a self, held: Held<'a>) -> Result<Turn<'a>, Error> {
        let mut turn =
            Turn { store: self, held: Some(held), reader: 0, coming: None, durable: 0, rests: 0.into(), all: false };
        turn.catch_up()?;
        Ok(turn)
    }

    /// Wakes those who wait for this. Whoever is about to do that sleeps by the time that this has the mutex.
    fn tell(&self, who: &Condvar) {
        drop(self.progress());
        who.notify_all();
    }

    /// Wakes everybody who waits for something, except those who wait for a flush.
    fn wake_all(&self) {
        self.ended.notify_all();
        self.freed.notify_all();
        self.failed.notify_all();
    }

    /// Waits until nobody can go on, and says why.
    pub fn failure(&self) -> Error {
        let mut progress = self.progress();
        loop {
            match &progress.broken {
                Some(error) => return error.clone(),
                None => progress = self.failed.wait(progress).unwrap_or_else(PoisonError::into_inner),
            }
        }
    }

    /// Lets go of the log, and gives this error to everybody who is still here. `false` while somebody is at work, since
    /// it waits for nobody.
    pub fn close(&self, error: Error) -> bool {
        let _alone = match self.engine.try_write() {
            Ok(engine) => engine,
            // Nobody goes on after a panic, so nobody is at work.
            Err(TryLockError::Poisoned(engine)) => engine.into_inner(),
            Err(TryLockError::WouldBlock) => return false,
        };
        let mut progress = self.progress();
        let is_free = progress.log.take().is_some();
        if is_free {
            progress.broken.get_or_insert(error);
            self.wake_all();
        }
        is_free
    }

    /// Reads the log again, once all that was committed before is in there. The others work meanwhile, as at a flush.
    pub fn log_bytes(&self) -> Result<Vec<u8>, Error> {
        self.enter()?.finish()?;
        let mut log = self.borrow_log()?;
        let bytes = without_panic(|| log.read());
        self.progress().log = Some(log);
        self.flushed.notify_all();
        Ok(bytes?)
    }

    /// Takes the log once nobody else has it. Whoever gets it puts it back and tells `flushed`.
    fn borrow_log(&self) -> Result<Box<dyn Log>, Error> {
        loop {
            let engine = self.alone();
            let mut progress = self.progress();
            progress.sound()?;
            if let Some(log) = progress.log.take() {
                return Ok(log);
            }
            drop(engine);
            drop(self.flushed.wait(progress).unwrap_or_else(PoisonError::into_inner));
        }
    }

    /// After a write that failed nobody can know what is stored, so nobody goes on.
    fn break_with(&self, progress: &mut Progress, error: io::Error) -> Error {
        let error = Error::from(error);
        let error = Error { message: format!("could not write the log: {}", error.message), ..error }
            .hint("Open the database again to see what is stored.");
        self.wake_all();
        progress.broken.get_or_insert(error).clone()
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
        self.store.tell(&self.store.ended);
        self.store.tell(&self.store.freed);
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

enum Held<'a> {
    Shared(RwLockReadGuard<'a, Engine>),
    Alone(RwLockWriteGuard<'a, Engine>),
}

/// The engine, while a session has it, alone or together with others who only read.
pub struct Turn<'a> {
    store: &'a Store,
    // `None` only while this session sleeps or flushes.
    held: Option<Held<'a>>,
    /// The transaction that sees what is durable, for everybody who only reads
    reader: u64,
    /// The one that sees what the flush makes durable that is under way
    coming: Option<u64>,
    /// How far the log was durable when this turn got the engine
    durable: u64,
    /// The position up to which the log has to be durable before the answer. An expression can read rows too, so this
    /// changes while a statement only looks.
    rests: Cell<u64>,
    /// Whether the answer rests on everything that is in the log at the end
    all: bool,
}

impl Turn<'_> {
    fn engine(&self) -> &Engine {
        match self.held.as_ref().expect("a turn has the engine") {
            Held::Shared(engine) => engine,
            Held::Alone(engine) => engine,
        }
    }

    fn engine_mut(&mut self) -> &mut Engine {
        match &mut self.held {
            Some(Held::Alone(engine)) => engine,
            _ => panic!("only a turn that has the engine alone changes it"),
        }
    }

    /// Whether others have to wait until this lets go of the engine. If not, they can only read too.
    pub fn is_alone(&self) -> bool {
        matches!(self.held, Some(Held::Alone(_)))
    }

    /// Goes on alone after a read beside others. The answer still waits for what that has seen.
    pub fn leave_others(&mut self) -> Result<(), Error> {
        if !self.is_alone() {
            self.held = None;
            self.held = Some(self.store.alone());
        }
        self.catch_up()
    }

    /// Learns how far the log is durable. The two readers can change places while a turn is without the engine.
    fn catch_up(&mut self) -> Result<(), Error> {
        let progress = self.store.progress();
        progress.sound()?;
        let readers = self.engine().readers;
        (self.durable, self.reader) = (progress.durable, readers[progress.current]);
        self.coming = progress.log.is_none().then_some(readers[1 - progress.current]);
        Ok(())
    }

    /// Transactions begin and end through the turn, so that others hear of it, and it counts the updates. All else
    /// that changes something goes through this.
    pub fn db(&mut self) -> &mut Db {
        &mut self.engine_mut().db
    }

    /// Puts an engine in the place of this one that has the same log and perhaps more. No transaction may be open.
    pub fn go_on_with(&mut self, mut db: Db) -> Result<(), Error> {
        let engine = self.engine_mut();
        engine.readers = [reader(&mut db), reader(&mut db)];
        engine.db = db;
        self.catch_up()
    }

    /// Lets go of the log that a start has read. Only the look at the catalog needs it. If that has added something, the
    /// next flush takes all of it.
    pub fn forget_log(&mut self) {
        let durable = self.durable;
        if durable == self.end() {
            self.engine_mut().take_log(durable);
        }
    }

    /// The engine for whoever only reads
    pub fn view(&self) -> &Db {
        &self.engine().db
    }

    /// A transaction that sees all that is durable and nothing else. Nobody may end it or write with it.
    pub fn reader(&self) -> u64 {
        self.reader
    }

    /// The transactions for all that the disk can have before it has the whole log of now. While a flush is under way
    /// there are two.
    pub fn readers(&self) -> impl Iterator<Item = u64> + Clone + use<> {
        [Some(self.reader), self.coming].into_iter().flatten()
    }

    /// How long the log is, as a position
    pub fn end(&self) -> u64 {
        self.engine().end()
    }

    pub fn changed_after(&self, snapshot: u64) -> bool {
        self.engine().last_change > snapshot
    }

    /// What `look` finds for this transaction, which sees no commit behind the position `sees`. If the disk has
    /// something else there now or after the flush that is under way, the answer has to wait for that position.
    pub fn read<T>(
        &self,
        (xid, sees): (u64, u64),
        is_same: impl Fn(&T, &T) -> bool,
        look: impl Fn(&Db, u64) -> Option<Vec<T>>,
    ) -> Option<Vec<T>> {
        let found = look(self.view(), xid)?;
        let sees = sees.min(self.engine().needed());
        if xid == self.reader || self.all || sees <= self.durable.max(self.rests.get()) {
            return Some(found);
        }
        let is_durable = found.len() <= MANY
            && self.readers().all(|reader| {
                look(self.view(), reader).is_some_and(|other| {
                    found.len() == other.len() && found.iter().zip(&other).all(|(a, b)| is_same(a, b))
                })
            });
        if !is_durable {
            self.rests.set(sees);
        }
        Some(found)
    }

    /// Makes the answer wait for everything that is in the log.
    pub fn rest_on_all(&mut self) {
        self.all = true;
    }

    /// Makes it wait for the log up to this position.
    pub fn rest_on(&self, position: u64) {
        self.rests.set(self.rests.get().max(position));
    }

    /// Whether something in the log isn't durable yet that the answer doesn't wait for
    pub fn is_ahead(&self) -> bool {
        !self.all && self.engine().needed() > self.durable.max(self.rests.get())
    }

    /// Says that a definition was changed by the last commit.
    pub fn define(&mut self) {
        self.store.defined.store(self.end(), Ordering::Relaxed);
    }

    /// When a definition was changed last, as a position, if this transaction sees all of them as that has left them. It
    /// may not have changed one itself.
    pub fn definitions(&self, (xid, sees): (u64, u64)) -> Option<u64> {
        let sees = if xid == self.reader { self.durable } else { sees };
        Some(self.store.defined()).filter(|defined| *defined <= sees)
    }

    /// Whoever reads a definition may see one that isn't durable yet. A snapshot has none that was changed after it.
    pub fn read_definition(&mut self, (xid, sees): (u64, u64)) {
        if xid != self.reader && self.store.defined() > self.durable {
            self.rest_on(self.store.defined().min(sees));
        }
    }

    pub fn building(&self, xid: u64, table: usize) -> bool {
        self.tables().building(xid, table)
    }

    pub fn copied(&mut self, xid: u64, old: usize, new: usize, ids: Vec<u64>) {
        let building = Some((xid, self.tables().next_place()));
        self.engine_mut().old_rows.push(OldRows { old, new, ids, building, readers: Vec::new() });
    }

    pub fn has_copies(&self) -> bool {
        !self.engine().old_rows.is_empty()
    }

    /// New rows get IDs starting at one in insertion order. Follow copies
    /// backwards until the row is new or no earlier reader can hold a lock.
    pub fn lock_old(&mut self, xid: u64, mut table: usize, mut id: u64, mode: RowMode, wait: bool) -> Outcome {
        let engine = self.engine_mut();
        for source in engine.old_rows.iter().rev() {
            if source.new == table {
                let Some(&old) = source.ids.get((id - 1) as usize) else { break };
                table = source.old;
                id = old;
                let locked = engine.db.lock(xid, table, id, mode, wait);
                if locked != Outcome::Done {
                    return locked;
                }
            }
        }
        Outcome::Done
    }

    pub fn lock_row(&mut self, xid: u64, table: usize, id: u64, mode: RowMode, wait: bool) -> Outcome {
        if !self.has_copies() {
            return self.db().lock(xid, table, id, mode, wait);
        }
        let mark = self.db().mark(xid);
        let mut outcome = self.lock_old(xid, table, id, mode, wait);
        if outcome == Outcome::Done {
            outcome = self.db().lock(xid, table, id, mode, wait);
        }
        if let Some(mark) = mark
            && matches!(outcome, Outcome::Blocked(_) | Outcome::Missing)
        {
            self.db().undo_to(xid, mark);
        }
        outcome
    }

    pub fn delete_row(&mut self, xid: u64, table: usize, id: u64) -> Outcome {
        match self.lock_old(xid, table, id, RowMode::Update, true) {
            Outcome::Done => self.db().delete(xid, table, id),
            other => other,
        }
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
        let xid = engine.db.begin(repeatable);
        if repeatable {
            self.watch_keys(xid);
        }
        xid
    }

    /// Commits, and `finish` then makes it durable. `written` is how many rows the transaction wrote.
    pub fn commit(&mut self, xid: u64, written: usize) -> Outcome {
        let before = self.end();
        let outcome = self.engine_mut().db.commit(xid);
        if self.end() > before {
            if outcome == Outcome::Done {
                self.engine_mut().last_change = self.end();
                self.tables().committed(xid, self.end());
            }
            self.rests.set(self.end());
        }
        self.ended(xid, outcome, written, true);
        outcome
    }

    /// Commits a number of a sequence that was used, before its transaction ends. If the program stops before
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
        self.ended(xid, outcome, written, false);
    }

    /// Remembers this place in a transaction, for `go_back`. `None` if it has failed.
    pub fn mark(&mut self, xid: u64) -> Option<(u64, u64)> {
        let mark = self.db().mark(xid)?;
        Some((mark, self.tables().count()))
    }

    /// Takes back what a transaction has done since this place, also after an error, and lets those go on who have waited
    /// for it. `written` is how many rows it wrote since.
    pub fn go_back(&mut self, xid: u64, (mark, claims): (u64, u64), written: usize) -> Outcome {
        let engine = self.engine_mut();
        let outcome = engine.db.undo_to(xid, mark);
        engine.old_rows.retain(|source| !source.building.is_some_and(|(who, at)| who == xid && at >= claims));
        engine.written += written;
        let is_wanted = self.tables().go_back(xid, claims);
        self.tidy();
        self.tell_freed(is_wanted);
        outcome
    }

    fn ended(&mut self, xid: u64, outcome: Outcome, written: usize, is_commit: bool) {
        // It had ended before.
        if outcome == Outcome::NoTransaction {
            return;
        }
        let engine = self.engine_mut();
        engine.open -= 1;
        engine.ends += 1;
        engine.written += written;
        engine.old_rows.retain_mut(|source| {
            if let Some((who, _)) = source.building {
                return who != xid || (is_commit && outcome == Outcome::Done);
            }
            source.readers.retain(|&who| who != xid);
            !source.readers.is_empty()
        });
        let is_wanted = self.tables().end(xid);
        // What was undone can go now. After a commit, the readers still need the old versions until it is durable.
        if outcome != Outcome::Done || !is_commit {
            self.tidy();
        }
        self.store.tell(&self.store.ended);
        self.tell_freed(is_wanted);
    }

    /// Runs a VACUUM if it is time for one.
    pub fn tidy(&mut self) {
        let engine = self.engine();
        if engine.is_due() {
            if engine.full_due() || engine.updated.len() > MANY {
                self.vacuum();
            } else {
                self.refresh_readers();
                self.engine_mut().sweep_updates();
            }
        }
    }

    /// Frees what nobody can see any more, and gives how many versions that were.
    pub fn vacuum(&mut self) -> usize {
        self.refresh_readers();
        let engine = self.engine_mut();
        let gone = engine.db.vacuum();
        engine.count_anew();
        gone
    }

    fn refresh_readers(&mut self) {
        let progress = self.store.progress();
        let (current, is_flushing) = (progress.current, progress.log.is_none());
        // No statement shows a number, so a reader may see those at the end of the log before they are durable.
        let is_ahead = progress.durable < self.engine().needed();
        drop(progress);
        let engine = self.engine_mut();
        // Readers keep back what they can see. So those that nobody needs begin anew.
        if !is_flushing {
            engine.renew(1 - current);
            if !is_ahead {
                engine.renew(current);
            }
        }
        self.reader = engine.readers[current];
        self.coming = self.coming.filter(|_| is_flushing);
    }

    /// Says that a transaction writes to a table, or closes it for all others that write. Either holds until it ends or
    /// goes back. This waits as long as others are in the way, and gives whether it had to.
    ///
    /// `since` is when the first wait for the same thing began, and this sets it if that is this one.
    pub fn claim(
        &mut self,
        xid: u64,
        table: usize,
        mode: Mode,
        limits: &Limits,
        since: &mut Option<Instant>,
    ) -> Result<bool, Error> {
        self.tables().claim(xid, table, mode);
        let is_late = self.tables().waits(xid);
        if is_late {
            self.give_way(xid, limits, since)?;
        }
        Ok(is_late)
    }

    pub fn note_row(&self, xid: u64, table: usize, id: u64, action: RowAction) {
        self.tables().note_row(xid, table, id, action);
    }

    pub fn watch_keys(&self, xid: u64) -> u64 {
        let end = self.end();
        self.tables().watch(xid, end);
        end
    }

    pub fn key_changed(&self, table: usize, id: u64, since: u64) -> bool {
        self.tables().key_changed(table, id, since)
    }

    pub fn follows(&self, holder: u64, table: usize, id: u64) -> bool {
        self.tables().follows(holder, table, id)
    }

    pub fn try_claim(&self, xid: u64, table: usize, mode: Mode) -> bool {
        self.tables().try_claim(xid, table, mode)
    }

    pub fn release_reads(&self, session: u64) {
        let wanted = self.tables().end(!session);
        self.tell_freed(wanted);
    }

    pub fn replace_table(&mut self, old: usize, new: usize) {
        if self.has_copies() {
            let readers = self.tables().row_readers(old);
            let sources = &mut self.engine_mut().old_rows;
            if let Some(at) = sources.iter().position(|source| source.new == new) {
                if readers.is_empty() {
                    sources.remove(at);
                } else {
                    sources[at].building = None;
                    sources[at].readers = readers;
                }
            }
        }
        self.tables().replace(old, new);
    }

    pub fn renumber(&self, numbers: &std::collections::HashMap<usize, usize>) {
        self.tables().renumber(numbers);
    }

    pub fn claimed(&self, table: usize) -> bool {
        self.tables().claimed(table)
    }

    pub fn excludes_readers(&self) -> bool {
        self.tables().excludes_readers()
    }

    /// Whether the engine can add an index to a table that this transaction has closed
    pub fn can_add_index(&self, table: usize) -> bool {
        !self.tables().is_left(table)
    }

    /// Waits until this other transaction has ended or gone back, which has a row or a key that is wanted.
    pub fn wait_for(
        &mut self,
        xid: u64,
        holder: u64,
        limits: &Limits,
        since: &mut Option<Instant>,
    ) -> Result<(), Error> {
        self.tables().wait_for(xid, holder);
        self.give_way(xid, limits, since)
    }

    /// Takes an advisory lock, and waits as long as another session has it.
    pub fn lock(&mut self, lock: Lock, limits: &Limits) -> Result<(), Error> {
        let (number, session, stays) = (lock.number, lock.session, lock.stays);
        let who = self.tables().lock(lock)?;
        let result = self.give_way(who, limits, &mut None);
        if result.is_err() {
            // In a later turn it could be there already, and then a lock that stays would stay after an error.
            self.unlock(number, session, stays);
        }
        result
    }

    /// Takes an advisory lock if no other session has it, and says whether it did.
    pub fn try_lock(&self, lock: Lock) -> Result<bool, Error> {
        let mut tables = self.tables();
        let is_free = tables.is_free(lock.number, lock.session);
        if is_free {
            tables.lock(lock)?;
        }
        Ok(is_free)
    }

    /// Gives back a lock once. `false` if the session doesn't have it.
    pub fn unlock(&self, number: i64, session: u64, stays: bool) -> bool {
        let is_wanted = self.tables().unlock(number, session, stays);
        self.tell_freed(is_wanted == Some(true));
        is_wanted.is_some()
    }

    /// Gives back what [`Tables::unlock_all`] says.
    pub fn unlock_all(&self, session: u64, stays: bool, since: u64) {
        let is_wanted = self.tables().unlock_all(session, stays, since);
        self.tell_freed(is_wanted);
    }

    /// Wakes those who can go on, if there are any.
    fn tell_freed(&self, is_wanted: bool) {
        if is_wanted {
            self.store.tell(&self.store.freed);
        }
    }

    /// Says that a session is in this transaction from now on, so that a circle through its locks is found.
    pub fn joins(&self, session: u64, xid: u64) {
        self.tables().begin(session, xid);
    }

    fn tables(&self) -> MutexGuard<'_, Tables> {
        self.engine().tables.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Lets the others work until this transaction waits for nobody any more.
    fn give_way(&mut self, xid: u64, limits: &Limits, since: &mut Option<Instant>) -> Result<(), Error> {
        while self.tables().is_stuck(xid) {
            if !self.tables().let_pass() {
                return Err(Error::new("40P01", "deadlock detected"));
            }
            self.store.tell(&self.store.freed);
        }
        let store = self.store;
        while self.tables().waits(xid) {
            // Whatever comes next can rest on what the others do meanwhile.
            self.all = true;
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
        if self.is_quiet() || !HAS_THREADS {
            return Ok(self.is_quiet());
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
        self.store.tell(&self.store.ended);
        is_alone
    }

    /// Whether no transaction is open and nobody writes to the log. It stays so while this turn has the engine alone.
    fn is_quiet(&self) -> bool {
        self.engine().open == 0 && self.store.progress().log.is_some()
    }

    /// Waits for the transactions that are open, but not beyond `end`, and then for the flush that is on its way.
    fn quiet(&mut self, end: Instant, limits: &Limits, since: &mut Option<Instant>) -> Result<bool, Error> {
        let store = self.store;
        while !self.is_quiet() {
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
        let store = self.store;
        // From here on nobody can wake this session before it sleeps.
        let progress = store.progress();
        progress.sound()?;
        // Except that a flush ends without the engine.
        if std::ptr::eq(until, &store.flushed) && progress.log.is_some() {
            return Ok(());
        }
        let end = [end, limits.wait(since)?].into_iter().flatten().min();
        self.held = None;
        drop(match end {
            Some(end) => {
                let time = end.saturating_duration_since(Instant::now());
                until.wait_timeout(progress, time).unwrap_or_else(PoisonError::into_inner).0
            }
            None => until.wait(progress).unwrap_or_else(PoisonError::into_inner),
        });
        self.held = Some(store.alone());
        self.catch_up()
    }

    /// How long the log is, for whoever decides whether it is time for a shorter one.
    pub fn log_len(&self) -> usize {
        (self.end() - self.engine().start) as usize
    }

    /// Puts a shorter log in place of this one. The turn has to be alone.
    ///
    /// `build` makes another engine with the same content, and leaves this one as it is. Commits that weren't
    /// durable yet are part of that content, so they are durable once the new log is. After most errors the
    /// old log and the old engine go on.
    pub fn shorten(&mut self, build: impl FnOnce(&mut Db) -> Result<Db, Error>) -> Result<(), Error> {
        assert!(self.is_quiet(), "the others would go on with the old engine");
        self.catch_up()?;
        let store = self.store;
        let mut log = store.progress().log.take().expect("nobody writes to the log");
        let done = self.replace(&mut log, build);
        let mut progress = store.progress();
        progress.log = Some(log);
        if done.is_ok() {
            (progress.durable, progress.current) = (self.end(), 0);
        }
        drop(progress);
        store.flushed.notify_all();
        done.and_then(|()| self.catch_up())
    }

    /// Lets go of the engine, and returns once everything in the log is durable.
    pub fn finish(mut self) -> Result<(), Error> {
        self.all = true;
        self.answer()
    }

    /// Lets go of the engine, and returns once all that the answer rests on is durable. A VACUUM that is due runs then.
    pub fn answer(mut self) -> Result<(), Error> {
        let (store, end) = (self.store, self.rests.get().max(if self.all { self.engine().needed() } else { 0 }));
        let is_due = self.is_alone() && self.engine().is_due();
        if !lemma_wal::may_reply(self.durable, end) {
            self.until(end)?;
        }
        drop(self);
        // The answer stands, whatever is wrong with the others by now.
        if is_due && let Ok(mut turn) = store.enter() {
            turn.tidy();
        }
        Ok(())
    }

    /// Lets go of the engine until the log is durable up to this position.
    fn until(&mut self, end: u64) -> Result<(), Error> {
        let store = self.store;
        loop {
            let mut progress = store.progress();
            if progress.is_busy() {
                self.held = None;
            }
            while !lemma_wal::may_reply(progress.durable, end) && progress.broken.is_none() && progress.is_busy() {
                progress = store.flushed.wait(progress).unwrap_or_else(PoisonError::into_inner);
            }
            if lemma_wal::may_reply(progress.durable, end) {
                return Ok(());
            }
            if let Err(error) = progress.sound() {
                // Nobody can say before the next start which of the commits that waited are stored.
                return Err(error.detail("Whether this transaction was committed is unknown."));
            }
            progress.is_next = true;
            drop(progress);
            self.flush();
            store.flushed.notify_all();
        }
    }

    /// Writes all that isn't durable yet, for everybody who waits for it. The others work meanwhile.
    fn flush(&mut self) {
        if !self.is_alone() {
            self.held = None;
            self.held = Some(self.store.alone());
        }
        let store = self.store;
        let mut progress = store.progress();
        progress.is_next = false;
        // A shorter log can have made it durable since, and after a panic nobody goes on.
        if progress.durable == self.end() || progress.broken.is_some() {
            return;
        }
        // Somebody can have begun to read it before this got the engine, and tells when it is back.
        let Some(mut log) = progress.log.take() else { return };
        let (durable, next) = (progress.durable, 1 - progress.current);
        drop(progress);
        let engine = self.engine_mut();
        // From here on the other reader sees what this flush makes durable.
        assert_eq!(engine.db.hold(engine.readers[next], true), Outcome::Done);
        let late = engine.take_log(durable);
        let end = engine.end();
        self.held = None;
        let done = without_panic(|| {
            let stored = append(&mut *log, &late)?;
            lemma_wal::confirmed(durable, end, stored)
                .ok_or_else(|| io::Error::other("log append did not cover the expected batch"))
        });
        let mut progress = store.progress();
        progress.log = Some(log);
        match done {
            Ok(confirmed) => (progress.durable, progress.current) = (confirmed, next),
            Err(error) => drop(store.break_with(&mut progress, error)),
        }
    }

    /// Does the work of `shorten` with the log that it has taken.
    fn replace(
        &mut self,
        log: &mut Box<dyn Log>,
        build: impl FnOnce(&mut Db) -> Result<Db, Error>,
    ) -> Result<(), Error> {
        let durable = self.durable;
        let engine = self.engine_mut();
        let mut db = build(&mut engine.db)?;
        let (new, len) = (db.hand_over(), (durable - engine.start) as usize);
        // The same bytes needn't be written again. So if the log reads otherwise below, it is the old one.
        let is_same = new.len() == len && log.read().is_ok_and(|old| old == new);
        if !is_same && let Err(error) = log.replace(&new) {
            // A disk without room for a second log is no reason to stop, if the old one is still in place.
            let is_old = log.read().is_ok_and(|now| now.len() == len && now != new);
            return Err(if is_old { error.into() } else { self.store.break_with(&mut self.store.progress(), error) });
        }
        engine.start = engine.end();
        engine.base = engine.start + new.len() as u64;
        engine.readers = [reader(&mut db), reader(&mut db)];
        engine.db = db;
        engine.count_anew();
        // The tables have other numbers now.
        self.define();
        Ok(())
    }
}

impl Drop for Turn<'_> {
    /// After a panic, those who wait for a transaction have to hear that nobody can go on.
    fn drop(&mut self) {
        self.held = None;
        if self.store.engine.is_poisoned() {
            self.store.stopped();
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
        /// How many writes have begun
        begun: usize,
        /// How many reads have begun
        reads: usize,
        /// It breaks once it has taken this many more bytes. If that was all of a write, only the flush fails.
        room: Option<usize>,
        /// It panics where it would give an error.
        panics: bool,
        /// Reads and writes wait while this is set.
        held: bool,
        /// The next read gives an error.
        unreadable: bool,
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
            self.disk().reads += 1;
            let works = !std::mem::take(&mut self.disk().unreadable);
            let bytes = self.0.1.wait_while(self.disk(), |disk| disk.held).unwrap().bytes.clone();
            self.result(works).map(|()| bytes)
        }

        fn cut(&mut self, log: &[u8], rest: &[u8]) -> io::Result<()> {
            let mut disk = self.disk();
            assert_eq!(disk.bytes.split_off(log.len()), rest);
            assert_eq!(disk.bytes, log);
            disk.durable = log.len();
            Ok(())
        }

        fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.disk().begun += 1;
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

    /// How long each write was
    struct Pieces(Vec<usize>);

    impl Log for Pieces {
        fn read(&mut self) -> io::Result<Vec<u8>> {
            Ok(Vec::new())
        }
        fn cut(&mut self, _log: &[u8], _rest: &[u8]) -> io::Result<()> {
            Ok(())
        }
        fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.0.push(bytes.len());
            Ok(())
        }
        fn replace(&mut self, _bytes: &[u8]) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_truncated_batch_gives_no_receipt() {
        let mut disk = Pieces(Vec::new());
        let mut log = Vec::new();
        assert!(lemma_wal::append_frame(&mut log, 1, b"first"));
        let whole = log.len();
        log.extend(b"LMW1");
        assert_eq!(append(&mut disk, &log).unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(disk.0, [whole]);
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
            let first: usize = sizes[..count].iter().map(|size| BEFORE_COMMIT + size).sum();
            assert_eq!(one_write(&log), first);
            let mut disk = Pieces(Vec::new());
            assert_eq!(append(&mut disk, &log).unwrap(), log.len() as u64);
            assert_eq!((disk.0[0], disk.0.iter().sum::<usize>()), (first, log.len()));
            assert!(disk.0.iter().all(|size| *size <= MOST));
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

    /// A long log takes a while to read. Only commits and a shorter log need the file meanwhile, and they get it back also
    /// if it can't be read.
    #[test]
    fn a_read_goes_on_while_somebody_reads_the_log() {
        for (fails, panics) in [(false, false), (true, false), (true, true)] {
            let disk = Shared::default();
            let store = open(&disk);
            insert(&store, 1).unwrap();
            let before = disk.disk().reads;
            let bytes = disk.disk().bytes.clone();
            (disk.disk().unreadable, disk.disk().panics) = (fails, panics);
            disk.hold(true);
            let [one, two, three, four] = [(); 4].map(|_| store.clone());
            let log = session(move || one.log_bytes());
            while disk.disk().reads == before {
                thread::yield_now();
            }
            let reader = session(move || {
                let turn = two.look()?;
                let rows = turn.view().scan(turn.reader(), 0).unwrap();
                turn.answer().map(|()| rows.len())
            });
            assert_eq!(soon(&reader), Ok(1));
            let writer = session(move || insert(&three, 2));
            until(&store, 2);
            let shorter = session(move || shorten(&four));
            until_shut(&store);
            assert!(waits(&writer) && waits(&shorter) && waits(&log));
            disk.hold(false);
            assert_eq!(soon(&log).ok(), (!fails).then_some(bytes));
            assert_eq!((soon(&writer), soon(&shorter)), (Ok(()), Ok(true)));
            assert_eq!(read(&reopen(&disk)).unwrap(), [1, 2]);
        }
    }

    /// Whoever reads the log gets its turn between the flushes, and nobody loses a commit by that.
    #[test]
    fn the_log_can_be_read_while_others_commit_all_the_time() {
        let disk = Shared::default();
        let store = open(&disk);
        let stop = Arc::new(AtomicBool::new(false));
        let writers = [1, 2, 3, 4].map(|number| {
            let (store, stop) = (store.clone(), stop.clone());
            session(move || {
                let work = (0..).take_while(|_| !stop.load(Ordering::Relaxed));
                work.map(|_| insert(&store, number).unwrap()).count()
            })
        });
        let mut last = Vec::new();
        for _ in 0..100 {
            let store = store.clone();
            let log = soon(&session(move || store.log_bytes())).unwrap();
            assert!(log.starts_with(&last));
            last = log;
        }
        stop.store(true, Ordering::Relaxed);
        assert_eq!(Db::recover(&last).1, last.len());
        assert_eq!(writers.iter().map(soon).sum::<usize>(), read(&store).unwrap().len());
        assert_eq!(read(&store), read(&reopen(&disk)));
    }

    #[test]
    fn whoever_reads_the_log_gets_a_commit_that_nobody_has_flushed() {
        let store = open(&Shared::default());
        commit(&mut store.enter().unwrap(), 1);
        let log = store.log_bytes().unwrap();
        assert_eq!(numbers(&mut Db::recover(&log).0), [1]);
    }

    /// Somebody can take the log to read it while a flush still waits for the engine.
    #[test]
    fn a_flush_that_comes_without_the_log_waits_for_it() {
        let disk = Shared::default();
        let store = open(&disk);
        let log = store.borrow_log().unwrap();
        let other = store.clone();
        let writer = session(move || {
            let mut turn = other.enter()?;
            commit(&mut turn, 1);
            turn.flush();
            turn.finish()
        });
        assert!(waits(&writer));
        store.progress().log = Some(log);
        store.flushed.notify_all();
        assert_eq!(soon(&writer), Ok(()));
        assert_eq!(disk.disk().after_a_power_cut(), [1]);
    }

    /// A flush can begin just before somebody takes the log to read it, and it can fail.
    #[test]
    fn whoever_waits_for_the_log_holds_up_nobody_and_hears_of_a_failure() {
        for (room, code) in [(None, None), (Some(5), Some("53100"))] {
            let disk = Shared::default();
            let store = open(&disk);
            let before = disk.disk().begun;
            disk.disk().room = room;
            disk.hold(true);
            let [one, two, three] = [(); 3].map(|_| store.clone());
            let writer = session(move || insert(&one, 1));
            while disk.disk().begun == before {
                thread::yield_now();
            }
            let log = session(move || two.borrow_log().map(drop));
            assert!(waits(&log));
            let reader = session(move || three.look()?.answer());
            assert_eq!(soon(&reader), Ok(()));
            disk.hold(false);
            let ends = [soon(&writer), soon(&log)];
            assert_eq!(ends.map(|end| end.err().map(|error| error.code)), [code; 2]);
        }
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
        // A database that has stopped like this can still be dropped.
        assert!(store.close(Error::new("57P01", "it is dropped")));
        assert_eq!(read(&reopen(&disk)).unwrap(), [1, 2]);
    }

    /// A flush can end after somebody has seen it and before they sleep, and then nobody would wake them.
    #[test]
    fn nobody_sleeps_until_the_end_of_a_flush_that_is_over() {
        let store = open(&Shared::default());
        let woken = session(move || {
            let mut turn = store.enter()?;
            turn.doze(&store.flushed, None, &Limits::default(), &mut None)
        });
        soon(&woken).unwrap();
    }

    /// Whoever is about to sleep has looked whether they may go on, and has the mutex from then on. Nobody would hear a
    /// wake-up in between.
    #[test]
    fn a_wake_up_waits_for_whoever_is_about_to_sleep() {
        let store = open(&Shared::default());
        let other = store.clone();
        let progress = store.progress();
        let told = session(move || other.tell(&other.ended));
        assert!(waits(&told));
        drop(progress);
        soon(&told);
    }

    /// Whether this comes true within a few seconds
    fn is_soon(is_true: impl Fn() -> bool) -> bool {
        let end = Instant::now() + Duration::from_secs(5);
        while !is_true() && Instant::now() < end {
            thread::yield_now();
        }
        is_true()
    }

    #[test]
    fn whoever_waits_for_the_engine_alone_says_so() {
        let store = open(&Shared::default());
        let read = store.look().unwrap();
        let other = store.clone();
        let writer = session(move || {
            let _alone = other.enter().unwrap();
            (other.waiting.load(Ordering::Relaxed), other.aside.lock().unwrap().let_in)
        });
        assert!(is_soon(|| store.waiting.load(Ordering::Relaxed) == 1));
        assert!(waits(&writer), "somebody still reads");
        drop(read);
        assert_eq!(soon(&writer), (0, 1));
    }

    /// The engine is free here, as it is for a moment before one of those who wait for it is awake.
    #[test]
    fn a_read_lets_one_writer_in_and_no_more() {
        let store = open(&Shared::default());
        store.waiting.store(3, Ordering::Relaxed);
        for left in [2, 1] {
            let reads = [(); 3].map(|()| {
                let other = store.clone();
                session(move || other.look().map(|_| ()))
            });
            assert!(is_soon(|| store.aside.lock().unwrap().asleep == 3));
            assert!(reads.iter().all(waits), "nobody has come in yet");
            store.come_in();
            assert_eq!(store.waiting.load(Ordering::Relaxed), left);
            reads.iter().for_each(|read| soon(read).unwrap());
            assert_eq!(store.aside.lock().unwrap().asleep, 0);
        }
    }

    /// Whoever writes to the log next can get the engine from a session that has stopped in the middle of a change.
    #[test]
    fn nobody_writes_what_a_panic_has_left() {
        let disk = Shared::default();
        let (store, [_, flusher, follower, ..]) = six_sessions(&disk);
        let same = disk.clone();
        let panics = session(move || {
            let _turn = store.enter().unwrap();
            same.hold(false);
            while !store.progress().is_next {
                thread::yield_now();
            }
            panic!("the test wants this panic");
        });
        soon(&flusher).unwrap();
        assert!(panics.recv().is_err());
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

    /// A start, a commit and a shorter log all leave nothing of it in memory.
    #[test]
    fn a_log_that_is_stored_leaves_the_memory() {
        let disk = Shared::default();
        for sql in
            ["CREATE TABLE t (n integer)", "INSERT INTO t VALUES (1), (2)", "DELETE FROM t WHERE n = 1", "VACUUM"]
        {
            let db = crate::Database::on(disk.clone()).unwrap();
            let look = || {
                let turn = db.store.enter().unwrap();
                (turn.log_len(), turn.view().log().len())
            };
            assert_eq!(look(), (disk.disk().bytes.len(), 0), "before {sql}");
            db.connect().run(sql).unwrap();
            assert_eq!(look(), (disk.disk().bytes.len(), 0), "after {sql}");
        }
        let db = crate::Database::on(disk).unwrap();
        assert_eq!(db.connect().run("SELECT n FROM t").unwrap()[0].text(0, 0), Some("2".to_string()));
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

    /// Also not if whoever has it gives it back before the session's next turn, in which that ends its transaction.
    #[test]
    fn a_session_does_not_get_an_advisory_lock_after_its_error() {
        let store = open(&Shared::default());
        let mut turn = store.enter().unwrap();
        let mut limits = Limits::default();
        limits.start(None, Some(Duration::from_millis(1)));
        for stays in [true, false] {
            let lock = |session| Lock::new(7, stays, session, None, 0);
            assert!(turn.try_lock(lock(1)).unwrap());
            assert_eq!(turn.lock(lock(2), &limits).unwrap_err().code, "55P03");
            assert!(turn.unlock(7, 1, stays));
            assert!(turn.try_lock(lock(3)).unwrap() && turn.unlock(7, 3, stays));
        }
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

    /// A store with these numbers, from 0
    fn with_rows(count: i64) -> Arc<Store> {
        let store = open(&Shared::default());
        let mut turn = store.enter().unwrap();
        let xid = turn.begin(false);
        for n in 0..count {
            assert!(matches!(turn.db().insert(xid, 0, vec![Value::Int(n)]), Outcome::Row(_)));
        }
        assert_eq!(turn.commit(xid, 0), Outcome::Done);
        turn.finish().unwrap();
        store
    }

    #[test]
    fn sparse_cleanup_keeps_the_full_vacuum_due_and_survives_a_torn_write() {
        let disk = Shared::default();
        let store = open(&disk);
        insert(&store, 1).unwrap();
        let mut turn = store.enter().unwrap();
        turn.db().create_table(1).unwrap();
        let xid = turn.begin(false);
        assert_eq!(turn.db().insert(xid, 1, vec![Value::Int(4)]), Outcome::Row(1));
        assert_eq!(turn.commit(xid, 1), Outcome::Done);
        turn.finish().unwrap();
        let mut turn = store.enter().unwrap();
        turn.vacuum();
        let xid = turn.begin(false);
        for table in 0..2 {
            assert_eq!(turn.update(xid, table, 1, vec![Value::Int(8)]), Outcome::Done);
        }
        assert_eq!(turn.commit(xid, 2), Outcome::Done);
        turn.engine_mut().steps = STEPS * FEW + 1;
        turn.finish().unwrap();
        let mut turn = store.enter().unwrap();
        assert_eq!(turn.view().stored(), 2);
        assert_eq!(turn.engine().written, 2, "a partial sweep cannot reset the full sweep");
        assert_eq!(turn.engine().steps, 0);
        assert_eq!(turn.vacuum(), 0);
        assert_eq!(turn.engine().written, 0);
        let xid = turn.begin(false);
        assert_eq!(turn.update(xid, 0, 1, vec![Value::Int(9)]), Outcome::Done);
        assert_eq!(turn.commit(xid, 1), Outcome::Done);
        disk.disk().room = Some(3);
        assert!(turn.finish().is_err());
        assert_eq!(disk.disk().after_a_power_cut(), [8]);
        assert_eq!(durable(&reopen(&disk)), [8]);
    }

    /// The most versions that are there while one row changes 5,000 times, with this many others that stay as they are
    fn most_versions(others: i64) -> usize {
        let store = with_rows(others + 1);
        let most = (0..5000).map(|n| {
            let mut turn = store.enter().unwrap();
            let xid = turn.begin(false);
            assert_eq!(turn.update(xid, 0, 1, vec![Value::Int(n)]), Outcome::Done);
            assert_eq!(turn.commit(xid, 1), Outcome::Done);
            turn.finish().unwrap();
            store.enter().unwrap().view().stored()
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
    fn after_a_change_of_every_row_the_old_versions_go() {
        let store = with_rows(3000);
        let mut turn = store.enter().unwrap();
        let xid = turn.begin(false);
        for id in 1..=3000 {
            assert_eq!(turn.update(xid, 0, id, vec![Value::Int(0)]), Outcome::Done);
        }
        assert_eq!(turn.commit(xid, 3000), Outcome::Done);
        assert_eq!(turn.view().stored(), 6000, "the durable state still has them");
        turn.finish().unwrap();
        assert_eq!(store.enter().unwrap().view().stored(), 3000);
    }

    /// What somebody sees who only reads
    fn durable(store: &Store) -> Vec<i64> {
        let turn = store.look().unwrap();
        let rows = turn.view().scan(turn.reader(), 0).expect("the reader never ends");
        rows.iter().map(|(_, row)| number(row)).collect()
    }

    #[test]
    fn a_vacuum_leaves_what_is_durable_until_the_flush_is_over() {
        let disk = Shared::default();
        let store = open(&disk);
        insert(&store, 1).unwrap();
        for (n, is_flushing) in [(2, false), (3, true)] {
            disk.hold(true);
            let mut turn = store.enter().unwrap();
            let id = turn.view().scan(turn.reader(), 0).unwrap()[0].0;
            let xid = turn.begin(false);
            assert_eq!(turn.update(xid, 0, id, vec![Value::Int(n)]), Outcome::Done);
            assert_eq!(turn.commit(xid, 1), Outcome::Done);
            let other = store.clone();
            let begun = disk.disk().begun;
            drop(turn);
            let flusher = is_flushing.then(|| session(move || other.enter()?.finish()));
            while is_flushing && disk.disk().begun == begun {
                thread::yield_now();
            }
            assert_eq!(durable(&store), [n - 1]);
            for _ in 0..2 {
                store.enter().unwrap().vacuum();
                assert_eq!(durable(&store), [n - 1]);
            }
            // The flush that is under way doesn't have this one, so nobody may hear of it afterwards.
            let mut wanted = vec![n];
            if is_flushing {
                commit(&mut store.enter().unwrap(), 100);
                store.enter().unwrap().vacuum();
            }
            disk.hold(false);
            flusher.map_or_else(|| store.enter().unwrap().finish(), |it| soon(&it)).unwrap();
            assert_eq!(durable(&store), wanted);
            wanted.extend(is_flushing.then_some(100));
            store.enter().unwrap().finish().unwrap();
            assert_eq!(durable(&store), wanted);
            store.enter().unwrap().vacuum();
            assert_eq!(store.enter().unwrap().view().stored(), wanted.len());
            assert_eq!(durable(&store), wanted);
        }
    }

    #[test]
    fn whoever_only_reads_goes_on_after_a_shorter_log() {
        let disk = Shared::default();
        let store = open(&disk);
        for n in 1..=3 {
            insert(&store, n).unwrap();
            assert_eq!(shorten(&store), Ok(true));
            assert_eq!(durable(&store), Vec::from_iter(1..=n));
        }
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
