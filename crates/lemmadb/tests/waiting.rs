//! Which answers wait for the disk, and which don't.
//!
//! The rule is in the head of `store.rs`: nobody hears of something that a power cut can still take away, and
//! nobody waits for anything else. The disk here stands still when a test wants it to.

use lemmadb::log::{Log, Memory};
use lemmadb::{Connection, Database};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use std::{io, thread};

/// A disk that keeps only what was flushed
#[derive(Default)]
struct State {
    durable: Vec<u8>,
    /// Flushes wait while this is set.
    held: bool,
    /// How many flushes have begun
    begun: usize,
    /// How long each flush takes
    slow: Duration,
    /// From now on every flush fails.
    broken: bool,
}

#[derive(Clone, Default)]
struct Disk(Arc<(Mutex<State>, Condvar)>);

impl Disk {
    fn state(&self) -> MutexGuard<'_, State> {
        self.0.0.lock().unwrap()
    }

    fn hold(&self, held: bool) {
        self.state().held = held;
        self.0.1.notify_all();
    }

    /// Waits until this many flushes have begun.
    fn until(&self, begun: usize) {
        let _state = self.0.1.wait_while(self.state(), |state| state.begun < begun).unwrap();
    }
}

impl Log for Disk {
    fn read(&mut self) -> io::Result<Vec<u8>> {
        Ok(self.state().durable.clone())
    }

    fn cut(&mut self, log: &[u8], rest: &[u8]) -> io::Result<()> {
        let mut state = self.state();
        assert_eq!((state.durable.split_off(log.len()), &state.durable[..]), (rest.to_vec(), log));
        Ok(())
    }

    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut state = self.state();
        state.begun += 1;
        let slow = state.slow;
        drop(state);
        self.0.1.notify_all();
        thread::sleep(slow);
        let mut state = self.0.1.wait_while(self.state(), |state| state.held).unwrap();
        if state.broken {
            return Err(io::Error::other("the disk is broken"));
        }
        state.durable.extend_from_slice(bytes);
        Ok(())
    }

    fn replace(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.state().durable = bytes.to_vec();
        Ok(())
    }
}

/// What a statement gave, in one line: its rows or its tag, or the code of its error
fn said(me: &mut Connection, sql: &str) -> String {
    match me.run(sql) {
        Err(error) => error.code.to_string(),
        Ok(answers) => {
            let last = answers.last().unwrap();
            let row = |at: usize| (0..last.rows[at].len()).map(move |column| last.text(at, column).unwrap_or_default());
            let rows: Vec<String> = (0..last.rows.len()).map(|at| row(at).collect::<Vec<_>>().join(",")).collect();
            if last.columns.is_some() { rows.join(" ") } else { last.tag.clone() }
        }
    }
}

/// A session on a thread of its own, which can wait while the test goes on
struct Session(Option<Connection>);

/// An answer that is on its way, with the session that waits for it
struct Asked {
    answer: Receiver<(String, Connection)>,
    /// What has come already
    come: Option<(String, Connection)>,
}

impl Session {
    fn new(db: &Database) -> Session {
        Session(Some(db.connect()))
    }

    fn ask(&mut self, sql: &str) -> Asked {
        let (mut me, sql) = (self.0.take().expect("the session waits for an answer"), sql.to_string());
        let (tell, answer) = channel();
        thread::spawn(move || {
            let said = said(&mut me, &sql);
            // A test that has failed already hears no answer.
            let _ = tell.send((said, me));
        });
        Asked { answer, come: None }
    }

    /// The answer of a statement that has to come while the disk stands still
    fn now(&mut self, sql: &str) -> String {
        let asked = self.ask(sql);
        self.hear(asked)
    }

    fn hear(&mut self, asked: Asked) -> String {
        let answer = asked.come.or_else(|| asked.answer.recv_timeout(Duration::from_secs(20)).ok());
        let (said, me) = answer.expect("the answer doesn't come");
        self.0 = Some(me);
        said
    }
}

impl Drop for Session {
    /// A session that ends stores the numbers that it has taken, and the disk may stand still for longer than the test.
    fn drop(&mut self) {
        let me = self.0.take();
        thread::spawn(move || drop(me));
    }
}

impl Asked {
    fn waits(&mut self) -> bool {
        self.come = self.come.take().or_else(|| self.answer.recv_timeout(Duration::from_millis(50)).ok());
        self.come.is_none()
    }
}

/// A database whose disk stands still in the middle of the commit of `pending`
struct Held {
    db: Database,
    disk: Disk,
    writer: Session,
    asked: Option<Asked>,
}

const START: &str = "CREATE TABLE t (id int PRIMARY KEY, v int, u int UNIQUE);
    CREATE TABLE numbered (id serial, v int);
    INSERT INTO t VALUES (1, 10, 1), (2, 20, 2), (3, 30, 3)";

impl Held {
    fn new(before: impl FnOnce(&Database), pending: &str) -> Held {
        let disk = Disk::default();
        let db = Database::on(disk.clone()).unwrap();
        db.connect().run(START).unwrap();
        before(&db);
        disk.hold(true);
        let begun = disk.state().begun;
        let mut writer = Session::new(&db);
        let asked = writer.ask(pending);
        disk.until(begun + 1);
        Held { db, disk, writer, asked: Some(asked) }
    }

    fn go_on(&mut self) -> String {
        self.disk.hold(false);
        let asked = self.asked.take().unwrap();
        self.writer.hear(asked)
    }
}

/// A commit that isn't durable yet, what a session has done before that, and what it asks beside it
type Beside<'a> = (&'a str, &'a str, &'a str);

fn beside((pending, before, _): Beside) -> (Held, Session) {
    let mut me = None;
    let start = |db: &Database| {
        let mut session = Session::new(db);
        if !before.is_empty() {
            session.now(before);
        }
        me = Some(session);
    };
    let held = Held::new(start, pending);
    (held, me.unwrap())
}

const CHANGE: &str = "UPDATE t SET v = 11 WHERE id = 1";
/// A transaction that has written, so that it sees what has just been committed
const WROTE: &str = "BEGIN; UPDATE t SET v = 31 WHERE id = 3";

/// The answer comes while the disk stands still.
#[track_caller]
fn at_once(it: Beside, expected: &str) {
    let (_held, mut me) = beside(it);
    assert_eq!(me.now(it.2), expected, "{it:?}");
}

/// The answer comes only after the commit beside it.
#[track_caller]
fn later(it: Beside, expected: &str) {
    let (mut held, mut me) = beside(it);
    let mut asked = me.ask(it.2);
    assert!(asked.waits(), "{it:?}");
    let tag = held.go_on();
    assert!(tag.contains(' '), "{it:?} has {tag}");
    assert_eq!(me.hear(asked), expected, "{it:?}");
}

