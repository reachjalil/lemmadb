//! PostgreSQL's protocol, version 3, so that `psql` and ordinary drivers can connect.
//! <https://www.postgresql.org/docs/18/protocol.html>
//!
//! Each client has a thread, which reads a message, does what it says and adds the answers to a
//! buffer. The buffer goes out in one write when the client waits for it. Nothing that a client
//! says is trusted: a length is only a claim until the bytes are there.
//!
//! SCRAM checks passwords when configured. Connections have no encryption, so use a loopback address.

mod copy;
pub(crate) mod scram;
pub use scram::Passwords;

use crate::sql::types::{Style, check_text};
use crate::sql::{Connection, Login, OTHER_COLUMNS, PreparedText, Settings, Status, check_room, no_statement};
use crate::{Answer, CancelToken, Column, Database, Error, Type, Value};
use std::collections::HashMap;
use std::hash::{BuildHasher, RandomState};
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};
use std::{mem, thread, vec};

/// How many clients there can be at once
const CLIENTS: usize = 100;
/// The largest message. One commit can't write more than this either.
const LARGEST: usize = 64 << 20;
/// The largest row of an answer, as in PostgreSQL
const LARGEST_ROW: usize = 1 << 30;
/// The largest first message, as in PostgreSQL
const LARGEST_FIRST: usize = 10_000;
/// How long a client may take until it has said who it is
const PATIENCE: Duration = Duration::from_secs(10);
/// The stack of a client's thread, well above what a statement may need by the parser's limits. Only what is
/// used takes memory.
const STACK: usize = 16 << 20;
/// Answers go out when the client waits for them, and before that once there are this many bytes.
const ENOUGH: usize = 64 << 10;

/// Protocol 3.2, the newest that PostgreSQL 18 speaks
const NEWEST: u32 = (3 << 16) | 2;
/// What a first message can ask for in place of a version of the protocol
const CANCEL: u32 = 80_877_102;
const TLS: u32 = 80_877_103;
const GSSAPI: u32 = 80_877_104;

/// All of a Sync: its kind, and a length that counts only itself
const SYNC: &[u8] = b"S\0\0\0\x04";

/// What stops the statement of each client, by the number and the secret that the client was told
#[derive(Clone, Default)]
struct Tokens(Arc<Mutex<HashMap<(i32, i32), CancelToken>>>);

impl Tokens {
    fn all(&self) -> MutexGuard<'_, HashMap<(i32, i32), CancelToken>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A client among the tokens, until it goes away
struct Listed {
    tokens: Tokens,
    key: (i32, i32),
}

impl Listed {
    fn new(tokens: &Tokens, number: u32, token: CancelToken) -> Listed {
        // The system's own random numbers are in this hash, so nobody can guess it from the number.
        let key = (number as i32, RandomState::new().hash_one(number) as i32);
        tokens.all().insert(key, token);
        Listed { tokens: tokens.clone(), key }
    }
}

impl Drop for Listed {
    fn drop(&mut self) {
        self.tokens.all().remove(&self.key);
    }
}

/// Gives the client behind this socket its session.
pub(crate) type Connect = dyn Fn(Login, &Arc<TcpStream>) -> Result<Connection, Error> + Send + Sync;

/// Serves each connection on a thread of its own, until the listener is gone. There is one database, so a client reaches
/// it by any name. [`Databases`](crate::databases::Databases) can have several.
pub fn serve(db: &Database, listener: TcpListener) -> io::Result<()> {
    let db = db.clone();
    serve_with(Arc::new(move |login, _| Ok(db.connect_as(login))), listener, None)
}

pub(crate) fn serve_with(connect: Arc<Connect>, listener: TcpListener, passwords: Option<Passwords>) -> io::Result<()> {
    let passwords = passwords.map(Arc::new);
    // Each thread holds a clone, so the clones count the clients.
    let seats = Arc::new(());
    let tokens = Tokens::default();
    let mut number: u32 = 0;
    loop {
        let stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(error) if is_gone(&error) => return Err(error),
            Err(_) => {
                thread::sleep(Duration::from_millis(50));
                continue;
            }
        };
        number = number.wrapping_add(1);
        let seat = seats.clone();
        let clients = Arc::strong_count(&seats) - 1;
        // To tell a client that there is no room takes a thread for a moment, so that has a limit too.
        if clients > 2 * CLIENTS {
            continue;
        }
        let passwords = passwords.clone();
        let (connect, tokens) = (connect.clone(), tokens.clone());
        // If the system has no thread to give, this client's connection closes and the others go on.
        let thread = thread::Builder::new().name("lemmadb client".to_string()).stack_size(STACK);
        let _ = thread.spawn(move || {
            let _seat = seat;
            // An error here means that the client went away.
            let place = Place { number, is_full: clients > CLIENTS, tokens, passwords, patience: PATIENCE };
            let _ = stream.set_nodelay(true).and_then(|()| talk(&*connect, stream, place));
        });
    }
}

/// Whether there is no listener any more. All other errors pass: a client gave up, or the system has no memory or
/// no file to give right now. The clients that are here already have nothing to do with it.
fn is_gone(error: &io::Error) -> bool {
    // EBADF, EINVAL, and ENOTSOCK, which has another number on a Mac than on Linux
    matches!(error.raw_os_error(), Some(9 | 22 | 38 | 88))
}

/// What a client finds as it comes in
struct Place {
    passwords: Option<Arc<Passwords>>,
    number: u32,
    /// Whether there is no room for it
    is_full: bool,
    tokens: Tokens,
    /// How long it may take until it has said who it is
    patience: Duration,
}

