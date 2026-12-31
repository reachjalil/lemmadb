//! Speaks PostgreSQL's protocol through a socket, as drivers do and as nobody should.
//!
//! What the server answers is compared as short lines of text, such as `D 1|one` for a row. With
//! `POSTGRES=127.0.0.1:5432` the same tests ask a new PostgreSQL 19 without passwords, which is how
//! to check that they expect the right thing: `POSTGRES=.. cargo test --test wire -- --skip lemmadb`.

use lemmadb::Database;
use lemmadb::log::Log;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;
use std::{env, thread};

const NAME: u32 = 19;
const INT4: u32 = 23;
const TEXT: u32 = 25;

/// A server for a new database in memory
fn server() -> SocketAddr {
    if let Ok(address) = env::var("POSTGRES") {
        return address.parse().unwrap();
    }
    serve(Database::memory())
}

fn serve(db: Database) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    thread::spawn(move || lemmadb::wire::serve(&db, listener));
    address
}

struct Client(TcpStream);

impl Client {
    /// A connection on which nothing was said yet
    fn dial(address: SocketAddr) -> Client {
        let stream = TcpStream::connect(address).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        Client(stream)
    }

    fn connect(address: SocketAddr) -> Client {
        let mut client = Client::dial(address);
        client.send(&startup(3 << 16, &["user", "postgres"]));
        client.answers();
        client
    }

    fn send(&mut self, bytes: &[u8]) {
        self.0.write_all(bytes).unwrap();
    }

    fn message(&mut self) -> Option<(u8, Vec<u8>)> {
        let mut head = [0; 5];
        self.0.read_exact(&mut head).ok()?;
        let size = u32::from_be_bytes(head[1..].try_into().unwrap());
        let mut body = vec![0; size as usize - 4];
        self.0.read_exact(&mut body).ok()?;
        Some((head[0], body))
    }

    /// All answers up to ReadyForQuery, or to the end of the connection
    fn answers(&mut self) -> Vec<String> {
        let mut answers = Vec::new();
        while let Some((kind, body)) = self.message() {
            answers.push(show(kind, &body));
            if kind == b'Z' {
                break;
            }
        }
        answers
    }

    fn ask(&mut self, messages: &[Vec<u8>]) -> Vec<String> {
        self.send(&messages.concat());
        self.answers()
    }

    fn query(&mut self, sql: &str) -> Vec<String> {
        self.ask(&[query(sql)])
    }
}

/// One answer as a line. Rows show text, and bytes that aren't text as numbers.
fn show(kind: u8, body: &[u8]) -> String {
    let mut body = Reader(body);
    let name = kind as char;
    let words: Vec<String> = match kind {
        b'T' => (0..body.int16()).map(|_| body.column()).collect(),
        b't' => (0..body.int16()).map(|_| body.int32().to_string()).collect(),
        b'D' => return format!("D {}", (0..body.int16()).map(|_| body.value()).collect::<Vec<_>>().join("|")),
        b'E' | b'N' => {
            let fields = body.fields();
            let field = |letter| fields.iter().find(|field| field.starts_with(letter)).map_or("", |field| &field[1..]);
            let place = if field('P').is_empty() { String::new() } else { format!("@{}", field('P')) };
            // The only routine that drivers know by its name
            let routine = Some(field('R')).filter(|name| *name == "RevalidateCachedQuery").unwrap_or_default();
            // Where PostgreSQL was, which is left out unless it is about a parameter
            let context = if field('W').contains(" parameter $") { format!("[{}]", field('W')) } else { String::new() };
            let words = [field('S'), field('C'), field('M'), &place, routine, &context];
            words.iter().filter(|word| !word.is_empty()).map(|word| word.to_string()).collect()
        }
        b'v' => {
            let version = body.int32();
            let options = (0..body.int32()).map(|_| body.string());
            [format!("{}.{}", version >> 16, version & 0xffff)].into_iter().chain(options).collect()
        }
        b'S' => vec![body.string(), body.string()],
        b'C' => vec![body.string()],
        b'Z' => vec![(body.0[0] as char).to_string()],
        _ => vec![],
    };
    format!("{name} {}", words.join(" ")).trim_end().to_string()
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take(&mut self, count: usize) -> &[u8] {
        let (front, rest) = self.0.split_at(count);
        self.0 = rest;
        front
    }
    fn int16(&mut self) -> i16 {
        i16::from_be_bytes(self.take(2).try_into().unwrap())
    }
    fn int32(&mut self) -> i32 {
        i32::from_be_bytes(self.take(4).try_into().unwrap())
    }
    fn string(&mut self) -> String {
        let end = self.0.iter().position(|byte| *byte == 0).unwrap();
        let text = String::from_utf8(self.take(end).to_vec()).unwrap();
        self.take(1);
        text
    }
    /// `name:type`, and then `:size` or `:format` if they aren't the usual ones
    fn column(&mut self) -> String {
        let name = self.string();
        self.take(6);
        let (kind, _size, most, format) = (self.int32(), self.int16(), self.int32(), self.int16());
        let most = match (kind, most - 4) {
            (_, -5) => String::new(),
            // How many digits, and how many of them are behind the point
            (1231 | 1700, most) => format!("({},{})", most >> 16, most & 0x7ff),
            // Time precision and bit string length use the number as it stands.
            (1083 | 1114 | 1115 | 1183..=1185 | 1266 | 1270 | 1560..=1563, most) => format!("({})", most + 4),
            (_, most) => format!("({most})"),
        };
        format!("{name}:{kind}{most}{}", if format == 1 { ":binary" } else { "" })
    }
    fn value(&mut self) -> String {
        let size = self.int32();
        if size == -1 {
            return "NULL".to_string();
        }
        let bytes = self.take(size as usize);
        if bytes.iter().all(|byte| *byte >= b' ') {
            String::from_utf8_lossy(bytes).into()
        } else {
            format!("{bytes:?}")
        }
    }
    fn fields(&mut self) -> Vec<String> {
        let mut fields = Vec::new();
        while self.0[0] != 0 {
            fields.push(self.string());
        }
        fields
    }
}

// ---- What a client sends

fn message(kind: u8, parts: &[&[u8]]) -> Vec<u8> {
    let body = parts.concat();
    [&[kind], &(body.len() as u32 + 4).to_be_bytes()[..], &body].concat()
}

fn text(text: &str) -> Vec<u8> {
    [text.as_bytes(), &[0]].concat()
}

fn startup(version: u32, settings: &[&str]) -> Vec<u8> {
    let settings: Vec<u8> = settings.iter().flat_map(|word| text(word)).collect();
    message(0, &[&version.to_be_bytes(), &settings, &[0]])[1..].to_vec()
}

fn query(sql: &str) -> Vec<u8> {
    message(b'Q', &[&text(sql)])
}

fn parse(name: &str, sql: &str, types: &[u32]) -> Vec<u8> {
    let types: Vec<u8> = types.iter().flat_map(|oid| oid.to_be_bytes()).collect();
    message(b'P', &[&text(name), &text(sql), &(types.len() as u16 / 4).to_be_bytes(), &types])
}

fn codes(formats: &[u16]) -> Vec<u8> {
    [formats.len() as u16].iter().chain(formats).flat_map(|code| code.to_be_bytes()).collect()
}

fn bind(portal: &str, name: &str, formats: &[u16], params: &[Option<&[u8]>], results: &[u16]) -> Vec<u8> {
    let mut values = Vec::new();
    for param in params {
        values.extend(param.map_or(-1, |bytes| bytes.len() as i32).to_be_bytes());
        values.extend(param.unwrap_or_default());
    }
    let count = (params.len() as u16).to_be_bytes();
    message(b'B', &[&text(portal), &text(name), &codes(formats), &count, &values, &codes(results)])
}

fn describe(kind: u8, name: &str) -> Vec<u8> {
    message(b'D', &[&[kind], &text(name)])
}

fn execute(portal: &str, limit: i32) -> Vec<u8> {
    message(b'E', &[&text(portal), &limit.to_be_bytes()])
}

fn close(kind: u8, name: &str) -> Vec<u8> {
    message(b'C', &[&[kind], &text(name)])
}

fn sync() -> Vec<u8> {
    message(b'S', &[])
}

/// Parse, Bind and Execute without names, all in text
fn run(sql: &str, params: &[&str]) -> Vec<u8> {
    let params: Vec<_> = params.iter().map(|param| Some(param.as_bytes())).collect();
    [parse("", sql, &[]), bind("", "", &[], &params, &[]), execute("", 0)].concat()
}

// ---- Startup

#[test]
fn a_client_is_welcomed() {
    let mut client = Client::dial(server());
    client.send(&startup(3 << 16, &["user", "postgres", "database", "postgres", "client_encoding", "'utf-8'"]));
    let answers = client.answers();
    assert_eq!(answers[0], "R");
    for setting in [
        "S server_encoding UTF8",
        "S client_encoding UTF8",
        "S DateStyle ISO, MDY",
        "S IntervalStyle postgres",
        "S integer_datetimes on",
        "S standard_conforming_strings on",
        "S session_authorization postgres",
        "S in_hot_standby off",
        "S default_transaction_read_only off",
        "S application_name",
        "S search_path \"$user\", public",
    ] {
        assert!(answers.iter().any(|answer| answer == setting), "{setting} is not in {answers:?}");
    }
    assert!(answers.iter().any(|answer| answer.starts_with("S server_version 19.")));
    assert_eq!(answers[answers.len() - 2..], ["K", "Z I"]);
}

#[test]
fn a_client_can_bring_its_settings() {
    let mut client = Client::dial(server());
    let settings = ["datestyle", "iso, dmy", "TimeZone", "GMT", "application_name", "it's \"me\""];
    client.send(&startup(3 << 16, &[&["user", "postgres"], &settings[..]].concat()));
    let answers = client.answers();
    assert!(answers.contains(&"S DateStyle ISO, DMY".to_string()), "{answers:?}");
    assert!(answers.contains(&"S TimeZone GMT".to_string()), "{answers:?}");
    assert_eq!(client.query("SHOW application_name")[1], "D it's \"me\"");
    // It goes back to what the client brought.
    assert_eq!(
        client.query("SET application_name = 'x'; RESET application_name; SHOW application_name")[3],
        "D it's \"me\""
    );
}

/// Nobody but the client knows a name with a dot in it.
#[test]
fn a_client_can_bring_settings_of_its_own() {
    let mut client = Client::dial(server());
    client.send(&startup(3 << 16, &["user", "postgres", "options", "-c shop.customer=7", "shop.town", "Riga"]));
    client.answers();
    let mut shown = |sql: &str| {
        client.query(sql);
        client.query("SELECT current_setting('shop.customer'), current_setting('shop.town')")[1].clone()
    };
    assert_eq!(shown(""), "D 7|Riga");
    assert_eq!(shown("BEGIN; SET LOCAL shop.customer = 8; SET shop.town = 'Oslo'"), "D 8|Oslo");
    assert_eq!(shown("COMMIT"), "D 7|Oslo");
    assert_eq!(shown("SET shop.customer = 9"), "D 9|Oslo");
    assert_eq!(shown("RESET ALL"), "D 7|Riga");
    let all = client.query("SHOW ALL");
    assert!(all.len() > 9 && !all.iter().any(|row| row.contains("shop.")), "{all:?}");
}

#[test]
fn a_client_can_bring_its_time_zone() {
    let address = server();
    let connect = |name: &str, value: &str| {
        let mut client = Client::dial(address);
        client.send(&startup(3 << 16, &["user", "postgres", name, value]));
        (client.answers(), client)
    };
    let (answers, mut client) = connect("TimeZone", "europe/berlin");
    assert!(answers.contains(&"S TimeZone Europe/Berlin".to_string()), "{answers:?}");
    let time = "SELECT '2024-07-01 10:00:00+00'::timestamptz AS at";
    let columns = "T at:1184";
    // Each answer of several has the zone that held for its statement.
    assert_eq!(
        client.query(&format!("{time}; SET TIME ZONE -3; {time}; RESET timezone")),
        [
            columns,
            "D 2024-07-01 12:00:00+02",
            "C SELECT 1",
            "C SET",
            columns,
            "D 2024-07-01 07:00:00-03",
            "C SELECT 1",
            "C RESET",
            "Z I"
        ]
    );
    assert_eq!(client.query("SET TIME ZONE 'asia/tokyo'"), ["C SET", "S TimeZone Asia/Tokyo", "Z I"]);
    // One that isn't there ends the start, and nobody gets UTC instead of it.
    let wrong = "E FATAL 22023 invalid value for parameter \"TimeZone\": \"Mars/Base\"";
    assert_eq!(connect("TimeZone", "Mars/Base").0.last().unwrap(), wrong);
    assert_eq!(connect("options", "-c TimeZone=Mars/Base").0.last().unwrap(), wrong);
}

/// Connection strings have these as `options=-c%20statement_timeout%3D5s`.
#[test]
fn a_client_can_bring_options_of_the_command_line() {
    let address = server();
    let connect = |options: &str, more: &[&str]| {
        let mut client = Client::dial(address);
        client.send(&startup(3 << 16, &[&["user", "postgres", "options", options], more].concat()));
        (client.answers(), client)
    };
    let options = "  -c statement_timeout=5s -cdatestyle=iso,\\ dmy --lock-timeout=7s\t-c application_name=a\\\\b=c ";
    let (answers, mut client) = connect(options, &[]);
    assert!(answers.contains(&"S DateStyle ISO, DMY".to_string()), "{answers:?}");
    for (name, value) in [("statement_timeout", "5s"), ("lock_timeout", "7s"), ("application_name", "a\\b=c")] {
        assert_eq!(client.query(&format!("SHOW {name}"))[1], format!("D {value}"));
    }
    client.query("SET statement_timeout = 1; RESET ALL");
    assert_eq!(client.query("SHOW statement_timeout")[1], "D 5s");
    let (answers, mut client) = connect("-c default_transaction_read_only=on -c transaction_read_only=off", &[]);
    assert!(answers.contains(&"S default_transaction_read_only on".to_string()), "{answers:?}");
    assert_eq!(client.query("SHOW transaction_read_only")[1], "D on");
    // A setting with a place of its own goes before those.
    let (_, mut client) = connect("-c application_name=a", &["application_name", "b"]);
    assert_eq!(client.query("SHOW application_name")[1], "D b");
    for (options, expected) in [
        ("-c nothing=1", "42704 unrecognized configuration parameter \"nothing\""),
        ("-c lock_timeout=x", "22023 invalid value for parameter \"lock_timeout\": \"x\""),
        ("-c lock_timeout", "42601 -c lock_timeout requires a value"),
        ("--lock-timeout", "42601 --lock-timeout requires a value"),
        ("-c server_version=1", "55P02 parameter \"server_version\" cannot be changed"),
        ("-c transaction_isolation=x", "22023 invalid value for parameter \"transaction_isolation\": \"x\""),
    ] {
        // PostgreSQL has said by then that it asks for no password.
        assert_eq!(connect(options, &[]).0.last().unwrap(), &format!("E FATAL {expected}"));
    }
}

