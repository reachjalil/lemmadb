//! The `lemmadb` program: a shell for a database in a folder, and a server for `psql` and drivers.

mod shell;

use lemmadb::databases::Databases;
use lemmadb::log::{BEFORE_COMMIT, inside, place_for_rest};
use lemmadb::{Database, Error, Value};
use lemmadb_core::lemma_core::Db;
use lemmadb_core::lemma_core::ops::{Op, decode_ops};
use lemmadb_core::lemma_wal;
use shell::Shell;
use std::collections::BTreeMap;
use std::io::{self, BufWriter, ErrorKind, IsTerminal, Write};
use std::net::{SocketAddr, TcpListener, ToSocketAddrs};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;
use std::{env, fs, process, thread};

const VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP: &str = "\
LemmaDB is a very small PostgreSQL-compatible database: it speaks PostgreSQL's protocol
and a part of its SQL, which lemmadb.com/docs/sql lists. It is a research preview, so
don't keep data in it that matters.

  lemmadb FOLDER               a shell for the database in this folder, which is made if
                               it isn't there
  lemmadb FOLDER -c SQL        run the SQL and exit, with status 1 after an error
  lemmadb FOLDER < file.sql    the same from a file or a pipe
  lemmadb serve FOLDER         serve psql and the drivers of PostgreSQL
  lemmadb dump FOLDER          write this database as SQL, without changing it
  lemmadb inspect FOLDER       show each commit in the log, and change nothing
  lemmadb --version
  lemmadb --help

For a folder with the name of a command, such as help, write ./help.
Each statement commits by itself, unless a BEGIN comes before it. `lemmadb serve --help`
says more about the server.
";

const SERVE_HELP: &str = "\
  lemmadb serve FOLDER [--listen 127.0.0.1:5432] [--password-file PATH [--login-roles]]
  lemmadb serve FOLDER --listen ADDRESS --anyone

Serves the database in this folder over PostgreSQL's protocol, up to 100 clients at once:

  psql -h 127.0.0.1 -p 5432 shop

The first client that uses a table gives the database its name, here `shop`. Until then
every name reaches it, and from then on all other names are other databases. CREATE
DATABASE makes one, in FOLDER/databases, and DROP DATABASE deletes one. `postgres` is
always there.

By default the server trusts the supplied name. With --password-file PATH it reads one
user:password per line at startup. Use printable ASCII passwords and keep the file
private. SCRAM-SHA-256 checks the password before the client can run SQL.
Add --login-roles to require a LOGIN role in the requested database for every user
except postgres. SQL passwords override file entries for other users in that mode.
Without this flag, names outside the role catalog have full access.
There is no TLS. Queries and results travel in plain text. A password file requires
a loopback address.

Without a password file, --anyone lets the server listen on any address. Anyone who
can connect can read and change everything. Use this only for a container whose port
is open to this machine alone.

There is no shutdown procedure. Ctrl-C, SIGTERM and even SIGKILL are safe at any moment:
a commit is on the disk before its client hears of it, and the next start reads the log.
It ends by itself, with status 1, if it can't write its log, as on a full disk, or if a
mistake in LemmaDB stops a statement in the middle. What was committed is there at the
next start.
";

