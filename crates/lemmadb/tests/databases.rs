//! Several databases in one folder, as clients of `lemmadb serve` reach them by their names. Two names are never the
//! same tables, whatever happens on the way.
//!
//! What PostgreSQL has too is in `tests/databases.py`, which asks both.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

/// A folder for one test, which isn't there yet
fn place(test: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("databases").join(test);
    let _ = fs::remove_dir_all(&path);
    path
}

/// A server that is killed when this goes
struct Server {
    program: Child,
    address: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.program.kill();
        let _ = self.program.wait();
    }
}

/// The program with these arguments, and all that it says until it ends
fn run(args: &[&str]) -> String {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lemmadb"));
    let command = command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut program = command.spawn().unwrap();
    wait_for(&mut program);
    let output = program.wait_with_output().unwrap();
    String::from_utf8([output.stdout, output.stderr].concat()).unwrap()
}

/// Waits until the program ends by itself. A server that should have ended would go on for ever.
fn wait_for(program: &mut Child) {
    let until = Instant::now() + Duration::from_secs(60);
    while program.try_wait().unwrap().is_none() {
        if Instant::now() > until {
            program.kill().unwrap();
            panic!("the program doesn't end");
        }
        thread::sleep(Duration::from_millis(5));
    }
}

/// Runs SQL in the shell, which gives a database no name.
fn shell(folder: &Path, sql: &str) -> String {
    run(&[folder.to_str().unwrap(), "-c", sql])
}

impl Server {
    fn start(folder: &Path) -> Server {
        let mut command = Command::new(env!("CARGO_BIN_EXE_lemmadb"));
        command.arg("serve").arg(folder).args(["--listen", "127.0.0.1:0"]);
        let mut program = command.stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
        let mut line = String::new();
        BufReader::new(program.stdout.as_mut().unwrap()).read_line(&mut line).unwrap();
        let address = line.split_whitespace().find(|word| word.starts_with("127.0.0.1:")).expect("it listens");
        Server { address: address.trim_end_matches('.').to_string(), program }
    }

    /// A session in the database of this name, or what the server says against it
    fn try_connect(&self, database: &str) -> Result<Client, String> {
        let mut client = Client::hello(&self.address, database).unwrap();
        let said = client.answers();
        if said.is_empty() { Ok(client) } else { Err(said) }
    }

    #[track_caller]
    fn connect(&self, database: &str) -> Client {
        self.try_connect(database).unwrap_or_else(|said| panic!("{database}: {said}"))
    }

    /// The code and the message that somebody hears who can't connect
    #[track_caller]
    fn refusal(&self, database: &str) -> String {
        self.try_connect(database).err().unwrap_or_else(|| panic!("the server lets in whoever wants {database}"))
    }
}

struct Client(TcpStream);

impl Client {
    /// Somebody who has asked for the database of this name, and hasn't read the answer yet
    fn hello(address: &str, database: &str) -> io::Result<Client> {
        let mut client = Client(TcpStream::connect(address)?);
        client.0.set_read_timeout(Some(Duration::from_secs(60)))?;
        let hello = [b"\0\x03\0\0user\0me\0database\0", database.as_bytes(), b"\0\0"].concat();
        client.0.write_all(&[&(hello.len() as u32 + 4).to_be_bytes(), &hello[..]].concat())?;
        Ok(client)
    }

    /// The rows and the tag of each statement, a line for each, and notices and errors with their codes
    fn ask(&mut self, sql: &str) -> String {
        self.send(sql);
        self.answers()
    }

    fn whole_answers_to(&mut self, sql: &str) -> Result<String, String> {
        self.send(sql);
        self.whole_answers()
    }

    fn send(&mut self, sql: &str) {
        self.put(b'Q', &[sql.as_bytes(), b"\0"].concat());
    }

    /// Asks with Parse, Bind, Execute and Sync, as most drivers do.
    fn ask_in_parts(&mut self, sql: &str) -> String {
        self.put(b'P', &[b"\0", sql.as_bytes(), b"\0\0\0"].concat());
        self.put(b'B', &[0; 8]);
        self.put(b'E', &[0; 5]);
        self.put(b'S', &[]);
        self.answers()
    }

    fn put(&mut self, kind: u8, body: &[u8]) {
        // A server that has ended the session doesn't read this any more, but it has said why.
        let _ = self.0.write_all(&[&[kind], &(body.len() as u32 + 4).to_be_bytes()[..], body].concat());
    }

    fn answers(&mut self) -> String {
        self.whole_answers().unwrap_or_else(|said| said)
    }

    /// An error has what was said before the connection broke.
    fn whole_answers(&mut self) -> Result<String, String> {
        let mut lines = Vec::new();
        while let Some((kind, body)) = self.message() {
            match kind {
                b'Z' => return Ok(lines.join("\n")),
                b'D' => lines.push(row(&body)),
                b'C' => lines.push(String::from_utf8_lossy(&body).trim_end_matches('\0').to_string()),
                b'E' | b'N' => lines.push(b"SCM".map(|letter| field(&body, letter)).join(" ")),
                _ => {}
            }
        }
        Err(lines.join("\n"))
    }

    /// The hint of the next error
    fn hint(&mut self) -> String {
        let mut messages = std::iter::from_fn(|| self.message());
        messages.find(|(kind, _)| *kind == b'E').map(|(_, body)| field(&body, b'H')).expect("an error")
    }

    fn message(&mut self) -> Option<(u8, Vec<u8>)> {
        let mut head = [0; 5];
        self.0.read_exact(&mut head).ok()?;
        let mut body = vec![0; u32::from_be_bytes(head[1..].try_into().unwrap()) as usize - 4];
        self.0.read_exact(&mut body).ok()?;
        Some((head[0], body))
    }

    /// Whether the server has ended the session, without asking for anything more
    fn is_gone(&mut self) -> bool {
        self.0.shutdown(Shutdown::Write).unwrap();
        self.answers().contains("57P01")
    }
}

/// What an error or a notice has under this letter
fn field(body: &[u8], letter: u8) -> String {
    let found = body.split(|byte| *byte == 0).find(|it| it.first() == Some(&letter));
    found.map_or(String::new(), |it| String::from_utf8_lossy(&it[1..]).into_owned())
}

/// The values of a row in text, with bars between them
fn row(body: &[u8]) -> String {
    let (mut values, mut rest) = (Vec::new(), &body[2..]);
    while let Some((size, behind)) = rest.split_first_chunk::<4>() {
        let (value, next) = behind.split_at(i32::from_be_bytes(*size).max(0) as usize);
        values.push(String::from_utf8_lossy(value).into_owned());
        rest = next;
    }
    values.join("|")
}

const GONE: &str = "FATAL 57P01 terminating connection due to administrator command";
const TABLE: &str = "CREATE TABLE item (id int PRIMARY KEY, name text)";

fn no(database: &str) -> String {
    format!("FATAL 3D000 database \"{database}\" does not exist")
}

fn unclear(database: &str) -> String {
    format!("ERROR 55000 the database in this folder has no name yet, so \"{database}\" can be this one or another")
}

/// What the file says that names the database in this folder
fn name(folder: &Path) -> Option<String> {
    fs::read_to_string(folder.join("name")).ok()
}

