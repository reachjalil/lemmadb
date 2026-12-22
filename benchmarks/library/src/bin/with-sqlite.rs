//! SQLite's side. The library in this folder says what the commands are.

use lemmadb_benchmark::{ADD, FIRST_TEN, INSERT, Problem, READ, Session};
use rusqlite::{Connection, Statement};
use std::hint::black_box;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

fn main() -> Result<(), Problem> {
    lemmadb_benchmark::main::<Sqlite>()
}

struct Sqlite {
    path: PathBuf,
    first: Mutex<Connection>,
}

fn connect(path: &Path) -> Result<Connection, Problem> {
    let connection = Connection::open(path)?;
    // One connection writes at a time, and the others try again until then.
    connection.busy_timeout(Duration::from_secs(60))?;
    // With these a commit is on the disk when it returns, as in LemmaDB. A Mac needs the last one for that.
    connection.pragma_update(None, "journal_mode", "WAL")?;
    connection.pragma_update(None, "synchronous", "FULL")?;
    connection.pragma_update(None, "fullfsync", true)?;
    Ok(connection)
}

impl lemmadb_benchmark::Database for Sqlite {
    fn open(path: &Path) -> Result<Sqlite, Problem> {
        Ok(Sqlite { path: path.into(), first: Mutex::new(connect(path)?) })
    }

    fn session<T>(&self, body: impl FnOnce(&mut dyn Session) -> T) -> Result<T, Problem> {
        let connection = connect(&self.path)?;
        Ok(body(&mut Ready {
            insert: connection.prepare(INSERT)?,
            read: connection.prepare(READ)?,
            add: connection.prepare(ADD)?,
            first_ten: connection.prepare(FIRST_TEN)?,
            // It writes later on, and has to say so now or it could be refused then.
            begin: connection.prepare("BEGIN IMMEDIATE")?,
            commit: connection.prepare("COMMIT")?,
            connection: &connection,
        }))
    }

    fn run(&self, sql: &str) -> Result<(), Problem> {
        Ok(self.first.lock().expect("no thread stopped").execute_batch(sql)?)
    }

    fn number(&self, sql: &str) -> Result<i64, Problem> {
        Ok(self.first.lock().expect("no thread stopped").query_row(sql, [], |row| row.get(0))?)
    }
}

struct Ready<'a> {
    connection: &'a Connection,
    insert: Statement<'a>,
    read: Statement<'a>,
    add: Statement<'a>,
    first_ten: Statement<'a>,
    begin: Statement<'a>,
    commit: Statement<'a>,
}

impl Ready<'_> {
    fn try_transfer(&mut self, low: i64, high: i64, amount: i64) -> rusqlite::Result<()> {
        self.begin.execute([])?;
        self.add.execute([-amount, low])?;
        self.add.execute([amount, high])?;
        self.commit.execute([])?;
        Ok(())
    }
}

impl Session for Ready<'_> {
    fn insert(&mut self, account: i64) -> Result<(), Problem> {
        self.insert.execute([account])?;
        Ok(())
    }

    fn read(&mut self, id: i64) -> Result<i64, Problem> {
        Ok(self.read.query_row([id], |row| {
            // LemmaDB's answer has a copy of the name, so this makes one too.
            black_box(row.get::<_, String>(0)?);
            row.get(1)
        })?)
    }

    fn transfer(&mut self, low: i64, high: i64, amount: i64) -> Result<(), Problem> {
        let done = self.try_transfer(low, high, amount);
        if done.is_err() && !self.connection.is_autocommit() {
            self.connection.execute_batch("ROLLBACK")?;
        }
        Ok(done?)
    }

    fn first_ten(&mut self) -> Result<usize, Problem> {
        let rows = self.first_ten.query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?.len())
    }
}
