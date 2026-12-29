//! Programs that are killed, or run out of room, in the middle of their work.
//!
//! A test starts the real program, or this file's own program again, which then runs one of the
//! `child_` functions. `LEMMADB_ROUNDS=1000 cargo test --release --test crash` tries more crashes than
//! usual.
//!
//! What a killed program has written is still there without a flush, since the system has it. Only a
//! power cut would lose it. The tests in `store.rs` have a disk that forgets such bytes, and
//! `tests/power.py` watches what this program asks the system for, and cuts the power on a simulated disk.
#![cfg(unix)]

use lemmadb::log::{Folder, Log, Memory, inside};
use lemmadb::{Connection, Database, Error, Value};
use lemmadb_core::lemma_core::{Db, Outcome};
use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use std::{env, fs, io, thread};

const FOLDER: &str = "LEMMADB_TEST_FOLDER";
const SQL: &str = "LEMMADB_TEST_SQL";

struct Run {
    folder: PathBuf,
    _guard: MutexGuard<'static, ()>,
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

/// An empty folder for one test. The next test waits until this one lets go: a child that is just
/// starting has all open files of its parent for a moment, and with them the lock of a database.
fn place(test: &str) -> (PathBuf, Run) {
    static ONE: Mutex<()> = Mutex::new(());
    let one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    // Debug and release binaries share Cargo's temporary directory.
    let name = format!("{test}-{}", std::process::id());
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&folder);
    (folder.clone(), Run { folder, _guard: one })
}

/// How many times each test kills a program
fn rounds() -> u64 {
    env::var("LEMMADB_ROUNDS").map_or(5, |rounds| rounds.parse().expect("LEMMADB_ROUNDS is a number"))
}

/// Numbers that look random and are the same in each run
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) % limit
    }
}

/// A program that may write files of at most `blocks`, whose size is 512 or 1024 bytes, and gets an
/// error where it would write more
fn limited(program: impl AsRef<Path>, blocks: Option<u32>) -> Command {
    let limit = blocks.map_or("unlimited".to_string(), |blocks| blocks.to_string());
    let mut command = Command::new("sh");
    command.args(["-c", "trap '' XFSZ; ulimit -f $0; exec \"$@\"", &limit]).arg(program.as_ref());
    command
}

/// This program again, to run one of its functions
fn child(function: &str, folder: &Path, blocks: Option<u32>) -> Command {
    let mut command = limited(env::current_exe().unwrap(), blocks);
    command.args([function, "--exact", "--ignored", "--nocapture"]).env(FOLDER, folder);
    command
}

/// What a child has said, without the words of the test program around it. On a machine with one
/// processor those are also in front of the first line.
fn lines(output: &str) -> Vec<&str> {
    output.lines().filter_map(|line| line.split_once("> ")).map(|(_, said)| said).collect()
}

/// The `lemmadb` program. It says what each statement did once that is durable.
fn program(folder: &Path, sql: &str, blocks: Option<u32>) -> Command {
    let mut command = limited(env!("CARGO_BIN_EXE_lemmadb"), blocks);
    command.arg(folder).args(["-c", sql]);
    command
}

/// A new database with these tables
fn make(folder: &Path, sql: &str) {
    let output = program(folder, sql, None).output().unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
}

/// Starts a program, waits until it has said some lines, kills it at some moment after that, and gives
/// all that it said. SIGKILL leaves it no time to do anything more.
fn killed(mut command: Command, random: &mut Random) -> String {
    let mut program = command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut output = BufReader::new(program.stdout.take().unwrap());
    let mut said = String::new();
    for _ in 0..random.below(15) {
        output.read_line(&mut said).unwrap();
    }
    thread::sleep(Duration::from_micros(random.below(12_000)));
    program.kill().unwrap();
    output.read_to_string(&mut said).unwrap();
    let end = program.wait_with_output().unwrap();
    assert_eq!(end.status.signal(), Some(9), "it ended by itself: {}", String::from_utf8_lossy(&end.stderr));
    said
}

/// The numbers that a query finds
fn numbers(db: &Database, sql: &str) -> Vec<Vec<i64>> {
    let number = |value: &Value| if let Value::Int(number) = value { *number } else { panic!("not a number") };
    let answers = db.connect().run(sql).unwrap();
    answers.last().unwrap().rows.iter().map(|row| row.iter().map(number).collect()).collect()
}

/// The numbers that a query finds after a new start
fn ask(folder: &Path, sql: &str) -> Vec<Vec<i64>> {
    numbers(&Database::open(folder).unwrap(), sql)
}