#[test]
fn the_first_use_of_a_table_gives_a_database_its_name() {
    let folder = place("first");
    let mut server = Server::start(&folder);
    let mut shop = server.connect("shop");
    // None of this uses a table.
    for (database, sql) in [
        ("postgres", "SELECT 1"),
        ("health", ""),
        ("monitor", "SELECT datname FROM pg_database"),
        ("test", "SELECT * FROM nothing"),
        ("other", "BEGIN; SELECT now(); ROLLBACK; SELECT * FROM lemma_schema; DROP TABLE IF EXISTS nothing; VACUUM"),
    ] {
        server.connect(database).ask(sql);
    }
    assert_eq!(name(&folder), None);
    let (mut test, mut idle, mut open) = (server.connect("test"), server.connect("idle"), server.connect("open"));
    assert_eq!(open.ask("BEGIN; SELECT 1"), "BEGIN\n1\nSELECT 1");
    let mut twin = server.connect("shop");
    assert_eq!(shop.ask(TABLE), "CREATE TABLE");
    assert_eq!(name(&folder).as_deref(), Some("shop\n"));
    // Whoever had come in by another name hears of it with the next statement, whatever that is.
    assert_eq!(test.ask("CREATE TABLE test (id int)"), GONE);
    assert_eq!(open.ask("SELECT 1"), GONE);
    assert!(idle.is_gone());
    assert_eq!(twin.ask("INSERT INTO item VALUES (1, 'lamp')"), "INSERT 0 1");
    for _ in 0..2 {
        assert_eq!(server.connect("shop").ask("SELECT name FROM item"), "lamp\nSELECT 1");
        for database in ["test", "Shop", "me", "shop\n", "lemmadb"] {
            assert_eq!(server.refusal(database), no(database));
        }
        // This one is always there, and it is another one.
        assert_eq!(server.connect("postgres").ask("SELECT * FROM lemma_schema"), "SELECT 0");
        drop(server);
        server = Server::start(&folder);
    }
}

/// Whatever somebody does with a table first is a use of it. A second client that comes in between with another name
/// doesn't get to it.
#[test]
fn every_use_counts() {
    let folder = place("uses");
    for sql in [
        "SELECT * FROM item",
        "SELECT 1 WHERE EXISTS (SELECT FROM item)",
        "INSERT INTO item VALUES (2, 'chair')",
        "UPDATE item SET name = 'light' WHERE id = 9",
        "DELETE FROM item WHERE id = 9",
        "EXPLAIN SELECT * FROM item",
        "PREPARE p AS SELECT * FROM item",
        "CREATE TABLE more AS SELECT 1 AS id",
        "CREATE TABLE more (id int)",
        "BEGIN; CREATE TABLE more (id int); ROLLBACK",
        "SELECT nothing FROM item",
        "VACUUM item",
    ] {
        let _ = fs::remove_dir_all(&folder);
        shell(&folder, &format!("{TABLE}; INSERT INTO item VALUES (1, 'lamp')"));
        let server = Server::start(&folder);
        let mut other = server.connect("other");
        let said = server.connect("shop").ask(sql);
        assert!(said.contains("WARNING 01000 the name of this database is \"shop\" from now on"), "{sql}: {said}");
        assert_eq!(name(&folder).as_deref(), Some("shop\n"), "{sql}");
        assert_eq!(other.ask("SELECT * FROM item"), GONE, "{sql}");
        // It says so once.
        assert_eq!(server.connect("shop").ask("SELECT name FROM item WHERE id = 1"), "lamp\nSELECT 1");
    }
}

/// Whatever has a name of its own can be the first thing in a new folder.
#[test]
fn whatever_is_made_first_gives_a_database_its_name() {
    for sql in [
        "CREATE TABLE a (id int)",
        "CREATE TABLE a AS SELECT 1 AS id",
        "CREATE SEQUENCE a",
        "CREATE VIEW a AS SELECT 1 AS id",
    ] {
        let folder = place("first thing");
        let server = Server::start(&folder);
        let (mut shop, mut test) = (server.connect("shop"), server.connect("test"));
        assert!(!shop.ask(sql).contains("ERROR"), "{sql}");
        assert_eq!(name(&folder).as_deref(), Some("shop\n"), "{sql}");
        assert_eq!(test.ask("SELECT * FROM a"), GONE, "{sql}");
        assert_eq!(server.refusal("test"), no("test"), "{sql}");
    }
}

/// Test runs begin with taking all tables away, under a name of their own. If one is the first to come to a database
/// that is older than names, that must not be its first use.
#[test]
fn an_older_database_is_not_taken_apart_under_its_first_name() {
    let folder = place("older");
    let others = "CREATE INDEX item_name ON item (name); CREATE SEQUENCE ticket; CREATE VIEW lit AS SELECT * FROM item";
    shell(&folder, &format!("{TABLE}; INSERT INTO item VALUES (1, 'lamp'); {others}"));
    let server = Server::start(&folder);
    let mut test = server.connect("shop_test");
    for sql in [
        "DROP TABLE item",
        "DROP TABLE IF EXISTS nothing, item",
        "TRUNCATE item",
        "ALTER TABLE item DROP COLUMN name",
        "DROP INDEX item_name",
        "BEGIN; DROP INDEX item_name",
        "ALTER INDEX item_name RENAME TO other",
        "CREATE INDEX ON item (id)",
        "ALTER SEQUENCE ticket RESTART",
        "DROP SEQUENCE ticket",
        "ALTER VIEW lit RENAME TO other",
        "CREATE OR REPLACE VIEW lit AS SELECT * FROM item",
        "DROP VIEW lit",
    ] {
        let said = test.ask(sql);
        assert!(said.ends_with(&unclear("shop_test")), "{sql}: {said}");
        test.ask("ROLLBACK");
    }
    assert_eq!(name(&folder), None);
    assert!(server.connect("shop").ask("SELECT name FROM item").ends_with("lamp\nSELECT 1"));
    assert_eq!(test.ask("DROP TABLE item"), GONE);
    let all = "TRUNCATE item; DROP VIEW lit; DROP TABLE item";
    assert_eq!(server.connect("shop").ask(all), "TRUNCATE TABLE\nDROP VIEW\nDROP TABLE");
}

/// The shell can have made a sequence or a view and nothing else.
#[test]
fn an_older_database_needs_no_table() {
    let sequence = ("CREATE SEQUENCE ticket", "DROP SEQUENCE ticket", "SELECT nextval('ticket')");
    let view = ("CREATE VIEW lit AS SELECT 1", "DROP VIEW lit", "SELECT * FROM lit");
    for (at, (make, drop, read)) in [sequence, view].into_iter().enumerate() {
        let folder = place(&format!("tableless/{at}"));
        shell(&folder, make);
        let server = Server::start(&folder);
        assert_eq!(server.connect("shop_test").ask(drop), unclear("shop_test"));
        assert_eq!(server.connect("postgres").ask("CREATE DATABASE shop"), unclear("shop"));
        assert!(server.connect("shop").ask(read).ends_with("\n1\nSELECT 1"));
    }
}