#[test]
fn a_plain_read_shows_what_is_durable_and_waits_for_nothing() {
    at_once((CHANGE, "", "SELECT v FROM t WHERE id = 1"), "10");
    at_once((CHANGE, "", "SELECT v FROM t ORDER BY id"), "10 20 30");
    at_once((CHANGE, "", "SELECT id FROM t WHERE v = 11"), "");
    at_once((CHANGE, "", "SELECT v FROM t WHERE id = 1 UNION ALL SELECT v FROM t WHERE id = 2"), "10 20");
    at_once(("INSERT INTO t VALUES (4, 40, 4)", "", "SELECT count(*) FROM t"), "3");
    at_once(("DELETE FROM t WHERE id = 1", "", "SELECT id FROM t ORDER BY v LIMIT 1"), "1");
    at_once(("CREATE TABLE other (id int)", "", "SELECT * FROM other"), "42P01");
    // The same in a transaction that has only read so far, and an error of a read
    at_once((CHANGE, "BEGIN; SELECT * FROM t", "SELECT v FROM t WHERE id = 1"), "10");
    at_once((CHANGE, "", "SELECT 1 / (v - 10) FROM t WHERE id = 1"), "22012");
    at_once((CHANGE, "SET default_transaction_isolation = 'repeatable read'", "SELECT v FROM t WHERE id = 1"), "10");
}

#[test]
fn a_transaction_that_has_written_waits_only_for_what_it_sees() {
    later((CHANGE, WROTE, "SELECT v FROM t WHERE id = 1"), "11");
    later((CHANGE, WROTE, "SELECT count(*) FROM t WHERE v > 10"), "3");
    later((CHANGE, WROTE, "SELECT a.v FROM t a JOIN t b ON a.id = b.u WHERE b.id = 1"), "11");
    at_once((CHANGE, WROTE, "SELECT v FROM t WHERE id = 2"), "20");
    at_once((CHANGE, WROTE, "SELECT v FROM t WHERE id = 7"), "");
    later((CHANGE, WROTE, "SELECT v FROM t WHERE id = 2 UNION ALL SELECT v FROM t WHERE id = 1"), "20 11");
    at_once((CHANGE, WROTE, "SELECT v FROM t WHERE id = 2 UNION ALL SELECT v FROM t WHERE id = 7"), "20");
    later((CHANGE, WROTE, "SELECT id FROM t WHERE id = (SELECT count(*) + 1 FROM t WHERE v = 11)"), "2");
    at_once((CHANGE, WROTE, "SELECT id FROM t WHERE id = (SELECT max(id) FROM t WHERE id = 2)"), "2");
    later(("CREATE TABLE other (id int)", WROTE, "SELECT * FROM other"), "");
}

/// What EXECUTE gives to the parameters rests on nothing, so only the statement counts.
#[test]
fn an_execute_waits_only_for_what_its_statement_sees() {
    let prepared = format!("PREPARE p(int) AS SELECT v FROM t WHERE id = $1; {WROTE}");
    later((CHANGE, &prepared, "EXECUTE p(2 - 1)"), "11");
    at_once((CHANGE, &prepared, "EXECUTE p(1 + 1)"), "20");
}

/// The same for each way through an index, which needs a table that is large enough for one
#[test]
fn a_read_through_an_index_waits_only_for_what_it_sees() {
    // A row of its own is in no durable state, so these have to be committed.
    let more = "BEGIN; INSERT INTO t SELECT n, 10 * n, n FROM generate_series(4, 500) AS n; COMMIT";
    let wrote = format!("{more}; {WROTE}");
    let added = "INSERT INTO t VALUES (501, 0, 501)";
    later((CHANGE, &wrote, "SELECT v FROM t WHERE id IN (1, 2) ORDER BY id"), "11 20");
    at_once((CHANGE, &wrote, "SELECT v FROM t WHERE id IN (2, 4) ORDER BY id"), "20 40");
    later((added, &wrote, "SELECT max(id) FROM t"), "501");
    at_once((added, &wrote, "SELECT min(id) FROM t"), "1");
    later((added, &wrote, "SELECT id FROM t ORDER BY id DESC LIMIT 1"), "501");
    at_once((added, &wrote, "SELECT id FROM t ORDER BY id LIMIT 1"), "1");
}

#[test]
fn a_write_waits_only_for_what_it_changes() {
    at_once((CHANGE, "BEGIN", "UPDATE t SET v = v + 1 WHERE id = 2"), "UPDATE 1");
    at_once((CHANGE, "BEGIN", "DELETE FROM t WHERE id = 2 RETURNING v"), "20");
    at_once((CHANGE, "BEGIN", "UPDATE t SET v = 0 WHERE id = 7"), "UPDATE 0");
    later((CHANGE, "BEGIN", "UPDATE t SET v = v + 1 WHERE id = 1 RETURNING v"), "12");
    later((CHANGE, "BEGIN", "DELETE FROM t WHERE id = 1"), "DELETE 1");
    // That there is no such row tells of the commit too.
    later((CHANGE, "BEGIN", "UPDATE t SET v = 0 WHERE v = 10"), "UPDATE 0");
    later((CHANGE, "", "UPDATE t SET v = 0 WHERE v = 10"), "UPDATE 0");
    later(("DELETE FROM t WHERE id = 1", "BEGIN", "DELETE FROM t WHERE id = 1"), "DELETE 0");
    // Its own commit comes after the other one in the log.
    later((CHANGE, "", "UPDATE t SET v = v + 1 WHERE id = 2"), "UPDATE 1");
}

/// Nobody has to be sure of a number before its transaction ends. From then on it is never given again.
#[test]
fn a_number_waits_for_the_end_of_its_transaction() {
    let insert = "INSERT INTO numbered (v) VALUES (1) RETURNING id";
    let next = "SELECT nextval('numbered_id_seq')";
    at_once((CHANGE, "BEGIN", insert), "1");
    at_once((CHANGE, "BEGIN", next), "1");
    at_once((CHANGE, next, "SELECT currval('numbered_id_seq'), lastval()"), "1,1");
    later((CHANGE, "", next), "1");
    later((CHANGE, "", "SELECT setval('numbered_id_seq', 5)"), "5");
    // These tell of the sequence itself, and so of what another session has done with it.
    let twice = "SELECT nextval('numbered_id_seq') FROM generate_series(1, 2)";
    let to_the_end = "SELECT setval('numbered_id_seq', 2147483647) FROM generate_series(1, 2)";
    for before in ["", "BEGIN"] {
        later((twice, before, "SELECT last_value, is_called FROM numbered_id_seq"), "2,t");
        later((to_the_end, before, next), "2200H");
    }
    later((CHANGE, "BEGIN", "INSERT INTO numbered (v) SELECT v FROM t WHERE id = 1 RETURNING v"), "11");
    let ends = [("COMMIT", "COMMIT"), ("ROLLBACK", "ROLLBACK"), ("SELECT 1 / 0", "22012")];
    for ((end, expected), take) in ends.iter().flat_map(|end| [(*end, insert), (*end, next)]) {
        let disk = Disk::default();
        let db = Database::on(disk.clone()).unwrap();
        db.connect().run(START).unwrap();
        disk.hold(true);
        let mut me = Session::new(&db);
        assert_eq!((me.now("BEGIN"), me.now(take), me.now(take)), ("BEGIN".into(), "1".into(), "2".into()));
        // Its own rows are no reason to wait either.
        assert_eq!(me.now("SELECT count(*) FROM numbered"), if take == next { "0" } else { "2" });
        let mut asked = me.ask(end);
        assert!(asked.waits(), "{end}");
        disk.hold(false);
        assert_eq!(me.hear(asked), expected);
        let mut later = Database::on(Memory(disk.state().durable.clone())).unwrap().connect();
        assert_eq!(said(&mut later, insert), "3", "after {end}");
    }
}