#[test]
fn a_killed_program_has_every_row_that_it_acknowledged() {
    let (folder, _one) = place("kill");
    make(&folder, "CREATE TABLE t (n int PRIMARY KEY)");
    let mut random = Random(1);
    let mut rows = 0;
    for round in 0..rounds() {
        // Now and then a shorter log takes the place of the log.
        let insert = |n| format!("INSERT INTO t VALUES ({n});{}", if n % 7 == 0 { "VACUUM;" } else { "" });
        let sql = String::from_iter((rows + 1..=rows + 2000).map(insert));
        let said = killed(program(&folder, &sql, None), &mut random);
        let acknowledged = rows + said.lines().filter(|line| *line == "INSERT 0 1").count() as i64;
        let found = ask(&folder, "SELECT n FROM t ORDER BY n").concat();
        rows = found.len() as i64;
        assert!(found.iter().copied().eq(1..=rows), "round {round} left a hole");
        assert!(rows == acknowledged || rows == acknowledged + 1, "round {round}: {rows} of {acknowledged}");
    }
}

#[test]
fn a_program_without_room_stops_with_an_error() {
    let (folder, _one) = place("full");
    // LemmaDB makes the long texts itself, since Linux takes no argument of more than 128 KiB.
    let insert = |n| format!("INSERT INTO t SELECT {n}, string_agg('x', '') FROM generate_series(1, 5000);");
    let sql = "CREATE TABLE t (n int PRIMARY KEY, s text);".to_string() + &String::from_iter((1..=60).map(insert));
    let output = program(&folder, &sql, Some(256)).output().unwrap();
    let (said, errors) = (String::from_utf8(output.stdout).unwrap(), String::from_utf8(output.stderr).unwrap());
    assert!(!output.status.success());
    assert!(errors.contains("ERROR:  could not write the log: "), "{errors}");
    assert!(errors.contains("HINT:  Open the database again to see what is stored."), "{errors}");
    let acknowledged = said.lines().filter(|line| *line == "INSERT 0 1").count() as i64;
    assert!(acknowledged > 3, "{said}");
    // What there was of the next one was cut off at once, so nothing is in doubt.
    assert!(ask(&folder, "SELECT n FROM t ORDER BY n").concat().into_iter().eq(1..=acknowledged));
    assert_eq!(ask(&folder, "INSERT INTO t VALUES (0, ''); SELECT count(*) FROM t"), [[acknowledged + 1]]);
}

const SESSIONS: i64 = 4;
const ACCOUNTS: i64 = 5;
/// From how many accounts to how many
const WAYS: i64 = ACCOUNTS * ACCOUNTS;

/// One transfer, in statements that others can come between. Its number says from where to where.
fn transfer(me: &mut Connection, number: i64) -> Result<(), Error> {
    let (from, to) = (number % ACCOUNTS, number / ACCOUNTS % ACCOUNTS);
    me.run("BEGIN")?;
    me.run(&format!("UPDATE account SET balance = balance - 1 WHERE id = {from}"))?;
    me.run(&format!("UPDATE account SET balance = balance + 1 WHERE id = {to}"))?;
    me.run(&format!("INSERT INTO transfer VALUES ({number})"))?;
    me.run("COMMIT").map(drop)
}

#[test]
#[ignore = "another test starts it"]
fn child_moves_money() {
    let db = Database::open(env::var(FOLDER).unwrap()).unwrap();
    let last = numbers(&db, "SELECT coalesce(max(number), 0) FROM transfer")[0][0];
    thread::scope(|scope| {
        for session in 0..SESSIONS {
            let mut me = db.connect();
            scope.spawn(move || {
                let mut random = Random((last + session) as u64);
                for n in 0.. {
                    // Nobody else has this one, and it isn't from an earlier round.
                    let free = last / WAYS + 1 + n * SESSIONS + session;
                    let number = free * WAYS + random.below(WAYS as u64) as i64;
                    while let Err(error) = transfer(&mut me, number) {
                        assert_eq!(error.code, "40P01", "only a deadlock is fine: {error}");
                        me.run("ROLLBACK").unwrap();
                    }
                    println!("> {number}");
                    if session == 0 && n % 5 == 0 {
                        me.run("VACUUM").unwrap();
                    }
                }
            });
        }
    });
}