/// Versions before this one know nothing of names. What they wrote goes on, and they find it again.
#[test]
fn a_database_of_an_earlier_version_goes_on() {
    let logs = [("0.1.0", "city"), ("0.1.0-vacuum", "city"), ("0.2.0", "price"), ("0.2.0-vacuum", "price")];
    for (log, table) in logs {
        let (log, count) = (format!("{log}.log"), format!("SELECT count(*) FROM {table}"));
        let folder = place(&log);
        fs::create_dir_all(&folder).unwrap();
        let old = fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/logs").join(log)).unwrap();
        fs::write(folder.join("log"), &old).unwrap();
        let server = Server::start(&folder);
        server.connect("postgres").ask("SELECT 1");
        let said = server.connect("world").ask(&count);
        assert!(said.ends_with("\n5\nSELECT 1"), "{said}");
        assert_eq!(server.refusal("moon"), no("moon"));
        assert_eq!(server.connect("postgres").ask("CREATE DATABASE moon"), "CREATE DATABASE");
        assert_eq!(server.connect("moon").ask(&format!("CREATE TABLE {table} (id int)")), "CREATE TABLE");
        drop(server);
        // The first database is still where they look for it, and nothing of the others is in there.
        assert!(shell(&folder, &count).contains(" 5\n"));
        assert!(shell(&folder.join("databases/moon"), &count).contains(" 0\n"));
    }
}

#[test]
fn a_database_that_is_made_is_still_there_after_a_crash() {
    let folder = place("made");
    let server = Server::start(&folder);
    let mut boss = server.connect("postgres");
    assert_eq!(boss.ask("CREATE DATABASE \"Shop/..\""), "CREATE DATABASE");
    // Nobody has used a table yet, so the first one has no name, and each name but this one reaches it.
    assert_eq!(name(&folder), None);
    assert_eq!(server.connect("Shop/..").ask(TABLE), "CREATE TABLE");
    assert_eq!(server.connect("shop").ask("SELECT * FROM lemma_schema"), "SELECT 0");
    drop(server);
    let server = Server::start(&folder);
    assert_eq!(server.connect("Shop/..").ask("SELECT * FROM item"), "SELECT 0");
    assert_eq!(server.connect("shop").ask(TABLE), "CREATE TABLE");
    assert_eq!(server.connect("postgres").ask("CREATE DATABASE shop"), "ERROR 42P04 database \"shop\" already exists");
    let names = |folder: &Path| {
        let mut names = Vec::from_iter(fs::read_dir(folder).unwrap().map(|it| it.unwrap().file_name()));
        names.sort();
        names
    };
    assert_eq!(names(&folder), ["databases", "lock", "log", "name"]);
    assert_eq!(names(&folder.join("databases")), ["%53hop%2f%2e%2e", "postgres"]);
}

/// Somebody can be connected with a name that nobody has made. Then it is taken, or two databases would have it.
#[test]
fn a_name_that_somebody_is_in_with_is_taken() {
    let folder = place("taken");
    let server = Server::start(&folder);
    let mut shop = server.connect("shop");
    let mut boss = server.connect("postgres");
    assert_eq!(boss.ask("CREATE DATABASE shop"), "ERROR 42P04 database \"shop\" already exists");
    assert_eq!(boss.ask("CREATE DATABASE shop_test"), "CREATE DATABASE");
    assert_eq!(shop.ask(TABLE), "CREATE TABLE");
    assert_eq!(server.connect("shop_test").ask("SELECT * FROM lemma_schema"), "SELECT 0");
}

/// PostgreSQL can make each of these. Here it would be a promise that isn't kept.
#[test]
fn options_that_are_not_true_are_refused() {
    let server = Server::start(&place("options"));
    let mut boss = server.connect("postgres");
    let options = "TEMPLATE shop|ENCODING 'LATIN1'|LOCALE 'de_DE.UTF-8'|LC_COLLATE 'en_US'|LC_CTYPE 'en_US'|OWNER you|\
        LOCALE_PROVIDER icu|ICU_LOCALE 'de'|TABLESPACE fast|CONNECTION LIMIT 5|ALLOW_CONNECTIONS false|IS_TEMPLATE true";
    for option in options.split('|') {
        let said = boss.ask(&format!("CREATE DATABASE other {option}"));
        assert!(said.starts_with("ERROR 0A000 CREATE DATABASE with "), "{option}: {said}");
    }
    assert_eq!(boss.ask("CREATE DATABASE other OWNER me ENCODING 'UTF8'"), "CREATE DATABASE");
}

/// A crash can leave a folder without a log, which is no database yet. If somebody has deleted the log of one, whoever
/// wants it hears of that. Neither name leads into another database.
#[test]
fn a_lost_log_is_no_new_database() {
    let folder = place("left");
    for name in ["shop", "early"] {
        fs::create_dir_all(folder.join("databases").join(name)).unwrap();
        fs::write(folder.join("databases").join(name).join("log.new"), "half a log").unwrap();
    }
    let server = Server::start(&folder);
    // This is as if nobody had begun to make them, so these names still reach the database without a name.
    assert_eq!(server.connect("early").ask("SELECT 1"), "1\nSELECT 1");
    assert_eq!(server.connect("postgres").ask("CREATE DATABASE shop"), "CREATE DATABASE");
    assert_eq!(server.connect("shop").ask(TABLE), "CREATE TABLE");
    drop(server);
    // One that has had a log doesn't come back empty, whoever asks for it.
    let lost = "a database was in this folder, so its log is lost";
    fs::remove_file(folder.join("databases/shop/log")).unwrap();
    let server = Server::start(&folder);
    assert!(server.refusal("shop").contains(lost), "{}", server.refusal("shop"));
    let mut first = server.connect("first");
    assert_eq!(first.ask(TABLE), "CREATE TABLE");
    assert!(server.refusal("shop").contains(lost), "{}", server.refusal("shop"));
    assert_eq!(server.refusal("early"), no("early"));
    assert_eq!(server.connect("postgres").ask(TABLE), "CREATE TABLE");
    // Its name stays taken until somebody drops what is left of it.
    let list = "SELECT datname FROM pg_database WHERE datallowconn ORDER BY datname";
    assert_eq!(first.ask(list), "first\npostgres\nshop\nSELECT 3");
    for sql in ["CREATE DATABASE shop", "ALTER DATABASE postgres RENAME TO shop"] {
        assert_eq!(first.ask(sql), "ERROR 42P04 database \"shop\" already exists");
    }
    assert_eq!(first.ask("DROP DATABASE shop"), "DROP DATABASE");
    assert_eq!(server.refusal("shop"), no("shop"));
    assert_eq!(first.ask("CREATE DATABASE shop"), "CREATE DATABASE");
    assert_eq!(server.connect("shop").ask(TABLE), "CREATE TABLE");
    drop(server);
    fs::remove_file(folder.join("databases/postgres/log")).unwrap();
    let server = Server::start(&folder);
    assert!(server.refusal("postgres").contains(lost), "{}", server.refusal("postgres"));
    drop(server);
    fs::remove_file(folder.join("log")).unwrap();
    let path = folder.to_str().unwrap();
    for args in [&["serve", path, "--listen", "127.0.0.1:0"][..], &[path], &[&format!("{path}/databases/postgres")]] {
        let said = run(args);
        assert!(said.contains(lost), "{said}");
    }
    assert!(!folder.join("log").exists());
}