/// Some take back the transaction in which they got one, and some give the sequence a new definition.
#[test]
fn nobody_gets_the_number_of_another() {
    const EACH: i64 = 120;
    let db = Database::memory();
    db.connect().run("CREATE SEQUENCE s; CREATE TABLE t (id int)").unwrap();
    let work = |mut me: Connection| {
        let mut taken = Vec::new();
        while (taken.len() as i64) < EACH {
            let ends = [("", ""), ("BEGIN", "ROLLBACK"), ("BEGIN", "COMMIT"), ("ALTER SEQUENCE s OWNED BY t.id", "")];
            let (before, after) = ends[taken.len() % ends.len()];
            me.run(before).unwrap();
            taken.push(said(&mut me, "SELECT nextval('s')").parse::<i64>().unwrap());
            me.run(after).unwrap();
        }
        taken
    };
    let mut all = thread::scope(|scope| {
        let threads = Vec::from_iter((0..4).map(|_| scope.spawn(|| work(db.connect()))));
        Vec::from_iter(threads.into_iter().flat_map(|thread| thread.join().unwrap()))
    });
    all.sort_unstable();
    assert_eq!(all, Vec::from_iter(1..=4 * EACH));
}

/// While it waits for a key, another session writes down the number that it has taken. It still waits for that one.
#[test]
fn a_number_waits_for_the_end_after_a_wait_for_a_key_too() {
    for (end, expected) in [("ROLLBACK", "ROLLBACK"), ("SELECT 1 / 0", "22012")] {
        let disk = Disk::default();
        let db = Database::on(disk.clone()).unwrap();
        db.connect().run(START).unwrap();
        db.connect().run("CREATE TABLE keyed (id serial, k int UNIQUE)").unwrap();
        disk.hold(true);
        let [mut me, mut holder, mut other] = [(); 3].map(|()| Session::new(&db));
        holder.now("BEGIN; INSERT INTO keyed VALUES (100, 1)");
        me.now("BEGIN");
        let mut insert = me.ask("INSERT INTO keyed (k) VALUES (1) RETURNING id");
        assert!(insert.waits());
        assert_eq!(other.now("BEGIN; UPDATE t SET v = 0 WHERE id = 7"), "UPDATE 0");
        assert_eq!((holder.now("ROLLBACK"), me.hear(insert)), ("ROLLBACK".to_string(), "1".to_string()));
        let mut asked = me.ask(end);
        assert!(asked.waits(), "{end}");
        disk.hold(false);
        assert_eq!(me.hear(asked), expected);
    }
}

#[test]
fn a_rollback_says_so_if_its_numbers_cannot_be_stored() {
    let disk = Disk::default();
    let mut me = Database::on(disk.clone()).unwrap().connect();
    me.run(START).unwrap();
    assert_eq!(said(&mut me, "BEGIN; INSERT INTO numbered (v) VALUES (1) RETURNING id"), "1");
    disk.state().broken = true;
    assert_eq!(said(&mut me, "ROLLBACK"), "58030");
}

/// Any error ends the transaction, also one that has nothing to do with a table. Without this the client would only hear
/// that a setting has a wrong name, and after the next start another row could get the same number.
#[test]
fn an_error_says_so_if_the_numbers_before_it_cannot_be_stored() {
    let runs = |me: &mut Connection, sql: &str| me.run(sql).err().unwrap().code;
    let prepares = |me: &mut Connection, sql: &str| me.prepare(sql, &[]).err().unwrap().code;
    let executes = |me: &mut Connection, sql: &str| {
        let prepared = me.prepare(sql, &[]).unwrap();
        me.execute(&prepared, &[]).err().unwrap().code
    };
    type Way<'a> = &'a dyn Fn(&mut Connection, &str) -> &'static str;
    for (way, sql, code) in [
        (&runs as Way, "SHOW nothing", "42704"),
        (&runs, "SHOW", "42601"),
        (&runs, "SELECT nothing", "42703"),
        (&prepares, "SHOW", "42601"),
        (&prepares, "SELECT nothing", "42703"),
        (&prepares, "", "42601"),
        (&executes, "SELECT $1::int", "08P01"),
    ] {
        for (broken, code) in [(false, code), (true, "58030")] {
            let disk = Disk::default();
            let mut me = Database::on(disk.clone()).unwrap().connect();
            me.run(START).unwrap();
            me.run("BEGIN; INSERT INTO numbered (v) VALUES (1) RETURNING id").unwrap();
            disk.state().broken = broken;
            assert_eq!(way(&mut me, sql), code, "{sql}, and the disk is broken: {broken}");
        }
    }
}

/// That none is left tells of the last number, and whoever has taken that one may still be in the transaction.
#[test]
fn that_no_number_is_left_waits_for_the_last_one() {
    let disk = Disk::default();
    let db = Database::on(disk.clone()).unwrap();
    db.connect().run("CREATE TABLE few (id smallserial, v int)").unwrap();
    db.connect().run("INSERT INTO few (v) SELECT n FROM generate_series(1, 32766) AS n").unwrap();
    disk.hold(true);
    let [mut me, mut other] = [(); 2].map(|()| Session::new(&db));
    let insert = "INSERT INTO few (v) VALUES (0) RETURNING id";
    assert_eq!((other.now("BEGIN"), other.now(insert)), ("BEGIN".into(), "32767".into()));
    let mut asked = me.ask(insert);
    assert!(asked.waits());
    disk.hold(false);
    assert_eq!(me.hear(asked), "2200H");
}

/// A subquery runs as soon as its names are settled, which is before the statement around it does anything.
#[test]
fn an_answer_rests_on_what_a_subquery_has_seen_too() {
    let one = "(SELECT v FROM t WHERE id = 1)";
    let three = "(SELECT v FROM t WHERE id = 3)";
    at_once((CHANGE, "", &format!("SELECT v, {one} FROM t WHERE id = 2")), "20,10");
    later((CHANGE, WROTE, &format!("SELECT v, {one} FROM t WHERE id = 2")), "20,11");
    later((CHANGE, "BEGIN", &format!("UPDATE t SET v = {one} WHERE id = 2 RETURNING v")), "11");
    at_once((CHANGE, "BEGIN", &format!("UPDATE t SET v = {three} WHERE id = 2 RETURNING v")), "30");
    later((CHANGE, "BEGIN", "DELETE FROM t WHERE id = 2 AND EXISTS (SELECT 1 FROM t WHERE v = 11)"), "DELETE 1");
    later((CHANGE, "BEGIN", &format!("INSERT INTO t VALUES (4, {one}, 4) RETURNING v")), "11");
    at_once((CHANGE, "BEGIN", &format!("INSERT INTO t VALUES (4, {three}, 4) RETURNING v")), "30");
    later((CHANGE, WROTE, "SELECT v FROM t WHERE id = 1 INTERSECT VALUES (11)"), "11");
    at_once((CHANGE, WROTE, "SELECT v FROM t WHERE id = 2 INTERSECT VALUES (20)"), "20");
    later((CHANGE, WROTE, &format!("VALUES ({one})")), "11");
    // One that uses the row around it runs for each row.
    let beside = |other: &str| format!("(SELECT b.v FROM t b WHERE b.id = {other})");
    at_once((CHANGE, "", &format!("SELECT {} FROM t a ORDER BY id", beside("a.id"))), "10 20 30");
    later((CHANGE, WROTE, &format!("SELECT {} FROM t a WHERE id = 2", beside("a.id - 1"))), "11");
    at_once((CHANGE, WROTE, &format!("SELECT {} FROM t a WHERE id = 2", beside("a.id"))), "20");
    let update = |other: &str| format!("UPDATE t SET v = {} WHERE id = 2 RETURNING v", beside(other));
    later((CHANGE, "BEGIN", &update("t.id - 1")), "11");
    at_once((CHANGE, "BEGIN", &update("t.id + 1")), "30");
    later((CHANGE, "BEGIN", &format!("INSERT INTO t VALUES (4, 1, 4) RETURNING {}", beside("t.id - 3"))), "11");
    // An error tells of what the subquery has found.
    later((CHANGE, "BEGIN", &format!("DELETE FROM t WHERE id = 1 / ({one} - 11)")), "22012");
}