#[test]
fn money_stays_the_same_when_the_program_is_killed() {
    let (folder, _one) = place("money");
    let accounts = Vec::from_iter((0..ACCOUNTS).map(|id| format!("({id}, 100)"))).join(", ");
    let sql = "CREATE TABLE account (id int PRIMARY KEY, balance int NOT NULL);
               CREATE TABLE transfer (number int PRIMARY KEY); INSERT INTO account VALUES "
        .to_string();
    make(&folder, &(sql + &accounts));
    let mut random = Random(2);
    let mut before = 0;
    for round in 0..rounds() {
        let said = killed(child("child_moves_money", &folder, None), &mut random);
        let acknowledged = Vec::from_iter(lines(&said).iter().map(|number| number.parse().unwrap()));
        let done = ask(&folder, "SELECT number FROM transfer ORDER BY number").concat();
        assert!(acknowledged.iter().all(|number| done.contains(number)), "round {round} lost a transfer");
        let doubt = done.len() - before - acknowledged.len();
        assert!(doubt <= SESSIONS as usize, "round {round} has {doubt} transfers that nobody heard of");
        before = done.len();
        // Exactly those transfers have happened, and each of them whole.
        let mut balances = vec![100; ACCOUNTS as usize];
        for number in done {
            balances[(number % ACCOUNTS) as usize] -= 1;
            balances[(number / ACCOUNTS % ACCOUNTS) as usize] += 1;
        }
        assert_eq!(ask(&folder, "SELECT balance FROM account ORDER BY id").concat(), balances, "round {round}");
    }
    assert!(before > 0, "it was always killed before the first transfer");
}

#[test]
#[ignore = "another test starts it"]
fn child_fills_a_log() {
    let mut log = Folder::open(env::var(FOLDER).unwrap()).unwrap();
    log.append(&[b'-'; 5000]).unwrap();
    log.replace(b"start").unwrap();
    let mut written = 0;
    let error = loop {
        match log.append(&[b'+'; 1500]) {
            Ok(()) => written += 1,
            Err(error) => break error,
        }
    };
    println!("> {written}\n> {:?}", error.kind());
}

#[test]
fn a_write_without_room_leaves_nothing_behind() {
    let (folder, _one) = place("room");
    let output = child("child_fills_a_log", &folder, Some(256)).output().unwrap();
    let said = String::from_utf8(output.stdout).unwrap();
    let [written, error] = lines(&said)[..] else { panic!("{said}") };
    let written: usize = written.parse().unwrap();
    assert!(written > 3 && error == "FileTooLarge", "{written} {error}");
    // Not a byte of the write that failed, which would take up room and look like data to the next start
    let file = fs::read(folder.join("log")).unwrap();
    let (head, log) = inside(&file).unwrap();
    assert_eq!(log, [&b"start"[..], &vec![b'+'; 1500 * written]].concat());
    assert_eq!(file.len(), head.size + log.len() + 1);
}

/// It has no head. Its last commit can end with zeros, and behind that are more, as room.
#[test]
fn a_log_from_before_version_0_1_has_all_its_rows() {
    let (folder, _one) = place("before");
    let db = Database::memory();
    db.connect().run("CREATE TABLE t (n int); INSERT INTO t VALUES (1); INSERT INTO t VALUES (2)").unwrap();
    let log = db.log_bytes().unwrap();
    assert!(log.ends_with(b"\0\0"));
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("log"), [&log[..], &[0; 1000]].concat()).unwrap();
    assert_eq!(ask(&folder, "SELECT n FROM t ORDER BY n"), [[1], [2]]);
    let file = fs::read(folder.join("log")).unwrap();
    assert!(file.starts_with(b"LemmaDB1"));
    let (head, now) = inside(&file).unwrap();
    // It may have been a shortened one, so it is one piece from now on.
    assert_eq!((head.whole, now), (log.len() as u64, &log[..]));
    assert_eq!(ask(&folder, "INSERT INTO t VALUES (3); SELECT n FROM t ORDER BY n"), [[1], [2], [3]]);
    assert_eq!(ask(&folder, "SELECT n FROM t ORDER BY n"), [[1], [2], [3]]);
}

