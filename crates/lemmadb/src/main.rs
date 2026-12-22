//! The `lemmadb` program: a shell for a database in a folder, and a server for `psql` and drivers.

mod shell;

use lemmadb::Database;
use lemmadb_core::lemma_core::Db;
use lemmadb_core::lemma_core::ops::{Op, decode_ops};
use lemmadb_core::lemma_wal;
use shell::Shell;
use std::collections::BTreeMap;
use std::io::{self, BufWriter, ErrorKind, IsTerminal, Write};
use std::net::{SocketAddr, TcpListener, ToSocketAddrs};
use std::path::Path;
use std::process::ExitCode;
use std::{env, fs};

const VERSION: &str = env!("CARGO_PKG_VERSION");

const HELP: &str = "\
LemmaDB is a very small PostgreSQL-style database. It is a research preview, so don't
keep data in it that matters.

  lemmadb FOLDER               a shell for the database in this folder, which is made if
                               it isn't there
  lemmadb FOLDER -c SQL        run the SQL and exit, with status 1 after an error
  lemmadb FOLDER < file.sql    the same from a file or a pipe
  lemmadb serve FOLDER         serve psql and the drivers of PostgreSQL
  lemmadb inspect FOLDER       show each commit in the log, and change nothing
  lemmadb --version
  lemmadb --help

Each statement commits by itself, unless a BEGIN comes before it. `lemmadb serve --help`
says more about the server.
";

const SERVE_HELP: &str = "\
  lemmadb serve FOLDER [--listen 127.0.0.1:5432 [--anyone]]

Serves the database in this folder over PostgreSQL's protocol, up to 100 clients at once:

  psql -h 127.0.0.1 -p 5432

There are no passwords and no TLS yet, so it only listens on a loopback address, which
only this machine can reach. Any user name and any database name will do.

With --anyone it listens on any address, and whoever reaches that can read and change
everything. That is for a container whose port is only open to this machine.

There is no shutdown procedure. Ctrl-C, SIGTERM and even SIGKILL are safe at any moment:
a commit is on the disk before its client hears of it, and the next start reads the log.
";

fn main() -> ExitCode {
    let args: Result<Vec<String>, _> = env::args_os().skip(1).map(|arg| arg.into_string()).collect();
    let args = args.unwrap_or_else(|_| vec!["--not-utf-8".to_string()]);
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match words[..] {
        [] | ["--help" | "-h"] => print(HELP),
        ["--version" | "-V"] => print(&format!("lemmadb {VERSION}\n")),
        ["serve"] | ["serve", "--help" | "-h"] => print(SERVE_HELP),
        ["serve", folder] => serve(folder, "127.0.0.1:5432", false),
        ["serve", folder, "--listen", address] => serve(folder, address, false),
        ["serve", folder, "--listen", address, "--anyone"] => serve(folder, address, true),
        ["inspect", folder] => inspect(folder),
        [folder] if !folder.starts_with('-') => start_shell(folder, None),
        [folder, "-c", sql] => start_shell(folder, Some(sql)),
        _ => {
            eprint!("lemmadb: can't make sense of these arguments\n\n{HELP}");
            return ExitCode::from(2);
        }
    };
    match done {
        Ok(true) => return ExitCode::SUCCESS,
        // The shell has said why, or whoever reads the output has seen enough.
        Ok(false) => {}
        Err(error) if error.kind() == ErrorKind::BrokenPipe => {}
        Err(error) => eprintln!("lemmadb: {error}"),
    }
    ExitCode::FAILURE
}

fn print(text: &str) -> io::Result<bool> {
    io::stdout().write_all(text.as_bytes())?;
    Ok(true)
}

/// Opens the database, and says what there is to know about it.
fn open(folder: &str, is_watched: bool) -> io::Result<Database> {
    let db = Database::open(folder).map_err(|error| io::Error::other(format!("{folder}: {}", error.message)))?;
    let found = db.recovered();
    if found.good + found.cut == 0 {
        eprintln!("This is a new database. LemmaDB is a research preview, so don't keep data in it that matters.");
    } else if is_watched {
        eprintln!("Recovered {} bytes of commits.", found.good);
    }
    if found.cut > 0 {
        eprintln!(
            "WARNING:  {} bytes at the end of the log were no whole commit, after a crash or because of damage. \
             They were cut off, and {folder}/log.cut-N keeps them.",
            found.cut
        );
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

fn serve(folder: &str, address: &str, for_anyone: bool) -> io::Result<bool> {
    let wrong = |error| io::Error::other(format!("{address}: {error}"));
    let addresses: Vec<SocketAddr> = address.to_socket_addrs().map_err(wrong)?.collect();
    if !for_anyone && addresses.iter().any(|address| !address.ip().is_loopback()) {
        return Err(io::Error::other(format!(
            "won't listen on {address}, since other machines could reach it and there are no passwords and no TLS \
             yet. Use 127.0.0.1 or [::1], or see `lemmadb serve --help` for a container."
        )));
    }
    let listener = TcpListener::bind(&addresses[..]).map_err(wrong)?;
    let db = open(folder, true)?;
    print(&format!("LemmaDB {VERSION} listens on {}. It is safe to stop it at any moment.\n", listener.local_addr()?))?;
    lemmadb::wire::serve(&db, listener)?;
    Ok(true)
}

/// Shows each commit in the log. It only reads, so a server may have the database open.
fn inspect(folder: &str) -> io::Result<bool> {
    let path = Path::new(folder).join("log");
    let bytes = fs::read(&path).map_err(|error| io::Error::other(format!("{}: {error}", path.display())))?;
    let (commits, _) = lemma_wal::recover(&bytes);
    let (_, good) = Db::recover(&bytes);
    let mut out = BufWriter::new(io::stdout().lock());
    writeln!(out, "  commit      offset       bytes  what it did")?;
    let mut offset = 0;
    for (commit, number) in commits.iter().zip(1..) {
        if offset >= good {
            break;
        }
        let size = HEADER + commit.len();
        writeln!(out, "{number:8} {offset:11} {size:11}  {}", describe(commit))?;
        offset += size;
    }
    writeln!(out, "The good part of the log ends at byte {good} of {}.", bytes.len())?;
    out.flush()?;
    Ok(true)
}

/// The bytes that the log puts before each commit
const HEADER: usize = 20;

fn describe(commit: &[u8]) -> String {
    let mut said = Vec::new();
    // For each table, how many rows were put there and how many went
    let mut rows: BTreeMap<usize, [usize; 2]> = BTreeMap::new();
    for op in decode_ops(commit).unwrap_or_default() {
        match op {
            Op::AddTable(columns) => said.push(format!("make a table of {columns} columns")),
            Op::AddIndex(table, unique, columns) => {
                let kind = if unique { "a unique index" } else { "an index" };
                said.push(format!("make {kind} on columns {columns:?} of table {table}"));
            }
            Op::Put(table, ..) => rows.entry(table).or_default()[0] += 1,
            Op::Gone(table, _) => rows.entry(table).or_default()[1] += 1,
        }
    }
    for (table, counts) in rows {
        for (what, count) in ["put", "remove"].into_iter().zip(counts).filter(|(_, count)| *count > 0) {
            said.push(format!("{what} {count} row{} in table {table}", if count == 1 { "" } else { "s" }));
        }
    }
    said.join(", ")
}