#[test]
fn an_answer_about_a_key_waits_for_whoever_added_or_freed_it() {
    let (added, freed) = ("INSERT INTO t VALUES (4, 40, 4)", "DELETE FROM t WHERE id = 1");
    at_once((added, "BEGIN", "INSERT INTO t VALUES (5, 50, 5)"), "INSERT 0 1");
    later((added, "", "INSERT INTO t VALUES (4, 50, 5)"), "23505");
    later((added, "BEGIN", "INSERT INTO t VALUES (5, 50, 4)"), "23505");
    later((added, "", "INSERT INTO t VALUES (4, 50, 5) ON CONFLICT DO NOTHING"), "INSERT 0 0");
    later((added, "BEGIN", "INSERT INTO t VALUES (4, 50, 5) ON CONFLICT DO NOTHING"), "INSERT 0 0");
    let update = "INSERT INTO t VALUES (4, 50, 5) ON CONFLICT (id) DO UPDATE SET v = t.v + 1 RETURNING v";
    later((added, "BEGIN", update), "41");
    let unmet = "INSERT INTO t VALUES (4, 50, 5) ON CONFLICT (id) DO UPDATE SET v = 0 WHERE t.v <> 40";
    later((added, "BEGIN", unmet), "INSERT 0 0");
    later((freed, "BEGIN", "INSERT INTO t VALUES (1, 50, 5)"), "INSERT 0 1");
    later((freed, "BEGIN", "INSERT INTO t VALUES (5, 50, 1)"), "INSERT 0 1");
    later((freed, "BEGIN", "UPDATE t SET u = 1 WHERE id = 2"), "UPDATE 1");
    at_once((freed, "BEGIN", "UPDATE t SET u = 5 WHERE id = 2"), "UPDATE 1");
}

#[test]
fn a_snapshot_waits_for_what_was_there_when_it_was_taken() {
    let begin = "BEGIN ISOLATION LEVEL REPEATABLE READ";
    let old = "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT count(*) FROM t";
    later((CHANGE, begin, "SELECT v FROM t WHERE id = 1"), "11");
    at_once((CHANGE, begin, "SELECT v FROM t WHERE id = 2"), "20");
    at_once((CHANGE, old, "SELECT v FROM t WHERE id = 1"), "10");
    at_once((CHANGE, old, "UPDATE t SET v = 0 WHERE id = 2"), "UPDATE 1");
    at_once(("CREATE TABLE late (id int)", old, "SELECT v FROM t WHERE id = 1"), "10");
    // The end of the transaction doesn't forget what the last read has seen.
    let set = "SET default_transaction_isolation = 'repeatable read'";
    later((CHANGE, set, "SELECT v FROM t WHERE id = 2; SELECT v FROM t WHERE id = 1"), "11");
    // The error tells of the commit.
    later((CHANGE, old, "UPDATE t SET v = 0 WHERE id = 1"), "40001");
}

/// DEALLOCATE takes the snapshot too, and says nothing about what is in it.
#[test]
fn a_deallocate_waits_for_nothing() {
    let begin = "BEGIN ISOLATION LEVEL REPEATABLE READ";
    at_once((CHANGE, begin, "DEALLOCATE ALL"), "DEALLOCATE ALL");
    at_once((CHANGE, WROTE, "DEALLOCATE ALL"), "DEALLOCATE ALL");
    let taken = format!("{begin}; DEALLOCATE ALL");
    at_once((CHANGE, &taken, "SELECT v FROM t WHERE id = 1"), "10");
}

/// A savepoint tells nothing of what others have done, and what a ROLLBACK TO takes back is the session's own.
#[test]
fn a_savepoint_waits_for_nothing() {
    at_once((CHANGE, WROTE, "SAVEPOINT a"), "SAVEPOINT");
    let behind = format!("{WROTE}; SAVEPOINT a; DELETE FROM t WHERE id = 2");
    at_once((CHANGE, &behind, "RELEASE a"), "RELEASE");
    at_once((CHANGE, &behind, "ROLLBACK TO a"), "ROLLBACK");
    at_once((CHANGE, &behind, "ROLLBACK TO a; SELECT v FROM t WHERE id = 2"), "20");
    later((CHANGE, &behind, "ROLLBACK TO a; SELECT v FROM t WHERE id = 1"), "11");
}

/// An advisory lock tells nothing of what is in the log. A transaction gives back its own ones once the disk has it.
#[test]
fn an_advisory_lock_waits_only_for_whoever_has_it() {
    at_once((CHANGE, "", "SELECT pg_advisory_lock(7)"), "");
    at_once((CHANGE, "", "SELECT pg_try_advisory_lock(id) FROM t"), "t t t");
    at_once((CHANGE, "SELECT pg_advisory_lock(7)", "SELECT pg_advisory_unlock(7)"), "t");
    at_once((CHANGE, "BEGIN; SELECT pg_advisory_xact_lock(7)", "COMMIT"), "COMMIT");
    at_once((CHANGE, WROTE, "SELECT pg_advisory_xact_lock(7)"), "");
    let locked = "SELECT pg_advisory_xact_lock(7); UPDATE t SET v = 11 WHERE id = 1";
    at_once((locked, "", "SELECT pg_try_advisory_lock(7)"), "f");
    later((locked, "", "SELECT pg_advisory_lock(7); COMMIT; SELECT v FROM t WHERE id = 1"), "11");
    let (held, mut me) = beside((CHANGE, "SELECT pg_advisory_lock(7)", ""));
    let mut other = Session::new(&held.db);
    let mut asked = other.ask("SELECT pg_advisory_lock(7)");
    assert!(asked.waits());
    assert_eq!(me.now("SELECT pg_advisory_unlock(7)"), "t");
    assert_eq!(other.hear(asked), "");
}