/// Everything from a client's first byte to its last.
fn talk(connect: &Connect, stream: TcpStream, place: Place) -> io::Result<()> {
    let socket = Socket { stream: Arc::new(stream), deadline: Some(Instant::now() + place.patience) };
    let mut client = Client { input: BufReader::new(socket), out: Vec::new() };
    let end = match client.start(connect, &place) {
        Ok(Some((sql, _listed))) => Session::new(&mut client, sql).run(),
        Ok(None) => Ok(()),
        Err(stop) => Err(stop),
    };
    match end {
        Ok(()) => Ok(()),
        Err(Stop::Gone(error)) => Err(error),
        Err(Stop::Fatal(error) | Stop::Error(error) | Stop::Sql(error)) => {
            put_problem(&mut client.out, b'E', "FATAL", &error, None);
            client.flush()
        }
    }
}

/// Why a message wasn't done.
enum Stop {
    /// The client went away, or it doesn't speak this protocol.
    Gone(io::Error),
    /// An error in a message. The connection goes on.
    Error(Error),
    /// An error of the session, which has seen to its transaction already. Its place in the SQL text counts characters
    /// from 1 here.
    Sql(Error),
    /// An error after which client and server can't understand each other any more
    Fatal(Error),
}

impl Stop {
    /// An error in this text. The protocol counts characters, and [`Error::at`] counts bytes.
    fn within(text: &str, error: Error) -> Stop {
        let before = error.at.and_then(|at| text.get(..at));
        let at = before.map(|before| before.chars().count() + 1);
        Stop::Sql(Error { at, ..error })
    }
}

impl From<io::Error> for Stop {
    fn from(error: io::Error) -> Stop {
        Stop::Gone(error)
    }
}

impl From<Error> for Stop {
    fn from(error: Error) -> Stop {
        Stop::Error(error)
    }
}

/// A socket that stops reading at its deadline, however slowly the bytes come in.
struct Socket {
    stream: Arc<TcpStream>,
    deadline: Option<Instant>,
}

impl Read for Socket {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if let Some(deadline) = self.deadline {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(ErrorKind::TimedOut.into());
            }
            self.stream.set_read_timeout(Some(left))?;
        }
        (&*self.stream).read(buffer)
    }
}

/// A client's socket, and the answers that wait to be sent.
struct Client {
    input: BufReader<Socket>,
    out: Vec<u8>,
}

impl Client {
    fn flush(&mut self) -> io::Result<()> {
        (&*self.input.get_ref().stream).write_all(&self.out)?;
        self.out.clear();
        // One large row shouldn't hold on to its memory.
        self.out.shrink_to(2 * ENOUGH);
        Ok(())
    }