#[test]
fn nothing_stays_of_one_that_could_not_be_made() {
    let folder = place("half");
    let server = Server::start(&folder);
    let mut boss = server.connect("postgres");
    // With a folder in its place, the file with the name can't be written.
    let hurdle = folder.join("databases/shop/name.new");
    fs::create_dir_all(hurdle.join("full")).unwrap();
    let said = boss.ask("CREATE DATABASE shop");
    assert!(said.starts_with("ERROR 58030"), "{said}");
    assert_eq!(boss.ask("SELECT count(*) FROM pg_database WHERE datname = 'shop'"), "0\nSELECT 1");
    fs::remove_dir_all(hurdle).unwrap();
    assert_eq!(boss.ask("CREATE DATABASE shop"), "CREATE DATABASE");
    assert_eq!(server.connect("shop").ask(TABLE), "CREATE TABLE");
}

#[test]
fn one_that_cannot_be_opened_harms_no_other() {
    let folder = place("damaged");
    let server = Server::start(&folder);
    let mut boss = server.connect("postgres");
    assert_eq!(boss.ask("CREATE DATABASE bad"), "CREATE DATABASE");
    assert_eq!(boss.ask("CREATE DATABASE used"), "CREATE DATABASE");
    fs::write(folder.join("databases/bad/log"), "this is no log at all").unwrap();
    let mut shell = Command::new(env!("CARGO_BIN_EXE_lemmadb"));
    let shell = shell.arg(folder.join("databases/used")).stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut shell = shell.stderr(Stdio::null()).spawn().unwrap();
    shell.stdin.as_mut().unwrap().write_all(b"CREATE TABLE in_the_shell (id int);\n").unwrap();
    BufReader::new(shell.stdout.as_mut().unwrap()).read_line(&mut String::new()).unwrap();
    for _ in 0..2 {
        assert!(server.refusal("bad").contains("FATAL XX001"), "{}", server.refusal("bad"));
        assert!(server.refusal("used").contains("is already open"), "{}", server.refusal("used"));
    }
    drop(shell.stdin.take());
    shell.wait().unwrap();
    // Once the shell is gone, the server gets it.
    assert_eq!(server.connect("used").ask("SELECT * FROM in_the_shell"), "SELECT 0");
    fs::remove_file(folder.join("databases/bad/log")).unwrap();
    assert!(server.refusal("bad").contains("its log is lost"), "{}", server.refusal("bad"));
    assert!(!folder.join("databases/bad/log").exists(), "it came back empty");
    assert_eq!(boss.ask("SELECT 1"), "1\nSELECT 1");
}

/// What it can't write could be lost, so it ends, whichever of its databases that is. Whoever watches it starts it again.
#[test]
fn a_server_ends_if_it_has_lost_a_log() {
    let folder = place("ends");
    let mut server = Server::start(&folder);
    assert_eq!(server.connect("shop").ask(TABLE), "CREATE TABLE");
    let mut client = server.connect("postgres");
    fs::rename(folder.join("databases/postgres"), folder.join("databases/elsewhere")).unwrap();
    let said = client.ask(TABLE);
    assert!(said.contains("this file or its folder was moved or deleted"), "{said}");
    wait_for(&mut server.program);
}

/// Rails, Laravel and Ecto drop the database that they have made first. Then all is as at the beginning.
#[test]
fn the_first_database_can_be_dropped() {
    let folder = place("dropped");
    let mut server = Server::start(&folder);
    for name_now in ["shop", "other"] {
        assert_eq!(server.connect(name_now).ask(TABLE), "CREATE TABLE");
        let mut boss = server.connect("postgres");
        assert_eq!(boss.ask("CREATE DATABASE kept"), "CREATE DATABASE");
        assert_eq!(server.connect("kept").ask(TABLE), "CREATE TABLE");
        assert_eq!(boss.ask(&format!("DROP DATABASE {name_now}")), "DROP DATABASE");
        assert_eq!(name(&folder), None);
        // Until somebody uses a table, every name but those of the others reaches the empty one.
        for database in ["shop", "new"] {
            assert_eq!(server.connect(database).ask("SELECT * FROM lemma_schema"), "SELECT 0");
            assert_eq!(boss.ask(&format!("DROP DATABASE {database}")), "DROP DATABASE");
        }
        assert_eq!(server.connect("kept").ask("SELECT * FROM item"), "SELECT 0");
        assert_eq!(boss.ask("DROP DATABASE kept"), "DROP DATABASE");
        drop(server);
        assert_eq!(fs::read_dir(folder.join("databases")).unwrap().count(), 1, "only postgres is left");
        server = Server::start(&folder);
    }
}

/// Nobody knows yet whether an older database is the one that somebody means. An empty one in its place would look as if
/// all were lost.
#[test]
fn an_older_database_without_a_name_is_in_nobodys_way() {
    let folder = place("nameless");
    shell(&folder, &format!("{TABLE}; INSERT INTO item VALUES (1, 'lamp')"));
    let server = Server::start(&folder);
    let mut boss = server.connect("postgres");
    for sql in [
        "CREATE DATABASE shop",
        "DROP DATABASE shop",
        "DROP DATABASE IF EXISTS shop WITH (FORCE)",
        "ALTER DATABASE shop RENAME TO other",
    ] {
        assert_eq!(boss.ask(sql), unclear("shop"));
    }
    assert!(server.connect("shop").ask("SELECT name FROM item").ends_with("lamp\nSELECT 1"));
    assert_eq!(server.connect("postgres").ask("CREATE DATABASE shop_test"), "CREATE DATABASE");
}

/// What tools do with databases before and after a test run, in short. Each line is a connection of its own, and a tool
/// stops at an error, unless it is that something is there already or not there yet.
const TOOLS: [(&str, &str); 6] = [
    (
        "Rails",
        "postgres> CREATE DATABASE shop ENCODING = 'unicode'
        postgres> CREATE DATABASE shop_test ENCODING = 'unicode'
        postgres> DROP DATABASE IF EXISTS shop_test
        postgres> CREATE DATABASE shop_test ENCODING = 'unicode'
        shop_test> DROP TABLE IF EXISTS item CASCADE
        shop_test> CREATE TABLE item (id int, name text)
        shop_test> BEGIN; INSERT INTO item VALUES (1, 'test'); ROLLBACK",
    ),
    (
        "Django",
        "postgres> CREATE DATABASE test_shop
        test_shop> CREATE TABLE item (id int, name text)
        test_shop> INSERT INTO item VALUES (1, 'test')
        test_shop> TRUNCATE item
        postgres> DROP DATABASE test_shop",
    ),
    (
        "Laravel, with a database that somebody has made for the tests",
        "postgres> CREATE DATABASE shop_test
        shop_test> DROP TABLE item CASCADE
        shop_test> CREATE TABLE item (id int, name text)
        shop_test> INSERT INTO item VALUES (1, 'test')",
    ),
    (
        "Ecto",
        "postgres> SELECT 1 FROM pg_database WHERE datname = 'shop_test'
        postgres> CREATE DATABASE shop_test ENCODING 'UTF8'
        postgres> ALTER DATABASE shop_test SET timezone TO 'Etc/UTC'
        shop_test> CREATE TABLE item (id int, name text)
        shop_test> DELETE FROM item
        postgres> DROP DATABASE shop_test",
    ),
    (
        "EF Core",
        "shop_test> SELECT 1
        postgres> DROP DATABASE shop_test WITH (FORCE)
        shop_test> SELECT 1
        postgres> CREATE DATABASE shop_test
        shop_test> CREATE TABLE item (id int, name text)",
    ),
    (
        "Prisma, which tries its migrations in a second database",
        "shop> CREATE DATABASE shadow
        shadow> CREATE TABLE item (id int, name text); DROP TABLE item
        shop> DROP DATABASE shadow WITH (FORCE)",
    ),
];