/// A tool can copy the file while the program writes to it. Whatever it reads first, and however late the rest, the
/// copy has every commit from before, and of the later ones the first few or none.
#[test]
fn a_copy_of_a_log_in_use_has_every_commit_from_before() {
    let (folder, _one) = place("copy");
    let db = Database::open(&folder).unwrap();
    let mut me = db.connect();
    me.run("CREATE TABLE t (n int, s text)").unwrap();
    let files = Vec::from_iter((1..=40).map(|n| {
        me.run(&format!("INSERT INTO t VALUES ({n}, '{}')", "x".repeat(300))).unwrap();
        fs::read(folder.join("log")).unwrap()
    }));
    let mut random = Random(3);
    for before in (0..files.len()).cycle().take(200) {
        let mut later = || &files[before + random.below((files.len() - before) as u64) as usize];
        let copy = Vec::from_iter((0..files[0].len()).step_by(512).map(|at| &later()[at..at + 512])).concat();
        let log = inside(&copy).unwrap().1.to_vec();
        let rows = numbers(&Database::on(Memory(log)).unwrap(), "SELECT n FROM t ORDER BY n").concat();
        assert!(rows.len() > before && rows.iter().copied().eq(1..=rows.len() as i64), "{rows:?} after {before}");
    }
}

/// VACUUM writes one state of the database in several commits. With some of them there would be one that never was.
#[test]
fn a_shortened_log_without_its_end_is_refused() {
    let (folder, _one) = place("piece");
    make(&folder, "CREATE TABLE a (n int); INSERT INTO a VALUES (1), (2); CREATE TABLE b (n int); VACUUM");
    make(&folder, "INSERT INTO a VALUES (3)");
    let file = fs::read(folder.join("log")).unwrap();
    let (head, log) = inside(&file).unwrap();
    let (piece, end) = (head.size + head.whole as usize, head.size + log.len());
    assert!(head.whole > 0 && piece < end);
    for length in (1..=end).step_by(29).chain([piece - 1, piece, piece + 1, end, end + 1]) {
        fs::write(folder.join("log"), &file[..length]).unwrap();
        match Database::open(&folder) {
            Ok(db) => {
                let rows = numbers(&db, "SELECT n FROM a ORDER BY n").concat();
                assert!(
                    length >= piece && (rows == [1, 2] || rows == [1, 2, 3] && length >= end),
                    "{length}: {rows:?}"
                );
            }
            Err(error) => {
                assert!(length <= piece, "{length}: {error}");
                assert_eq!(fs::read(folder.join("log")).unwrap(), file[..length]);
            }
        }
    }
}

/// A log that keeps each state in which a crash could leave it
#[derive(Clone, Default)]
struct Watched(Arc<Mutex<States>>);

#[derive(Default)]
struct States {
    now: Vec<u8>,
    seen: Vec<Vec<u8>>,
    /// Whether there is no room for a second log beside this one
    full: bool,
    /// Whether a write has to wait, and whether one does
    held: bool,
    waits: bool,
}

impl Watched {
    fn states(&self) -> MutexGuard<'_, States> {
        self.0.lock().unwrap()
    }

    fn take_seen(&self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.states().seen)
    }
}

impl Log for Watched {
    fn read(&mut self) -> io::Result<Vec<u8>> {
        Ok(self.states().now.clone())
    }

    fn cut(&mut self, log: &[u8], _rest: &[u8]) -> io::Result<()> {
        self.states().now.truncate(log.len());
        Ok(())
    }

    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        while self.states().held {
            self.states().waits = true;
            thread::sleep(Duration::from_millis(1));
        }
        let mut states = self.states();
        for byte in bytes {
            states.now.push(*byte);
            let now = states.now.clone();
            states.seen.push(now);
        }
        Ok(())
    }

    fn replace(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut states = self.states();
        if states.full {
            return Err(io::ErrorKind::StorageFull.into());
        }
        states.now = bytes.to_vec();
        states.seen.push(bytes.to_vec());
        Ok(())
    }
}

/// A version from before 0.1 could leave an index without a name in the middle of the log. A start leaves it out with a
/// shorter log, and without room for one the database opens all the same.
#[test]
fn a_start_goes_on_without_room_to_tidy_up() {
    let db = Database::memory();
    db.connect().run("CREATE TABLE t (n int); INSERT INTO t VALUES (1)").unwrap();
    let (mut engine, _) = Db::recover(&db.log_bytes().unwrap());
    // Tables 0 and 1 are the catalog.
    assert_eq!(engine.create_index(2, vec![0], true), Outcome::Done);
    assert_eq!(engine.create_table(1), Some(3));
    let log = Watched::default();
    for full in [true, false] {
        *log.states() = States { now: engine.log().to_vec(), full, ..States::default() };
        let db = Database::on(log.clone()).unwrap();
        assert_eq!(numbers(&db, "SELECT n FROM t"), [[1]]);
        assert_eq!(db.connect().run("INSERT INTO t VALUES (1)").is_err(), full);
    }
}