    /// Reads this many bytes. It takes memory as they come in, and none for the number alone.
    fn bytes(&mut self, count: usize) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        (&mut self.input).take(count as u64).read_to_end(&mut bytes)?;
        if bytes.len() == count { Ok(bytes) } else { Err(ErrorKind::UnexpectedEof.into()) }
    }

    fn length(&mut self) -> io::Result<usize> {
        let mut bytes = [0; 4];
        self.input.read_exact(&mut bytes)?;
        Ok(u32::from_be_bytes(bytes) as usize)
    }

    /// Sets how long the client may take from now on.
    fn wait_for(&mut self, patience: Option<Duration>) -> io::Result<()> {
        let socket = self.input.get_mut();
        if patience.is_none() && socket.deadline.is_some() {
            socket.stream.set_read_timeout(None)?;
        }
        socket.deadline = patience.map(|patience| Instant::now() + patience);
        Ok(())
    }

    /// The next message: its kind and what is in it. All of it has to come in within this time, since a client that
    /// stops within a message would otherwise keep what its transaction has locked for good.
    fn message(&mut self, patience: Option<(Duration, Error)>) -> Result<(u8, Vec<u8>), Stop> {
        let (time, late) = patience.unzip();
        self.wait_for(time)?;
        let message = self.next_message().map_err(|stop| match (stop, late) {
            (Stop::Gone(error), Some(late)) if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                Stop::Fatal(late)
            }
            (stop, _) => stop,
        })?;
        self.wait_for(None)?;
        Ok(message)
    }

    fn next_message(&mut self) -> Result<(u8, Vec<u8>), Stop> {
        let mut kind = [0];
        self.input.read_exact(&mut kind)?;
        let [kind] = kind;
        if !b"BCDEFHPQSXcdf".contains(&kind) {
            return Err(Stop::Fatal(violation(format!("invalid frontend message type {kind}"))));
        }
        let length = self.length()?;
        if !(4..=LARGEST).contains(&length) {
            let error = violation("invalid message length").hint("A message can have up to 64 MiB.");
            return Err(Stop::Fatal(error));
        }
        Ok((kind, self.bytes(length - 4)?))
    }

    /// Gets to know the client and gives it a session, or `None` if it only wanted to cancel a statement.
    fn start(&mut self, connect: &Connect, place: &Place) -> Result<Option<(Connection, Listed)>, Stop> {
        let Some(hello) = self.hello(&place.tokens)? else {
            return Ok(None);
        };
        if place.is_full {
            return Err(Error::new("53300", "sorry, too many clients already").into());
        }
        let strict = place.passwords.as_ref().is_some_and(|p| p.require_roles);
        // A database verifier has priority over the file. Defer errors until authentication
        // and never create a database just to look up a role.
        let early = strict && hello.user != "postgres";
        let pending = early.then(|| hello.open(connect, &self.input.get_ref().stream, place.number as i32, true));
        let verifier =
            pending.as_ref().and_then(|result| result.as_ref().ok()).map(Connection::verifier).transpose()?.flatten();
        if let Some(passwords) = &place.passwords {
            self.authenticate(&hello.user, passwords, verifier.as_deref())?;
        }
        let mut sql = match pending {
            Some(result) => result?,
            None => hello.open(connect, &self.input.get_ref().stream, place.number as i32, false)?,
        };
        hello.configure(&mut sql)?;
        self.authenticated(&hello);
        sql.check_login(strict, verifier.as_deref())?;
        let listed = Listed::new(&place.tokens, place.number, sql.cancel_token());
        self.wait_for(None)?;
        self.welcome(sql.settings(), listed.key);
        Ok(Some((sql, listed)))
    }

    fn sasl(&mut self, code: i32, body: &[u8]) -> io::Result<()> {
        message(&mut self.out, b'R', |out| {
            put_int32(out, code);
            out.extend_from_slice(body);
        });
        self.flush()
    }

    /// Both replies share the startup deadline and its short message limit.
    fn password(&mut self) -> io::Result<Vec<u8>> {
        let mut kind = [0];
        self.input.read_exact(&mut kind)?;
        let length = self.length()?;
        if kind[0] != b'p' || !(4..=LARGEST_FIRST).contains(&length) {
            return Err(ErrorKind::InvalidData.into());
        }
        self.bytes(length - 4)
    }

    fn authenticate(&mut self, user: &str, passwords: &Passwords, verifier: Option<&str>) -> Result<(), Stop> {
        let failed = || Error::new("28P01", format!("password authentication failed for user \"{user}\""));
        self.sasl(10, b"SCRAM-SHA-256\0\0")?;
        let stored = verifier.map(scram::Keys::read);
        let exchange =
            passwords.begin(user, &self.password()?, stored.as_ref().map(Option::as_ref))?.ok_or_else(failed)?;
        self.sasl(11, exchange.challenge.as_bytes())?;
        let signature = exchange.finish(&self.password()?).ok_or_else(failed)?;
        self.sasl(12, signature.as_bytes())?;
        Ok(())
    }

    fn hello(&mut self, tokens: &Tokens) -> Result<Option<Hello>, Stop> {
        loop {
            let length = self.length()?;
            // Whoever sends this speaks another protocol, and wouldn't understand an answer.
            if !(8..=LARGEST_FIRST).contains(&length) {
                return Err(io::Error::from(ErrorKind::InvalidData).into());
            }
            let bytes = self.bytes(length - 4)?;
            let mut body = Body(&bytes);
            match body.int32()? as u32 {
                // The client asks for encryption. After this N it goes on without, if it may.
                TLS | GSSAPI => {
                    self.out.push(b'N');
                    self.flush()?;
                }
                // Neither a request that works nor a wrong one gets an answer, as in PostgreSQL.
                CANCEL => {
                    let token = tokens.all().get(&(body.int32()?, body.int32()?)).cloned();
                    token.inspect(CancelToken::cancel);
                    return Ok(None);
                }
                version if version >> 16 == 3 => return Ok(Some(Hello::read(version, body)?)),
                version => {
                    let (major, minor) = (version >> 16, version & 0xffff);
                    let text = format!("unsupported frontend protocol {major}.{minor}: server supports 3.0 to 3.2");
                    return Err(Error::new("0A000", text).into());
                }
            }
        }
    }

    fn authenticated(&mut self, hello: &Hello) {
        let out = &mut self.out;
        if hello.version > NEWEST || !hello.unknown.is_empty() {
            // NegotiateProtocolVersion
            message(out, b'v', |out| {
                put_int32(out, hello.version.min(NEWEST) as i32);
                put_int32(out, hello.unknown.len() as i32);
                hello.unknown.iter().for_each(|option| put_string(out, option));
            });
        }
        // AuthenticationOk
        message(out, b'R', |out| put_int32(out, 0));
    }

    fn welcome(&mut self, settings: &Settings, key: (i32, i32)) {
        let out = &mut self.out;
        put_settings(out, settings, None);
        // What the client sends to cancel a statement
        message(out, b'K', |out| {
            put_int32(out, key.0);
            put_int32(out, key.1);
        });
    }

    /// Adds one row, and sends what is ready once that is enough.
    fn row(&mut self, columns: &[Column], formats: &[bool], row: &[Value], style: Style) -> Result<(), Stop> {
        self.write_row(b'D', &[], columns, formats, row, style)
    }

    // A binary COPY row has the same count, lengths and values as a DataRow.
    fn write_row(
        &mut self,
        tag: u8,
        prefix: &[u8],
        columns: &[Column],
        formats: &[bool],
        row: &[Value],
        style: Style,
    ) -> Result<(), Stop> {
        let start = self.out.len();
        message(&mut self.out, tag, |out| {
            out.extend(prefix);
            put_int16(out, row.len());
            for (i, (column, value)) in columns.iter().zip(row).enumerate() {
                let bytes = if is_binary(formats, i) {
                    column.kind.send(value)
                } else {
                    column.kind.print_in(value, style).map(String::into_bytes)
                };
                put_int32(out, bytes.as_ref().map_or(-1, |bytes| bytes.len() as i32));
                out.extend(bytes.unwrap_or_default());
                // A short value can have many blanks behind it, so the row could get far larger than what it is made of.
                if out.len() - start > LARGEST_ROW {
                    break;
                }
            }
        });
        // The statement may have committed by now. So the connection ends, and no error says that nothing was done.
        if self.out.len() - start > LARGEST_ROW {
            self.out.truncate(start);
            let text = "string buffer exceeds maximum allowed length (1073741823 bytes)";
            return Err(Stop::Fatal(Error::new("54000", text)));
        }
        if self.out.len() >= ENOUGH {
            self.flush()?;
        }
        Ok(())
    }
}

/// What a client says about itself.
struct Hello {
    version: u32,
    user: String,
    /// What it wants to set for its session, in its order
    settings: Vec<(String, String)>,
    /// Options of the protocol that this server doesn't know
    unknown: Vec<String>,
}