/// Does what a tool does, and gives the error that it stops at.
fn play(server: &Server, lines: &str) -> Option<String> {
    lines.lines().find_map(|line| {
        let (database, sql) = line.trim().split_once("> ").unwrap();
        let said = server.try_connect(database).map_or_else(|said| said, |mut client| client.ask(sql));
        let is_wrong = |it: &str| it.contains("ERROR") || it.contains("FATAL");
        let is_expected = |it: &str| ["42P04", "3D000", "42P01"].iter().any(|code| it.contains(code));
        said.lines().find(|it| is_wrong(it) && !is_expected(it)).map(|it| format!("{line}: {it}"))
    })
}

#[test]
fn tools_leave_the_database_of_the_program_alone() {
    // The program can have made its database by using it or in PostgreSQL's way.
    for (start, sql) in [("used", "SELECT 1"), ("made", "CREATE DATABASE shop")] {
        for (tool, lines) in TOOLS {
            let folder = place(&format!("tools/{start} {tool}"));
            let server = Server::start(&folder);
            server.connect("postgres").ask(sql);
            assert_eq!(server.connect("shop").ask(TABLE), "CREATE TABLE");
            assert_eq!(server.connect("shop").ask("INSERT INTO item VALUES (1, 'lamp')"), "INSERT 0 1");
            // The second run finds what the first one has left.
            for _ in 0..2 {
                assert_eq!(play(&server, lines), None, "{tool}");
                assert_eq!(server.connect("shop").ask("SELECT name FROM item"), "lamp\nSELECT 1", "{tool}");
            }
        }
    }
}

/// Before names, nobody had to make a database for the tests, since every name reached the same one. If such a run is the
/// first to come, it stops before it does any harm.
#[test]
fn a_test_run_cannot_take_an_older_database() {
    let others = [
        ("Laravel, with a database that nobody has made", "shop_test> DROP TABLE item CASCADE"),
        ("Prisma, in the same way", "shop_test> DROP SCHEMA public CASCADE; CREATE SCHEMA public"),
        (
            "a tool that asks for the columns before that",
            "shop_test> SELECT column_name FROM information_schema.columns WHERE table_name = 'item'
            shop_test> DROP TABLE item CASCADE",
        ),
    ];
    for (tool, lines) in TOOLS.into_iter().chain(others) {
        let folder = place(&format!("tools/older {tool}"));
        // The catalog has to look at the table of a view to say what columns that has. This isn't a use of the table yet.
        let view = "CREATE VIEW lit AS SELECT * FROM item";
        shell(&folder, &format!("{TABLE}; INSERT INTO item VALUES (1, 'lamp'); {view}"));
        let server = Server::start(&folder);
        let stopped = play(&server, lines);
        assert!(stopped.is_some_and(|error| error.contains("55000")), "{tool}");
        let mut shop = server.connect("shop");
        assert!(shop.ask("SELECT attrelid::regclass FROM pg_attribute").contains("lit"));
        let said = shop.ask("SELECT name FROM item");
        assert!(said.ends_with("lamp\nSELECT 1"), "{tool}: {said}");
        assert_eq!(play(&server, TOOLS[0].1), None);
    }
}

/// If the wrong client came first, its name isn't for ever.
#[test]
fn a_first_name_can_be_changed() {
    let folder = place("renamed");
    shell(&folder, &format!("{TABLE}; INSERT INTO item VALUES (1, 'lamp')"));
    let mut server = Server::start(&folder);
    let mut test = server.connect("shop_test");
    assert!(test.ask("SELECT name FROM item").ends_with("lamp\nSELECT 1"));
    let mut boss = server.connect("postgres");
    let error = "ERROR 55006 database \"shop_test\" is being accessed by other users";
    assert_eq!(boss.ask("ALTER DATABASE shop_test RENAME TO shop"), error);
    drop(test);
    // A crash can have left this, and it is in nobody's way.
    fs::create_dir_all(folder.join("databases/more")).unwrap();
    fs::write(folder.join("databases/more/log.new"), "half a log").unwrap();
    for (old, new) in [("shop_test", "shop"), ("shop_test", "more"), ("more", "Shop")] {
        assert_eq!(boss.ask(&format!("ALTER DATABASE {old} RENAME TO \"{new}\"")), "ALTER DATABASE");
        assert_eq!(server.refusal(old), no(old));
        if new == "shop" {
            assert_eq!(boss.ask("CREATE DATABASE shop_test"), "CREATE DATABASE");
            assert_eq!(server.connect("shop_test").ask(TABLE), "CREATE TABLE");
        } else {
            assert_eq!(server.connect(new).ask("SELECT * FROM item"), "SELECT 0");
        }
    }
    for _ in 0..2 {
        assert_eq!(server.connect("shop").ask("SELECT name FROM item"), "lamp\nSELECT 1");
        assert_eq!(server.connect("Shop").ask("SELECT * FROM item"), "SELECT 0");
        assert_eq!(
            (name(&folder), name(&folder.join("databases/%53hop"))),
            (Some("shop\n".into()), Some("Shop\n".into()))
        );
        drop(server);
        server = Server::start(&folder);
    }
}

/// Whoever has a wrong name hears of the right ones, whatever their folders are called, and so does whoever asks.
#[test]
fn a_wrong_name_hears_which_databases_there_are() {
    let folder = place("list");
    let server = Server::start(&folder);
    let every = "SELECT datname FROM pg_database WHERE NOT datistemplate ORDER BY datname";
    let make = "To make this one, connect to \"postgres\" and use CREATE DATABASE.";
    let (mut shop, mut me) = (server.connect("shop"), server.connect("me"));
    me.send("ALTER DATABASE nothing RENAME TO other");
    // The first database has no name yet, and these two are in there by theirs.
    assert_eq!(me.hint(), format!("This server has \"me\", \"postgres\", \"shop\". {make}"));
    assert_eq!(shop.ask(every), "me\npostgres\nshop\nSELECT 3");
    drop(me);
    assert_eq!(shop.ask(TABLE), "CREATE TABLE");
    let mut boss = server.connect("postgres");
    for name in ["Shop", "a/b", "50%", "..", "é", "gone"] {
        assert_eq!(boss.ask(&format!("CREATE DATABASE \"{name}\"")), "CREATE DATABASE");
    }
    assert_eq!(boss.ask("DROP DATABASE gone; "), "DROP DATABASE");
    assert_eq!(boss.ask("ALTER DATABASE \"a/b\" RENAME TO \"c/d\""), "ALTER DATABASE");
    // A crash leaves the first of these. Nobody can reach the others by a name.
    for (left, file) in [("half", "log.new"), ("Other", "log"), ("%2", "log"), ("%zz", "log"), ("%ff", "log")] {
        fs::create_dir_all(folder.join("databases").join(left)).unwrap();
        fs::write(folder.join("databases").join(left).join(file), "").unwrap();
    }
    fs::write(folder.join("databases/notes"), "").unwrap();
    let all = "\"..\", \"50%\", \"Shop\", \"c/d\", \"postgres\", \"shop\", \"é\"";
    let rename = "If \"shop\" got its name by mistake, ALTER DATABASE shop RENAME TO \"SHOP\" sets that right.";
    let hint = Client::hello(&server.address, "SHOP").unwrap().hint();
    assert_eq!(hint, format!("This server has {all}. {make} {rename}"));
    assert_eq!(boss.ask(every), "..\n50%\nShop\nc/d\npostgres\nshop\né\nSELECT 7");
    // Ten names are in the hint, and no more.
    for (number, last) in [(1, "\"é\". To"), (2, "\"é\". To"), (3, "\"é\". To"), (4, "\"shop\" and others. To")] {
        assert_eq!(boss.ask(&format!("CREATE DATABASE more_{number}")), "CREATE DATABASE");
        let hint = Client::hello(&server.address, "SHOP").unwrap().hint();
        assert!(hint.contains(last), "{hint}");
    }
}