/// ALTER TABLE and TRUNCATE put a new definition in the place of the old one, and often a new table of the engine.
#[test]
fn a_changed_table_is_seen_once_the_change_is_durable() {
    let (wider, empty) = ("ALTER TABLE t ADD COLUMN w int DEFAULT 5", "TRUNCATE t");
    at_once((wider, "", "SELECT * FROM t WHERE id = 1"), "1,10,1");
    at_once((empty, "", "SELECT count(*) FROM t"), "3");
    at_once(("ALTER TABLE t RENAME TO other", "", "SELECT count(*) FROM other"), "42P01");
    at_once(("CREATE TABLE other AS SELECT * FROM t", "", "SELECT * FROM other"), "42P01");
    // This one has written, so it sees the newest definition. A change of `t` would have to wait for it.
    let wrote = "BEGIN; INSERT INTO numbered (v) VALUES (1)";
    later((wider, wrote, "SELECT * FROM t WHERE id = 1"), "1,10,1,5");
    later((empty, wrote, "SELECT count(*) FROM t"), "0");
    later((wider, "BEGIN", "UPDATE t SET v = 0 WHERE id = 2"), "UPDATE 1");
    // What a new table has been made of tells of the commit too.
    later((CHANGE, "BEGIN", "CREATE TABLE other AS SELECT * FROM t"), "SELECT 3");
    later((CHANGE, "BEGIN", "ALTER TABLE t ADD CHECK (v <> 10)"), "ALTER TABLE");
    // So does a name that is free again.
    later(("DROP TABLE numbered", "BEGIN", "CREATE TABLE numbered AS SELECT 1"), "SELECT 1");
    later(("DROP TABLE numbered", "BEGIN", "CREATE TABLE numbered (id int)"), "CREATE TABLE");
}

/// An error about a table can tell of a view that somebody has just made.
#[test]
fn a_view_is_seen_once_it_is_durable() {
    let (make, wrote) = ("CREATE VIEW o AS SELECT v FROM t WHERE v > 10", "BEGIN; INSERT INTO numbered (v) VALUES (1)");
    at_once((make, "", "SELECT * FROM o"), "42P01");
    later((make, wrote, "SELECT * FROM o ORDER BY v"), "20 30");
    later((make, "BEGIN", "DROP TABLE t"), "2BP01");
    later((make, "BEGIN", "ALTER TABLE t ALTER v TYPE bigint"), "0A000");
    let made = format!("BEGIN; {make}; COMMIT");
    let changed = "CREATE OR REPLACE VIEW o AS SELECT 7 AS v";
    at_once((changed, &made, "SELECT * FROM o ORDER BY v"), "20 30");
    later((changed, &format!("{made}; {wrote}"), "SELECT * FROM o"), "7");
    at_once((CHANGE, &made, "SELECT * FROM o ORDER BY v"), "20 30");
    later((CHANGE, &format!("{made}; {WROTE}"), "SELECT * FROM o ORDER BY v"), "11 20 31");
    at_once(("DROP VIEW o", &made, "SELECT * FROM o ORDER BY v"), "20 30");
    later(("DROP VIEW o", &format!("{made}; BEGIN"), "DROP TABLE t"), "DROP TABLE");
}

/// CREATE and DROP SCHEMA look at everything that is there, and a function in FROM or a FILTER at what a subquery finds.
#[test]
fn a_schema_and_a_call_tell_only_of_what_is_durable() {
    let (make, empty) = ("CREATE TABLE other (id int)", "DROP TABLE t, numbered");
    let emptied = format!("{empty}; BEGIN");
    later((empty, "BEGIN", "CREATE SCHEMA public"), "CREATE SCHEMA");
    later((empty, "BEGIN", "DROP SCHEMA public"), "DROP SCHEMA");
    later((make, &emptied, "CREATE SCHEMA public"), "42P06");
    later((make, &emptied, "DROP SCHEMA public"), "2BP01");
    later((make, "BEGIN", "DROP SCHEMA public CASCADE"), "DROP SCHEMA");
    for sql in [
        "SELECT * FROM abs((SELECT v FROM t WHERE id = 1))",
        "SELECT max(n) FROM t, generate_series(1, t.v) AS n WHERE id = 1",
        "SELECT max(v ORDER BY id) FILTER (WHERE id = 1) FROM t",
        "SELECT sum(v) FILTER (WHERE v = (SELECT v FROM t WHERE id = 1)) FROM t",
    ] {
        at_once((CHANGE, "", sql), "10");
        later((CHANGE, WROTE, sql), "11");
    }
}

/// A session keeps the definitions that it has looked up. One that it reads while the change is on its way to the disk is
/// the old one, which it may not take for the new one afterwards.
#[test]
fn a_session_takes_the_new_definition_once_that_is_durable() {
    for (change, sql, before, after) in [
        ("ALTER TABLE t ADD COLUMN w int DEFAULT 5", "SELECT * FROM t WHERE id = 1", "1,10,1", "1,10,1,5"),
        ("TRUNCATE t", "SELECT count(*) FROM t", "3", "0"),
    ] {
        let (mut held, mut me) = beside((change, "", sql));
        assert_eq!(me.now(sql), before, "{change}");
        held.go_on();
        assert_eq!(me.now(sql), after, "{change}");
    }
}

/// The second commit takes back what the first one did, so the disk and the engine have the same. But the flush that is
/// under way has only the first one.
#[test]
fn an_answer_rests_on_a_commit_that_takes_another_one_back() {
    let (back, added) = ("UPDATE t SET v = 10 WHERE id = 1", "INSERT INTO t VALUES (5, 50, 5)");
    for (pending, second, before, sql) in [
        (CHANGE, back, WROTE, "SELECT v FROM t WHERE id = 1"),
        (CHANGE, back, WROTE, "SELECT max(v) FROM t WHERE id < 2"),
        (CHANGE, back, "BEGIN", "UPDATE t SET v = v + 100 WHERE id = 1"),
        (CHANGE, back, "BEGIN", "DELETE FROM t WHERE v = 11"),
        (CHANGE, back, "BEGIN ISOLATION LEVEL REPEATABLE READ", "SELECT v FROM t WHERE id = 1"),
        (added, "DELETE FROM t WHERE id = 5", "BEGIN", "INSERT INTO t VALUES (5, 55, 6)"),
        (added, "DELETE FROM t WHERE id = 5", "BEGIN", "UPDATE t SET u = 5 WHERE id = 2"),
    ] {
        let (mut held, mut me) = beside((pending, before, sql));
        let mut other = Session::new(&held.db);
        let mut second = other.ask(second);
        assert!(second.waits());
        let mut asked = me.ask(sql);
        assert!(asked.waits(), "{sql}");
        held.go_on();
        me.hear(asked);
    }
}

/// If there were no such index, it wouldn't have to wait for others.
#[test]
fn a_drop_index_that_gives_up_waits_for_the_index() {
    later(("CREATE INDEX i ON t (v)", "SET lock_timeout = '1ms'", "DROP INDEX i"), "55P03");
}

/// A plan rests on the indexes and on how many rows there are, and the engine has both before the disk does.
#[test]
fn a_plan_waits_for_what_is_there_now() {
    let many = "INSERT INTO t SELECT n, 5, n FROM generate_series(4, 1000) AS n";
    let snapshot = "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT * FROM t";
    // CREATE INDEX waits for whoever has written to the same table.
    for before in ["", "BEGIN", "BEGIN; INSERT INTO numbered (v) VALUES (1)", snapshot] {
        for (pending, sql) in [
            ("CREATE INDEX i ON t (v)", "EXPLAIN SELECT id FROM t WHERE v = 10"),
            (many, "EXPLAIN SELECT * FROM t ORDER BY id LIMIT 2"),
        ] {
            let (mut held, mut me) = beside((pending, before, sql));
            let mut asked = me.ask(sql);
            assert!(asked.waits(), "{sql} after {before:?}");
            held.go_on();
            me.hear(asked);
        }
    }
}