/// All that a database has: the tables and indexes as statements, the rows, and what becomes of the same
/// rows if they come again, which tells of an index that isn't listed
fn everything(db: &Database) -> String {
    let mut me = db.connect();
    let mut all = String::new();
    for (table, indexes) in me.tables().unwrap() {
        let name = &table.name;
        let found = &me.run(&format!("SELECT * FROM {name}")).unwrap()[0];
        let row = |row: usize| Vec::from_iter((0..found.rows[row].len()).map(|column| found.text(row, column)));
        let mut rows = Vec::from_iter((0..found.rows.len()).map(|at| format!("{:?}", row(at))));
        rows.sort();
        me.run("BEGIN").unwrap();
        let again = me.run(&format!("INSERT INTO {name} SELECT * FROM {name}")).map(|done| done[0].tag.clone());
        me.run("ROLLBACK").unwrap();
        all += &format!("{table:?} {indexes:?} {rows:?} {again:?}\n");
    }
    // Whether the last number was given is written behind the number, and says nothing about the next one.
    let next = "SELECT last_value + CASE WHEN is_called THEN 1 ELSE 0 END FROM";
    let found = &me.run("SELECT name, sql FROM lemma_schema WHERE sql LIKE 'CREATE SEQUENCE%'").unwrap()[0];
    for own in 0..found.rows.len() {
        let [name, sql] = [0, 1].map(|column| found.text(own, column).unwrap());
        all += &format!("{sql} {:?}\n", numbers(db, &format!("{next} {name}")));
    }
    let found = &me.run("SELECT name, sql FROM lemma_schema WHERE sql LIKE 'CREATE VIEW%' ORDER BY name").unwrap()[0];
    for own in 0..found.rows.len() {
        let [name, sql] = [0, 1].map(|column| found.text(own, column).unwrap());
        all += &format!("{sql} {:?}\n", numbers(db, &format!("SELECT count(*) FROM {name}")));
    }
    all
}

fn opened(log: impl Log + 'static) -> (Database, String) {
    let db = Database::on(log).unwrap();
    let all = everything(&db);
    (db, all)
}

/// A transaction doesn't wait for the disk before its end because it has taken a number. After that the number is never
/// given again, and until then no row has it.
#[test]
fn a_crash_takes_back_only_the_numbers_of_open_transactions() {
    let log = Watched::default();
    let db = Database::on(log.clone()).unwrap();
    let (mut me, mut other) = (db.connect(), db.connect());
    me.run("CREATE TABLE t (id serial PRIMARY KEY, n int UNIQUE)").unwrap();
    log.take_seen();
    let insert = "INSERT INTO t (n) VALUES (4) RETURNING id";
    // The last column is the number that comes next if the program stops there.
    for (is_mine, sql, next) in [
        (true, "INSERT INTO t (n) VALUES (1)", 2),
        (true, "BEGIN; INSERT INTO t (n) VALUES (2); INSERT INTO t (n) VALUES (3)", 2),
        (false, insert, 5),
        (true, "INSERT INTO t (n) VALUES (5)", 5),
        (true, "ROLLBACK", 6),
        (true, insert, 7),
        (true, "INSERT INTO t (n) VALUES (4) ON CONFLICT DO NOTHING", 8),
        (true, "BEGIN; INSERT INTO t (n) VALUES (6)", 8),
        (true, "INSERT INTO t (n) VALUES (7); COMMIT", 10),
        (true, "SELECT nextval('t_id_seq')", 11),
        (true, "BEGIN; SELECT nextval('t_id_seq')", 11),
        // A new definition needs a table of the engine, which goes to the log with all that is before it.
        (true, "ALTER SEQUENCE t_id_seq RESTART WITH 50", 12),
        (true, "SELECT nextval('t_id_seq'); ROLLBACK", 12),
        (true, "ALTER SEQUENCE t_id_seq RESTART WITH 50", 50),
        (true, "SELECT setval('t_id_seq', 60, false)", 60),
        (true, "BEGIN; SELECT nextval('t_id_seq'); TRUNCATE t RESTART IDENTITY", 61),
        (true, "ROLLBACK", 61),
    ] {
        let done = if is_mine { &mut me } else { &mut other }.run(sql);
        assert_eq!(done.is_err(), is_mine && sql == insert, "{sql}");
        let now = log.states().now.clone();
        // It has the primary key, so an error here is a number that another row has.
        let after = |state| numbers(&Database::on(Memory(state)).unwrap(), "INSERT INTO t DEFAULT VALUES RETURNING id");
        assert_eq!(after(now), [[next]], "after {sql}");
        log.take_seen().into_iter().for_each(|state| drop(after(state)));
    }
}