fn main() -> ExitCode {
    let args: Result<Vec<String>, _> = env::args_os().skip(1).map(|arg| arg.into_string()).collect();
    let args = args.unwrap_or_else(|_| vec!["--not-utf-8".to_string()]);
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match words[..] {
        [] | ["--help" | "-h"] => print(HELP),
        ["--version" | "-V"] => print(&format!("lemmadb {VERSION}\n")),
        ["serve"] | ["serve", "--help" | "-h"] => print(SERVE_HELP),
        ["serve", folder] if is_folder(folder) => serve(folder, "127.0.0.1:5432", false, None),
        ["serve", folder, "--listen", address] if is_folder(folder) => serve(folder, address, false, None),
        ["serve", folder, "--listen", address, "--anyone"] if is_folder(folder) => serve(folder, address, true, None),
        ["serve", folder, "--password-file", path] if is_folder(folder) => {
            serve(folder, "127.0.0.1:5432", false, Some((path, false)))
        }
        ["serve", folder, "--listen", address, "--password-file", path]
        | ["serve", folder, "--password-file", path, "--listen", address]
            if is_folder(folder) =>
        {
            serve(folder, address, false, Some((path, false)))
        }
        ["serve", folder, "--password-file", path, "--login-roles"] if is_folder(folder) => {
            serve(folder, "127.0.0.1:5432", false, Some((path, true)))
        }
        ["serve", folder, "--listen", address, "--password-file", path, "--login-roles"]
        | ["serve", folder, "--password-file", path, "--listen", address, "--login-roles"]
            if is_folder(folder) =>
        {
            serve(folder, address, false, Some((path, true)))
        }
        ["dump", folder] if is_folder(folder) => dump(Path::new(folder)),
        ["inspect", folder] if is_folder(folder) => inspect(folder),
        [folder] if is_folder(folder) => start_shell(folder, None),
        [folder, "-c", sql] if is_folder(folder) => start_shell(folder, Some(sql)),
        _ => {
            let help = if words[0] == "serve" { SERVE_HELP } else { HELP };
            complain(&format!("lemmadb: can't make sense of these arguments\n\n{}", help.trim_end()));
            return ExitCode::from(2);
        }
    };
    match done {
        Ok(true) => return ExitCode::SUCCESS,
        // The shell has said why, or whoever reads the output has seen enough.
        Ok(false) => {}
        Err(error) if error.kind() == ErrorKind::BrokenPipe => {}
        Err(error) => complain(&format!("lemmadb: {error}")),
    }
    ExitCode::FAILURE
}

/// Whether a word can stand for a folder. A new database is made without a question, so an option or a command in
/// that place is a mistake. `./help` is the folder with that name.
fn is_folder(word: &str) -> bool {
    !word.is_empty() && !word.starts_with('-') && !["serve", "inspect", "dump", "help", "version"].contains(&word)
}

fn print(text: &str) -> io::Result<bool> {
    io::stdout().write_all(text.as_bytes())?;
    Ok(true)
}

/// Says a line on stderr. `eprintln!` would panic if nobody reads that any more, or if it goes to a full disk.
fn complain(line: &str) {
    let _ = writeln!(io::stderr(), "{line}");
}

/// Opens the database, and says what there is to know about it.
fn open(folder: &str, is_watched: bool) -> io::Result<Database> {
    let size = fs::metadata(Path::new(folder).join("log")).map_or(0, |log| log.len());
    if is_watched && size > 64 << 20 {
        // That can take seconds or longer.
        complain(&format!("Reading a log of {size} bytes."));
    }
    let db = open_quietly(Path::new(folder)).map_err(|error| io::Error::other(error.message))?;
    let found = db.recovered();
    if found.good + found.cut == 0 {
        complain("This is a new database. LemmaDB is a research preview, so don't keep data in it that matters.");
    } else if is_watched {
        complain(&format!("Recovered {} bytes of commits.", found.good));
    }
    Ok(db)
}

/// Opens the database, and says only what is wrong with it.
fn open_quietly(folder: &Path) -> Result<Database, Error> {
    let kept = place_for_rest(folder);
    let db = Database::open(folder)?;
    let (found, kept) = (db.recovered(), kept.display());
    let cut = found.cut;
    match found.behind {
        _ if cut == 0 => {}
        0 => complain(&format!(
            "WARNING:  {cut} bytes at the end of the log were no whole commit, after a crash or because of damage. \
             They were cut off, and {kept} keeps them."
        )),
        behind => complain(&format!(
            "WARNING:  {cut} bytes at the end of the log were cut off, since they begin with damage. {behind} whole \
             commit{} behind it, so this doesn't look like a crash. {kept} keeps them. Go back to a \
             backup. If this is one that was copied while the database was in use, it can look like this and still be \
             good. https://lemmadb.com/docs/crash#backups says why.",
            if behind == 1 { " stands" } else { "s stand" }
        )),
    }
    Ok(db)
}