/// Drivers go by some settings, such as how a date is written.
#[test]
fn a_client_hears_of_each_setting_that_changes() {
    let mut client = Client::connect(server());
    // PostgreSQL gives several of them in no order that it promises.
    let mut query = |sql: &str| {
        let mut answers = client.query(sql);
        let is_news = |answer: &String| answer.starts_with("S ");
        let end = answers.len() - 1;
        let start = answers[..end].iter().position(is_news).unwrap_or(end);
        assert!(answers[start..end].iter().all(is_news), "they come last: {answers:?}");
        answers[start..end].sort();
        answers[start..].join(", ")
    };
    assert_eq!(query("SELECT 1"), "Z I");
    assert_eq!(query("SET application_name = 'one'"), "S application_name one, Z I");
    assert_eq!(query("SET application_name = 'one'"), "Z I");
    assert_eq!(query("SET application_name = 'two'; SET application_name = 'one'"), "Z I");
    assert_eq!(
        query("SET datestyle = 'iso, dmy'; SET search_path = public"),
        "S DateStyle ISO, DMY, S search_path public, Z I"
    );
    // Not everything is worth a word.
    assert_eq!(query("SET lock_timeout = 5"), "Z I");
    assert_eq!(query("RESET datestyle"), "S DateStyle ISO, MDY, Z I");
    let reads = "SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY";
    assert_eq!(query(reads), "S default_transaction_read_only on, Z I");
    // Not that of the transaction itself, which says nothing about the next one.
    assert_eq!(query("BEGIN READ WRITE; SET TRANSACTION READ ONLY; COMMIT"), "Z I");
    assert_eq!(query("SET default_transaction_read_only = 0"), "S default_transaction_read_only off, Z I");
    assert_eq!(query("RESET ALL"), "S application_name, S search_path \"$user\", public, Z I");
    // A rollback takes a change back, and so does an error.
    assert_eq!(query("BEGIN; SET application_name = 'three'"), "S application_name three, Z T");
    assert_eq!(query("ROLLBACK"), "S application_name, Z I");
    assert_eq!(query("BEGIN; SET application_name = 'three'"), "S application_name three, Z T");
    assert_eq!(query("SELECT 1 / 0"), "S application_name, Z E");
    assert_eq!(query("ROLLBACK"), "Z I");
    // Behind a savepoint they take back only what came after it.
    assert_eq!(query("BEGIN; SET application_name = 'a'; SAVEPOINT a"), "S application_name a, Z T");
    assert_eq!(query("SET application_name = 'b'; SAVEPOINT b"), "S application_name b, Z T");
    assert_eq!(query("SET application_name = 'c'"), "S application_name c, Z T");
    assert_eq!(query("SELECT 1 / 0"), "S application_name b, Z E");
    assert_eq!(query("ROLLBACK TO b"), "Z T");
    assert_eq!(query("ROLLBACK TO a"), "S application_name a, Z T");
    assert_eq!(query("ROLLBACK"), "S application_name, Z I");
    assert_eq!(query("SET application_name = 'four'; SELECT 1 / 0"), "Z I");
    // What is set only for the transaction is over with it.
    assert_eq!(query("BEGIN; SET LOCAL application_name = 'a'"), "S application_name a, Z T");
    assert_eq!(query("COMMIT"), "S application_name, Z I");
    assert_eq!(
        query("BEGIN; SET application_name = 'b'; SET LOCAL application_name = 'c'"),
        "S application_name c, Z T"
    );
    assert_eq!(query("COMMIT"), "S application_name b, Z I");
    assert_eq!(query("BEGIN; SELECT set_config('application_name', 'd', true)"), "S application_name d, Z T");
    assert_eq!(query("ROLLBACK"), "S application_name b, Z I");
    assert_eq!(query("SET LOCAL application_name = 'e'"), "Z I");
    assert_eq!(query("SET LOCAL application_name = 'e'; SHOW application_name"), "Z I");
    // The name of a program goes to terminals, so it has no other characters than these.
    assert_eq!(query("SET application_name = 'é\n~'"), "S application_name \\xc3\\xa9\\x0a~, Z I");
}

#[test]
fn a_client_hears_of_a_change_with_the_sync() {
    let mut client = Client::connect(server());
    let set = [run("SET application_name = 'one'", &[]), run("SELECT 1", &[]), sync()];
    assert_eq!(client.ask(&set), ["1", "2", "C SET", "1", "2", "D 1", "C SELECT 1", "S application_name one", "Z I"]);
}

/// Without BEGIN, all up to the next Sync is one transaction.
#[test]
fn a_setting_can_last_as_long_as_a_pipeline() {
    let mut client = Client::connect(server());
    let set = run("SELECT set_config($1, $2, true)", &["shop.customer", "7"]);
    let show = run("SELECT current_setting('shop.customer', true)", &[]);
    let shown = |value: &str| ["1", "2", &format!("D {value}"), "C SELECT 1"].map(String::from);
    let end = ["Z I".to_string()];
    assert_eq!(client.ask(&[show.clone(), sync()]), [&shown("NULL")[..], &end].concat());
    assert_eq!(client.ask(&[set, show.clone(), sync()]), [&shown("7")[..], &shown("7"), &end].concat());
    assert_eq!(client.ask(&[show.clone(), sync()]), [&shown("")[..], &end].concat());
    // The first statement can't know yet that others follow.
    let set = run("SET LOCAL shop.customer = 8", &[]);
    let warning = "N WARNING 25P01 SET LOCAL can only be used in transaction blocks";
    assert_eq!(
        client.ask(&[set.clone(), show.clone(), sync()]),
        [&["1", "2", warning, "C SET"].map(String::from)[..], &shown("8"), &end].concat()
    );
    assert_eq!(client.ask(&[show.clone(), set, sync()])[4..], ["1", "2", "C SET", "Z I"]);
    assert_eq!(client.ask(&[show, sync()]), [&shown("")[..], &end].concat());
}

#[test]
fn a_user_and_a_database_have_the_names_that_the_client_gives() {
    let mut client = Client::connect(server());
    let names = "SELECT current_user, session_user, current_database(), current_catalog";
    assert_eq!(client.query(names)[1], "D postgres|postgres|postgres|postgres");
    assert_eq!(client.query("SHOW session_authorization")[1], "D postgres");
}

#[test]
fn lemmadb_takes_any_user_and_any_database() {
    let address = server();
    for (settings, expected) in [
        (&["user", "me"][..], "D me|me"),
        (&["user", "me", "database", ""], "D me|me"),
        (&["user", "me", "database", "Shop"], "D me|Shop"),
    ] {
        let mut client = Client::dial(address);
        client.send(&startup(3 << 16, settings));
        client.answers();
        assert_eq!(client.query("SELECT current_user, current_database()")[1], expected);
        assert_eq!(client.query("SET ROLE me; SET SESSION AUTHORIZATION 'me'"), ["C SET", "C SET", "Z I"]);
        assert_eq!(client.query("SET ROLE postgres")[0], "E ERROR 22023 role \"postgres\" does not exist");
    }
}

#[test]
fn lemmadb_declines_encryption() {
    let mut client = Client::dial(server());
    for request in [80_877_103u32, 80_877_104] {
        client.send(&[8u32.to_be_bytes(), request.to_be_bytes()].concat());
        let mut answer = [0];
        client.0.read_exact(&mut answer).unwrap();
        assert_eq!(answer, *b"N");
    }
    client.send(&startup(3 << 16, &["user", "postgres"]));
    assert_eq!(client.answers().last().unwrap(), "Z I");
}

#[test]
fn newer_versions_are_negotiated() {
    let address = server();
    for (version, options, expected) in [
        (3 << 16, &[][..], "R"),
        (3 << 16 | 2, &[], "R"),
        (3 << 16 | 9999, &[], "v 3.2"),
        (3 << 16 | 9999, &["_pq_.more", "1"], "v 3.2 _pq_.more"),
        (3 << 16, &["_pq_.more", "1"], "v 3.0 _pq_.more"),
    ] {
        let mut client = Client::dial(address);
        client.send(&startup(version, &[&["user", "postgres"], options].concat()));
        let answers = client.answers();
        assert_eq!(answers[0], expected);
        assert_eq!(answers.last().unwrap(), "Z I");
    }
}

#[test]
fn wrong_startups_are_refused() {
    let address = server();
    for (message, expected) in [
        (startup(3 << 16, &[]), "E FATAL 28000 no PostgreSQL user name specified in startup packet"),
        (
            startup(4 << 16, &["user", "postgres"]),
            "E FATAL 0A000 unsupported frontend protocol 4.0: server supports 3.0 to 3.2",
        ),
    ] {
        let mut client = Client::dial(address);
        client.send(&message);
        assert_eq!(client.answers(), [expected]);
    }
    // A request to cancel for nobody, a length that no first message has, and someone who speaks HTTP
    let cancel = [16u32, 80_877_102, 1, 0].iter().flat_map(|word| word.to_be_bytes()).collect();
    for bytes in [cancel, vec![0, 0, 0, 1], b"GET / HTTP/1.1\r\n\r\n".to_vec()] {
        let mut client = Client::dial(address);
        client.send(&bytes);
        assert!(client.answers().is_empty());
    }
}

/// `psql` asks for this in a terminal with the locale C, as in a plain container.
#[test]
fn sql_ascii_is_taken_and_converts_nothing() {
    let mut client = Client::dial(server());
    client.send(&startup(3 << 16, &["user", "postgres", "client_encoding", "SQL_ASCII"]));
    let answers = client.answers();
    assert!(answers.contains(&"S client_encoding SQL_ASCII".to_string()), "{answers:?}");
    assert_eq!(client.query("SELECT 'é', length('é')")[1], "D é|1");
    let wrong = "E ERROR 22021 invalid byte sequence for encoding \"UTF8\": 0xff";
    assert_eq!(client.ask(&[message(b'Q', &[b"SELECT '\xff'\0"])]), [wrong, "Z I"]);
    let shown = |client: &mut Client, sql: &str| client.query(sql).into_iter().find(|answer| answer.starts_with("D "));
    assert_eq!(shown(&mut client, "SET client_encoding = 'utf-8'; SHOW client_encoding").unwrap(), "D UTF8");
    assert_eq!(shown(&mut client, "SET client_encoding = 'UNICODE'; SHOW client_encoding").unwrap(), "D UNICODE");
    assert_eq!(shown(&mut client, "SET NAMES 'sql-ascii'; SHOW client_encoding").unwrap(), "D SQL_ASCII");
    assert_eq!(
        shown(&mut client, "SET NAMES 'utf8'; RESET client_encoding; SHOW client_encoding").unwrap(),
        "D SQL_ASCII"
    );
}

#[test]
fn lemmadb_takes_no_other_encoding() {
    let address = server();
    let mut client = Client::dial(address);
    client.send(&startup(3 << 16, &["user", "postgres", "client_encoding", "LATIN1"]));
    assert_eq!(client.answers(), ["E FATAL 0A000 client_encoding \"LATIN1\" is not supported by LemmaDB yet"]);
    let mut client = Client::connect(address);
    let refused = "E ERROR 0A000 client_encoding \"LATIN1\" is not supported by LemmaDB yet";
    assert_eq!(client.query("SET client_encoding = 'LATIN1'"), [refused, "Z I"]);
}

#[test]
fn lemmadb_has_room_for_100_clients() {
    let address = server();
    let mut clients: Vec<Client> = (0..100).map(|_| Client::connect(address)).collect();
    let mut late = Client::dial(address);
    late.send(&startup(3 << 16, &["user", "postgres"]));
    assert_eq!(late.answers(), ["E FATAL 53300 sorry, too many clients already"]);
    assert_eq!(clients[99].query("SELECT 1"), ["T ?column?:23", "D 1", "C SELECT 1", "Z I"]);
    clients.truncate(50);
    // The server hears of a closed connection a little later.
    let is_in = (0..200).any(|_| {
        thread::sleep(Duration::from_millis(10));
        let mut client = Client::dial(address);
        client.send(&startup(3 << 16, &["user", "postgres"]));
        client.answers().last().is_some_and(|answer| answer == "Z I")
    });
    assert!(is_in);
}

/// Such an error can also be a moment without memory, and it is no reason to leave those who are connected.
#[test]
fn lemmadb_goes_on_after_an_accept_that_fails() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let same = listener.try_clone().unwrap();
    // Now `accept` fails whenever nobody is there.
    listener.set_nonblocking(true).unwrap();
    let server = thread::spawn(move || lemmadb::wire::serve(&Database::memory(), listener));
    thread::sleep(Duration::from_millis(100));
    assert!(!server.is_finished());
    same.set_nonblocking(false).unwrap();
    assert_eq!(Client::connect(address).query("SELECT 1"), ["T ?column?:23", "D 1", "C SELECT 1", "Z I"]);
}

// ---- Simple queries

#[test]
fn a_query_can_have_several_statements() {
    let mut client = Client::connect(server());
    assert_eq!(client.query("CREATE TABLE simple (id int PRIMARY KEY, name varchar(5))"), ["C CREATE TABLE", "Z I"]);
    assert_eq!(
        client.query("INSERT INTO simple VALUES (1, 'one'), (2, NULL); SELECT * FROM simple ORDER BY id"),
        ["C INSERT 0 2", "T id:23 name:1043(5)", "D 1|one", "D 2|NULL", "C SELECT 2", "Z I"]
    );
    assert_eq!(client.query(""), ["I", "Z I"]);
    assert_eq!(client.query(" ; -- nothing"), ["I", "Z I"]);
    assert_eq!(
        client.query("CREATE TABLE IF NOT EXISTS simple (id int)"),
        ["N NOTICE 42P07 relation \"simple\" already exists, skipping", "C CREATE TABLE", "Z I"]
    );
}

#[test]
fn an_error_ends_the_query_and_says_where() {
    let mut client = Client::connect(server());
    client.query("CREATE TABLE wrong (id int)");
    // The place counts characters and not bytes. The first insert is undone with the rest.
    assert_eq!(
        client.query("INSERT INTO wrong VALUES (1); SELECT 'äöü', nothing FROM wrong; SELECT 2"),
        ["C INSERT 0 1", "E ERROR 42703 column \"nothing\" does not exist @45", "Z I"]
    );
    assert_eq!(client.query("SELECT id FROM wrong"), ["T id:23", "C SELECT 0", "Z I"]);
    assert_eq!(
        client.ask(&[message(b'Q', &[b"SELECT '\xff'\0"])]),
        ["E ERROR 22021 invalid byte sequence for encoding \"UTF8\": 0xff", "Z I"]
    );
    assert_eq!(client.ask(&[message(b'Q', &[b"SELECT 1"])]), ["E ERROR 08P01 invalid string in message", "Z I"]);
    assert_eq!(client.ask(&[message(b'Q', &[b"SELECT 1\0more"])]), ["E ERROR 08P01 invalid message format", "Z I"]);
}

/// By these fields a program tells "this address is taken" from "this id is taken", without reading the message.
#[test]
fn an_error_about_a_row_has_the_names_in_fields_of_their_own() {
    let mut client = Client::connect(server());
    client.query("CREATE TABLE person (id int PRIMARY KEY, mail text UNIQUE, age int NOT NULL, CHECK (age > 0))");
    client.query("INSERT INTO person VALUES (1, 'a', 1), (2, 'b', 1)");
    for (sql, expected) in [
        ("INSERT INTO person VALUES (1, 'c', 1)", "s:public t:person n:person_pkey"),
        ("UPDATE person SET mail = 'a' WHERE id = 2", "s:public t:person n:person_mail_key"),
        ("INSERT INTO person VALUES (3, 'c', NULL)", "s:public t:person c:age"),
        ("UPDATE person SET age = 0", "s:public t:person n:person_age_check"),
        ("CREATE UNIQUE INDEX one_age ON person (age)", "s:public t:person n:one_age"),
        ("INSERT INTO person VALUES (1 / 0, 'c', 1)", ""),
    ] {
        for messages in [query(sql), [run(sql, &[]), sync()].concat()] {
            client.send(&messages);
            let error = loop {
                let (kind, body) = client.message().unwrap();
                if kind == b'E' {
                    break Reader(&body).fields();
                }
            };
            let names = error.iter().filter(|field| "stcdn".contains(&field[..1]));
            let names: Vec<String> = names.map(|field| format!("{}:{}", &field[..1], &field[1..])).collect();
            assert_eq!(names.join(" "), expected, "{sql}");
            assert_eq!(client.answers(), ["Z I"]);
        }
    }
}