/// Tables with indexes, a counter and rows that have changed
const MANY_THINGS: &str = "CREATE TABLE a (id serial PRIMARY KEY, s text UNIQUE); CREATE TABLE b (n int, m int); \
    CREATE INDEX ON b (m); INSERT INTO a (s) VALUES ('one'), ('two'), ('three'); INSERT INTO b SELECT id, id FROM a; \
    UPDATE b SET m = m + 1 WHERE n > 1; DELETE FROM a WHERE id = 2;";

#[test]
#[ignore = "another test starts it"]
fn child_runs_and_stays() {
    let db = Database::open(env::var(FOLDER).unwrap()).unwrap();
    db.connect().run(&env::var(SQL).unwrap()).unwrap();
    println!("> done");
    loop {
        thread::park();
    }
}

/// Runs this in a program that is killed as soon as it has said that it is done.
fn killed_after(folder: &Path, sql: &str) {
    let mut command = child("child_runs_and_stays", folder, None);
    let mut program = command.env(SQL, sql).stdout(Stdio::piped()).spawn().unwrap();
    let mut said = BufReader::new(program.stdout.take().unwrap()).lines();
    assert!(said.any(|line| line.unwrap().ends_with("> done")), "it ended before it was done");
    program.kill().unwrap();
    program.wait().unwrap();
}

/// Opens this folder a few times. Each time it has to have the same, and it goes on from there.
fn stays(folder: &Path) {
    let mut before = everything(&Database::open(folder).unwrap());
    assert!(before.contains("three") && before.contains("b_m_idx"), "{before}");
    for round in 0..3 {
        let db = Database::open(folder).unwrap();
        assert_eq!(everything(&db), before, "start {round}");
        db.connect().run("INSERT INTO a (s) SELECT 'more ' || max(id) FROM a; UPDATE b SET m = m + 1").unwrap();
        before = everything(&db);
    }
}

#[test]
fn a_database_that_was_closed_has_all_that_it_had() {
    let (folder, _one) = place("closed");
    make(&folder, MANY_THINGS);
    stays(&folder);
}

#[test]
fn a_database_that_was_killed_has_all_that_it_had() {
    let (folder, _one) = place("killed-with-all");
    killed_after(&folder, MANY_THINGS);
    stays(&folder);
    killed_after(&folder, "INSERT INTO b VALUES (9, 9)");
    stays(&folder);
}

#[test]
fn a_database_with_a_shorter_log_has_all_that_it_had() {
    let (folder, _one) = place("shorter");
    make(&folder, MANY_THINGS);
    let long = fs::metadata(folder.join("log")).unwrap().len();
    make(&folder, "VACUUM");
    assert!(fs::metadata(folder.join("log")).unwrap().len() < long);
    stays(&folder);
    killed_after(&folder, "VACUUM");
    stays(&folder);
}