/// DROP INDEX holds up new transactions until those that are open have ended, and a plain read is none. Whether that
/// read came while the others had to wait is what this gives.
fn reads_pass_the_gate() -> bool {
    let db = Database::memory();
    db.connect().run(START).unwrap();
    db.connect().run("CREATE INDEX i ON t (v)").unwrap();
    let [mut open, mut alone, mut reader, mut writer] = [(); 4].map(|_| Session::new(&db));
    open.now(WROTE);
    let mut drop_index = alone.ask("DROP INDEX i");
    assert!(drop_index.waits());
    let mut insert = writer.ask("INSERT INTO t VALUES (4, 40, 4)");
    assert_eq!(reader.now("SELECT v FROM t WHERE id = 3"), "30");
    assert_eq!(reader.now("BEGIN; SELECT v FROM t WHERE id = 3"), "30");
    let is_shut = insert.waits();
    assert_eq!(open.now("COMMIT"), "COMMIT");
    // A reader that passed the gate keeps its table lock until COMMIT.
    assert!(drop_index.waits());
    assert_eq!(reader.now("SELECT v FROM t WHERE id = 3"), "31");
    assert_eq!(reader.now("COMMIT"), "COMMIT");
    assert_eq!(alone.hear(drop_index), "DROP INDEX");
    assert_eq!(writer.hear(insert), "INSERT 0 1");
    assert_eq!(reader.now("SELECT v FROM t WHERE id = 3"), "31");
    is_shut
}

#[test]
fn whoever_only_reads_passes_the_gate() {
    // It opens again after a second, and a slow machine can need longer than that.
    assert!((0..5).any(|_| reads_pass_the_gate()));
}

#[test]
fn only_a_commit_that_has_written_waits_for_the_disk() {
    at_once((CHANGE, "BEGIN; SELECT * FROM t", "COMMIT"), "COMMIT");
    at_once((CHANGE, "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT * FROM t", "COMMIT"), "COMMIT");
    at_once((CHANGE, WROTE, "ROLLBACK"), "ROLLBACK");
    at_once((CHANGE, "", "BEGIN"), "BEGIN");
    later((CHANGE, WROTE, "COMMIT"), "COMMIT");
}

#[test]
fn a_read_waiting_for_a_table_cannot_report_an_unflushed_commit() {
    for broken in [false, true] {
        let disk = Disk::default();
        let db = Database::on(disk.clone()).unwrap();
        db.connect().run(START).unwrap();
        let mut writer = Session::new(&db);
        let mut reader = Session::new(&db);
        assert_eq!(writer.now("BEGIN; LOCK TABLE t; UPDATE t SET v = 11 WHERE id = 1"), "UPDATE 1");
        let query = "SELECT v FROM t WHERE id = 1";
        let mut read = reader.ask(query);
        assert!(read.waits());
        let begun = disk.state().begun;
        disk.hold(true);
        let mut commit = writer.ask("COMMIT");
        disk.until(begun + 1);
        let waiting = read.waits() && commit.waits();
        disk.state().broken = broken;
        disk.hold(false);
        assert!(waiting);
        assert_eq!(writer.hear(commit), if broken { "58030" } else { "COMMIT" });
        assert_eq!(reader.hear(read), if broken { "58030" } else { "11" });
        let recovered = Database::on(Memory(disk.state().durable.clone())).unwrap();
        assert_eq!(said(&mut recovered.connect(), query), if broken { "10" } else { "11" });
    }
}

#[test]
fn whoever_waited_for_a_row_waits_for_that_commit_too() {
    // The second one finds that the row doesn't meet its condition any more.
    for (update, answer) in [("v = v + 1 WHERE id = 2 RETURNING v", "22"), ("v = 0 WHERE v = 20", "UPDATE 0")] {
        let mut other = None;
        let mut held = Held::new(
            |db| {
                other = Some(Session::new(db));
                other.as_mut().unwrap().now("BEGIN; UPDATE t SET v = 21 WHERE id = 2");
            },
            CHANGE,
        );
        let mut other = other.unwrap();
        let mut me = Session::new(&held.db);
        me.now("BEGIN");
        let mut mine = me.ask(&format!("UPDATE t SET {update}"));
        assert!(mine.waits());
        let mut commit = other.ask("COMMIT");
        assert!(mine.waits() && commit.waits());
        held.go_on();
        assert_eq!((other.hear(commit), me.hear(mine)), ("COMMIT".to_string(), answer.to_string()));
    }
}

#[test]
fn a_session_reads_what_it_has_written() {
    let disk = Disk::default();
    disk.state().slow = Duration::from_micros(200);
    let db = Database::on(disk).unwrap();
    db.connect().run(START).unwrap();
    thread::scope(|scope| {
        for id in 1..=3 {
            let mut me = db.connect();
            scope.spawn(move || {
                for n in 0..200 {
                    assert_eq!(said(&mut me, &format!("UPDATE t SET v = {n} WHERE id = {id}")), "UPDATE 1");
                    assert_eq!(said(&mut me, &format!("SELECT v FROM t WHERE id = {id}")), n.to_string());
                }
            });
        }
    });
}

/// Whoever has got the answer to a COMMIT can tell somebody else, who then looks in a session of their own.
#[test]
fn a_read_that_starts_after_the_answer_to_a_commit_sees_that_commit() {
    let disk = Disk::default();
    disk.state().slow = Duration::from_micros(100);
    let db = Database::on(disk).unwrap();
    db.connect().run(START).unwrap();
    let told = [0, 0, 0].map(AtomicI64::new);
    let writing = AtomicUsize::new(told.len());
    thread::scope(|scope| {
        for (id, told) in (1..).zip(&told) {
            let (mut me, writing) = (db.connect(), &writing);
            scope.spawn(move || {
                for n in 100..400 {
                    assert_eq!(said(&mut me, &format!("UPDATE t SET v = {n} WHERE id = {id}")), "UPDATE 1");
                    told.store(n, Ordering::SeqCst);
                }
                writing.fetch_sub(1, Ordering::SeqCst);
            });
        }
        for _ in 0..3 {
            scope.spawn(|| {
                while writing.load(Ordering::SeqCst) > 0 {
                    for (id, told) in (1..).zip(&told) {
                        let known = told.load(Ordering::SeqCst);
                        let v: i64 =
                            said(&mut db.connect(), &format!("SELECT v FROM t WHERE id = {id}")).parse().unwrap();
                        assert!(v >= known, "{known} was committed, and a later read gave {v}");
                    }
                }
            });
        }
    });
}

/// Something that stays true in this database once it is
#[derive(Clone, Debug)]
enum Fact {
    /// The number of this row is at least this one. Numbers only grow.
    Reached(u64, i64),
    /// This id is in the table where nobody deletes one.
    Added(u64),
    /// This id isn't in the table where nobody adds one.
    Gone(u64),
}

struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % limit
    }
}

const IDS: u64 = 60;