impl Hello {
    fn read(version: u32, mut body: Body) -> Result<Hello, Error> {
        let mut hello = Hello { version, user: String::new(), settings: Vec::new(), unknown: Vec::new() };
        loop {
            let name = body.string()?;
            if name.is_empty() {
                break;
            }
            let value = body.string()?.to_string();
            match name {
                "user" => hello.user = value,
                _ if name.starts_with("_pq_.") => hello.unknown.push(name.to_string()),
                _ => hello.settings.push((name.to_ascii_lowercase(), value)),
            }
        }
        if hello.user.is_empty() {
            return Err(Error::new("28000", "no PostgreSQL user name specified in startup packet"));
        }
        Ok(hello)
    }

    /// A session with the settings that the client asks for.
    fn open(
        &self,
        connect: &Connect,
        socket: &Arc<TcpStream>,
        pid: i32,
        lookup_only: bool,
    ) -> Result<Connection, Error> {
        let last = |wanted| self.settings.iter().rfind(|(name, _)| name == wanted).map(|(_, value)| value.as_str());
        connect(Login { pid, lookup_only, ..Login::new(&self.user, last("database")) }, socket)
    }
    fn configure(&self, sql: &mut Connection) -> Result<(), Error> {
        let last = |wanted| self.settings.iter().rfind(|(name, _)| name == wanted).map(|(_, value)| value.as_str());
        // As in PostgreSQL these come first, so a setting with a place of its own goes before them.
        for (name, value) in switches(last("options").unwrap_or_default())? {
            sql.configure(&name, &value)?;
        }
        for (name, value) in &self.settings {
            match name.as_str() {
                "database" | "options" => {}
                "replication" => return Err(Error::unsupported("the startup option \"replication\"")),
                _ => sql.configure(name, value)?,
            }
        }
        Ok(())
    }
}

/// The settings in the startup option `options`, which has words of PostgreSQL's command line: `-c name=value` or
/// `--name=value`. Connection strings have them, as in `options=-c%20statement_timeout%3D5s`.
fn switches(options: &str) -> Result<Vec<(String, String)>, Error> {
    let mut words = split_words(options).into_iter();
    let mut settings = Vec::new();
    while let Some(word) = words.next() {
        let (switch, setting) = match (word.strip_prefix("--"), word.strip_prefix("-c")) {
            (Some(setting), _) => ("--", setting.to_string()),
            (_, Some("")) => ("-c ", words.next().unwrap_or_default()),
            (_, Some(setting)) => ("-c ", setting.to_string()),
            _ => return Err(Error::unsupported(format!("the startup option {word}"))),
        };
        let Some((name, value)) = setting.split_once('=') else {
            return Err(Error::new("42601", format!("{switch}{setting} requires a value")));
        };
        settings.push((name.replace('-', "_"), value.to_string()));
    }
    Ok(settings)
}

/// Words with spaces between them. Behind a backslash, a space is a part of its word.
fn split_words(text: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut letters = text.chars();
    while let Some(letter) = letters.next() {
        if letter.is_ascii_whitespace() {
            words.push(String::new());
            continue;
        }
        let letter = if letter == '\\' { letters.next() } else { Some(letter) };
        words.last_mut().expect("it has one from the start").extend(letter);
    }
    words.retain(|word| !word.is_empty());
    words
}

/// A statement with its parameters, before it runs and while its rows are fetched.
struct Portal {
    statement: Arc<PreparedText>,
    params: Vec<Value>,
    /// Which columns the client wants in binary
    formats: Vec<bool>,
    /// How many bytes its parameters and the text of its statement have
    size: usize,
    /// The tag, the rows that weren't fetched yet, and how to print their dates and times. `None` until it runs.
    rest: Option<(String, vec::IntoIter<Vec<Value>>, Style)>,
    /// How many savepoints there had been when it was made. ROLLBACK TO one of a higher number leaves it alone.
    behind: u64,
}

/// The time after the startup, when a client sends queries.
struct Session<'a> {
    client: &'a mut Client,
    sql: Connection,
    /// The settings as the client knows them. Drivers go by some, such as how a date is written.
    known: Settings,
    portals: HashMap<String, Portal>,
    /// After an error, whatever comes before the next Sync was sent in the hope that all goes well.
    skipping: bool,
    /// What still belongs to the statement that failed: a Bind of the statement with this name, and then an Execute
    /// of the portal with this name
    expected: (u8, String),
    /// The parameter whose value can't be read, if that is the error
    context: Option<String>,
}