/// Somebody can delete the folder of a database by hand, while the server still has its rows in memory.
#[test]
fn a_database_whose_folder_is_gone_stays_gone() {
    let folder = place("by hand");
    let server = Server::start(&folder);
    let mut boss = server.connect("shop");
    assert_eq!(boss.ask(TABLE), "CREATE TABLE");
    // A session that has just left can still count for a moment.
    let mut once_free = |sql: &str| loop {
        let said = boss.ask(sql);
        if !said.contains("42P04") {
            break said;
        }
        thread::sleep(Duration::from_millis(5));
    };
    let fill = |name: &str| server.connect(name).ask(&format!("{TABLE}; INSERT INTO item VALUES (1, '{name}')"));
    let delete = |name: &str| fs::remove_dir_all(folder.join("databases").join(name)).unwrap();
    for name in ["test", "other"] {
        assert_eq!(once_free(&format!("CREATE DATABASE {name}")), "CREATE DATABASE");
    }
    for name in ["postgres", "test", "other"] {
        assert_eq!(fill(name), "CREATE TABLE\nINSERT 0 1");
    }
    delete("postgres");
    assert_eq!(fill("postgres"), "CREATE TABLE\nINSERT 0 1");
    delete("test");
    assert_eq!(server.refusal("test"), no("test"));
    assert_eq!(once_free("CREATE DATABASE test"), "CREATE DATABASE");
    assert_eq!(fill("test"), "CREATE TABLE\nINSERT 0 1");
    delete("test");
    assert_eq!(once_free("ALTER DATABASE other RENAME TO test"), "ALTER DATABASE");
    assert_eq!(server.connect("test").ask("SELECT name FROM item"), "other\nSELECT 1");
}

/// The rows never go with an answer that says something went wrong.
#[test]
fn a_rename_that_fails_changes_nothing() {
    let folder = place("stuck");
    let server = Server::start(&folder);
    assert_eq!(server.connect("shop").ask(TABLE), "CREATE TABLE");
    let mut boss = server.connect("postgres");
    assert_eq!(boss.ask("CREATE DATABASE other"), "CREATE DATABASE");
    assert_eq!(server.connect("other").ask(TABLE), "CREATE TABLE");
    for (old, home) in [("other", folder.join("databases/other")), ("shop", folder.clone())] {
        // No file can be written in the place of a folder.
        let stone = home.join("name.new");
        fs::create_dir(&stone).unwrap();
        let rename = format!("ALTER DATABASE {old} RENAME TO new");
        let said = boss.ask(&rename);
        assert!(said.starts_with("ERROR 58030") && said.contains("name.new"), "{said}");
        assert_eq!(server.refusal("new"), no("new"));
        assert_eq!(server.connect(old).ask("SELECT * FROM item"), "SELECT 0");
        fs::remove_dir(&stone).unwrap();
        assert_eq!(boss.ask(&rename), "ALTER DATABASE");
        assert_eq!(server.connect("new").ask("SELECT * FROM item"), "SELECT 0");
        assert_eq!(boss.ask("DROP DATABASE new"), "DROP DATABASE");
    }
}

/// Whoever looks into an older database with a tool can give it a wrong name, and is in there then.
#[test]
fn whoever_is_alone_in_a_database_can_rename_it() {
    let folder = place("alone");
    shell(&folder, &format!("{TABLE}; INSERT INTO item VALUES (1, 'lamp')"));
    let server = Server::start(&folder);
    let mut me = server.connect("postgres");
    let warning = "WARNING 01000 the name of this database is \"postgres\" from now on";
    assert_eq!(me.ask("SELECT name FROM item"), format!("{warning}\nlamp\nSELECT 1"));
    assert_eq!(server.refusal("shop"), no("shop"));
    let other = server.connect("postgres");
    let error = "ERROR 55006 database \"postgres\" is being accessed by other users";
    assert_eq!(me.ask("ALTER DATABASE postgres RENAME TO shop"), error);
    drop(other);
    assert_eq!(me.ask("ALTER DATABASE postgres RENAME TO shop"), "ALTER DATABASE");
    // The next one is a folder that moves. A driver has to hear that this has worked, before its connection ends.
    let mut you = server.connect("postgres");
    assert_eq!(you.ask(TABLE), "CREATE TABLE");
    assert_eq!(you.ask_in_parts("ALTER DATABASE postgres RENAME TO more"), "ALTER DATABASE");
    for mut old in [me, you] {
        assert_eq!(old.ask("SELECT * FROM item"), GONE);
        assert!(old.message().is_none(), "the connection is still open");
    }
    assert_eq!(server.connect("shop").ask("SELECT name FROM item"), "lamp\nSELECT 1");
    assert_eq!(server.connect("more").ask("SELECT name FROM item"), "SELECT 0");
    assert_eq!(server.connect("postgres").ask("SELECT * FROM lemma_schema"), "SELECT 0");
}

/// In a new folder somebody can be in a database that has no name yet. It is there for whoever renames it.
#[test]
fn a_database_can_be_renamed_before_its_first_use() {
    let folder = place("new name");
    let server = Server::start(&folder);
    let (mut me, mut you) = (server.connect("me"), server.connect("you"));
    let error = "ERROR 55006 database \"me\" is being accessed by other users";
    assert_eq!(you.ask("ALTER DATABASE me RENAME TO shop"), error);
    assert_eq!(you.ask("ALTER DATABASE nothing RENAME TO shop"), no("nothing").replace("FATAL", "ERROR"));
    assert_eq!(me.ask("ALTER DATABASE me RENAME TO shop"), "ALTER DATABASE");
    assert_eq!(name(&folder).as_deref(), Some("shop\n"));
    assert_eq!((me.ask("SELECT 1"), you.ask("SELECT 1")), (GONE.to_string(), GONE.to_string()));
    for database in ["me", "you"] {
        assert_eq!(server.refusal(database), no(database));
    }
    assert_eq!(server.connect("shop").ask(TABLE), "CREATE TABLE");
}