fn start_shell(folder: &str, sql: Option<&str>) -> io::Result<bool> {
    let is_watched = sql.is_none() && io::stdin().is_terminal();
    let db = open(folder, is_watched)?;
    let path = Path::new(folder).canonicalize()?;
    let name = path.file_name().map_or("lemmadb".into(), |name| name.to_string_lossy().into_owned());
    if is_watched {
        print(&format!("LemmaDB {VERSION}. Type \\? for help.\n\n"))?;
    }
    let mut shell = Shell::new(db.connect(), is_watched.then_some(name));
    match sql {
        Some(sql) => shell.run(sql.as_bytes()),
        None => shell.run(io::stdin().lock()),
    }
}

fn serve(folder: &str, address: &str, for_anyone: bool, file: Option<(&str, bool)>) -> io::Result<bool> {
    let wrong = |error| io::Error::other(format!("{address}: {error}"));
    let addresses: Vec<SocketAddr> = address.to_socket_addrs().map_err(wrong)?.collect();
    if !for_anyone && addresses.iter().any(|address| !address.ip().is_loopback()) {
        if file.is_some() {
            return Err(io::Error::other(format!("won't listen on {address} without TLS. Use 127.0.0.1 or [::1].")));
        }
        return Err(io::Error::other(format!(
            "won't listen on {address}, since other machines could reach it and there are no passwords and no TLS \
             in this mode. Use 127.0.0.1 or [::1], or see `lemmadb serve --help` for a container."
        )));
    }
    let passwords = file
        .map(|(path, strict)| {
            lemmadb::wire::Passwords::read(Path::new(path)).map(|p| if strict { p.with_login_roles() } else { p })
        })
        .transpose()?;
    let db = open(folder, true)?;
    // Only now, so that nobody connects and waits in silence while the log is read.
    let listener = TcpListener::bind(&addresses[..]).map_err(|error| match error.kind() {
        ErrorKind::AddrInUse => wrong(io::Error::other(format!(
            "{error}. Perhaps a PostgreSQL has this port. Add `--listen 127.0.0.1:PORT` to take another."
        ))),
        _ => wrong(error),
    })?;
    print(&format!("LemmaDB {VERSION} listens on {}. It is safe to stop it at any moment.\n", listener.local_addr()?))?;
    end_with(&db);
    let databases = Databases::new(folder, db, open_another).map_err(|error| io::Error::other(error.message))?;
    databases.serve_with_passwords(listener, passwords)?;
    Ok(true)
}

/// Opens one more database for a server, which ends with each of them.
fn open_another(folder: &Path) -> Result<Database, Error> {
    let db = open_quietly(folder)?;
    end_with(&db);
    Ok(db)
}

/// Ends the program once the database can't go on, so that whatever watches over a server starts it again.
fn end_with(db: &Database) {
    let db = db.clone();
    thread::spawn(move || {
        let failure = db.failure();
        if failure.code == "57P01" {
            // The database is closed, since somebody has dropped it.
            return;
        }
        // Nothing waits for this line, since a pipe that nobody reads can be full.
        thread::spawn(move || complain(&format!("lemmadb: {}", failure.message)));
        // The clients that were at work hear of it first.
        thread::sleep(Duration::from_millis(200));
        process::exit(1);
    });
}

fn dump(folder: &Path) -> io::Result<bool> {
    for name in lemmadb::databases::others(folder)? {
        complain(&format!("lemmadb: database {name:?} in databases/ is not in this dump"));
    }
    let mut out = BufWriter::new(io::stdout().lock());
    lemmadb::sql::dump(folder, &mut out).map_err(|error| io::Error::other(error.message))?;
    Ok(true)
}