impl<'a> Session<'a> {
    fn new(client: &'a mut Client, sql: Connection) -> Session<'a> {
        let known = sql.settings().clone();
        let expected = (0, String::new());
        Session { client, sql, known, portals: HashMap::new(), skipping: false, expected, context: None }
    }

    fn run(mut self) -> Result<(), Stop> {
        self.check_seat()?;
        self.ready()?;
        loop {
            let message = self.receive();
            // A Sync belongs to what came before it, and that can have been the last statement here.
            if !matches!(message, Ok((b'S', _))) {
                self.check_seat()?;
            }
            let (kind, bytes) = message?;
            if kind == b'X' {
                return Ok(());
            }
            let is_skipped = self.skipping && kind != b'S';
            if is_skipped {
                self.skip(kind, Body(&bytes));
            } else if let Err(stop) = self.handle(kind, Body(&bytes)) {
                self.fail(stop)?;
                self.skipping = b"PBDECH".contains(&kind);
                self.expected = (b'B', Body(&bytes).string().unwrap_or_default().to_string());
            }
            for name in self.sql.cursors().closed.drain(..) {
                self.portals.remove(&name);
            }
            if let Some(number) = self.sql.savepoints.closed.take() {
                self.portals.retain(|_, portal| portal.behind < number);
            }
            if b"QFS".contains(&kind) && !is_skipped {
                self.ready()?;
            } else if self.client.out.len() >= ENOUGH {
                self.client.flush()?;
            }
        }
    }

    /// Ends the session if it has lost its database, whatever it is at.
    fn check_seat(&self) -> Result<(), Stop> {
        self.sql.check_seat().map_err(Stop::Fatal)
    }

    fn handle(&mut self, kind: u8, body: Body) -> Result<(), Stop> {
        match kind {
            b'Q' => self.query(body),
            b'P' => self.parse(body),
            b'B' => self.bind(body),
            b'D' => self.describe(body),
            b'E' => self.execute(body),
            b'C' => self.close(body),
            b'H' => {
                body.end()?;
                Ok(self.client.flush()?)
            }
            b'S' => {
                self.skipping = false;
                body.end()?;
                Ok(self.sql.sync()?)
            }
            b'F' => Err(Error::unsupported("the function call of the protocol").into()),
            // A client may have sent data before it heard an error in COPY.
            _ => Ok(()),
        }
    }

    /// Leaves out a message behind an error. The transaction can still be open, after a query of the catalog. It fails
    /// here if the message is about another statement, since that one is missing from it now.
    fn skip(&mut self, kind: u8, mut body: Body) {
        let mut name = || body.string().unwrap_or_default().to_string();
        let (first, second) = (name(), name());
        let is_same = match kind {
            b'B' => (b'B', second) == mem::replace(&mut self.expected, (b'E', first)),
            b'E' => (b'E', first) == mem::take(&mut self.expected),
            _ => !b"PQF".contains(&kind),
        };
        if !is_same {
            // The client has heard one error already. If the disk has failed too, the server ends this session soon.
            let _ = self.sql.fail();
        }
    }

    /// Tells the client at once, and ends the transaction as any error does.
    fn fail(&mut self, stop: Stop) -> Result<(), Stop> {
        self.check_seat()?;
        let error = match stop {
            Stop::Sql(error) => error,
            Stop::Error(error) => self.sql.failed(error),
            _ => return Err(stop),
        };
        put_notices(&mut self.client.out, &mem::take(&mut self.sql.notices));
        put_problem(&mut self.client.out, b'E', "ERROR", &error, self.context.take().as_deref());
        Ok(self.client.flush()?)
    }

    // Only idle listeners wake up to deliver messages. Once a byte arrives the usual reader owns
    // the whole packet, including a header that comes in several pieces.
    fn receive(&mut self) -> Result<(u8, Vec<u8>), Stop> {
        let patience = self.sql.patience();
        if !self.sql.listening() {
            return self.client.message(patience);
        }
        let (time, late) = patience.unzip();
        let began = Instant::now();
        let remaining = || time.map(|t| t.saturating_sub(began.elapsed()));
        let interval = Duration::from_millis(50);
        loop {
            let left = remaining().unwrap_or(interval);
            if left.is_zero() || !self.client.input.buffer().is_empty() {
                break;
            }
            self.client.wait_for(Some(interval.min(left)))?;
            match self.client.input.fill_buf() {
                Ok(_) => break,
                Err(error) if matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                    self.check_seat()?;
                    if self.deliver() {
                        self.client.flush()?;
                    }
                }
                Err(error) => return Err(error.into()),
            }
        }
        self.client.message(remaining().zip(late))
    }

    fn deliver(&mut self) -> bool {
        let events = self.sql.notifications();
        for event in &events {
            message(&mut self.client.out, b'A', |out| {
                out.extend_from_slice(&event.pid.to_be_bytes());
                put_string(out, &event.channel);
                put_string(out, &event.payload);
            });
        }
        !events.is_empty()
    }

    /// Says that the server waits for the client, and sends all answers so far.
    fn ready(&mut self) -> io::Result<()> {
        let status = match self.sql.status() {
            Status::Idle => b'I',
            Status::Open => b'T',
            Status::Failed => b'E',
        };
        // A portal is gone when its transaction is.
        if status == b'I' {
            self.portals.clear();
            self.sql.cursors().clear_bound();
        }
        if self.known != *self.sql.settings() {
            put_settings(&mut self.client.out, self.sql.settings(), Some(&self.known));
            self.known = self.sql.settings().clone();
        }
        self.deliver();
        message(&mut self.client.out, b'Z', |out| out.push(status));
        self.client.flush()
    }

    // ---- The simple protocol: a text with any number of statements

    fn query(&mut self, mut body: Body) -> Result<(), Stop> {
        let text = body.string()?;
        body.end()?;
        self.sql.statements.remove("");
        self.portals.remove("");
        if crate::sql::lex::starts_copy(text) && self.copy(text)? {
            return Ok(());
        }
        // The transaction goes on until the last answer, and shouldn't have to wait for a client that reads slowly.
        let mut answers = Vec::new();
        let done = self.sql.run_each(text, &mut |answer| answers.push(answer));
        if answers.is_empty() && done.is_ok() {
            // The client hears next that no transaction is open, so what it did before without a Sync is committed.
            self.sql.sync()?;
            message(&mut self.client.out, b'I', |_| {});
        }
        for answer in answers {
            self.answer(&answer)?;
        }
        done.map_err(|error| Stop::within(text, error))
    }

    fn answer(&mut self, answer: &Answer) -> Result<(), Stop> {
        put_notices(&mut self.client.out, &answer.notices);
        if let Some(columns) = &answer.columns {
            put_columns(&mut self.client.out, columns, &[]);
            for row in &answer.rows {
                self.client.row(columns, &[], row, answer.style)?;
            }
        }
        put_tag(&mut self.client.out, &answer.tag);
        Ok(())
    }

    // ---- The extended protocol: one statement, with parameters