#[test]
fn each_statement_has_its_tag() {
    let mut client = Client::connect(server());
    for (sql, tag) in [
        ("CREATE TABLE tags (a int)", "CREATE TABLE"),
        ("CREATE UNIQUE INDEX tags_a ON tags (a)", "CREATE INDEX"),
        ("INSERT INTO tags VALUES (1), (2)", "INSERT 0 2"),
        ("UPDATE tags SET a = 3 WHERE a = 1", "UPDATE 1"),
        ("DELETE FROM tags", "DELETE 2"),
        ("DROP INDEX tags_a", "DROP INDEX"),
        ("VACUUM tags", "VACUUM"),
        ("DROP TABLE tags", "DROP TABLE"),
        ("SET lock_timeout = '1s'", "SET"),
        ("SET lock_timeout TO DEFAULT", "SET"),
        ("SET TIME ZONE DEFAULT", "SET"),
        ("RESET lock_timeout", "RESET"),
        ("RESET ALL", "RESET"),
    ] {
        assert_eq!(client.query(sql), [format!("C {tag}"), "Z I".to_string()], "{sql}");
    }
    for (begin, tag, end, ended) in [
        ("BEGIN WORK", "BEGIN", "END", "COMMIT"),
        ("BEGIN TRANSACTION", "BEGIN", "ABORT", "ROLLBACK"),
        ("START TRANSACTION", "START TRANSACTION", "COMMIT WORK", "COMMIT"),
        ("START TRANSACTION READ WRITE", "START TRANSACTION", "ROLLBACK", "ROLLBACK"),
        ("BEGIN READ ONLY NOT DEFERRABLE", "BEGIN", "COMMIT", "COMMIT"),
    ] {
        assert_eq!(client.query(begin), [format!("C {tag}"), "Z T".to_string()], "{begin}");
        assert_eq!(client.query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ"), ["C SET", "Z T"]);
        assert_eq!(client.query(end), [format!("C {ended}"), "Z I".to_string()], "{end}");
    }
    client.query("BEGIN");
    assert_eq!(client.query("SAVEPOINT a"), ["C SAVEPOINT", "Z T"]);
    // Some tools send these two in one text.
    assert_eq!(client.query("ROLLBACK TO SAVEPOINT a;RELEASE SAVEPOINT a"), ["C ROLLBACK", "C RELEASE", "Z T"]);
}

#[test]
fn ready_for_query_says_how_the_transaction_is() {
    let mut client = Client::connect(server());
    assert_eq!(client.query("BEGIN"), ["C BEGIN", "Z T"]);
    assert_eq!(client.query("SELECT 1 / 0"), ["E ERROR 22012 division by zero", "Z E"]);
    assert_eq!(
        client.query("SELECT 1"),
        ["E ERROR 25P02 current transaction is aborted, commands ignored until end of transaction block", "Z E"]
    );
    assert_eq!(client.query("COMMIT"), ["C ROLLBACK", "Z I"]);
    assert_eq!(client.query("ROLLBACK"), ["N WARNING 25P01 there is no transaction in progress", "C ROLLBACK", "Z I"]);
    client.query("BEGIN; SAVEPOINT a");
    assert_eq!(client.query("nonsense")[1..], ["Z E"]);
    let gone = "E ERROR 3B001 savepoint \"b\" does not exist";
    assert_eq!(client.query("ROLLBACK TO b"), [gone, "Z E"]);
    assert_eq!(client.query("ROLLBACK TO a"), ["C ROLLBACK", "Z T"]);
    assert_eq!(client.query("ROLLBACK TO b"), [gone, "Z E"]);
    assert_eq!(client.query("ROLLBACK TO a; COMMIT"), ["C ROLLBACK", "C COMMIT", "Z I"]);
    // A BEGIN that fails begins nothing.
    let late = "E ERROR 25001 SET TRANSACTION ISOLATION LEVEL must be called before any query";
    assert_eq!(client.query("SELECT 1; BEGIN ISOLATION LEVEL REPEATABLE READ")[3..], [late, "Z I"]);
    client.query("BEGIN; SELECT 1");
    let twice = "N WARNING 25001 there is already a transaction in progress";
    assert_eq!(client.query("BEGIN"), [twice, "C BEGIN", "Z T"]);
    assert_eq!(client.ask(&[run("BEGIN", &[]), sync()]), ["1", "2", twice, "C BEGIN", "Z T"]);
    assert_eq!(client.query("BEGIN ISOLATION LEVEL REPEATABLE READ"), [twice, late, "Z E"]);
}

/// A driver hears it before the first answer, so it never takes such a statement for one that has begun.
#[test]
fn a_failed_transaction_binds_only_its_end() {
    let mut client = Client::connect(server());
    let failed = "E ERROR 25P02 current transaction is aborted, commands ignored until end of transaction block";
    let row = "SELECT $1::int";
    let no_row = "SET lock_timeout = 0";
    let prepared =
        [("row", row), ("no_row", no_row), ("empty", ""), ("end", "COMMIT")].map(|(name, sql)| parse(name, sql, &[]));
    client.ask(&[prepared.concat(), sync()]);
    client.query("BEGIN");
    let open = [bind("open", "row", &[], &[Some(b"1")], &[]), sync()];
    assert_eq!(client.ask(&open), ["2", "Z T"]);
    client.query("SELECT 1 / 0");
    for (name, params) in [("row", &[Some(&b"no number"[..])][..]), ("no_row", &[]), ("empty", &[])] {
        assert_eq!(client.ask(&[bind("", name, &[], params, &[]), execute("", 0), sync()]), [failed, "Z E"], "{name}");
    }
    for (kind, name) in [(b'S', "row"), (b'P', "open")] {
        assert_eq!(client.ask(&[describe(kind, name), sync()]), [failed, "Z E"], "{name}");
    }
    assert_eq!(client.ask(&[execute("open", 0), sync()]), [failed, "Z E"]);
    // What gives no rows, and what can be read without a table, can still be asked for.
    assert_eq!(client.ask(&[describe(b'S', "no_row"), describe(b'S', "end"), sync()]), ["t", "n", "t", "n", "Z E"]);
    assert_eq!(client.ask(&[parse("", "", &[]), parse("", row, &[]), sync()]), ["1", failed, "Z E"]);
    assert_eq!(client.ask(&[bind("", "end", &[], &[], &[]), execute("", 0), sync()]), ["2", "C ROLLBACK", "Z I"]);
    assert_eq!(client.ask(&open), ["2", "Z I"]);
}

/// Many drivers prepare every statement, also those that only say how the transaction should be.
#[test]
fn a_prepared_statement_can_set_the_isolation_level() {
    let mut client = Client::connect(server());
    let level = "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ";
    for before in ["BEGIN", "SET lock_timeout = 5000", "SHOW lock_timeout"] {
        client.query("BEGIN");
        client.ask(&[run(before, &[]), sync()]);
        assert_eq!(client.ask(&[run(level, &[]), sync()]), ["1", "2", "C SET", "Z T"], "{before}");
        assert_eq!(client.query("SHOW transaction_isolation")[1], "D repeatable read");
        client.query("ROLLBACK");
    }
    // Only a query takes its snapshot as soon as it is prepared.
    for (sql, is_query) in
        [("SELECT 1", true), ("EXPLAIN SELECT 1", true), ("CREATE TABLE levels (a int)", false), ("VACUUM", false)]
    {
        client.query("BEGIN");
        assert_eq!(client.ask(&[parse("", sql, &[]), sync()]), ["1", "Z T"]);
        let late = "E ERROR 25001 SET TRANSACTION ISOLATION LEVEL must be called before any query";
        assert_eq!(client.query(level)[0], if is_query { late } else { "C SET" }, "{sql}");
        client.query("ROLLBACK");
    }
}

/// Pools prepare a statement in one transaction and run it in others, so it may only fail where it runs.
#[test]
fn a_statement_that_writes_can_be_prepared_where_it_cannot_run() {
    let mut client = Client::connect(server());
    client.query("CREATE TABLE prepared_reads (id int)");
    client.query("BEGIN READ ONLY");
    let insert = "INSERT INTO prepared_reads VALUES ($1) RETURNING id";
    let answers = client.ask(&[parse("add", insert, &[23]), describe(b'S', "add"), sync()]);
    assert_eq!(answers, ["1", "t 23", "T id:23", "Z T"]);
    let add = [bind("", "add", &[], &[Some(b"1")], &[]), execute("", 0), sync()];
    let refused = "E ERROR 25006 cannot execute INSERT in a read-only transaction";
    assert_eq!(client.ask(&add), ["2", refused, "Z E"]);
    client.query("ROLLBACK");
    assert_eq!(client.ask(&add), ["2", "D 1", "C INSERT 0 1", "Z I"]);
    client.query("DROP TABLE prepared_reads");
}

#[test]
fn deallocate_takes_a_snapshot_only_when_executed() {
    let mut client = Client::connect(server());
    let level = "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ";
    let late = "E ERROR 25001 SET TRANSACTION ISOLATION LEVEL must be called before any query";
    client.query("BEGIN");
    let bound = [parse("", "DEALLOCATE ALL", &[]), bind("", "", &[], &[], &[]), sync()];
    assert_eq!(client.ask(&bound), ["1", "2", "Z T"]);
    assert_eq!(client.query(level), ["C SET", "Z T"]);
    client.query("ROLLBACK");

    client.query("BEGIN");
    assert_eq!(client.ask(&[run("DEALLOCATE ALL", &[]), sync()]), ["1", "2", "C DEALLOCATE ALL", "Z T"]);
    assert_eq!(client.ask(&[run(level, &[]), sync()]), ["1", "2", late, "Z E"]);
    assert_eq!(client.query("ROLLBACK"), ["C ROLLBACK", "Z I"]);

    client.query("PREPARE one AS SELECT 1");
    client.query("BEGIN");
    assert_eq!(client.query("DEALLOCATE one"), ["C DEALLOCATE", "Z T"]);
    assert_eq!(client.query(level), [late, "Z E"]);
    client.query("ROLLBACK");
}

#[test]
fn repeatable_read_keeps_the_snapshot_of_deallocate() {
    let address = server();
    let mut reader = Client::connect(address);
    let mut writer = Client::connect(address);
    writer.query("CREATE TABLE after_deallocate (id int)");
    reader.query("BEGIN ISOLATION LEVEL REPEATABLE READ");
    assert_eq!(reader.query("DEALLOCATE ALL"), ["C DEALLOCATE ALL", "Z T"]);
    assert_eq!(writer.query("INSERT INTO after_deallocate VALUES (1)"), ["C INSERT 0 1", "Z I"]);
    let count = "SELECT count(*) FROM after_deallocate";
    assert_eq!(reader.query(count)[1], "D 0");
    reader.query("COMMIT");
    assert_eq!(reader.query(count)[1], "D 1");
    writer.query("DROP TABLE after_deallocate");
}

#[test]
fn a_client_that_leaves_gives_up_its_transaction() {
    let address = server();
    let mut leaver = Client::connect(address);
    leaver.query("CREATE TABLE left_behind (id int PRIMARY KEY)");
    leaver.query("BEGIN; INSERT INTO left_behind VALUES (1)");
    let mut other = Client::connect(address);
    // This waits for the first transaction, and goes on once its client is gone.
    other.send(&query("INSERT INTO left_behind VALUES (1)"));
    thread::sleep(Duration::from_millis(50));
    drop(leaver);
    assert_eq!(other.answers(), ["C INSERT 0 1", "Z I"]);
}

/// A client that is gone before all of its Sync has come in has not asked for the commit.
#[test]
fn only_a_whole_sync_commits() {
    let address = server();
    let mut client = Client::connect(address);
    client.query("CREATE TABLE unasked (id int PRIMARY KEY)");
    let insert = run("INSERT INTO unasked VALUES (1)", &[]);
    for end in 0..5 {
        let mut leaver = Client::connect(address);
        leaver.send(&[&insert, &sync()[..end]].concat());
        leaver.0.shutdown(Shutdown::Write).unwrap();
        leaver.answers();
    }
    // This one has a byte too many, so who knows what it was meant to be.
    let wrong = "E ERROR 08P01 invalid message format";
    let answers = client.ask(&[insert, message(b'S', &[b"?"])]);
    assert_eq!(answers, ["1", "2", "C INSERT 0 1", wrong, "Z I"]);
    assert_eq!(client.query("SELECT id FROM unasked"), ["T id:23", "C SELECT 0", "Z I"]);
}

// ---- Statements that are stopped

/// A client, and what it sends on another connection to cancel its statement
fn cancelable(address: SocketAddr) -> (Client, Vec<u8>) {
    let mut client = Client::dial(address);
    client.send(&startup(3 << 16, &["user", "postgres"]));
    let mut request = Vec::new();
    loop {
        match client.message().unwrap() {
            (b'K', key) => request = [&16u32.to_be_bytes(), &80_877_102u32.to_be_bytes(), &key[..]].concat(),
            (b'Z', _) => return (client, request),
            _ => {}
        }
    }
}

/// Sends a request to cancel, and returns when the server has done what it does with it.
fn cancel(address: SocketAddr, request: &[u8]) {
    let mut client = Client::dial(address);
    client.send(request);
    assert!(client.answers().is_empty());
}

const CANCELED: [&str; 2] = ["E ERROR 57014 canceling statement due to user request", "Z I"];

/// The answers to a statement that this cancels. A request does nothing if the server hasn't begun with the statement
/// yet, and nobody can say how long that takes. So one goes out after the other until the answers are there.
fn canceled(client: &mut Client, address: SocketAddr, request: &[u8]) -> Vec<String> {
    let (answered, wait) = channel::<()>();
    thread::scope(|scope| {
        scope.spawn(move || {
            while wait.recv_timeout(Duration::from_millis(50)) == Err(RecvTimeoutError::Timeout) {
                cancel(address, request);
            }
        });
        let answers = client.answers();
        drop(answered);
        answers
    })
}

#[test]
fn a_statement_can_be_canceled() {
    let address = server();
    let (mut client, request) = cancelable(address);
    // The session knows the number that its client has for it.
    let number = u32::from_be_bytes(request[8..12].try_into().unwrap());
    assert_eq!(client.query("SELECT pg_backend_pid()")[1], format!("D {number}"));
    // Too early, so it does nothing
    cancel(address, &request);
    thread::sleep(Duration::from_millis(50));
    assert_eq!(client.query("SELECT 1"), ["T ?column?:23", "D 1", "C SELECT 1", "Z I"]);
    let (a, b) = ("generate_series(1, 9000) a", "generate_series(1, 9000) b WHERE a > b + 9000");
    for long in [
        format!("SELECT count(*) FROM {a}, {b}"),
        format!("SELECT count(*) FROM {a} WHERE EXISTS (SELECT 1 FROM {b})"),
        format!("SELECT count(*) FROM {a}, unnest(array_fill(a, ARRAY[9000])) b WHERE a > b"),
        "WITH RECURSIVE x AS (SELECT 1 UNION ALL SELECT 1 FROM x) SELECT count(*) FROM x".to_string(),
    ] {
        client.send(&query(&long));
        // PostgreSQL has told the names of the columns by then.
        let answers = canceled(&mut client, address, &request);
        assert_eq!(answers[answers.len() - 2..], CANCELED);
        client.send(&[run(&long, &[]), sync()].concat());
        assert_eq!(canceled(&mut client, address, &request), ["1", "2", CANCELED[0], CANCELED[1]]);
        client.query("SET statement_timeout = '50ms'");
        let answers = client.query(&long);
        let late = ["E ERROR 57014 canceling statement due to statement timeout", "Z I"];
        assert_eq!(answers[answers.len() - 2..], late);
        client.query("RESET statement_timeout");
        assert_eq!(client.query("SELECT 1"), ["T ?column?:23", "D 1", "C SELECT 1", "Z I"]);
    }
}

#[test]
fn a_statement_that_waits_can_be_stopped() {
    let address = server();
    let mut holder = Client::connect(address);
    holder.query("CREATE TABLE held (id int PRIMARY KEY, n int)");
    holder.query("INSERT INTO held VALUES (1, 0)");
    holder.query("BEGIN; UPDATE held SET n = 1");
    let (mut client, request) = cancelable(address);
    client.send(&query("UPDATE held SET n = 2"));
    let mut wrong = request.clone();
    *wrong.last_mut().unwrap() ^= 1;
    cancel(address, &wrong);
    client.0.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
    assert!(client.0.peek(&mut [0]).is_err(), "it goes on, whatever somebody else asks");
    client.0.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    assert_eq!(canceled(&mut client, address, &request), CANCELED);

    client.query("SET lock_timeout = '40ms'");
    let late = ["E ERROR 55P03 canceling statement due to lock timeout", "Z I"];
    assert_eq!(client.query("UPDATE held SET n = 2"), late);
    // It counts from when the statement began to wait, however many other transactions end in the meantime.
    let busy = thread::spawn(move || {
        let mut other = Client::connect(address);
        for _ in 0..50 {
            other.query("BEGIN; INSERT INTO held SELECT max(id) + 1, 0 FROM held; COMMIT");
            thread::sleep(Duration::from_millis(5));
        }
    });
    assert_eq!(client.query("UPDATE held SET n = 2 WHERE id = 1"), late);
    busy.join().unwrap();
    client.query("RESET lock_timeout; SET statement_timeout = '40ms'");
    let late = ["E ERROR 57014 canceling statement due to statement timeout", "Z I"];
    assert_eq!(client.query("UPDATE held SET n = 2"), late);
    client.query("RESET statement_timeout");

    // What it wrote before is undone, and the row is free once the other transaction ends.
    holder.query("COMMIT");
    assert_eq!(client.query("UPDATE held SET n = 2 WHERE n = 1"), ["C UPDATE 1", "Z I"]);
}

/// Tools that change a schema wait like this for each other. A function that has nothing to say gives a value that is
/// empty, but no NULL, and has a type of its own.
#[test]
fn a_wait_for_an_advisory_lock_ends_with_a_cancel_or_with_the_client_that_has_it() {
    let address = server();
    let mut holder = Client::connect(address);
    let ask = [
        parse("", "SELECT pg_advisory_lock($1), pg_advisory_xact_lock($2)", &[]),
        describe(b'S', ""),
        bind("", "", &[], &[Some(b"7"), Some(b"8")], &[]),
        execute("", 0),
        bind("", "", &[], &[Some(b"7"), None], &[1]),
        execute("", 0),
        sync(),
    ];
    let types = ["1", "t 20 20", "T pg_advisory_lock:2278 pg_advisory_xact_lock:2278"];
    let answers = ["2", "D |", "C SELECT 1", "2", "D |NULL", "C SELECT 1", "Z I"];
    assert_eq!(holder.ask(&ask), [&types[..], &answers].concat());
    let (mut client, request) = cancelable(address);
    client.send(&query("BEGIN; SELECT pg_advisory_xact_lock(8)"));
    assert_eq!(client.answers()[2..], ["D ", "C SELECT 1", "Z T"], "it was only for the statement");
    client.send(&[run("SELECT pg_advisory_xact_lock(7)", &[]), sync()].concat());
    assert_eq!(canceled(&mut client, address, &request), ["1", "2", CANCELED[0], "Z E"]);
    client.query("ROLLBACK");
    client.send(&[run("SELECT pg_advisory_lock(7)", &[]), sync()].concat());
    thread::sleep(Duration::from_millis(50));
    drop(holder);
    assert_eq!(client.answers(), ["1", "2", "D ", "C SELECT 1", "Z I"]);
}

#[test]
fn a_client_may_not_idle_in_a_transaction_for_longer_than_it_said() {
    let address = server();
    let mut client = Client::connect(address);
    client.query("CREATE TABLE idle (id int PRIMARY KEY)");
    client.query("SET idle_in_transaction_session_timeout = '60ms'");
    // Without a transaction it may.
    thread::sleep(Duration::from_millis(120));
    assert_eq!(client.query("BEGIN; INSERT INTO idle VALUES (1)"), ["C BEGIN", "C INSERT 0 1", "Z T"]);
    let ended = "E FATAL 25P03 terminating connection due to idle-in-transaction timeout";
    assert_eq!(client.answers(), [ended]);
    let mut other = Client::connect(address);
    assert_eq!(other.query("INSERT INTO idle VALUES (1)"), ["C INSERT 0 1", "Z I"]);
    // It is idle too if it has said a part of its next message and then nothing more.
    let next = query("SELECT 1");
    for end in [1, 3, 5, next.len() - 1] {
        let mut client = Client::connect(address);
        client.query("SET idle_in_transaction_session_timeout = '60ms'; BEGIN; DELETE FROM idle");
        client.send(&next[..end]);
        assert_eq!(client.answers(), [ended], "after {end} bytes");
        assert_eq!(other.query("UPDATE idle SET id = 1"), ["C UPDATE 1", "Z I"]);
    }
    // Outside of a transaction another setting counts, and only there.
    let mut client = Client::connect(address);
    client.query("SET idle_session_timeout = '60ms'; BEGIN");
    thread::sleep(Duration::from_millis(120));
    assert_eq!(client.query("COMMIT"), ["C COMMIT", "Z I"]);
    assert_eq!(client.answers(), ["E FATAL 57P05 terminating connection due to idle-session timeout"]);
}

#[test]
fn lemmadb_refuses_file_copy_and_function_calls() {
    let mut client = Client::connect(server());
    client.query("CREATE TABLE copied (id int)");
    let answers = client.query("COPY copied FROM 'file'");
    assert!(answers[0].starts_with("E ERROR 0A000 COPY"), "{answers:?}");
    // A client that has sent its rows already isn't told off for each of them.
    let rows = [message(b'd', &[b"1\n"]), message(b'c', &[]), message(b'f', &[b"no\0"])].concat();
    assert_eq!(client.ask(&[rows, query("SELECT 1")]), ["T ?column?:23", "D 1", "C SELECT 1", "Z I"]);
    let call = message(b'F', &[&1u32.to_be_bytes(), &codes(&[]), &codes(&[]), &codes(&[])[1..]]);
    let answers = client.ask(&[call]);
    assert!(answers[0].starts_with("E ERROR 0A000 "), "{answers:?}");
    assert_eq!(answers[1..], ["Z I"]);
}

#[test]
fn a_message_that_cannot_be_ends_the_connection() {
    let address = server();
    for (bytes, expected) in [
        (vec![b'!', 0, 0, 0, 4], &["E FATAL 08P01 invalid frontend message type 33"][..]),
        (
            vec![b'Q', 0, 0, 0, 3],
            if env::var("POSTGRES").is_ok() { &[] } else { &["E FATAL 08P01 invalid message length"] },
        ),
        (
            vec![b'Q', 0xff, 0xff, 0xff, 0xff],
            if env::var("POSTGRES").is_ok() { &[] } else { &["E FATAL 08P01 invalid message length"] },
        ),
    ] {
        let mut client = Client::connect(address);
        client.send(&bytes);
        assert_eq!(client.answers(), expected);
    }
}

// ---- The extended protocol

#[test]
fn a_statement_runs_with_parameters() {
    let mut client = Client::connect(server());
    client.query("CREATE TABLE extended (id int PRIMARY KEY, name text)");
    let insert = [
        parse("add", "INSERT INTO extended VALUES ($1, $2)", &[]),
        describe(b'S', "add"),
        bind("", "add", &[], &[Some(b"1"), Some(b"one")], &[]),
        describe(b'P', ""),
        execute("", 0),
        // The first parameter in binary and the second in text
        bind("", "add", &[1, 0], &[Some(&2i32.to_be_bytes()), None], &[]),
        execute("", 0),
        sync(),
    ];
    assert_eq!(client.ask(&insert), ["1", "t 23 25", "n", "2", "n", "C INSERT 0 1", "2", "C INSERT 0 1", "Z I"]);
    let select = [
        parse("", "SELECT id, name FROM extended WHERE id >= $1 ORDER BY id", &[INT4]),
        describe(b'S', ""),
        bind("", "", &[], &[Some(b"1")], &[1, 0]),
        describe(b'P', ""),
        execute("", 0),
        sync(),
    ];
    assert_eq!(
        client.ask(&select),
        [
            "1",
            "t 23",
            "T id:23 name:25",
            "2",
            "T id:23:binary name:25",
            "D [0, 0, 0, 1]|one",
            "D [0, 0, 0, 2]|NULL",
            "C SELECT 2",
            "Z I"
        ]
    );
}

/// psycopg asks for the length of a type, and takes a numeric in binary.
#[test]
fn a_numeric_says_how_many_digits_it_has() {
    let mut client = Client::connect(server());
    client.query("CREATE TABLE exact (a numeric(10, 2), b numeric)");
    client.query("INSERT INTO exact VALUES (-12345.678, 0.5)");
    let columns =
        "SELECT a, a + 1, b, a::numeric(5, 0), coalesce(a, 0), coalesce(a, a), min(a) FROM exact GROUP BY a, b";
    assert_eq!(
        client.query(columns)[0],
        "T a:1700(10,2) ?column?:1700 b:1700 a:1700(5,0) coalesce:1700 coalesce:1700(10,2) min:1700"
    );
    let ask = [
        parse("", "SELECT a, b FROM exact WHERE a < $1", &[]),
        describe(b'S', ""),
        // -1.5, in groups of four digits
        bind("", "", &[1], &[Some(&[0, 2, 0, 0, 0x40, 0, 0, 1, 0, 1, 0x13, 0x88])], &[1]),
        execute("", 0),
        // A digit can't be over 9999.
        bind("", "", &[1], &[Some(&[0, 1, 0, 0, 0, 0, 0, 1, 0x27, 0x10])], &[1]),
        sync(),
    ];
    let row = "D [0, 3, 0, 1, 64, 0, 0, 2, 0, 1, 9, 41, 26, 144]|[0, 1, 255, 255, 0, 0, 0, 1, 19, 136]";
    let wrong = "E ERROR 22P03 invalid digit in external \"numeric\" value [unnamed portal parameter $1]";
    let types = ["1", "t 1700", "T a:1700(10,2) b:1700", "2"];
    assert_eq!(client.ask(&ask), [&types[..], &[row, "C SELECT 1", wrong, "Z I"]].concat());
    // PostgreSQL looks at the sign before it misses what comes behind.
    let ask = [parse("", "SELECT $1::numeric", &[]), bind("", "", &[1], &[Some(&[0, 1, 0, 0, 0, 1])], &[]), sync()];
    let wrong = "E ERROR 22P03 invalid sign in external \"numeric\" value [unnamed portal parameter $1]";
    assert_eq!(client.ask(&ask), ["1", wrong, "Z I"]);
}

#[test]
fn a_real_has_four_bytes() {
    let mut client = Client::connect(server());
    client.query("CREATE TABLE narrow (a real)");
    let ask = [
        parse("", "INSERT INTO narrow VALUES ($1) RETURNING a, a + 1::float8", &[]),
        describe(b'S', ""),
        bind("", "", &[1], &[Some(&1.5f32.to_be_bytes())], &[1]),
        execute("", 0),
        bind("", "", &[1], &[Some(&1.5f64.to_be_bytes())], &[1]),
        sync(),
    ];
    let row = "D [63, 192, 0, 0]|[64, 4, 0, 0, 0, 0, 0, 0]";
    let wrong = "E ERROR 22P03 incorrect binary data format in bind parameter 1 [unnamed portal parameter $1]";
    let types = ["1", "t 700", "T a:700 ?column?:701", "2"];
    assert_eq!(client.ask(&ask), [&types[..], &[row, "C INSERT 0 1", wrong, "Z I"]].concat());
}

/// A char(n) is kept without the blanks at its end, and a client gets all of them.
#[test]
fn a_char_has_its_width_on_the_wire() {
    let mut client = Client::connect(server());
    client.query("CREATE TABLE padded (a char(3), b bpchar, c char)");
    client.query("INSERT INTO padded VALUES ('a', 'b ', '')");
    let columns = "SELECT a, b, c, a || 'x', a::char(5), coalesce(a, 'x'), coalesce(a, a), coalesce(a, c), max(a) \
                   FROM padded GROUP BY a, b, c";
    let types =
        "T a:1042(3) b:1042 c:1042(1) ?column?:25 a:1042(5) coalesce:1042 coalesce:1042(3) coalesce:1042 max:1042";
    assert_eq!(client.query(columns), [types, "D a  |b | |ax|a    |a  |a  |a  |a  ", "C SELECT 1", "Z I"]);
    let sql = "SELECT a, b, octet_length(a) FROM padded WHERE a = $1";
    let ask = [
        parse("", sql, &[]),
        describe(b'S', ""),
        bind("", "", &[1], &[Some(b"a ")], &[1]),
        execute("", 0),
        parse("", sql, &[25]),
        bind("", "", &[], &[Some(b"a ")], &[]),
        execute("", 0),
        sync(),
    ];
    let row = "D a  |b |[0, 0, 0, 3]";
    let types = ["1", "t 1042", "T a:1042(3) b:1042 octet_length:23", "2"];
    assert_eq!(client.ask(&ask), [&types[..], &[row, "C SELECT 1", "1", "2", "C SELECT 0", "Z I"]].concat());
}

/// Drivers send an array for a list. Some want nothing but the binary format, and go by the numbers of the types.
#[test]
fn an_array_goes_both_ways() {
    let mut client = Client::connect(server());
    client.query("CREATE TABLE listed (id int, few int[], names varchar(4)[], sums numeric(6, 2)[])");
    let numbers = |numbers: &[i32]| numbers.iter().flat_map(|number| number.to_be_bytes()).collect::<Vec<u8>>();
    let few = numbers(&[2, 1, 23, 2, 1, 1, 0, 4, 7, -1]);
    let names = [&numbers(&[1, 0, 1043, 1, 1, 2])[..], b"ab"].concat();
    let insert = [
        parse("", "INSERT INTO listed VALUES ($1, $2, $3, '{1.5}') RETURNING few, names, sums", &[]),
        describe(b'S', ""),
        bind("", "", &[0, 1, 1], &[Some(b"1"), Some(&few), Some(&names)], &[]),
        execute("", 0),
        bind("", "", &[0, 0, 0], &[Some(b"2"), Some(b"{}"), Some(b"{ab,\"c \"}")], &[1, 1, 0]),
        execute("", 0),
        sync(),
    ];
    let two_names = [&numbers(&[1, 0, 1043, 2, 1, 2])[..], b"ab", &numbers(&[2]), b"c "].concat();
    let row = format!("D {:?}|{two_names:?}|{{1.50}}", numbers(&[0, 0, 23]));
    let types = ["1", "t 23 1007 1015", "T few:1007 names:1015(4) sums:1231(6,2)", "2"];
    let rows = ["D [1:2][0:0]={{7},{NULL}}|{ab}|{1.50}", "C INSERT 0 1", "2", &row, "C INSERT 0 1", "Z I"];
    assert_eq!(client.ask(&insert), [&types[..], &rows].concat());
    // The array that a driver sends is of the type that it says, and a cast makes the column's type of it.
    let small = [&numbers(&[1, 0, 21, 2, 1])[..], &[0, 0, 0, 2, 0, 7, 0, 0, 0, 2, 0, 8]].concat();
    let ask = [
        parse("", "INSERT INTO listed (few) VALUES ($1) RETURNING few", &[1005]),
        bind("", "", &[1], &[Some(&small)], &[]),
        execute("", 0),
        sync(),
    ];
    assert_eq!(client.ask(&ask), ["1", "2", "D {7,8}", "C INSERT 0 1", "Z I"]);
    let mut wrong = |bytes: &[u8]| {
        let ask = [parse("", "SELECT $1", &[1007]), bind("", "", &[1], &[Some(bytes)], &[]), sync()];
        client.ask(&ask)[1].strip_suffix(" [unnamed portal parameter $1]").unwrap().to_string()
    };
    assert_eq!(
        wrong(&small),
        "E ERROR 42804 binary data has array element type 21 (smallint) instead of expected 23 (integer)"
    );
    assert_eq!(wrong(&few[..few.len() - 2]), "E ERROR 08P01 insufficient data left in message");
    assert_eq!(wrong(&[&few[..], &[0]].concat()), "E ERROR 22P03 incorrect binary data format in bind parameter 1");
}

/// A driver compares this with what it knows about the column.
#[test]
fn a_timestamp_says_how_many_digits_of_a_second_it_has() {
    let mut client = Client::connect(server());
    client.query("CREATE TABLE visit (a timestamp(3), b timestamptz(0), c timestamp, d timestamp(1)[])");
    client.query("INSERT INTO visit VALUES ('2000-01-01 00:00:00.0005', '2000-01-01 00:00:01.5+00', '2000-01-01')");
    let columns = "SELECT a, b, c, d, d[1], a::timestamp(1), coalesce(a, c), coalesce(a, a), max(a), current_timestamp(2) IS NULL \
                   FROM visit GROUP BY a, b, c, d";
    let types = "T a:1114(3) b:1184(0) c:1114 d:1115(1) d:1114(1) a:1114(1) coalesce:1114 coalesce:1114(3) max:1114 ?column?:16";
    assert_eq!(client.query(columns)[0], types);
    assert_eq!(
        client.query("SELECT current_timestamp(2), localtimestamp(0), now()")[0],
        "T current_timestamp:1184(2) localtimestamp:1114(0) now:1184"
    );
    // A value that comes in binary is rounded too.
    let ask = [
        parse("", "INSERT INTO visit (a, b) VALUES ($1, $2) RETURNING a, b", &[]),
        describe(b'S', ""),
        bind("", "", &[1], &[Some(&1500i64.to_be_bytes()), Some(&1_499_999i64.to_be_bytes())], &[1]),
        execute("", 0),
        sync(),
    ];
    let row = "D [0, 0, 0, 0, 0, 0, 7, 208]|[0, 0, 0, 0, 0, 15, 66, 64]";
    let types = ["1", "t 1114 1184", "T a:1114(3) b:1184(0)", "2"];
    assert_eq!(client.ask(&ask), [&types[..], &[row, "C INSERT 0 1", "Z I"]].concat());
}

#[test]
fn lemmadb_names_the_type_that_a_parameter_cannot_have() {
    let mut client = Client::connect(server());
    for (oid, name) in [(2249, "record"), (2287, "with OID 2287"), (600, "with OID 600")] {
        let refused = format!("E ERROR 0A000 a parameter of the type {name} is not supported by LemmaDB yet");
        assert_eq!(client.ask(&[parse("", "SELECT $1", &[oid]), sync()]), [&refused, "Z I"]);
    }
}

/// The value of a whole row is only a text here, and a driver that wants it in binary hears so.
#[test]
fn a_row_goes_out_as_a_text_and_is_refused_in_binary() {
    let mut client = Client::connect(server());
    let mut ask = |format: u16| {
        let sql = "SELECT information_schema._pg_expandarray('{7}'::smallint[]) AS both";
        client.ask(&[
            parse("", sql, &[]),
            bind("", "", &[], &[], &[format]),
            describe(b'P', ""),
            execute("", 0),
            sync(),
        ])
    };
    assert_eq!(ask(0), ["1", "2", "T both:2249", "D (7,1)", "C SELECT 1", "Z I"]);
    if env::var("POSTGRES").is_ok() {
        let pair = "D [0, 0, 0, 2, 0, 0, 0, 21, 0, 0, 0, 2, 0, 7, 0, 0, 0, 23, 0, 0, 0, 4, 0, 0, 0, 1]";
        assert_eq!(ask(1), ["1", "2", "T both:2249:binary", pair, "C SELECT 1", "Z I"]);
    } else {
        let refused = "E ERROR 0A000 a row in the binary format is not supported by LemmaDB yet";
        assert_eq!(ask(1), ["1", refused, "Z I"]);
    }
}

/// A name that is too long is cut if it comes as a text, and refused in binary.
#[test]
fn a_name_has_at_most_63_bytes() {
    let mut client = Client::connect(server());
    assert_eq!(client.query("SELECT current_schema"), ["T current_schema:19", "D public", "C SELECT 1", "Z I"]);
    let mut ask = |bytes: usize, format: u16| {
        let name = "n".repeat(bytes);
        let bind = bind("", "", &[format], &[Some(name.as_bytes())], &[]);
        client.ask(&[parse("", "SELECT length($1)", &[NAME]), bind, execute("", 0), sync()])
    };
    for (bytes, format) in [(63, 0), (64, 0), (63, 1)] {
        assert_eq!(ask(bytes, format), ["1", "2", "D 63", "C SELECT 1", "Z I"], "{bytes} bytes");
    }
    assert_eq!(ask(64, 1), ["1", "E ERROR 42622 identifier too long [unnamed portal parameter $1]", "Z I"]);
}

/// Two long names can become the same one, so whoever writes them hears of it.
#[test]
fn a_name_that_loses_its_end_gets_a_notice() {
    let mut client = Client::connect(server());
    let (short, long) = ("\u{e9}".repeat(31), "\u{e9}".repeat(32));
    let notice = |name: &str, cut: &str| format!("N NOTICE 42622 identifier \"{name}\" will be truncated to \"{cut}\"");
    let upper = "N".repeat(64);
    let cuts = [notice(&upper.to_lowercase(), &upper[1..].to_lowercase()), notice(&long, &short)];
    let sql = format!("CREATE TABLE {upper} (\"{long}\" int)");
    assert_eq!(client.query(&sql), [&cuts[0], &cuts[1], "C CREATE TABLE", "Z I"]);
    let twice = format!("E ERROR 42P07 relation \"{}\" already exists", upper[1..].to_lowercase());
    assert_eq!(client.query(&sql), [&cuts[0], &cuts[1], &twice, "Z I"]);
    // The protocol says it once for each text and not for each run.
    let select = format!("SELECT 1 AS \"a\"\"{long}\"");
    let cut = notice(&format!("a\"{long}"), &format!("a\"{}", "\u{e9}".repeat(30)));
    assert_eq!(client.ask(&[parse("s", &select, &[]), sync()]), [&cut, "1", "Z I"]);
    assert_eq!(client.ask(&[bind("", "s", &[], &[], &[]), execute("", 0), sync()]), ["2", "D 1", "C SELECT 1", "Z I"]);
    client.query("SET client_min_messages = warning");
    assert_eq!(client.query(&select)[1..], ["D 1", "C SELECT 1", "Z I"]);
}

/// A log that only counts how often it is flushed
struct Counting(Arc<AtomicUsize>);

impl Log for Counting {
    fn read(&mut self) -> io::Result<Vec<u8>> {
        Ok(Vec::new())
    }

    fn cut(&mut self, _log: &[u8], _rest: &[u8]) -> io::Result<()> {
        Ok(())
    }

    fn append(&mut self, _bytes: &[u8]) -> io::Result<()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn replace(&mut self, _bytes: &[u8]) -> io::Result<()> {
        Ok(())
    }
}

/// The number of a `serial` is stored by itself, since a rollback doesn't take it back. The row shares that flush.
#[test]
fn lemmadb_stores_a_number_and_its_row_with_one_flush() {
    let flushes = Arc::new(AtomicUsize::new(0));
    let mut client = Client::connect(serve(Database::on(Counting(flushes.clone())).unwrap()));
    client.query("CREATE TABLE t (id serial, s text)");
    client.ask(&[parse("insert", "INSERT INTO t (s) VALUES ($1)", &[]), sync()]);
    let before = flushes.load(Ordering::SeqCst);
    let insert = [bind("", "insert", &[], &[Some(b"x")], &[]), execute("", 0), sync()];
    for _ in 0..3 {
        assert_eq!(client.ask(&insert), ["2", "C INSERT 0 1", "Z I"]);
    }
    assert_eq!(flushes.load(Ordering::SeqCst) - before, 3);
    // In a transaction the COMMIT stores all of them at once.
    client.query("BEGIN");
    for _ in 0..3 {
        assert_eq!(client.ask(&insert), ["2", "C INSERT 0 1", "Z T"]);
    }
    assert_eq!(flushes.load(Ordering::SeqCst) - before, 3);
    client.query("COMMIT");
    assert_eq!(flushes.load(Ordering::SeqCst) - before, 4);
}

#[test]
fn an_error_skips_everything_until_sync() {
    let mut client = Client::connect(server());
    client.query("CREATE TABLE pipeline (id int PRIMARY KEY)");
    let insert = "INSERT INTO pipeline VALUES ($1)";
    let first = [run(insert, &["1"]), run(insert, &["no"]), run(insert, &["2"]), query("SELECT 1"), sync()].concat();
    let second = [run(insert, &["3"]), sync()].concat();
    let wrong = "E ERROR 22P02 invalid input syntax for type integer: \"no\" [unnamed portal parameter $1 = '...']";
    client.send(&[first, second].concat());
    // The query is skipped too, and the first insert is undone, since they were one transaction.
    assert_eq!(client.answers(), ["1", "2", "C INSERT 0 1", "1", wrong, "Z I"]);
    assert_eq!(client.answers(), ["1", "2", "C INSERT 0 1", "Z I"]);
    assert_eq!(client.query("SELECT id FROM pipeline"), ["T id:23", "D 3", "C SELECT 1", "Z I"]);
}

#[test]
fn an_error_in_a_message_fails_the_open_transaction() {
    let mut client = Client::connect(server());
    client.query("CREATE TABLE opened (id int)");
    client.query("BEGIN; INSERT INTO opened VALUES (1)");
    let wrong = "E ERROR 26000 prepared statement \"none\" does not exist";
    assert_eq!(client.ask(&[bind("", "none", &[], &[], &[]), sync()]), [wrong, "Z E"]);
    assert_eq!(client.query("COMMIT"), ["C ROLLBACK", "Z I"]);
    assert_eq!(client.query("SELECT id FROM opened"), ["T id:23", "C SELECT 0", "Z I"]);
}

/// What LemmaDB refuses as it reads the text, and as it looks for a table and for a function. `psql` sends such a
/// query for each Tab and shows nothing of it.
const REFUSED: [&str; 3] = [
    "SELECT relname FROM pg_catalog.pg_class TABLESAMPLE SYSTEM (10)",
    "SELECT tablename FROM pg_catalog.pg_stats",
    "SELECT pg_catalog.pg_stat_get_numscans(oid) FROM pg_class",
];

#[test]
fn lemmadb_leaves_a_transaction_open_behind_a_query_of_the_catalog() {
    let mut client = Client::connect(server());
    client.query("CREATE TABLE shop (id int)");
    for sql in REFUSED {
        let bound = [bind("p", "s", &[], &[], &[]), describe(b'P', "p"), execute("p", 0), close(b'P', "p")].concat();
        for asked in [
            query(sql),
            [run(sql, &[]), sync()].concat(),
            [parse("s", sql, &[]), describe(b'S', "s"), sync()].concat(),
            [parse("s", sql, &[]), bound, sync()].concat(),
        ] {
            client.query("BEGIN; INSERT INTO shop VALUES (1)");
            let answers = client.ask(&[asked]);
            assert!(answers[0].starts_with("E ERROR 0A000"), "{answers:?}");
            assert_eq!(answers[1..], ["Z T"], "{sql}");
            assert_eq!(client.query("COMMIT"), ["C COMMIT", "Z I"]);
        }
    }
    assert_eq!(client.query("SELECT count(*) FROM shop")[1], "D 12");
}

/// A client can send more behind such a query before it hears of the error, and none of that runs.
#[test]
fn lemmadb_fails_a_transaction_that_lacks_what_was_behind_a_query_of_the_catalog() {
    let mut client = Client::connect(server());
    let insert = "INSERT INTO lacking VALUES (1)";
    client.query("CREATE TABLE lacking (id int)");
    client.ask(&[parse("insert", insert, &[]), sync()]);
    let (bind_it, execute_it) = (bind("", "", &[], &[], &[]), execute("", 0));
    for rest in [
        run(insert, &[]),
        query(insert),
        [bind("", "insert", &[], &[], &[]), execute_it.clone()].concat(),
        execute("before", 0),
        [bind_it.clone(), execute("before", 0)].concat(),
        [bind_it.clone(), execute_it.clone(), execute("before", 0)].concat(),
        [bind_it, execute_it, bind("", "insert", &[], &[], &[])].concat(),
    ] {
        client.query("BEGIN");
        client.ask(&[bind("before", "insert", &[], &[], &[]), sync()]);
        let answers = client.ask(&[parse("", REFUSED[0], &[]), rest, sync()]);
        assert!(answers[0].starts_with("E ERROR 0A000"), "{answers:?}");
        assert_eq!(answers[1..], ["Z E"]);
        assert_eq!(client.query("COMMIT"), ["C ROLLBACK", "Z I"]);
    }
}

#[test]
fn a_portal_can_be_fetched_in_parts() {
    let mut client = Client::connect(server());
    client.query("CREATE TABLE parts (id int PRIMARY KEY); INSERT INTO parts VALUES (1), (2), (3), (4)");
    let open = [
        parse("all", "SELECT id FROM parts ORDER BY id", &[]),
        bind("p", "all", &[], &[], &[]),
        execute("p", 3),
        execute("p", 3),
        // All rows are gone by now.
        execute("p", 3),
        // With as many rows as the limit, nobody has seen the end yet.
        bind("q", "all", &[], &[], &[]),
        execute("q", 4),
        execute("q", 4),
        sync(),
        // The transaction is over, and so are its portals.
        execute("p", 3),
        sync(),
    ];
    client.send(&open.concat());
    assert_eq!(
        client.answers(),
        [
            "1",
            "2",
            "D 1",
            "D 2",
            "D 3",
            "s",
            "D 4",
            "C SELECT 1",
            "C SELECT 0",
            "2",
            "D 1",
            "D 2",
            "D 3",
            "D 4",
            "s",
            "C SELECT 0",
            "Z I"
        ]
    );
    assert_eq!(client.answers(), ["E ERROR 34000 portal \"p\" does not exist", "Z I"]);
}

#[test]
fn a_portal_lasts_as_long_as_its_transaction() {
    let mut client = Client::connect(server());
    client.query("CREATE TABLE lasting (id int PRIMARY KEY); INSERT INTO lasting VALUES (1), (2), (3)");
    client.query("BEGIN");
    let open =
        [parse("s", "SELECT id FROM lasting ORDER BY id", &[]), bind("p", "s", &[], &[], &[]), execute("p", 1), sync()];
    assert_eq!(client.ask(&open), ["1", "2", "D 1", "s", "Z T"]);
    // What happens in between doesn't change what the portal gives.
    client.query("DELETE FROM lasting");
    assert_eq!(client.ask(&[execute("p", 1), sync()]), ["D 2", "s", "Z T"]);
    assert_eq!(client.ask(&[execute("p", 0), sync()]), ["D 3", "C SELECT 1", "Z T"]);
    assert_eq!(
        client.ask(&[bind("p", "s", &[], &[], &[]), sync()]),
        ["E ERROR 42P03 cursor \"p\" already exists", "Z E"]
    );
    client.query("ROLLBACK");
    assert_eq!(client.ask(&[execute("p", 0), sync()]), ["E ERROR 34000 portal \"p\" does not exist", "Z I"]);
    // A simple query ends the one without a name.
    client.query("BEGIN");
    let open = [parse("", "SELECT 1", &[]), bind("", "", &[], &[], &[]), sync()];
    assert_eq!(client.ask(&open), ["1", "2", "Z T"]);
    client.query("SELECT 2");
    assert_eq!(client.ask(&[execute("", 0), sync()]), ["E ERROR 34000 portal \"\" does not exist", "Z E"]);
}

/// A cursor that was open before a savepoint goes on where it was, also after an error.
#[test]
fn a_portal_from_behind_a_savepoint_ends_with_it() {
    let mut client = Client::connect(server());
    let open = |name| {
        let sql = parse("", "SELECT * FROM generate_series(1, 9)", &[]);
        [sql, bind(name, "", &[], &[], &[]), execute(name, 1), sync()].concat()
    };
    let next = |name| [execute(name, 1), sync()].concat();
    let gone = |name| [format!("E ERROR 34000 portal \"{name}\" does not exist"), "Z E".to_string()];
    let failed = "E ERROR 25P02 current transaction is aborted, commands ignored until end of transaction block";
    client.query("BEGIN");
    client.ask(&[open("before")]);
    client.query("SAVEPOINT a");
    client.ask(&[open("behind")]);
    client.query("SAVEPOINT b");
    client.ask(&[open("last")]);
    // What is released belongs to the savepoint before it.
    client.query("RELEASE b; SAVEPOINT c");
    assert_eq!(client.ask(&[next("last")]), ["D 2", "s", "Z T"]);
    client.query("SELECT 1 / 0");
    assert_eq!(client.ask(&[next("behind")]), [failed, "Z E"]);
    client.query("ROLLBACK TO c");
    assert_eq!(client.ask(&[next("behind")]), ["D 2", "s", "Z T"]);
    assert_eq!(client.ask(&[run("ROLLBACK TO a", &[]), sync()]), ["1", "2", "C ROLLBACK", "Z T"]);
    for name in ["behind", "last"] {
        assert_eq!(client.ask(&[next(name)]), gone(name));
        client.query("ROLLBACK TO a");
    }
    assert_eq!(client.ask(&[next("before")]), ["D 2", "s", "Z T"]);
}

/// Drivers prepare these too, and the way back also when the transaction has failed.
#[test]
fn a_savepoint_can_be_prepared() {
    let mut client = Client::connect(server());
    client.query("BEGIN");
    let back = "ROLLBACK TO SAVEPOINT \"a-B\"";
    assert_eq!(client.ask(&[run("SAVEPOINT \"a-B\"", &[]), sync()]), ["1", "2", "C SAVEPOINT", "Z T"]);
    client.query("SELECT 1 / 0");
    let again =
        [parse("back", back, &[]), describe(b'S', "back"), bind("", "back", &[], &[], &[]), execute("", 0), sync()];
    assert_eq!(client.ask(&again), ["1", "t", "n", "2", "C ROLLBACK", "Z T"]);
    // A pipeline leaves out what is behind an error, and so the way back too.
    let missed = client.ask(&[run("SELECT * FROM nothing", &[]), run(back, &[]), sync()]);
    assert_eq!(missed, ["E ERROR 42P01 relation \"nothing\" does not exist @15", "Z E"]);
    assert_eq!(
        client.ask(&[run(back, &[]), run("SELECT 1", &[]), sync()])[2..],
        ["C ROLLBACK", "1", "2", "D 1", "C SELECT 1", "Z T"]
    );
}

#[test]
fn a_change_runs_once() {
    let mut client = Client::connect(server());
    client.query("CREATE TABLE once (id int)");
    let twice = [run("INSERT INTO once VALUES (1)", &[]), execute("", 0), sync()];
    assert_eq!(client.ask(&twice), ["1", "2", "C INSERT 0 1", "E ERROR 55000 portal \"\" cannot be run", "Z I"]);
    let returning = "INSERT INTO once VALUES (1), (2), (3) RETURNING id";
    let parts = [parse("", returning, &[]), bind("", "", &[], &[], &[]), execute("", 2), execute("", 2), sync()];
    assert_eq!(client.ask(&parts), ["1", "2", "D 1", "D 2", "s", "D 3", "C INSERT 0 1", "Z I"]);
    assert_eq!(client.query("SELECT count(*) FROM once"), ["T count:20", "D 3", "C SELECT 1", "Z I"]);
}

#[test]
fn names_are_kept_until_they_are_closed() {
    let mut client = Client::connect(server());
    let one = || parse("s", "SELECT 1", &[]);
    assert_eq!(client.ask(&[one(), sync()]), ["1", "Z I"]);
    assert_eq!(client.ask(&[one(), sync()]), ["E ERROR 42P05 prepared statement \"s\" already exists", "Z I"]);
    // Closing twice is fine, and so is closing a portal that never was.
    let closing = [close(b'S', "s"), close(b'S', "s"), close(b'P', "none"), one(), sync()];
    assert_eq!(client.ask(&closing), ["3", "3", "3", "1", "Z I"]);
    assert_eq!(client.ask(&[parse("", "SELECT 2", &[]), parse("", "SELECT 3", &[]), sync()]), ["1", "1", "Z I"]);
    // A simple query takes the place of the statement without a name, and no other.
    client.query("SELECT 4");
    let gone = "E ERROR 26000 unnamed prepared statement does not exist";
    assert_eq!(client.ask(&[bind("", "", &[], &[], &[]), sync()]), [gone, "Z I"]);
    let kept = [bind("", "s", &[], &[], &[]), execute("", 0), sync()];
    assert_eq!(client.ask(&kept), ["2", "D 1", "C SELECT 1", "Z I"]);
}

/// Drivers and pools send this before they hand a connection to somebody else.
#[test]
fn a_statement_can_be_forgotten_in_sql() {
    let mut client = Client::connect(server());
    let ready = |name| parse(name, "SELECT 1", &[]);
    client.ask(&[ready("a"), ready("B"), ready("prepare"), ready(""), sync()]);
    assert_eq!(client.query("DEALLOCATE a"), ["C DEALLOCATE", "Z I"]);
    assert_eq!(client.query("DEALLOCATE a"), ["E ERROR 26000 prepared statement \"a\" does not exist", "Z I"]);
    assert_eq!(client.query("DEALLOCATE B"), ["E ERROR 26000 prepared statement \"b\" does not exist", "Z I"]);
    assert_eq!(client.query("DEALLOCATE PREPARE \"B\"; DEALLOCATE prepare"), ["C DEALLOCATE", "C DEALLOCATE", "Z I"]);
    let use_it = |name| [bind("", name, &[], &[], &[]), execute("", 0), sync()].concat();
    assert_eq!(client.ask(&[use_it("a")]), ["E ERROR 26000 prepared statement \"a\" does not exist", "Z I"]);
    // The one without a name isn't among all of them.
    let all = [parse("all", "DEALLOCATE ALL", &[]), ready(""), bind("", "all", &[], &[], &[]), execute("", 0)];
    assert_eq!(client.ask(&[&all[..], &[use_it("")]].concat())[4..], ["2", "D 1", "C SELECT 1", "Z I"]);
    // A rollback doesn't bring a statement back, and an open portal still has its own.
    client.ask(&[ready("c"), ready("d"), sync()]);
    client.query("BEGIN");
    client.ask(&[bind("p", "c", &[], &[], &[]), sync()]);
    assert_eq!(client.ask(&[run("DEALLOCATE ALL", &[]), sync()]), ["1", "2", "C DEALLOCATE ALL", "Z T"]);
    assert_eq!(client.ask(&[execute("p", 0), sync()]), ["D 1", "C SELECT 1", "Z T"]);
    client.query("ROLLBACK");
    for name in ["c", "d"] {
        let gone = format!("E ERROR 26000 prepared statement \"{name}\" does not exist");
        assert_eq!(client.ask(&[use_it(name)]), [&gone, "Z I"]);
    }
}

/// A driver sends an EXECUTE like any query, and asks for its columns before it runs.
#[test]
fn a_statement_of_sql_runs_through_the_protocol() {
    let mut client = Client::connect(server());
    let ask = |sql: &str, formats: &[u16]| {
        let bound = bind("", "", &[], &[], formats);
        [parse("", sql, &[]), describe(b'S', ""), bound, describe(b'P', ""), execute("", 0), sync()].concat()
    };
    assert_eq!(client.ask(&[ask("PREPARE plus (int) AS SELECT $1 + 1 AS n", &[])])[4..], ["n", "C PREPARE", "Z I"]);
    let answers = client.ask(&[ask("EXECUTE plus(32)", &[1])]);
    assert_eq!(answers, ["1", "t", "T n:23", "2", "T n:23:binary", "D [0, 0, 0, 33]", "C SELECT 1", "Z I"]);
    let own = [describe(b'S', "plus"), bind("", "plus", &[], &[Some(b"41")], &[]), execute("", 0), sync()];
    assert_eq!(client.ask(&own), ["t 23", "T n:23", "2", "D 42", "C SELECT 1", "Z I"]);
    // It has no parameters of its own.
    let wrong = "E ERROR 42P02 there is no parameter $1 @14";
    assert_eq!(client.ask(&[ask("EXECUTE plus($1)", &[])])[1..], ["t", "T n:23", "2", "T n:23", wrong, "Z I"]);
    // Only running it says that there is no such statement.
    let none = "E ERROR 26000 prepared statement \"none\" does not exist";
    assert_eq!(client.ask(&[ask("EXECUTE none", &[])]), ["1", "t", "n", "2", "n", none, "Z I"]);
    let twice = "E ERROR 42P05 prepared statement \"plus\" already exists";
    assert_eq!(client.ask(&[parse("plus", "SELECT 1", &[]), sync()]), [twice, "Z I"]);
}

/// The client goes by the columns that it was told of.
#[test]
fn lemmadb_refuses_an_execute_that_gives_other_columns_by_now() {
    let mut client = Client::connect(server());
    client.query("PREPARE it AS SELECT 1");
    client.ask(&[parse("run", "EXECUTE it", &[]), sync()]);
    client.query("DEALLOCATE it; PREPARE it AS SELECT 'one'");
    let run_it = [bind("", "run", &[], &[], &[]), execute("", 0), sync()];
    assert_eq!(
        client.ask(&run_it),
        ["2", "E ERROR 0A000 cached plan must not change result type RevalidateCachedQuery", "Z I"]
    );
}

#[test]
fn lemmadb_refuses_a_statement_that_runs_itself() {
    let mut client = Client::connect(server());
    client.ask(&[parse("me", "EXECUTE me", &[]), sync()]);
    let refused = "EXECUTE of a statement that is an EXECUTE too is not supported by LemmaDB yet";
    assert_eq!(client.query("EXECUTE me"), [&format!("E ERROR 0A000 {refused} @9"), "Z I"]);
}

/// What the pools of psycopg, asyncpg, Npgsql and others send when a connection comes back to them
#[test]
fn a_session_can_be_made_as_new() {
    let mut client = Client::connect(server());
    client.ask(&[parse("s", "SELECT 1", &[]), sync()]);
    client.query("SET lock_timeout = 5; SET application_name = 'x'");
    assert_eq!(client.query("DISCARD ALL"), ["C DISCARD ALL", "S application_name", "Z I"]);
    assert_eq!(client.query("SHOW lock_timeout")[1], "D 0");
    let gone = "E ERROR 26000 prepared statement \"s\" does not exist";
    assert_eq!(client.ask(&[bind("", "s", &[], &[], &[]), sync()]), [gone, "Z I"]);
    // It stays done if something behind it fails.
    client.query("SET application_name = 'y'");
    let wrong = "E ERROR 42703 column \"nothing\" does not exist @8";
    assert_eq!(
        client.ask(&[run("DISCARD ALL", &[]), parse("", "SELECT nothing", &[]), sync()]),
        ["1", "2", "C DISCARD ALL", wrong, "S application_name", "Z I"]
    );
    let refused = "E ERROR 25001 DISCARD ALL cannot run inside a transaction block";
    assert_eq!(client.query("SELECT 1; DISCARD ALL")[3..], [refused, "Z I"]);
    client.query("BEGIN");
    assert_eq!(client.query("DISCARD ALL"), [refused, "Z E"]);
    client.query("ROLLBACK");
    assert_eq!(
        client.query("SELECT pg_advisory_unlock_all(); CLOSE ALL; UNLISTEN *; RESET ALL")[1..],
        ["D ", "C SELECT 1", "C CLOSE CURSOR ALL", "C UNLISTEN", "C RESET", "Z I"]
    );
    assert_eq!(
        client.query("SET SESSION AUTHORIZATION DEFAULT; RESET SESSION AUTHORIZATION"),
        ["C SET", "C RESET", "Z I"]
    );
    assert_eq!(
        client.query("DISCARD PLANS; DISCARD SEQUENCES; DISCARD TEMP; DISCARD TEMPORARY"),
        ["C DISCARD PLANS", "C DISCARD SEQUENCES", "C DISCARD TEMP", "C DISCARD TEMP", "Z I"]
    );
}

#[test]
fn close_all_ends_the_portals() {
    let mut client = Client::connect(server());
    client.query("BEGIN");
    let open = [parse("s", "SELECT 1", &[]), bind("p", "s", &[], &[], &[]), sync()];
    assert_eq!(client.ask(&open), ["1", "2", "Z T"]);
    assert_eq!(client.query("CLOSE ALL"), ["C CLOSE CURSOR ALL", "Z T"]);
    assert_eq!(client.ask(&[execute("p", 0), sync()]), ["E ERROR 34000 portal \"p\" does not exist", "Z E"]);
}

#[test]
fn an_empty_statement_is_fine() {
    let mut client = Client::connect(server());
    for sql in ["", " ; ", "-- hello"] {
        let messages = [parse("", sql, &[]), describe(b'S', ""), run(sql, &[]), sync()];
        assert_eq!(client.ask(&messages), ["1", "t", "n", "1", "2", "I", "Z I"], "{sql:?}");
        // It has the parameters that the client names, and each needs a value.
        let named = [parse("", sql, &[INT4, TEXT]), describe(b'S', "")].concat();
        let both = bind("", "", &[], &[Some(b"1"), None], &[]);
        assert_eq!(client.ask(&[named.clone(), both, execute("", 0), sync()]), ["1", "t 23 25", "n", "2", "I", "Z I"]);
        let short = "E ERROR 08P01 bind message supplies 0 parameters, but prepared statement \"\" requires 2";
        assert_eq!(client.ask(&[named, bind("", "", &[], &[], &[]), sync()]), ["1", "t 23 25", "n", short, "Z I"]);
    }
}

/// Drivers send an empty statement to see if the server is there, also in the middle of their work.
#[test]
fn an_empty_statement_leaves_the_work_as_it_is() {
    let address = server();
    let mut client = Client::connect(address);
    client.query("CREATE TABLE empty (id int)");
    for (sql, rows) in [("", 1), (";", 3), ("-- hello", 5)] {
        let insert = || run("INSERT INTO empty VALUES (1)", &[]);
        let messages = [insert(), run(sql, &[]), sync()];
        assert_eq!(client.ask(&messages), ["1", "2", "C INSERT 0 1", "1", "2", "I", "Z I"], "{sql:?}");
        let count = format!("D {rows}");
        assert_eq!(Client::connect(address).query("SELECT count(*) FROM empty")[1], count, "{sql:?}");
        client.query("BEGIN");
        assert_eq!(client.ask(&[insert(), sync()]), ["1", "2", "C INSERT 0 1", "Z T"]);
        assert_eq!(client.ask(&[run(sql, &[]), sync()]), ["1", "2", "I", "Z T"], "{sql:?}");
        assert_eq!(client.query("COMMIT"), ["C COMMIT", "Z I"]);
        let count = format!("D {}", rows + 1);
        assert_eq!(Client::connect(address).query("SELECT count(*) FROM empty")[1], count, "{sql:?}");
    }
}

/// A client that hears that no transaction is open can leave, and what it did stays.
#[test]
fn ready_for_query_is_true_without_a_sync_too() {
    let address = server();
    Client::connect(address).query("CREATE TABLE behind (id int)");
    for sql in ["", ";", "SELECT 1", "SELECT 1; SELECT 2"] {
        let mut client = Client::connect(address);
        client.query("DELETE FROM behind");
        let answers = client.ask(&[run("INSERT INTO behind VALUES (1)", &[]), query(sql)]);
        // PostgreSQL 18 leaves the transaction open behind a query of one statement or none.
        let count = if answers.last().unwrap() == "Z I" { "D 1" } else { "D 0" };
        assert_eq!(Client::connect(address).query("SELECT count(*) FROM behind")[1], count, "{sql:?} {answers:?}");
    }
}

#[test]
fn wrong_messages_are_named() {
    let mut client = Client::connect(server());
    let ready = || parse("s", "SELECT $1 + 1, $2", &[INT4, TEXT]);
    assert_eq!(client.ask(&[ready(), sync()]), ["1", "Z I"]);
    let both = [Some(&b"1"[..]), Some(b"b")];
    for (wrong, expected) in [
        (
            bind("", "s", &[], &both[..1], &[]),
            "08P01 bind message supplies 1 parameters, but prepared statement \"s\" requires 2",
        ),
        (bind("", "s", &[0, 0, 0], &both, &[]), "08P01 bind message has 3 parameter formats but 2 parameters"),
        (bind("", "s", &[], &both, &[0, 0, 0]), "08P01 bind message has 3 result formats but query has 2 columns"),
        // An error in a value says which parameter it is.
        (
            bind("", "s", &[1], &[Some(b"123"), Some(b"b")], &[]),
            "08P01 insufficient data left in message [unnamed portal parameter $1]",
        ),
        (
            bind("p", "s", &[1], &[Some(b"12345"), Some(b"b")], &[]),
            "22P03 incorrect binary data format in bind parameter 1 [portal \"p\" parameter $1]",
        ),
        (
            bind("p", "s", &[], &[Some(b"x"), Some(b"b")], &[]),
            "22P02 invalid input syntax for type integer: \"x\" [portal \"p\" parameter $1 = '...']",
        ),
        (
            bind("", "s", &[], &[Some(b""), Some(b"b")], &[]),
            "22P02 invalid input syntax for type integer: \"\" [unnamed portal parameter $1 = '']",
        ),
        (
            bind("", "s", &[], &[Some(b"1"), Some(b"a\0b")], &[]),
            "22021 invalid byte sequence for encoding \"UTF8\": 0x00 [unnamed portal parameter $2]",
        ),
        (
            bind("", "s", &[], &[Some(b"1"), Some(b"\xe2\x82")], &[]),
            "22021 invalid byte sequence for encoding \"UTF8\": 0xe2 0x82 [unnamed portal parameter $2]",
        ),
        (message(b'B', &[b"\0s\0", &[0; 1]]), "08P01 insufficient data left in message"),
        (describe(b'X', ""), "08P01 invalid DESCRIBE message subtype 88"),
        (close(b'X', ""), "08P01 invalid CLOSE message subtype 88"),
        (message(b'H', &[b"?"]), "08P01 invalid message format"),
        (parse("", "SELECT 1; SELECT 2", &[]), "42601 cannot insert multiple commands into a prepared statement"),
    ] {
        assert_eq!(client.ask(&[wrong, sync()]), [format!("E ERROR {expected}"), "Z I".to_string()]);
    }
    // PostgreSQL says for which parameter that is.
    let wrong = client.ask(&[bind("", "s", &[7], &both, &[]), sync()]);
    assert!(wrong[0].starts_with("E ERROR 22023 unsupported format code: 7"), "{wrong:?}");
}

// ---- Too much of everything

#[test]
fn lemmadb_survives_huge_statements() {
    let address = server();
    let mut client = Client::connect(address);
    let deep = |count| format!("SELECT {}1{}", "abs(".repeat(count), ")".repeat(count));
    assert_eq!(client.query(&deep(100)), ["T abs:23", "D 1", "C SELECT 1", "Z I"]);
    let open = |what: &str| format!("SELECT {}", what.repeat(100_000));
    for sql in [deep(200), deep(100_000), open("NOT "), open("("), open("1 IN (")] {
        let answers = client.query(&sql);
        assert!(answers[0].starts_with("E ERROR 54001 stack depth limit exceeded"), "{answers:?}");
    }
    let long = "x".repeat(5_000_000);
    assert_eq!(client.query(&format!("SELECT '{long}'"))[1].len(), 2 + long.len());
    let wide = format!("SELECT {}1", "1, ".repeat(1664));
    assert_eq!(client.query(&wide), ["E ERROR 54011 target lists can have at most 1664 entries", "Z I"]);
    // The change isn't made either.
    client.query("CREATE TABLE narrow (id int)");
    let answers = client.query(&format!("INSERT INTO narrow VALUES (1) RETURNING {}id", "id, ".repeat(1664)));
    assert_eq!(answers, ["E ERROR 54011 target lists can have at most 1664 entries", "Z I"]);
    assert_eq!(client.query("SELECT count(*) FROM narrow")[1], "D 0");
    // The protocol can't send more parameters than this, and here none comes at all.
    let answers = client.ask(&[parse("", "SELECT $65535::int", &[]), bind("", "", &[], &[], &[]), sync()]);
    assert!(answers[answers.len() - 2].starts_with("E ERROR"), "{answers:?}");
}

#[test]
fn lemmadb_limits_what_a_client_keeps() {
    let mut client = Client::connect(server());
    // The one without a name has a place beside them, since drivers send most queries as that one.
    let mut fill = |one: &dyn Fn(&str) -> Vec<u8>, refused: &str| {
        let unnamed = || run("SELECT 1", &[]);
        let named: Vec<_> = (0..1000).map(|i| one(&format!("n{i}"))).collect();
        let answers = client.ask(&[unnamed(), named.concat(), unnamed(), one("more"), sync()]);
        assert_eq!(answers[1004..], ["1", "2", "D 1", "C SELECT 1", refused, "Z I"]);
    };
    fill(&|name| parse(name, "SELECT 1", &[]), "E ERROR 53400 too many prepared statements");
    fill(&|name| bind(name, "n1", &[], &[], &[]), "E ERROR 53400 too many portals");
    assert_eq!(client.query("SELECT 1"), ["T ?column?:23", "D 1", "C SELECT 1", "Z I"]);

    // The texts of the statements and the parameters of the portals have one limit together.
    let mut client = Client::connect(server());
    let (large, small) = ("x".repeat(33 << 20), 1 << 16);
    let portal = |name: &str, size: usize| bind(name, "echo", &[], &[Some(&large.as_bytes()[..size])], &[]);
    let comment = |name: &str, size: usize| parse(name, &format!("--{}", &large[..size]), &[]);
    let refused = "E ERROR 53400 too many prepared statements and portals";
    let echo = parse("echo", "SELECT length($1)", &[TEXT]);
    let both = [echo, comment("long", large.len()), portal("a", large.len())];
    let more = [portal("b", 100), portal("c", small), sync()];
    assert_eq!(client.ask(&[both.concat(), more.concat()]), ["1", "1", "2", "2", refused, "Z I"]);
    // The portals are gone now, and the statements are still there.
    let again = [portal("a", large.len()), comment("short", small), sync()];
    assert_eq!(client.ask(&again), ["2", refused, "Z I"]);
    // A portal keeps the text of its statement, also once that is closed.
    let closed = [bind("d", "long", &[], &[], &[]), close(b'S', "long")].concat();
    assert_eq!(client.ask(&[closed, again.concat()]), ["2", "3", "2", refused, "Z I"]);
    assert_eq!(client.ask(&again), ["2", "1", "Z I"]);

    // A PREPARE counts with what its statement has in SQL. Two of these fill what the comments leave.
    let mut client = Client::connect(server());
    let half = (32 << 20) - small;
    assert_eq!(client.ask(&[comment("one", half), comment("two", half), sync()]), ["1", "1", "Z I"]);
    let prepare = |name: &str| query(&format!("PREPARE {name} AS SELECT '{}'", &large[..small]));
    for (sent, answer) in [
        (prepare("a"), "C PREPARE"),
        (prepare("b"), "C PREPARE"),
        (prepare("c"), refused),
        (query("DEALLOCATE a"), "C DEALLOCATE"),
        (prepare("c"), "C PREPARE"),
    ] {
        assert_eq!(client.ask(&[sent]), [answer, "Z I"]);
    }
}

/// The number of the table and that of the column in it, for each column of the answers
fn origins(client: &mut Client, messages: &[Vec<u8>]) -> Vec<(i32, i16)> {
    client.send(&messages.concat());
    let mut origins = Vec::new();
    while let Some((kind, body)) = client.message().filter(|(kind, _)| *kind != b'Z') {
        let mut body = Reader(&body);
        for _ in 0..if kind == b'T' { body.int16() } else { 0 } {
            body.string();
            origins.push((body.int32(), body.int16()));
            body.take(12);
        }
    }
    origins
}

/// sqlx and pgjdbc ask the catalog about a column by the numbers that they get here.
#[test]
fn a_column_says_which_one_of_which_table_it_is() {
    let mut client = Client::connect(server());
    let number = |client: &mut Client, name: &str| -> i32 {
        client.query(&format!("SELECT '{name}'::regclass::oid"))[1][2..].parse().unwrap()
    };
    let ask = |name: &str| [describe(b'S', name), bind("", name, &[], &[], &[]), describe(b'P', ""), sync()].concat();
    client.query("CREATE TABLE origin (a int, b text); CREATE TABLE other (id serial, a int)");
    let (origin, other) = (number(&mut client, "origin"), number(&mut client, "other"));
    let sql = "SELECT b, a + 1, x.a, b AS c, b::text FROM origin AS x";
    let expected = [(origin, 2), (0, 0), (origin, 1), (origin, 2), (origin, 2)];
    assert_eq!(origins(&mut client, &[query(sql)]), expected);
    assert_eq!(origins(&mut client, &[parse("kept", sql, &[]), ask("kept")]), [expected, expected].concat());
    let sql = "WITH w AS (SELECT * FROM other) SELECT *, count(*) FROM origin JOIN (SELECT a, id FROM w) AS o USING (a) \
               GROUP BY a, b, id";
    assert_eq!(origins(&mut client, &[query(sql)]), [(origin, 1), (origin, 2), (other, 1), (0, 0)]);
    let sql = "INSERT INTO other (a) VALUES (1) RETURNING a, id; SELECT relname FROM pg_class LIMIT 1";
    assert_eq!(origins(&mut client, &[query(sql)]), [(other, 2), (other, 1), (1259, 2)]);
    // Those of a view are its own, and not those of the table that it reads.
    client.query("CREATE VIEW seen AS SELECT b, a FROM origin");
    let seen = number(&mut client, "seen");
    assert_eq!(origins(&mut client, &[query("SELECT a, b FROM seen")]), [(seen, 2), (seen, 1)]);
    // A table that was made anew has other places for the same columns.
    client.query("DROP TABLE origin CASCADE; CREATE TABLE origin (b text, c int, a int)");
    let origin = number(&mut client, "origin");
    let expected = [(origin, 1), (0, 0), (origin, 3), (origin, 1), (origin, 1)];
    for _ in 0..2 {
        assert_eq!(origins(&mut client, &[ask("kept")]), [expected, expected].concat());
    }
}

#[test]
fn a_changed_table_never_gives_the_wrong_columns() {
    let mut client = Client::connect(server());
    client.query("CREATE TABLE changing (id int, name text); INSERT INTO changing VALUES (1, 'one')");
    let select = || [bind("", "all", &[], &[], &[]), execute("", 0), sync()].concat();
    let insert = || [bind("", "add", &[1], &[Some(&2i32.to_be_bytes())], &[]), execute("", 0), sync()].concat();
    let ready = [parse("all", "SELECT * FROM changing", &[]), parse("add", "INSERT INTO changing VALUES ($1)", &[])];
    client.ask(&[ready.concat(), sync()]);
    assert_eq!(client.ask(&[select()]), ["2", "D 1|one", "C SELECT 1", "Z I"]);
    // Another table, or an index, makes no difference to them.
    client.query("CREATE TABLE changing_too (id int); CREATE INDEX ON changing (id)");
    assert_eq!(client.ask(&[select()]), ["2", "D 1|one", "C SELECT 1", "Z I"]);
    let ask = || [describe(b'S', "all"), sync()].concat();
    client.query("DROP TABLE changing, changing_too");
    let gone = "E ERROR 42P01 relation \"changing\" does not exist @15";
    assert_eq!(client.ask(&[select()]), [gone, "Z I"]);
    assert_eq!(client.ask(&[ask()]), ["t", gone, "Z I"]);
    // The table is back with other columns, which the client doesn't expect.
    client.query("CREATE TABLE changing (name text, more int, id int); INSERT INTO changing VALUES ('two', 2, 2)");
    let other = "E ERROR 0A000 cached plan must not change result type RevalidateCachedQuery";
    for _ in 0..2 {
        assert_eq!(client.ask(&[select()]), [other, "Z I"]);
        assert_eq!(client.ask(&[ask()]), ["t", other, "Z I"]);
    }
    // The parameter is still an integer. It either becomes a text or is refused, and is never kept as it is.
    let answers = client.ask(&[insert()]);
    let is_refused = answers[answers.len() - 2].starts_with("E ERROR");
    assert!(is_refused || answers.contains(&"C INSERT 0 1".to_string()), "{answers:?}");
    let names = client.query("SELECT name FROM changing WHERE name <> 'two'");
    assert_eq!(names.contains(&"D 2".to_string()), !is_refused, "{names:?}");
    // It is the same with what only this transaction has changed, and with what it has taken back.
    let prepare = || [close(b'S', "all"), parse("all", "SELECT * FROM changing", &[]), sync()].concat();
    let change = "ALTER TABLE changing ADD late int";
    client.ask(&[prepare()]);
    client.query(&format!("BEGIN; {change}"));
    assert_eq!(client.ask(&[ask()]), ["t", other, "Z E"]);
    for (before, after, state) in [("BEGIN", "ROLLBACK", "Z I"), ("BEGIN; SAVEPOINT a", "ROLLBACK TO a", "Z E")] {
        client.query("ROLLBACK");
        client.query(&format!("{before}; {change}"));
        client.ask(&[prepare()]);
        client.query(after);
        assert_eq!(client.ask(&[ask()]), ["t", other, state], "{after}");
    }
}

#[test]
fn a_date_literal_uses_parse_order_and_a_parameter_uses_bind_order() {
    let mut client = Client::connect(server());
    client.query("SET DateStyle TO 'ISO, MDY'");
    client.ask(&[parse("days", "SELECT '01/02/03'::date, $1::date", &[]), sync()]);
    client.query("SET DateStyle TO 'ISO, DMY'");
    let run = [bind("", "days", &[], &[Some(b"01/02/03")], &[]), execute("", 0), sync()];
    assert_eq!(client.ask(&run), ["2", "D 2003-01-02|2003-02-01", "C SELECT 1", "Z I"]);
}

#[test]
fn copy_frames_and_rollback() {
    let mut c = Client::connect(server());
    c.query("CREATE TABLE incoming (n int PRIMARY KEY, v text)");
    c.send(&query("COPY incoming FROM STDIN CSV HEADER"));
    assert_eq!(c.message(), Some((b'G', vec![0, 0, 2, 0, 0, 0, 0])));
    for chunk in b"n,v\n1,\"a,b\"\n2,\"two\nlines\"\n3,\n4,\"\"\n".chunks(2) {
        c.send(&message(b'd', &[chunk]));
    }
    assert_eq!(c.ask(&[message(b'c', &[])]), ["C COPY 4", "Z I"]);
    c.send(&query("COPY (SELECT * FROM incoming ORDER BY n) TO STDOUT CSV HEADER"));
    assert_eq!(c.message(), Some((b'H', vec![0, 0, 2, 0, 0, 0, 0])));
    for row in ["n,v\n", "1,\"a,b\"\n", "2,\"two\nlines\"\n", "3,\n", "4,\"\"\n"] {
        assert_eq!(c.message(), Some((b'd', row.as_bytes().to_vec())));
    }
    assert_eq!(c.message(), Some((b'c', vec![])));
    assert_eq!(c.answers(), ["C COPY 4", "Z I"]);
    for (data, code) in [("5\tok\n1\tduplicate\n", "23505"), ("6\tok\nbad\tbad\n", "22P02"), ("7\n", "22P04")] {
        c.send(&query("COPY incoming FROM STDIN"));
        assert_eq!(c.message().unwrap().0, b'G');
        let answer = c.ask(&[message(b'd', &[data.as_bytes()]), message(b'c', &[])]);
        assert!(answer[0].starts_with(&format!("E ERROR {code}")), "{answer:?}");
        assert_eq!(c.query("SELECT count(*) FROM incoming"), ["T count:20", "D 4", "C SELECT 1", "Z I"]);
    }
    c.query("BEGIN");
    c.send(&query("COPY incoming FROM STDIN"));
    assert_eq!(c.message().unwrap().0, b'G');
    let failed = c.ask(&[message(b'f', &[b"cancelled\0"])]);
    assert!(failed[0].starts_with("E ERROR 57014"), "{failed:?}");
    assert_eq!(failed[1], "Z E");
    c.query("ROLLBACK");
    c.query("DROP TABLE incoming");
}

#[test]
fn a_nologin_role_can_be_selected_but_cannot_open_a_session() {
    let address = server();
    let mut owner = Client::connect(address);
    assert_eq!(owner.query("CREATE ROLE report_reader NOLOGIN"), ["C CREATE ROLE", "Z I"]);
    let mut client = Client::dial(address);
    client.send(&startup(3 << 16, &["user", "report_reader"]));
    assert_eq!(client.answers(), ["R", "E FATAL 28000 role \"report_reader\" is not permitted to log in"]);
    // ParameterStatus is sent only if the login's superuser flag changes.
    let was_superuser = owner.query("SHOW is_superuser")[1] == "D on";
    let expected = if was_superuser { &["C SET", "S is_superuser off", "Z I"][..] } else { &["C SET", "Z I"] };
    assert_eq!(owner.query("SET ROLE report_reader"), expected);
    assert_eq!(owner.query("SHOW is_superuser")[1], "D off");
    assert_eq!(owner.query("SELECT current_user, session_user")[1], "D report_reader|postgres");
    let expected = if was_superuser { &["C RESET", "S is_superuser on", "Z I"][..] } else { &["C RESET", "Z I"] };
    assert_eq!(owner.query("RESET ROLE"), expected);
    assert_eq!(owner.query("DROP ROLE report_reader"), ["C DROP ROLE", "Z I"]);
}

#[test]
fn enum_parameters_use_the_label_in_both_formats() {
    let mut client = Client::connect(server());
    client.query("CREATE TYPE lane AS ENUM ('z','a'); CREATE TABLE lanes(p lane)");
    let sql = "INSERT INTO lanes VALUES ($1) RETURNING p";
    let ask = [
        parse("push", sql, &[]),
        bind("", "push", &[1], &[Some(b"a")], &[1]),
        execute("", 0),
        bind("", "push", &[0], &[Some(b"z")], &[0]),
        execute("", 0),
        sync(),
    ];
    assert_eq!(client.ask(&ask), ["1", "2", "D a", "C INSERT 0 1", "2", "D z", "C INSERT 0 1", "Z I"]);
    client.query("ALTER TYPE lane ADD VALUE 'b' BEFORE 'a'");
    let ask = [
        parse("find", "SELECT p FROM lanes WHERE p = $1", &[]),
        bind("", "find", &[1], &[Some(b"a")], &[1]),
        execute("", 0),
        sync(),
    ];
    assert_eq!(client.ask(&ask), ["1", "2", "D a", "C SELECT 1", "Z I"]);
    client.query("DROP TABLE lanes; DROP TYPE lane");
}

#[test]
fn binary_copy_frames_can_split_anywhere_in_a_field_or_header() {
    let mut c = Client::connect(server());
    c.query("CREATE TABLE pieces(n int PRIMARY KEY, v bytea)");
    c.send(&query("COPY pieces FROM STDIN WITH (FORMAT 'binary')"));
    let formats = vec![1, 0, 2, 0, 1, 0, 1];
    assert_eq!(c.message(), Some((b'G', formats.clone())));
    let header = b"PGCOPY\n\xff\r\n\0\0\0\0\0\0\0\0\0";
    let row = b"\0\x02\0\0\0\x04\0\0\0\x05\0\0\0\x03\xff\0\x01";
    let end = b"\xff\xff";
    let mut extended = header.to_vec();
    extended[18] = 2;
    extended.extend([1, 2]);
    for piece in [extended.as_slice(), row, end] {
        for byte in piece.chunks(1) {
            c.send(&message(b'd', &[byte]));
        }
    }
    assert_eq!(c.ask(&[message(b'c', &[])]), ["C COPY 1", "Z I"]);
    c.send(&query("COPY pieces TO STDOUT BINARY"));
    assert_eq!(c.message(), Some((b'H', formats)));
    assert_eq!(c.message(), Some((b'd', [header.as_slice(), row].concat())));
    assert_eq!(c.message(), Some((b'd', end.to_vec())));
    assert_eq!(c.message(), Some((b'c', vec![])));
    assert_eq!(c.answers(), ["C COPY 1", "Z I"]);
    c.send(&query("COPY (SELECT n FROM pieces WHERE false) TO STDOUT (FORMAT binary)"));
    assert_eq!(c.message(), Some((b'H', vec![1, 0, 1, 0, 1])));
    assert_eq!(c.message(), Some((b'd', [header.as_slice(), end].concat())));
    assert_eq!(c.message(), Some((b'c', vec![])));
    assert_eq!(c.answers(), ["C COPY 0", "Z I"]);
    c.query("DROP TABLE pieces");
}

#[test]
fn binary_bit_strings_pack_high_bits_first() {
    let mut client = Client::connect(server());
    client.query("CREATE TABLE bit_masks (k bit(3), v varbit(9))");
    let ask = [
        parse("", "INSERT INTO bit_masks VALUES ($1,$2) RETURNING k,v", &[]),
        describe(b'S', ""),
        bind("", "", &[1], &[Some(&[0, 0, 0, 3, 0xa0]), Some(&[0, 0, 0, 9, 0xaa, 0x80])], &[1]),
        execute("", 0),
        sync(),
    ];
    let row = "D [0, 0, 0, 3, 160]|[0, 0, 0, 9, 170, 128]";
    assert_eq!(client.ask(&ask), ["1", "t 1560 1562", "T k:1560(3) v:1562(9)", "2", row, "C INSERT 0 1", "Z I"]);
    assert_eq!(client.query("SELECT * FROM bit_masks")[1], "D 101|101010101");
    client.query("DROP TABLE bit_masks");
}

#[test]
fn binary_timetz_carries_local_microseconds_and_seconds_west() {
    let mut client = Client::connect(server());
    client.query("CREATE TABLE clock_samples (t timetz(3))");
    let bytes = [0, 0, 0, 8, 0x85, 0x87, 0xae, 0, 0xff, 0xff, 0x73, 0x60];
    let ask = [
        parse("", "INSERT INTO clock_samples VALUES ($1) RETURNING t", &[]),
        describe(b'S', ""),
        bind("", "", &[1], &[Some(&bytes)], &[1]),
        execute("", 0),
        sync(),
    ];
    let row = "D [0, 0, 0, 8, 133, 135, 174, 0, 255, 255, 115, 96]";
    assert_eq!(client.ask(&ask), ["1", "t 1266", "T t:1266(3)", "2", row, "C INSERT 0 1", "Z I"]);
    assert_eq!(client.query("SELECT t FROM clock_samples")[1], "D 10:10:00+10");
    let explicit = [parse("", "SELECT $1", &[1266]), bind("", "", &[1], &[Some(&bytes)], &[]), execute("", 0), sync()];
    assert_eq!(client.ask(&explicit), ["1", "2", "D 10:10:00+10", "C SELECT 1", "Z I"]);
    client.query("DROP TABLE clock_samples");
}

#[test]
fn composite_result_has_a_type_and_length_for_each_field() {
    let mut client = Client::connect(server());
    client.query("CREATE TYPE sample_pair AS (x int, y text)");
    let ask = [
        parse("", "SELECT ROW($1,$2)::sample_pair", &[]),
        bind("", "", &[0], &[Some(b"7"), None], &[1]),
        execute("", 0),
        sync(),
    ];
    let row = "D [0, 0, 0, 2, 0, 0, 0, 23, 0, 0, 0, 4, 0, 0, 0, 7, 0, 0, 0, 25, 255, 255, 255, 255]";
    assert_eq!(client.ask(&ask), ["1", "2", row, "C SELECT 1", "Z I"]);
    client.query("DROP TYPE sample_pair");
}

#[test]
fn composite_columns_accept_text_parameters_and_return_binary_fields() {
    let mut client = Client::connect(server());
    client.query("CREATE TYPE sample_value AS (x int, y text); CREATE TABLE stored_values(v sample_value)");
    let ask = [
        parse("save", "INSERT INTO stored_values VALUES ($1) RETURNING v", &[]),
        bind("", "save", &[0], &[Some(b"(7,)")], &[1]),
        execute("", 0),
        sync(),
    ];
    let row = "D [0, 0, 0, 2, 0, 0, 0, 23, 0, 0, 0, 4, 0, 0, 0, 7, 0, 0, 0, 25, 255, 255, 255, 255]";
    assert_eq!(client.ask(&ask), ["1", "2", row, "C INSERT 0 1", "Z I"]);
    let packed = |words: &[i32]| words.iter().flat_map(|word| word.to_be_bytes()).collect::<Vec<_>>();
    let good = packed(&[2, 23, 4, 7, 25, -1]);
    let ask = [bind("", "save", &[1], &[Some(&good)], &[1]), execute("", 0), sync()];
    assert_eq!(client.ask(&ask), ["2", row, "C INSERT 0 1", "Z I"]);
    let wrong_type = "42804 binary data has type 25 (text) instead of expected 23 (integer) in record column 1";
    let wrong_null =
        "42804 binary data has type 1043 (character varying) instead of expected 25 (text) in record column 2";
    for (data, why) in [
        (vec![], "08P01 insufficient data left in message"),
        (packed(&[1]), "42804 wrong number of columns: 1, expected 2"),
        (packed(&[-1]), "42804 wrong number of columns: -1, expected 2"),
        (packed(&[2, 25, 4, 7, 25, -1]), wrong_type),
        (packed(&[2, 23, -1, 1043, -1]), wrong_null),
        (packed(&[2, 23, -2, 25, -1]), "22P03 insufficient data left in message"),
        (packed(&[2, 23, i32::MAX]), "22P03 insufficient data left in message"),
        (packed(&[2, 23, 8, 7, 0, 25, -1]), "22P03 improper binary format in record column 1"),
        (packed(&[2, 23, 4, 7, 25, -1, 0]), "22P03 incorrect binary data format in bind parameter 1"),
        (packed(&[2, 23, 4, 7, 25, 1]), "22P03 insufficient data left in message"),
    ] {
        let ask = [bind("", "save", &[1], &[Some(&data)], &[0]), execute("", 0), sync()];
        let error = format!("E ERROR {why} [unnamed portal parameter $1]");
        assert_eq!(client.ask(&ask), [error.as_str(), "Z I"]);
    }
    assert_eq!(client.query("SELECT count(*) FROM stored_values WHERE (v).x=7")[1], "D 2");
    client.query("DROP TABLE stored_values; DROP TYPE sample_value");
}

#[test]
fn composite_parameters_use_the_named_oid_and_apply_member_lengths() {
    let mut client = Client::connect(server());
    client.query("CREATE TYPE packed_item AS (id int, label varchar(3))");
    let oid = client.query("SELECT 'packed_item'::regtype::oid")[1].strip_prefix("D ").unwrap().parse().unwrap();
    let packet = |text: &[u8]| {
        let words = [2, 23, 4, -3, 1043, text.len() as i32];
        words.into_iter().flat_map(i32::to_be_bytes).chain(text.iter().copied()).collect::<Vec<_>>()
    };
    let good = packet(b"tag");
    let ask = [
        parse("echo", "SELECT $1, ($1).id", &[oid]),
        bind("", "echo", &[1], &[Some(&good)], &[0]),
        execute("", 0),
        sync(),
    ];
    assert_eq!(client.ask(&ask), ["1", "2", "D (-3,tag)|-3", "C SELECT 1", "Z I"]);
    let ask = [bind("", "echo", &[1], &[None], &[1]), execute("", 0), sync()];
    assert_eq!(client.ask(&ask), ["2", "D NULL|NULL", "C SELECT 1", "Z I"]);
    let long = packet(b"toolong");
    let ask = [bind("", "echo", &[1], &[Some(&long)], &[0]), execute("", 0), sync()];
    let error = "E ERROR 22001 value too long for type character varying(3) [unnamed portal parameter $1]";
    assert_eq!(client.ask(&ask), [error, "Z I"]);
    client.query("DROP TYPE packed_item");
}

#[test]
fn sql_cursors_and_protocol_portals_share_names_and_close_each_other() {
    let mut client = Client::connect(server());
    client.query("BEGIN; DECLARE page CURSOR FOR SELECT 1; SAVEPOINT before_bind");
    let open = [parse("source", "SELECT 2", &[]), bind("page", "source", &[], &[], &[]), sync()];
    assert_eq!(client.ask(&open), ["1", "E ERROR 42P03 cursor \"page\" already exists", "Z E"]);
    client.query("ROLLBACK TO before_bind");
    assert_eq!(client.ask(&[close(b'P', "page"), sync()]), ["3", "Z T"]);
    assert_eq!(client.ask(&[bind("page", "source", &[], &[], &[]), sync()]), ["2", "Z T"]);
    client.query("SAVEPOINT before_declare");
    assert_eq!(
        client.query("DECLARE page CURSOR FOR SELECT 3"),
        ["E ERROR 42P03 cursor \"page\" already exists", "Z E"]
    );
    client.query("ROLLBACK TO before_declare");
    assert_eq!(client.query("CLOSE page"), ["C CLOSE CURSOR", "Z T"]);
    assert_eq!(client.ask(&[execute("page", 0), sync()]), ["E ERROR 34000 portal \"page\" does not exist", "Z E"]);
}

#[test]
fn sql_fetch_describes_and_delivers_rows_through_a_protocol_portal() {
    let mut client = Client::connect(server());
    client.query("BEGIN");
    let open = [
        parse("open", "DECLARE cur SCROLL CURSOR FOR SELECT id FROM generate_series(1, $1::int) AS s(id)", &[]),
        describe(b'S', "open"),
        bind("", "open", &[], &[Some(b"4")], &[]),
        execute("", 0),
        sync(),
    ];
    assert_eq!(client.ask(&open), ["1", "t 23", "n", "2", "C DECLARE CURSOR", "Z T"]);
    let read = [
        parse("read", "FETCH 3 FROM cur", &[]),
        describe(b'S', "read"),
        bind("rows", "read", &[], &[], &[]),
        describe(b'P', "rows"),
        execute("rows", 2),
        execute("rows", 0),
        sync(),
    ];
    assert_eq!(client.ask(&read), ["1", "t", "T id:23", "2", "T id:23", "D 1", "D 2", "s", "D 3", "C FETCH 1", "Z T"]);
    assert_eq!(client.query("FETCH ALL cur"), ["T id:23", "D 4", "C FETCH 1", "Z T"]);
}

#[test]
fn the_protocol_can_resume_a_sql_cursor_and_inspect_bound_portals() {
    let mut client = Client::connect(server());
    client.query("BEGIN; DECLARE page SCROLL CURSOR FOR SELECT 1 AS k");
    let read = [describe(b'P', "page"), execute("page", 1), sync()];
    assert_eq!(client.ask(&read), ["T k:23", "D 1", "s", "Z T"]);
    assert_eq!(client.ask(&[execute("page", 0), sync()]), ["C SELECT 0", "Z T"]);
    assert_eq!(client.query("FETCH PRIOR page"), ["T k:23", "D 1", "C FETCH 1", "Z T"]);
    client.query("CLOSE page");
    client.ask(&[parse("source", "SELECT 2 AS k", &[]), bind("p", "source", &[], &[], &[]), sync()]);
    let shown = client.query("SELECT name, statement, is_scrollable FROM pg_cursors");
    assert_eq!(shown[1], "D p|SELECT 2 AS k|f");
}