/// Shows each commit in the log, and where it is in the file. It only reads, so a server may have the database open.
fn inspect(folder: &str) -> io::Result<bool> {
    let path = Path::new(folder).join("log");
    let about = |error| io::Error::other(format!("{}: {error}", path.display()));
    let file = fs::read(&path).map_err(about)?;
    let (head, log) = inside(&file).map_err(about)?;
    let (commits, whole) = lemma_wal::recover(log);
    let (_, good) = Db::recover(log);
    let mut catalog = Catalog::default();
    commits.iter().for_each(|commit| catalog.read(commit));
    let mut out = BufWriter::new(io::stdout().lock());
    writeln!(out, "  commit      offset       bytes  what it did")?;
    let (mut offset, end) = (head.size, head.size + good);
    for (commit, number) in commits.iter().zip(1..) {
        if offset >= end {
            break;
        }
        let size = BEFORE_COMMIT + commit.len();
        // A name can have anything in it, so nothing goes to the terminal as it is.
        let what = shell::lines(&catalog.describe(commit)).join(" ");
        writeln!(out, "{number:8} {offset:11} {size:11}  {what}")?;
        offset += size;
    }
    write!(out, "The commits end at byte {end} of {}. ", file.len())?;
    match log.len() - good {
        0 => writeln!(out, "The rest of the file is room for more.")?,
        _ if whole > good => writeln!(
            out,
            "The one behind that is whole, but this version of LemmaDB can't use it. A newer version may have written it."
        )?,
        rest => writeln!(out, "The {rest} bytes behind that don't begin with a whole one.")?,
    }
    if (good as u64) < head.whole {
        let whole = head.whole.saturating_add(head.size as u64);
        writeln!(
            out,
            "All up to byte {whole} was written in one piece. So a part of it is missing or damaged, and what \
             is left can have half of a transaction. LemmaDB doesn't open this database."
        )?;
    }
    out.flush()?;
    Ok(true)
}

/// What the log says about names. The engine's table 0 is the catalog, where each table and each index has a
/// row with its kind, its name, its table, its number and its SQL. Table 1 counts for the sequences.
#[derive(Default)]
struct Catalog {
    tables: BTreeMap<usize, String>,
    /// For each row of the catalog what it is, such as `index a_b_idx`, and its SQL
    rows: BTreeMap<u64, (String, String)>,
}

impl Catalog {
    fn read(&mut self, commit: &[u8]) {
        let text = |value: &Value| match value {
            Value::Text(bytes) => String::from_utf8_lossy(bytes).into_owned(),
            _ => String::new(),
        };
        for op in decode_ops(commit).unwrap_or_default() {
            let Op::Put(0, id, row) = op else { continue };
            let [kind, name, _, Value::Int(number), sql] = &row[..] else { continue };
            if text(kind) == "table" {
                self.tables.insert(*number as usize, text(name));
            }
            // The index of a key has no SQL of its own, since that of its table has it.
            if !matches!(sql, Value::Null) {
                self.rows.insert(id, (format!("{} {}", text(kind), text(name)), text(sql)));
            }
        }
    }

    fn name(&self, table: usize) -> String {
        match table {
            0 => "the catalog".to_string(),
            1 => "the counters".to_string(),
            _ => self.tables.get(&table).cloned().unwrap_or_else(|| format!("table {table}")),
        }
    }

    /// What a commit did: definitions as their SQL, and for rows how many it wrote and removed in each table.
    fn describe(&self, commit: &[u8]) -> String {
        let mut said = Vec::new();
        let mut rows: BTreeMap<usize, [usize; 2]> = BTreeMap::new();
        for op in decode_ops(commit).unwrap_or_default() {
            match op {
                Op::AddTable(columns) => said.push(format!("add a table with room for {}", count(columns, "column"))),
                Op::AddIndex(table, unique, columns) => {
                    let kind = if unique { "a unique index" } else { "an index" };
                    said.push(format!("add {kind} on columns {columns:?} of {}", self.name(table)));
                }
                Op::DropIndex(table) => said.push(format!("drop the last index of {}", self.name(table))),
                Op::Put(0, id, _) => said.extend(self.rows.get(&id).map(|(_, sql)| sql.clone())),
                Op::Gone(0, id) => said.extend(self.rows.get(&id).map(|(what, _)| format!("drop {what}"))),
                Op::Put(table, ..) => rows.entry(table).or_default()[0] += 1,
                Op::Gone(table, _) => rows.entry(table).or_default()[1] += 1,
            }
        }
        for (table, counts) in rows {
            for (what, rows) in ["write", "remove"].into_iter().zip(counts).filter(|(_, rows)| *rows > 0) {
                said.push(format!("{what} {} of {}", count(rows, "row"), self.name(table)));
            }
        }
        said.join("; ")
    }
}