/// Whatever a session is at, it ends, and its client hears why without asking.
#[test]
fn force_ends_every_session() {
    let folder = place("force");
    let server = Server::start(&folder);
    assert_eq!(server.connect("postgres").ask("CREATE DATABASE more"), "CREATE DATABASE");
    for (database, others) in
        [("shop", "SELECT 1"), ("shop", "BEGIN; INSERT INTO item VALUES (1, 'lamp')"), ("more", "SELECT 1")]
    {
        let mut clients = Vec::from_iter((0..5).map(|_| server.connect(database)));
        assert_eq!(clients[0].ask(TABLE), "CREATE TABLE");
        let mut boss = server.connect("postgres");
        clients[1].ask(others);
        clients[2].ask("BEGIN; SELECT * FROM item");
        clients[3].send("SELECT FROM generate_series(1, 30000) a, generate_series(1, 30000) b WHERE a > b + 30000");
        thread::sleep(Duration::from_millis(100));
        assert_eq!(boss.ask(&format!("DROP DATABASE {database} WITH (FORCE)")), "DROP DATABASE");
        for client in &mut clients {
            assert_eq!(client.answers(), GONE);
            assert!(client.message().is_none(), "the connection is still open");
        }
        assert_eq!(boss.ask(&format!("CREATE DATABASE {database}")), "CREATE DATABASE");
        assert_eq!(server.connect(database).ask("SELECT * FROM lemma_schema"), "SELECT 0");
        assert_eq!(boss.ask(&format!("DROP DATABASE {database}")), "DROP DATABASE");
    }
}

/// A database that can't be opened can still be dropped, but not while somebody opens it.
#[test]
fn a_damaged_database_can_be_dropped() {
    let folder = place("damage");
    let server = Server::start(&folder);
    let mut boss = server.connect("postgres");
    assert_eq!(boss.ask("CREATE DATABASE bad; CREATE DATABASE slow").lines().count(), 1);
    assert_eq!(boss.ask("CREATE DATABASE bad"), "CREATE DATABASE");
    assert_eq!(boss.ask("CREATE DATABASE slow"), "CREATE DATABASE");
    let log = folder.join("databases/bad/log");
    fs::write(&log, "this is no log at all").unwrap();
    assert!(server.refusal("bad").contains("FATAL XX001"));
    assert_eq!(boss.ask("DROP DATABASE bad"), "DROP DATABASE");
    assert_eq!(server.connect("shop").ask(TABLE), "CREATE TABLE");
    assert_eq!(server.refusal("bad"), no("bad"));
    let log = folder.join("databases/slow/log");
    fs::remove_file(&log).unwrap();
    assert!(Command::new("mkfifo").arg(&log).status().unwrap().success());
    let slow = Client::hello(&server.address, "slow").unwrap();
    thread::sleep(Duration::from_millis(300));
    let mut boss = server.connect("postgres");
    let error = "ERROR 55006 database \"slow\" is being accessed by other users";
    assert_eq!(boss.ask("DROP DATABASE slow WITH (FORCE)"), error);
    drop(slow);
}

/// A long log takes a while to read. This one is a pipe that nobody writes to, so that takes for ever.
#[test]
fn nobody_waits_for_another_database() {
    let folder = place("slow");
    let server = Server::start(&folder);
    let mut boss = server.connect("postgres");
    assert_eq!(boss.ask("CREATE DATABASE slow"), "CREATE DATABASE");
    let log = folder.join("databases/slow/log");
    fs::remove_file(&log).unwrap();
    assert!(Command::new("mkfifo").arg(&log).status().unwrap().success());
    let mut slow = Vec::from_iter((0..3).map(|_| Client::hello(&server.address, "slow").unwrap()));
    thread::sleep(Duration::from_millis(300));
    assert_eq!(server.connect("shop").ask(TABLE), "CREATE TABLE");
    assert_eq!(server.connect("postgres").ask("CREATE DATABASE other"), "CREATE DATABASE");
    assert_eq!(server.connect("other").ask("SELECT 1"), "1\nSELECT 1");
    for client in &mut slow {
        client.0.set_read_timeout(Some(Duration::from_millis(10))).unwrap();
        assert!(client.message().is_none(), "it got in without a log");
    }
}

/// They all come at the same moment, before it is open. One opens it, and the others get the same.
#[test]
fn many_can_come_at_once() {
    let folder = place("many");
    let server = Server::start(&folder);
    assert_eq!(server.connect("postgres").ask("CREATE DATABASE shop"), "CREATE DATABASE");
    assert_eq!(server.connect("shop").ask("CREATE TABLE item (id serial PRIMARY KEY)"), "CREATE TABLE");
    drop(server);
    let server = Server::start(&folder);
    thread::scope(|scope| {
        for _ in 0..20 {
            scope.spawn(|| assert_eq!(server.connect("shop").ask("INSERT INTO item DEFAULT VALUES"), "INSERT 0 1"));
        }
    });
    assert_eq!(server.connect("shop").ask("SELECT count(*), max(id) FROM item"), "20|20\nSELECT 1");
    // The first use of a table is a race too. One name wins it, and the others make nothing.
    let done = thread::scope(|scope| {
        let clients =
            Vec::from_iter((0..20).map(|number| (format!("db{number}"), server.connect(&format!("db{number}")))));
        let first = |(name, mut client): (String, Client)| (client.ask("CREATE TABLE mine (id int)"), name);
        let threads = Vec::from_iter(clients.into_iter().map(|client| scope.spawn(move || first(client))));
        Vec::from_iter(threads.into_iter().map(|thread| thread.join().unwrap()))
    });
    let (won, lost): (Vec<_>, Vec<_>) = done.into_iter().partition(|(said, _)| said == "CREATE TABLE");
    assert_eq!((won.len(), name(&folder)), (1, Some(format!("{}\n", won[0].1))));
    assert!(lost.iter().all(|(said, _)| said == GONE), "{lost:?}");
}