/// A session that notes with each answer what it has learned, and how much of the log was durable then
struct Learner {
    me: Connection,
    disk: Disk,
    random: Random,
    learned: Vec<(usize, Fact)>,
    /// What the open transaction has done itself. It learns nothing from that before it commits.
    own: Vec<Fact>,
}

impl Learner {
    fn learn(&mut self, fact: Fact) {
        let durable = self.disk.state().durable.len();
        self.learned.push((durable, fact));
    }

    fn is_own(&self, is_it: impl Fn(&Fact) -> bool) -> bool {
        self.own.iter().any(is_it)
    }

    /// Does one statement, and says whether the transaction can go on.
    fn step(&mut self, in_block: bool) -> bool {
        let (id, row) = (self.random.below(IDS), self.random.below(3));
        let which = self.random.below(if in_block { 8 } else { 7 });
        let sql = match which {
            0 => format!("SELECT n FROM number WHERE id = {row}"),
            1 | 2 => format!("UPDATE number SET n = n + 1 WHERE id = {row} RETURNING n"),
            3 => format!("INSERT INTO added VALUES ({id})"),
            4 => format!("INSERT INTO added VALUES ({id}) ON CONFLICT DO NOTHING"),
            5 => format!("DELETE FROM gone WHERE id = {id}"),
            6 => format!("SELECT count(*) FROM gone WHERE id = {id}"),
            _ => format!("INSERT INTO gone VALUES ({id})"),
        };
        let said = said(&mut self.me, &sql);
        let mine = self.is_own(|fact| matches!(fact, Fact::Reached(at, _) if *at == row));
        match (which, &said[..]) {
            (_, "40001" | "40P01") => return false,
            (0, n) if !mine => self.learn(Fact::Reached(row, n.parse().unwrap())),
            (0, _) => {}
            (1 | 2, n) => {
                let n: i64 = n.parse().unwrap();
                if !mine {
                    self.learn(Fact::Reached(row, n - 1));
                }
                self.own.push(Fact::Reached(row, n));
            }
            (3 | 4, "INSERT 0 1") => self.own.push(Fact::Added(id)),
            (3 | 4, _) if !self.is_own(|fact| matches!(fact, Fact::Added(at) if *at == id)) => {
                self.learn(Fact::Added(id));
            }
            (5, "DELETE 1") => self.own.push(Fact::Gone(id)),
            (5, _) | (6, "0") | (7, "INSERT 0 1")
                if !self.is_own(|fact| matches!(fact, Fact::Gone(at) if *at == id)) =>
            {
                self.learn(Fact::Gone(id));
            }
            _ => {}
        }
        if which == 7 {
            // Nobody may commit this one.
            self.own.push(Fact::Gone(u64::MAX));
        }
        said != "23505"
    }

    fn work(&mut self, until: Instant) {
        // On a busy machine it takes longer to learn something.
        while Instant::now() < until || self.learned.len() < 20 {
            self.own.clear();
            if self.random.below(3) == 0 {
                self.step(false);
                self.commit();
                continue;
            }
            let level = ["", " ISOLATION LEVEL REPEATABLE READ"][self.random.below(2) as usize];
            self.me.run(&format!("BEGIN{level}")).unwrap();
            let count = 1 + self.random.below(4);
            let goes_on = (0..count).all(|_| self.step(true));
            let may_commit = goes_on && !self.is_own(|fact| matches!(fact, Fact::Gone(u64::MAX)));
            if may_commit && self.random.below(4) > 0 {
                self.me.run("COMMIT").unwrap();
                self.commit();
            } else {
                self.me.run("ROLLBACK").unwrap();
            }
        }
    }

    fn commit(&mut self) {
        for fact in std::mem::take(&mut self.own) {
            self.learn(fact);
        }
    }
}

/// Whether a fact is true in a database that has only this much of the log
fn holds(numbers: &HashMap<u64, i64>, added: &HashSet<u64>, there: &HashSet<u64>, fact: &Fact) -> bool {
    match fact {
        Fact::Reached(id, n) => numbers[id] >= *n,
        Fact::Added(id) => added.contains(id),
        Fact::Gone(id) => !there.contains(id),
    }
}

/// The power is cut after every single answer. Whatever the answer told has to be there afterwards.
#[test]
fn no_answer_tells_of_what_a_power_cut_takes_away() {
    for seed in 1..=8 {
        let disk = Disk::default();
        let db = Database::on(disk.clone()).unwrap();
        db.connect()
            .run(&format!(
                "CREATE TABLE number (id int PRIMARY KEY, n bigint); CREATE TABLE added (id int PRIMARY KEY);
                 CREATE TABLE gone (id int PRIMARY KEY); INSERT INTO number VALUES (0, 0), (1, 0), (2, 0);
                 INSERT INTO gone SELECT n FROM generate_series(0, {}) AS n",
                IDS - 1
            ))
            .unwrap();
        disk.state().slow = Duration::from_micros(300);
        let until = Instant::now() + Duration::from_millis(150);
        let mut learners = Vec::from_iter((0..6).map(|s| Learner {
            me: db.connect(),
            disk: disk.clone(),
            random: Random(seed * 100 + s),
            learned: Vec::new(),
            own: Vec::new(),
        }));
        thread::scope(|scope| learners.iter_mut().for_each(|it| drop(scope.spawn(move || it.work(until)))));
        let mut learned = Vec::from_iter(learners.into_iter().flat_map(|it| it.learned));
        learned.sort_by_key(|(durable, _)| *durable);
        let log = disk.state().durable.clone();
        for same in learned.chunk_by(|(one, _), (other, _)| one == other) {
            let mut me = Database::on(Memory(log[..same[0].0].to_vec())).unwrap().connect();
            let mut ids = |sql: &str| said(&mut me, sql).split_whitespace().map(|id| id.parse().unwrap()).collect();
            let (added, there) = (ids("SELECT id FROM added"), ids("SELECT id FROM gone"));
            let number = |id: u64, me: &mut Connection| said(me, &format!("SELECT n FROM number WHERE id = {id}"));
            let numbers = (0..3).map(|id| (id, number(id, &mut me).parse().unwrap())).collect();
            for (_, fact) in same {
                assert!(holds(&numbers, &added, &there, fact), "seed {seed}: {fact:?} was told and is lost");
            }
        }
    }
}

const LONG: &str = "SELECT count(*) FROM generate_series(1, 9000) a, generate_series(1, 9000) b WHERE a > b + 9000";

#[test]
fn a_long_read_leaves_room_for_other_reads() {
    let db = Database::memory();
    db.connect().run(START).unwrap();
    let mut long = db.connect();
    let stop = long.cancel_token();
    let is_over = AtomicBool::new(false);
    thread::scope(|scope| {
        let reader = scope.spawn(|| {
            let done = said(&mut long, LONG);
            is_over.store(true, Ordering::Relaxed);
            done
        });
        thread::sleep(Duration::from_millis(20));
        let mut me = db.connect();
        for _ in 0..100 {
            assert_eq!(said(&mut me, "SELECT v FROM t WHERE id = 2"), "20");
        }
        assert!(!is_over.load(Ordering::Relaxed), "the reads had to wait for the long one");
        // Nobody else hears of this.
        stop.cancel();
        assert_eq!(reader.join().unwrap(), "57014");
        assert_eq!(said(&mut me, "SELECT v FROM t WHERE id = 2"), "20");
    });
}