/// Some statements take several commits, or write the log anew.
#[test]
fn a_crash_leaves_a_statement_whole_or_not_at_all() {
    let log = Watched::default();
    let (db, mut before) = opened(log.clone());
    for sql in [
        "CREATE TABLE a (id serial PRIMARY KEY, s text UNIQUE)",
        "INSERT INTO a (s) VALUES ('one'), ('two'), ('three')",
        "CREATE TABLE b (n int CHECK (n > 0), m int DEFAULT 7)",
        "INSERT INTO b (n) SELECT id FROM a",
        "CREATE UNIQUE INDEX ON b (n)",
        "CREATE INDEX ON b (m)",
        "BEGIN; UPDATE b SET m = m + n; DELETE FROM a WHERE id = 2; COMMIT",
        "BEGIN; CREATE TABLE c (n serial, m int); INSERT INTO c (m) VALUES (5); CREATE UNIQUE INDEX ON c (m); COMMIT",
        "ALTER TABLE a ADD COLUMN n int DEFAULT 5",
        "ALTER TABLE b DROP COLUMN m, ADD COLUMN k serial",
        "ALTER TABLE b ADD PRIMARY KEY (n)",
        "DROP INDEX b_n_idx",
        "VACUUM",
        "CREATE TABLE d AS SELECT id, s FROM a WHERE n = 5",
        "CREATE SEQUENCE s START WITH 5 OWNED BY b.n",
        "SELECT nextval('s')",
        "SELECT setval('s', 50, false)",
        "ALTER TABLE b ALTER n SET DEFAULT nextval('s')",
        "ALTER SEQUENCE b_k_seq MAXVALUE 99",
        "ALTER SEQUENCE s RESTART WITH 7",
        "ALTER SEQUENCE s RENAME TO r",
        "CREATE VIEW v AS SELECT id, n FROM a WHERE id > 1",
        "CREATE VIEW w (x) AS SELECT v.id FROM v, b",
        "ALTER VIEW v RENAME TO u",
        "CREATE OR REPLACE VIEW u AS SELECT id, n, s FROM a",
        "VACUUM",
        "ALTER TABLE a RENAME TO e",
        "ALTER TABLE e RENAME TO a",
        "CREATE TABLE f (n int, s text, CHECK (n > 0))",
        "INSERT INTO f VALUES (1, '10'), (2, '20')",
        "ALTER TABLE f ALTER s TYPE int USING s::int + n, ADD UNIQUE (s)",
        "ALTER TABLE f RENAME s TO \"S 1\"",
        "ALTER TABLE f DROP CONSTRAINT f_n_check, ALTER n SET NOT NULL, ADD CHECK (\"S 1\" > n)",
        "ALTER TABLE f ALTER n ADD GENERATED BY DEFAULT AS IDENTITY (START WITH 9)",
        "ALTER TABLE f ALTER n RESTART WITH 30",
        "ALTER TABLE f ALTER n DROP IDENTITY, ALTER n SET DEFAULT 4",
        "BEGIN; SAVEPOINT s; TRUNCATE f; ALTER TABLE f DROP COLUMN n; ROLLBACK TO s; ALTER TABLE f ADD m int DEFAULT 3; COMMIT",
        "BEGIN; ALTER TABLE f DROP COLUMN n; TRUNCATE a, b; DROP TABLE d; CREATE TABLE d AS SELECT 1 AS n; ROLLBACK",
        "TRUNCATE f",
        "TRUNCATE a, b RESTART IDENTITY",
        "DROP TABLE b, c CASCADE",
        "INSERT INTO a (s) VALUES ('four')",
    ] {
        db.connect().run(sql).unwrap();
        let after = everything(&db);
        let states = log.take_seen();
        let mut known = Vec::new();
        for (state, left) in states.iter().zip((0..states.len()).rev()) {
            // After a power cut a disk can have zeros where the rest of a commit is missing.
            for zeros in [0, 500] {
                let log = Watched::default();
                // A start needs no room for a second log.
                let now = [&state[..], &vec![0; zeros]].concat();
                *log.states() = States { now, full: true, ..States::default() };
                let db = Database::on(log.clone()).unwrap();
                // The start has cut off what was half done, and what it keeps says all that it finds.
                let kept = log.states().now.clone();
                if kept == known && left > 0 {
                    continue;
                }
                let now = everything(&db);
                let whole = now == after || now == before && left > 0;
                assert!(whole, "{left} bytes before the end of {sql}, and {zeros} zeros: {now}");
                assert_eq!(opened(Memory(kept.clone())).1, now, "a second start after {sql}");
                known = kept;
                // It goes on from there, and no number comes twice.
                let more = "CREATE TABLE IF NOT EXISTS a (id serial PRIMARY KEY, s text UNIQUE); INSERT INTO a (s) VALUES ('new')";
                db.connect().run(more).unwrap();
            }
        }
        before = after;
    }
}

#[test]
fn without_room_for_a_second_log_nothing_changes() {
    let log = Watched::default();
    let db = Database::on(log.clone()).unwrap();
    let mut me = db.connect();
    me.run("CREATE TABLE a (n int, m int)").unwrap();
    me.run("CREATE UNIQUE INDEX a_n ON a (n)").unwrap();
    me.run("INSERT INTO a VALUES (1, 1)").unwrap();
    let before = everything(&db);
    log.states().full = true;
    for sql in ["DROP INDEX a_n", "VACUUM"] {
        assert_eq!(me.run(sql).err().unwrap().code, "53100");
        assert_eq!(everything(&db), before);
        assert_eq!(opened(Memory(db.log_bytes().unwrap())).1, before);
    }
    me.run("INSERT INTO a VALUES (2, 2)").unwrap();
    log.states().full = false;
    me.run("DROP INDEX a_n").unwrap();
    me.run("INSERT INTO a VALUES (1, 3)").unwrap();
}