fn count(number: usize, what: &str) -> String {
    format!("{number} {what}{}", if number == 1 { "" } else { "s" })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use lemmadb::log::{Folder, Log};
    use std::io::Read;
    use std::os::{fd::OwnedFd, unix::net::UnixStream};
    use std::process::{Command, Stdio};

    /// A log in a folder that breaks off a VACUUM in the middle, as a mistake in LemmaDB would
    struct Planted(Folder);

    impl Log for Planted {
        fn read(&mut self) -> io::Result<Vec<u8>> {
            self.0.read()
        }
        fn cut(&mut self, log: &[u8], rest: &[u8]) -> io::Result<()> {
            self.0.cut(log, rest)
        }
        fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.0.append(bytes)
        }
        fn replace(&mut self, _: &[u8]) -> io::Result<()> {
            panic!("the test wants this panic")
        }
    }

    /// Commits ten rows, and panics while it has the engine. After that the program has to end by itself.
    fn work_until_a_panic(folder: &str) {
        let db = Database::on(Planted(Folder::open(folder).unwrap())).unwrap();
        end_with(&db);
        db.connect().run("CREATE TABLE t (id int)").unwrap();
        for id in 1..=10 {
            db.connect().run(&format!("INSERT INTO t VALUES ({id}); UPDATE t SET id = id")).unwrap();
        }
        let other = db.clone();
        assert!(thread::spawn(move || other.connect().run("VACUUM").is_ok()).join().is_err());
        assert_eq!(db.connect().run("SELECT 1").err().unwrap().code, "XX000");
        thread::sleep(Duration::from_secs(20));
    }

    /// The program that ends is this test, run once more as a program of its own.
    #[test]
    fn a_panic_in_a_statement_ends_the_server() {
        const FOLDER: &str = "LEMMADB_TEST_FOLDER";
        if let Ok(folder) = env::var(FOLDER) {
            return work_until_a_panic(&folder);
        }
        for way in ["read", "closed", "full"] {
            let folder = env::temp_dir().join(format!("lemmadb-{}-panic-{way}", process::id()));
            let mut child = Command::new(env::current_exe().unwrap());
            child.args(["--exact", "tests::a_panic_in_a_statement_ends_the_server"]);
            let (mut ours, stderr) = UnixStream::pair().unwrap();
            if way == "full" {
                stderr.set_nonblocking(true).unwrap();
                while (&stderr).write(b".").is_ok() {}
                stderr.set_nonblocking(false).unwrap();
            } else {
                // Rust's own words about the panic go there too.
                child.arg("--nocapture");
            }
            child.env(FOLDER, &folder).stdout(Stdio::null()).stderr(OwnedFd::from(stderr));
            let mut running = child.spawn().unwrap();
            drop(child);
            if way == "closed" {
                ours = UnixStream::pair().unwrap().0;
            }
            // A test that fails ends with status 101, and one that is fine with 0.
            assert_eq!(running.wait().unwrap().code(), Some(1), "{way}");
            let mut said = String::new();
            ours.read_to_string(&mut said).unwrap();
            assert_eq!(said.contains("lemmadb: a statement stopped in the middle"), way == "read", "{said}");
            let db = Database::open(&folder).unwrap();
            assert_eq!(db.connect().run("SELECT count(*) FROM t").unwrap()[0].text(0, 0), Some("10".to_string()));
            drop(db);
            fs::remove_dir_all(folder).unwrap();
        }
    }
}