    fn parse(&mut self, mut body: Body) -> Result<(), Stop> {
        let (name, text) = (body.string()?, body.string()?);
        let mut types = Vec::new();
        for _ in 0..body.int16()? {
            types.push(param_type(&self.sql, body.int32()? as u32)?);
        }
        body.end()?;
        if name.is_empty() {
            self.sql.statements.remove("");
        }
        self.check_kept(text.len())?;
        let prepared = self.sql.prepare_any(text, &types).map_err(|error| Stop::within(text, error))?;
        put_notices(&mut self.client.out, &mem::take(&mut self.sql.notices));
        let unused = types.into_iter().map(|kind| kind.unwrap_or(Type::Text)).collect();
        self.sql.add_statement(name, PreparedText { text: text.to_string(), size: text.len(), prepared, unused })?;
        message(&mut self.client.out, b'1', |_| {});
        Ok(())
    }

    fn statement(&self, name: &str) -> Result<Arc<PreparedText>, Error> {
        let none = || match name {
            "" => Error::new("26000", "unnamed prepared statement does not exist"),
            _ => no_statement(name),
        };
        self.sql.statements.get(name).cloned().ok_or_else(none)
    }

    /// This statement as it is with the tables of now
    fn current(&mut self, name: &str, statement: Arc<PreparedText>) -> Result<Arc<PreparedText>, Stop> {
        self.sql.describe_again(name, statement.clone()).map_err(|error| Stop::within(&statement.text, error))
    }

    /// Refuses a large statement or portal if this connection keeps a lot already.
    fn check_kept(&self, size: usize) -> Result<(), Error> {
        self.sql.check_kept(size, self.portals.values().map(|portal| portal.size))
    }

    fn bind(&mut self, mut body: Body) -> Result<(), Stop> {
        let size = body.0.len();
        let (name, source) = (body.string()?, body.string()?);
        let statement = self.statement(source)?;
        let size = size + statement.size;
        self.sql.check_state(statement.statement())?;
        let statement = self.current(source, statement)?;
        let params = body.params(name, source, statement.params(), &self.sql, &mut self.context)?;
        let formats = body.formats()?;
        body.end()?;
        let columns = statement.columns().unwrap_or_default();
        if formats.len() > 1 && formats.len() != columns.len() {
            let counts = format!("{} result formats but query has {} columns", formats.len(), columns.len());
            return Err(violation(format!("bind message has {counts}")).into());
        }
        if (0..).zip(columns).any(|(i, column)| column.kind.each() == Type::Record && is_binary(&formats, i)) {
            return Err(Error::unsupported("a row in the binary format").into());
        }
        if name.is_empty() {
            self.portals.remove("");
        } else {
            self.sql.cursors().check_name(name)?;
        }
        check_room(&self.portals, name, "portals")?;
        self.check_kept(size)?;
        let behind = self.sql.savepoints.count;
        if !name.is_empty() {
            self.sql.cursors().bind(name, behind, statement.clone());
        }
        self.portals.insert(name.to_string(), Portal { statement, params, formats, size, rest: None, behind });
        message(&mut self.client.out, b'2', |_| {});
        Ok(())
    }

    fn describe(&mut self, mut body: Body) -> Result<(), Stop> {
        let (kind, name) = (body.byte()?, body.string()?);
        body.end()?;
        if kind == b'P' && self.sql.cursors().description(name).is_some() {
            self.sql.check_state(None)?;
            if let Some(columns) = self.sql.cursors().description(name) {
                put_columns(&mut self.client.out, columns, &[]);
            }
            return Ok(());
        }
        let portal = self.portals.get(name).filter(|_| kind == b'P');
        let mut statement = match kind {
            b'S' => self.statement(name)?,
            b'P' => portal.ok_or_else(|| no_portal(&self.sql, name))?.statement.clone(),
            _ => return Err(violation(format!("invalid DESCRIBE message subtype {kind}")).into()),
        };
        if statement.columns().is_some() {
            self.sql.check_state(None)?;
        }
        if kind == b'S' {
            message(&mut self.client.out, b't', |out| {
                put_int16(out, statement.params().len());
                statement.params().iter().for_each(|kind| put_int32(out, kind.oid() as i32));
            });
            statement = self.current(name, statement)?;
        }
        let portal = self.portals.get(name).filter(|_| kind == b'P');
        let formats = portal.map_or(&[][..], |portal| &portal.formats);
        let out = &mut self.client.out;
        match statement.columns() {
            Some(columns) => put_columns(out, columns, formats),
            None => message(out, b'n', |_| {}),
        }
        Ok(())
    }