#[test]
fn a_file_goes_on_if_no_other_can_take_its_place() {
    let (folder, _one) = place("old");
    let db = Database::open(&folder).unwrap();
    let mut me = db.connect();
    me.run("CREATE TABLE a (n int); INSERT INTO a VALUES (1); DELETE FROM a").unwrap();
    // A folder is in the way of the new file.
    fs::create_dir(folder.join("log.new")).unwrap();
    assert!(me.run("VACUUM").err().unwrap().message.contains("log.new"));
    me.run("INSERT INTO a VALUES (2)").unwrap();
    fs::remove_dir(folder.join("log.new")).unwrap();
    me.run("VACUUM").unwrap();
    me.run("INSERT INTO a VALUES (3)").unwrap();
    drop((me, db));
    assert_eq!(ask(&folder, "SELECT n FROM a ORDER BY n"), [[2], [3]]);
}

/// A server can run on while somebody deletes its folder, and starts another one in the same place.
#[test]
fn a_database_stops_when_its_folder_is_gone() {
    let (folder, _one) = place("gone");
    for sql in ["INSERT INTO a VALUES (2)", "VACUUM"] {
        let old = Database::open(&folder).unwrap();
        let mut me = old.connect();
        me.run("CREATE TABLE a (n int); INSERT INTO a VALUES (1), (2); DELETE FROM a WHERE n = 2").unwrap();
        fs::remove_dir_all(&folder).unwrap();
        let new = Database::open(&folder).unwrap();
        new.connect().run("CREATE TABLE b (n int); INSERT INTO b VALUES (1)").unwrap();
        assert!(me.run(sql).err().unwrap().message.contains("/lock: this file or its folder was moved or deleted"));
        // It doesn't go on, not even with reading.
        assert_eq!(me.run("SELECT n FROM a").err().unwrap().code, "58030");
        new.connect().run("INSERT INTO b VALUES (2)").unwrap();
        drop(new);
        assert_eq!(ask(&folder, "SELECT n FROM b ORDER BY n"), [[1], [2]]);
        fs::remove_dir_all(&folder).unwrap();
    }
}

/// While a commit is on its way to the disk, whoever only reads doesn't see it yet. Whatever others learn from it,
/// an error too, has to wait as long as the commit itself.
#[test]
fn nobody_hears_of_a_commit_before_it_is_durable() {
    let log = Watched::default();
    let db = Database::on(log.clone()).unwrap();
    db.connect().run("CREATE TABLE t (n int PRIMARY KEY)").unwrap();
    log.states().held = true;
    let answers = Mutex::new(Vec::new());
    let hear = |of: &str, answer: Result<String, Error>| {
        answers.lock().unwrap().push(format!("{of}: {}", answer.unwrap_or_else(|error| error.code.to_string())));
    };
    let mut early = Vec::new();
    thread::scope(|scope| {
        scope.spawn(|| db.connect().run("INSERT INTO t VALUES (1)").unwrap());
        for _ in (0..10_000).take_while(|_| !log.states().waits) {
            thread::sleep(Duration::from_millis(1));
        }
        for sql in
            ["BEGIN; SELECT n FROM t", "DELETE FROM t WHERE n > 1", "INSERT INTO t VALUES (1)", "SELECT n FROM t"]
        {
            let (db, hear) = (&db, &hear);
            scope.spawn(move || hear(sql, db.connect().run(sql).map(|done| done.last().unwrap().tag.clone())));
        }
        scope.spawn(|| hear("prepare", db.connect().prepare("SELECT n FROM t", &[]).map(|_| "done".to_string())));
        for _ in (0..10_000).take_while(|_| answers.lock().unwrap().len() < 3) {
            thread::sleep(Duration::from_millis(1));
        }
        thread::sleep(Duration::from_millis(50));
        early = answers.lock().unwrap().clone();
        log.states().held = false;
    });
    early.sort();
    assert_eq!(early, ["BEGIN; SELECT n FROM t: SELECT 0", "SELECT n FROM t: SELECT 0", "prepare: done"]);
    let mut answers = answers.into_inner().unwrap();
    answers.sort();
    let all = [
        "BEGIN; SELECT n FROM t: SELECT 0",
        "DELETE FROM t WHERE n > 1: DELETE 0",
        "INSERT INTO t VALUES (1): 23505",
        "SELECT n FROM t: SELECT 0",
        "prepare: done",
    ];
    assert_eq!(answers, all);
}