/// How often a server is killed, and how many times 0.6 seconds many clients are at work
fn rounds() -> u32 {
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

const NAMES: [&str; 3] = ["a", "b", "c"];

/// What there is: the name of the first database, and the rows of each one that has a name
#[derive(Clone, Debug, Default, PartialEq)]
struct World {
    first: Option<String>,
    rows: BTreeMap<String, Vec<u32>>,
}

impl World {
    /// What clients and the names of the files say. Nobody gives a name by asking for a table that isn't there.
    fn seen(folder: &Path, server: &Server) -> World {
        let mut world = World { first: name(folder).map(|name| name.trim_end().to_string()), rows: BTreeMap::new() };
        for name in NAMES {
            let is_there =
                world.first.as_deref() == Some(name) || folder.join("databases").join(name).join("log").exists();
            let rows = server.try_connect(name).map(|mut client| {
                let said = client.ask("SELECT id FROM item");
                // No new database can have this name before the session has ended, as long as the first one has none.
                client.is_gone();
                said.lines().filter_map(|line| line.parse().ok()).collect::<Vec<u32>>()
            });
            match rows {
                Ok(rows) if is_there => drop(world.rows.insert(name.to_string(), rows)),
                Ok(rows) => assert!(world.first.is_none() && rows.is_empty(), "{name} reaches {rows:?} of {world:?}"),
                Err(said) => {
                    assert!(!is_there && world.first.is_some() && said == no(name), "{name} of {world:?}: {said}")
                }
            }
        }
        world
    }

    /// Who says what next, and how that changes the world. If the server is killed at it, that has happened as a whole or
    /// not at all, or half of it as the third world says.
    fn next(&self, random: &mut Random, row: u32) -> (&'static str, String, World, World) {
        let [one, other] = [0; 2].map(|_| NAMES[random.below(3) as usize]);
        let (mut after, mut half) = (self.clone(), self.clone());
        let is_first = self.first.as_deref() == Some(one);
        match (random.below(6), self.rows.get(one), self.rows.contains_key(other)) {
            (0, None, _) => {
                after.rows.insert(one.to_string(), Vec::new());
                ("postgres", format!("CREATE DATABASE {one}"), after, half)
            }
            (1, Some(_), _) => {
                after.rows.remove(one);
                if is_first {
                    after.first = None;
                    half.rows.insert(one.to_string(), Vec::new());
                }
                ("postgres", format!("DROP DATABASE {one}"), after, half)
            }
            (2, Some(rows), false) => {
                after.rows.remove(one);
                after.rows.insert(other.to_string(), rows.clone());
                after.first = if is_first { Some(other.to_string()) } else { after.first };
                ("postgres", format!("ALTER DATABASE {one} RENAME TO {other}"), after, half)
            }
            (3.., rows, _) if rows.is_some() || self.first.is_none() => {
                if rows.is_none() {
                    after.first = Some(one.to_string());
                    (half.first, _) = (after.first.clone(), half.rows.insert(one.to_string(), Vec::new()));
                }
                after.rows.entry(one.to_string()).or_default().push(row);
                let sql = format!("CREATE TABLE IF NOT EXISTS item (id int); INSERT INTO item VALUES ({row})");
                (one, sql, after, half)
            }
            _ => self.next(random, row),
        }
    }
}

/// A server is killed again and again while somebody makes, uses, renames and drops databases. All that it has answered
/// is so when it starts again.
#[test]
fn a_crash_takes_back_no_answer() {
    let folder = place("killed");
    let (mut random, mut row, mut worlds) = (Random(1), 0, vec![World::default()]);
    for _ in 0..rounds() {
        let mut server = Server::start(&folder);
        let seen = World::seen(&folder, &server);
        assert!(worlds.contains(&seen), "{seen:?} is none of {worlds:?}");
        let (mut world, address, delay) = (seen, server.address.clone(), random.below(150));
        worlds = thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_millis(delay));
                server.program.kill().unwrap();
            });
            loop {
                row += 1;
                let (database, sql, after, half) = world.next(&mut random, row);
                let mut client = match Client::hello(&address, database) {
                    Ok(client) => client,
                    Err(_) => return vec![world],
                };
                match client.whole_answers().and_then(|_| client.whole_answers_to(&sql)) {
                    Ok(said) => assert!(!said.contains("ERROR"), "{sql}: {said}"),
                    Err(said) => {
                        assert_eq!(said, "", "{sql}");
                        return vec![world, after, half];
                    }
                }
                world = after;
            }
        });
    }
}

/// Clients that make, drop and use the same databases as fast as they can
struct Crowd {
    server: Server,
    /// For each name, how many are dropping it at the moment, and how many have begun to
    drops: [Mutex<(u32, u32)>; 3],
    /// How often somebody has found a row by the name of its database
    found: AtomicUsize,
}

impl Crowd {
    fn make(&self, name: &str) {
        let said = self.server.connect("postgres").ask(&format!("CREATE DATABASE {name}"));
        assert!(said == "CREATE DATABASE" || said.contains("42P04"), "{said}");
    }

    fn drop(&self, at: usize, force: &str) {
        let mut boss = self.server.connect("postgres");
        boss.ask("SET statement_timeout = 300");
        let count = |change: fn(&mut (u32, u32))| change(&mut self.drops[at].lock().unwrap());
        count(|(now, begun)| (*now, *begun) = (*now + 1, *begun + 1));
        let said = boss.ask(&format!("DROP DATABASE {}{force}", NAMES[at]));
        count(|(now, _)| *now -= 1);
        // It isn't there, somebody is in it, or to wait for them takes too long.
        assert!(["DROP DATABASE", "3D000", "55006", "57014"].iter().any(|it| said.contains(it)), "{said}");
    }

    /// Puts a row into a database, and looks for it in another session. Each row says where it belongs.
    fn work(&self, at: usize, session: &mut Client, row: u64) -> bool {
        let (name, before) = (NAMES[at], *self.drops[at].lock().unwrap());
        let said = session.ask(&format!(
            "CREATE TABLE IF NOT EXISTS item (name text, id int); INSERT INTO item VALUES ('{name}', {row})"
        ));
        if !said.ends_with("INSERT 0 1") {
            // Two can make the table at once. The system can lose what the server has said at last.
            let is_there = said == "ERROR 42P07 relation \"item\" already exists";
            assert!(is_there || said.is_empty() || said.ends_with(GONE), "{said}");
            return is_there;
        }
        let Ok(mut other) = self.server.try_connect(name) else { return true };
        let names = other.ask("SELECT DISTINCT name FROM item");
        let rows = other.ask(&format!("SELECT id FROM item WHERE id = {row}"));
        assert!(NAMES.iter().all(|it| *it == name || !names.lines().any(|line| line == *it)), "{name} has {names}");
        if before.0 == 0 && *self.drops[at].lock().unwrap() == before {
            assert_eq!(rows, format!("{row}\nSELECT 1"), "a session was left on a database that is gone");
            self.found.fetch_add(1, Ordering::Relaxed);
        }
        true
    }
}

#[test]
fn a_crowd_never_meets_in_the_wrong_database() {
    let server = Server::start(&place("crowd"));
    // From here on nobody comes to the database without a name by the name `postgres`.
    assert_eq!(server.connect("a").ask(TABLE), "CREATE TABLE");
    assert_eq!(server.connect("postgres").ask("DROP DATABASE a"), "DROP DATABASE");
    let crowd = &Crowd { server, drops: Default::default(), found: AtomicUsize::new(0) };
    let until = Instant::now() + Duration::from_millis(600) * rounds();
    let play = |number: u64| {
        let (mut random, mut row) = (Random(number), number);
        let mut sessions: [Option<Client>; 3] = Default::default();
        while Instant::now() < until {
            let (at, start) = (random.below(3) as usize, Instant::now());
            row += 10;
            match random.below(20) {
                0 => crowd.drop(at, ""),
                1 => crowd.drop(at, " WITH (FORCE)"),
                2..5 => crowd.make(NAMES[at]),
                _ => {
                    // A session goes on until somebody drops its database.
                    let session = sessions[at].take().or_else(|| crowd.server.try_connect(NAMES[at]).ok());
                    sessions[at] = session.and_then(|mut session| crowd.work(at, &mut session, row).then_some(session));
                }
            }
            assert!(start.elapsed() < Duration::from_secs(30), "somebody hangs");
        }
    };
    thread::scope(|scope| (0..10).for_each(|number| drop(scope.spawn(move || play(number)))));
    assert!(crowd.found.load(Ordering::Relaxed) > 0, "nobody could look at a quiet moment");
}