    fn execute(&mut self, mut body: Body) -> Result<(), Stop> {
        let (name, limit) = (body.string()?, body.int32()?);
        body.end()?;
        if self.sql.cursors().description(name).is_some() {
            let answer = self.sql.execute_cursor(name, limit)?;
            let columns = answer.columns.as_deref().unwrap_or_default();
            for row in &answer.rows {
                self.client.row(columns, &[], row, answer.style)?;
            }
            if limit > 0 && answer.rows.len() == limit as usize {
                message(&mut self.client.out, b's', |_| {});
            } else {
                put_tag(&mut self.client.out, &format!("SELECT {}", answer.rows.len()));
            }
            return Ok(());
        }
        let out = &mut self.client.out;
        let portal = self.portals.get_mut(name).ok_or_else(|| no_portal(&self.sql, name))?;
        let Some(prepared) = &portal.statement.prepared else {
            message(out, b'I', |_| {});
            return Ok(());
        };
        if portal.rest.is_none() {
            // Drivers send the Sync along. If all of it is here already, its commit shares a flush with the statement.
            self.sql.cursors().running = (!name.is_empty()).then(|| name.to_string());
            let answer = if self.client.input.buffer().starts_with(SYNC) {
                self.sql.execute_and_sync(prepared, &portal.params)
            } else {
                self.sql.execute(prepared, &portal.params)
            };
            self.sql.cursors().running = None;
            let answer = answer.map_err(|error| Stop::within(&portal.statement.text, error))?;
            put_notices(out, &answer.notices);
            portal.rest = Some((answer.tag, answer.rows.into_iter(), answer.style));
        } else {
            self.sql.check_state(None)?;
            if prepared.columns.is_none() {
                return Err(Error::new("55000", format!("portal \"{name}\" cannot be run")).into());
            }
        }
        let Some((tag, rows, style)) = &mut portal.rest else {
            return Ok(());
        };
        let Some(columns) = &prepared.columns else {
            put_tag(out, tag);
            return Ok(());
        };
        let limit = if limit > 0 { limit as usize } else { usize::MAX };
        let mut sent = 0;
        for row in rows.take(limit) {
            self.client.row(columns, &portal.formats, &row, *style)?;
            sent += 1;
        }
        if sent == limit {
            // PortalSuspended. As in PostgreSQL, also if that was the last row.
            message(&mut self.client.out, b's', |_| {});
        } else {
            put_tag(&mut self.client.out, &counted(tag, sent));
        }
        Ok(())
    }

    /// Closing what isn't there is fine.
    fn close(&mut self, mut body: Body) -> Result<(), Stop> {
        let (kind, name) = (body.byte()?, body.string()?);
        body.end()?;
        match kind {
            b'S' => drop(self.sql.statements.remove(name)),
            b'P' => {
                self.sql.cursors().remove(name);
                self.portals.remove(name);
            }
            _ => return Err(violation(format!("invalid CLOSE message subtype {kind}")).into()),
        }
        message(&mut self.client.out, b'3', |_| {});
        Ok(())
    }
}

/// Bind and binary COPY use the same decoder for each field.
fn receive_parameter(sql: &Connection, kind: Type, bytes: &[u8]) -> Result<Value, Error> {
    match kind {
        Type::Composite(id) => sql.receive_composite(id, bytes),
        _ => kind.outside().receive(bytes),
    }
}

/// The error for a portal that isn't there. A transaction that has failed is the reason then, since that closes them.
fn no_portal(sql: &Connection, name: &str) -> Error {
    let none = || Error::new("34000", format!("portal \"{name}\" does not exist"));
    sql.check_state(None).err().unwrap_or_else(none)
}

/// Types that drivers send and that the error can name.
const LACKING: [(u32, &str); 2] = [(2249, "record"), (2278, "void")];

/// A type that the client names by its number. For 0, and for PostgreSQL's `unknown`, the server chooses.
fn param_type(sql: &Connection, oid: u32) -> Result<Option<Type>, Error> {
    match Type::from_oid(oid) {
        Some(Type::Unknown) => Ok(None),
        None if oid == 0 => Ok(None),
        Some(kind) if !matches!(kind.each(), Type::Void | Type::Record) => Ok(Some(kind)),
        _ => {
            if let Some(kind) = sql.composite_parameter(oid)? {
                return Ok(Some(kind));
            }
            let name = LACKING.iter().find(|(number, _)| *number == oid);
            let name = name.map_or_else(|| format!("with OID {oid}"), |(_, name)| name.to_string());
            Err(Error::unsupported(format!("a parameter of the type {name}")))
        }
    }
}

/// A tag that counts only the rows of this one fetch, as PostgreSQL gives it.
fn counted(tag: &str, sent: usize) -> String {
    match tag.rsplit_once(' ') {
        Some((what, count)) if count.parse::<u64>().is_ok() => format!("{what} {sent}"),
        _ => tag.to_string(),
    }
}

// ---- Reading a message

/// What is in a message, read from the front.
struct Body<'a>(&'a [u8]);

impl<'a> Body<'a> {
    fn fixed<const N: usize>(&mut self) -> Result<[u8; N], Error> {
        let (front, rest) = self.0.split_first_chunk().ok_or_else(too_short)?;
        self.0 = rest;
        Ok(*front)
    }

    fn byte(&mut self) -> Result<u8, Error> {
        self.fixed::<1>().map(|[byte]| byte)
    }

    fn int16(&mut self) -> Result<usize, Error> {
        Ok(u16::from_be_bytes(self.fixed()?).into())
    }

    fn int32(&mut self) -> Result<i32, Error> {
        Ok(i32::from_be_bytes(self.fixed()?))
    }