#[test]
fn a_time_limit_ends_a_read_beside_others() {
    let db = Database::memory();
    db.connect().run(START).unwrap();
    let is_over = AtomicBool::new(false);
    thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                let mut me = db.connect();
                while !is_over.load(Ordering::Relaxed) {
                    assert_eq!(said(&mut me, "SELECT v FROM t WHERE id = 2"), "20");
                }
            });
        }
        let mut me = db.connect();
        me.run("SET statement_timeout = 50").unwrap();
        let ends = [LONG, &format!("SELECT ({LONG})")].map(|sql| {
            let start = Instant::now();
            (said(&mut me, sql), start.elapsed())
        });
        is_over.store(true, Ordering::Relaxed);
        for (done, took) in ends {
            assert_eq!(done, "57014");
            assert!(took >= Duration::from_millis(50) && took < Duration::from_secs(5), "{took:?}");
        }
    });
}

/// Such a write asks its subquery for all rows before it writes one, and everybody else waits meanwhile. So once its time
/// is up, it may not go on with the next row.
#[test]
fn a_time_limit_ends_a_write_that_asks_for_each_row() {
    let db = Database::memory();
    let mut me = db.connect();
    // The work for each row begins with this, which never looks at the time.
    let slow = String::from_iter((1..100).map(|n| format!("WHEN random() < -{n} THEN {n} ")));
    me.run(&format!("CREATE TABLE big (id int, a int DEFAULT CASE {slow}END, b int); CREATE TABLE small (id int)"))
        .unwrap();
    me.run("INSERT INTO small SELECT n FROM generate_series(1, 100) n").unwrap();
    me.run("INSERT INTO big SELECT n, 0 FROM generate_series(1, 50000) n").unwrap();
    let asked = "(SELECT count(*) FROM small WHERE small.id < big.id)";
    let update = |rows| format!("UPDATE big SET a = DEFAULT, b = {asked} WHERE id <= {rows}");
    let insert = |rows| format!("INSERT INTO big (id) SELECT id FROM big WHERE id <= {rows} RETURNING {asked}");
    for sql in [&update as &dyn Fn(u32) -> String, &insert] {
        let mut took = |rows, limit: Duration| {
            me.run(&format!("BEGIN; SET statement_timeout = {}", limit.as_millis())).unwrap();
            let start = Instant::now();
            let done = me.run(&sql(rows));
            let took = start.elapsed();
            assert_eq!(done.err().map(|error| error.code), (!limit.is_zero()).then_some("57014"));
            me.run("ROLLBACK").unwrap();
            took
        };
        let few = took(2_000, Duration::ZERO).max(Duration::from_millis(1));
        let all = took(50_000, few);
        assert!(all < 4 * few, "{} ended after {all:?}, and its time was {few:?}", sql(50_000));
    }
}

#[test]
fn readers_that_never_stop_leave_room_for_a_writer() {
    let db = Database::memory();
    db.connect().run(START).unwrap();
    let is_over = AtomicBool::new(false);
    thread::scope(|scope| {
        let readers = Vec::from_iter((0..8).map(|_| {
            scope.spawn(|| {
                let (mut me, mut last) = (db.connect(), 0);
                loop {
                    // The last read begins after the last write.
                    let is_last = is_over.load(Ordering::SeqCst);
                    let v: i64 = said(&mut me, "SELECT v FROM t WHERE id = 1").parse().unwrap();
                    assert!(v >= last, "a read went back from {last} to {v}");
                    last = v;
                    if is_last {
                        return last;
                    }
                }
            })
        }));
        let mut me = db.connect();
        let start = Instant::now();
        for n in 100..600 {
            assert_eq!(said(&mut me, &format!("UPDATE t SET v = {n} WHERE id = 1")), "UPDATE 1");
            assert_eq!(said(&mut me, "SELECT v FROM t WHERE id = 1"), n.to_string());
        }
        let took = start.elapsed();
        is_over.store(true, Ordering::SeqCst);
        assert!(took < Duration::from_secs(20), "500 writes took {took:?}");
        assert!(readers.into_iter().all(|it| it.join().unwrap() == 599));
    });
}

#[test]
fn notifications_wait_for_the_disk_and_preserve_commit_order() {
    for broken in [false, true] {
        let (mut held, mut listener) =
            beside(("BEGIN; UPDATE t SET v = 11 WHERE id = 1; NOTIFY changed, 'first'; COMMIT", "LISTEN changed", ""));
        let me = listener.0.as_mut().unwrap();
        assert!(me.notifications().is_empty());
        let mut sender = Session::new(&held.db);
        let mut second = sender.ask("NOTIFY changed, 'second'");
        assert!(second.waits());
        assert!(me.notifications().is_empty());
        held.disk.state().broken = broken;
        let outcome = held.go_on();
        if broken {
            assert_eq!(outcome, "58030");
            let _ = sender.hear(second);
            assert!(me.notifications().iter().all(|event| event.payload != "first"));
        } else {
            assert_eq!(outcome, "COMMIT");
            assert_eq!(sender.hear(second), "NOTIFY");
            let events = me.notifications();
            assert_eq!(events.iter().map(|event| event.payload.as_str()).collect::<Vec<_>>(), ["first", "second"]);
            assert_eq!(said(me, "SELECT v FROM t WHERE id = 1"), "11");
        }
    }
}

#[test]
fn notifications_rollback_with_data_and_expire_with_the_session() {
    let db = Database::memory();
    let mut sender = db.connect();
    let mut listener = db.connect();
    listener.run("LISTEN changed").unwrap();
    sender.run("CREATE TABLE p(id int PRIMARY KEY); CREATE TABLE c(pid int REFERENCES p(id) DEFERRABLE INITIALLY DEFERRED)").unwrap();
    let failed = sender.run("BEGIN; NOTIFY changed; INSERT INTO c VALUES (1); COMMIT").err().unwrap();
    assert_eq!(failed.code, "23503");
    assert!(sender.run("SELECT pg_notify('changed','lost'), 1 / 0").is_err());
    assert!(listener.notifications().is_empty());
    sender.run("BEGIN; SAVEPOINT s; NOTIFY changed, 'kept'; ROLLBACK TO s; NOTIFY changed, 'kept'; COMMIT").unwrap();
    let prepared = sender.prepare("SELECT pg_notify('changed', $1)", &[]).unwrap();
    sender.execute(&prepared, &[lemmadb::Value::Text(b"bound".to_vec())]).unwrap();
    assert_eq!(listener.notifications().len(), 1);
    sender.sync().unwrap();
    assert_eq!(listener.notifications()[0].payload, "bound");
    sender.run("NOTIFY changed").unwrap();
    assert_eq!(said(&mut sender, "SELECT pg_notification_queue_usage() > 0"), "t");
    drop(listener);
    assert_eq!(said(&mut sender, "SELECT pg_notification_queue_usage()"), "0");
    let mut later = db.connect();
    later.run("LISTEN changed").unwrap();
    assert!(later.notifications().is_empty());
    let mut elsewhere = Database::memory().connect();
    elsewhere.run("NOTIFY changed").unwrap();
    assert!(later.notifications().is_empty());
}