    fn take(&mut self, count: usize) -> Result<&'a [u8], Error> {
        let (front, rest) = self.0.split_at_checked(count).ok_or_else(too_short)?;
        self.0 = rest;
        Ok(front)
    }

    /// A text that a zero byte ends
    fn string(&mut self) -> Result<&'a str, Error> {
        let end = self.0.iter().position(|byte| *byte == 0);
        let bytes = self.take(end.ok_or_else(|| violation("invalid string in message"))?)?;
        self.byte()?;
        check_text(bytes)
    }

    /// Format codes: 1 is binary and 0 is text.
    fn formats(&mut self) -> Result<Vec<bool>, Error> {
        let mut formats = Vec::new();
        for _ in 0..self.int16()? {
            match self.int16()? {
                code @ (0 | 1) => formats.push(code == 1),
                code => return Err(Error::new("22023", format!("unsupported format code: {code}"))),
            }
        }
        Ok(formats)
    }

    /// The parameters of a portal, for the statement with this name, which has these types for them. If one can't be
    /// read, `context` gets to know which.
    fn params(
        &mut self,
        portal: &str,
        statement: &str,
        types: &[Type],
        sql: &Connection,
        context: &mut Option<String>,
    ) -> Result<Vec<Value>, Error> {
        let formats = self.formats()?;
        let count = self.int16()?;
        if formats.len() > 1 && formats.len() != count {
            let text = format!("bind message has {} parameter formats but {count} parameters", formats.len());
            return Err(violation(text));
        }
        if count != types.len() {
            return Err(violation(format!(
                "bind message supplies {count} parameters, but prepared statement \"{statement}\" requires {}",
                types.len()
            )));
        }
        let portal = if portal.is_empty() { "unnamed portal".to_string() } else { format!("portal \"{portal}\"") };
        let style = sql.style();
        let mut params = Vec::new();
        for (i, kind) in types.iter().enumerate() {
            let size = self.int32()?;
            if size == -1 {
                params.push(Value::Null);
                continue;
            }
            let bytes = self.take(usize::try_from(size).map_err(|_| too_short())?)?;
            // As in PostgreSQL, this says whether there is a text, and nothing of what stands in it.
            let mut shown = "";
            let value = if is_binary(&formats, i) {
                receive_parameter(sql, *kind, bytes).map_err(|error| match &error.message[..] {
                    "incorrect binary data format" => {
                        Error::new("22P03", format!("incorrect binary data format in bind parameter {}", i + 1))
                    }
                    _ => error,
                })
            } else {
                check_text(bytes).and_then(|text| {
                    shown = if text.is_empty() { " = ''" } else { " = '...'" };
                    kind.outside().parse_in(text, style)
                })
            };
            params.push(value.inspect_err(|_| *context = Some(format!("{portal} parameter ${}{shown}", i + 1)))?);
        }
        Ok(params)
    }

    fn end(&self) -> Result<(), Error> {
        if self.0.is_empty() { Ok(()) } else { Err(violation("invalid message format")) }
    }
}

/// No format codes mean text for all, one is for all, and otherwise each has its own.
fn is_binary(formats: &[bool], i: usize) -> bool {
    match formats {
        [] => false,
        [all] => *all,
        each => each.get(i).copied().unwrap_or(false),
    }
}

fn violation(message: impl Into<String>) -> Error {
    Error::new("08P01", message)
}

fn too_short() -> Error {
    violation("insufficient data left in message")
}

// ---- Writing a message

/// Adds a message: its kind, its length, which counts itself, and what `body` writes.
fn message(out: &mut Vec<u8>, kind: u8, body: impl FnOnce(&mut Vec<u8>)) {
    out.push(kind);
    let start = out.len();
    put_int32(out, 0);
    body(out);
    let length = (out.len() - start) as u32;
    out[start..start + 4].copy_from_slice(&length.to_be_bytes());
}

fn put_int16(out: &mut Vec<u8>, number: usize) {
    out.extend((number as u16).to_be_bytes());
}

fn put_int32(out: &mut Vec<u8>, number: i32) {
    out.extend(number.to_be_bytes());
}

/// A zero byte ends a string, so none may be inside.
fn put_string(out: &mut Vec<u8>, text: &str) {
    out.extend(text.bytes().take_while(|byte| *byte != 0));
    out.push(0);
}

fn put_tag(out: &mut Vec<u8>, tag: &str) {
    message(out, b'C', |out| put_string(out, tag));
}

/// Tells the client each setting that isn't as it knows it.
fn put_settings(out: &mut Vec<u8>, settings: &Settings, known: Option<&Settings>) {
    for (name, value) in settings.news(known) {
        message(out, b'S', |out| {
            put_string(out, name);
            put_string(out, value);
        });
    }
}

/// Says what the columns of the rows after it are.
fn put_columns(out: &mut Vec<u8>, columns: &[Column], formats: &[bool]) {
    message(out, b'T', |out| {
        put_int16(out, columns.len());
        for (i, column) in columns.iter().enumerate() {
            put_string(out, &column.name);
            put_int32(out, column.origin.0 as i32);
            put_int16(out, column.origin.1.into());
            put_int32(out, column.kind.oid() as i32);
            out.extend(column.kind.size().to_be_bytes());
            put_int32(out, column.kind.modifier());
            put_int16(out, is_binary(formats, i).into());
        }
    });
}

fn put_notices(out: &mut Vec<u8>, notices: &[Error]) {
    for notice in notices {
        put_problem(out, b'N', notice.severity(), notice, None);
    }
}

/// An error or a notice, as fields that each start with a letter.
fn put_problem(out: &mut Vec<u8>, kind: u8, severity: &str, error: &Error, context: Option<&str>) {
    let place = error.at.map(|place| place.to_string());
    let names = error.names.as_deref();
    let fields = [
        (b'S', Some(severity)),
        // The same again, for clients that don't want it translated
        (b'V', Some(severity)),
        (b'C', Some(error.code)),
        (b'M', Some(error.message.as_str())),
        (b'D', error.detail.as_deref()),
        (b'H', error.hint.as_deref()),
        (b'W', error.context.as_deref()),
        (b'P', place.as_deref()),
        (b'W', context),
        (b's', names.map(|names| names.schema.as_str())),
        (b't', names.filter(|n| n.domain.is_none()).map(|names| names.table.as_str())),
        (b'd', names.and_then(|n| n.domain.as_deref())),
        (b'c', names.and_then(|names| names.column.as_deref())),
        (b'n', names.and_then(|names| names.constraint.as_deref())),
        // The routine in PostgreSQL. By its name a driver knows that it has to prepare the statement again.
        (b'R', (error.message == OTHER_COLUMNS).then_some("RevalidateCachedQuery")),
    ];
    message(out, kind, |out| {
        for (letter, text) in fields {
            if let Some(text) = text {
                out.push(letter);
                put_string(out, text);
            }
        }
        out.push(0);
    });
}

#[cfg(all(test, unix))]
mod tests;
