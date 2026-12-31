//! LemmaDB: a very small PostgreSQL-compatible database.
//!
//! ```
//! let db = lemmadb::Database::memory();
//! let mut me = db.connect();
//! me.run("CREATE TABLE account (id int PRIMARY KEY, balance int NOT NULL)")?;
//! me.run("INSERT INTO account VALUES (1, 100), (2, 0)")?;
//! me.run("BEGIN; UPDATE account SET balance = balance - 30 WHERE id = 1;
//!         UPDATE account SET balance = balance + 30 WHERE id = 2; COMMIT")?;
//! let answer = &me.run("SELECT balance FROM account ORDER BY id")?[0];
//! assert_eq!(answer.text(0, 0), Some("70".to_string()));
//! assert_eq!(answer.text(1, 0), Some("30".to_string()));
//! # Ok::<(), lemmadb::Error>(())
//! ```
//!
//! | Module | What it does |
//! |---|---|
//! | [`lemmadb_core`] | The engine: rows, snapshots, locks, indexes, log and recovery. Its design is checked by machine. |
//! | [`log`] | Puts the engine's log on disk |
//! | `store` | Lets several sessions share one engine, and holds back each answer until what it rests on is durable |
//! | `tables` | Who writes to which table, who has closed one, and who waits for whom |
//! | [`sql`] | Turns SQL text into calls of the engine |
//! | [`wire`] | Speaks PostgreSQL's protocol, for `psql` and ordinary drivers |
//! | [`databases`] | Several databases for one server, each with a name of its own |

pub mod databases;
pub mod log;
pub mod sql;
mod store;
mod tables;
pub mod wire;

use sql::types::Style;
use std::fmt;
use std::path::Path;
use std::sync::Arc;

pub use lemmadb_core::lemma_row::Value;
pub use sql::types::Type;
pub use sql::{Connection, Notification, Prepared, Status};
pub use store::{CancelToken, Recovered};

/// An open database. Clones share it.
#[derive(Clone)]
pub struct Database {
    store: Arc<store::Store>,
    recovered: Recovered,
}

impl Database {
    /// Opens the database in this folder, and makes it if there is none. One program at a time can.
    pub fn open(folder: impl AsRef<Path>) -> Result<Database, Error> {
        Database::on(log::Folder::open(folder)?)
    }

    /// A database that is gone when it is closed.
    pub fn memory() -> Database {
        Database::on(log::Memory::default()).expect("an empty log in memory can be read")
    }

    /// Opens a database whose log is kept by `log`, for a host with its own rule of what is durable.
    pub fn on(log: impl log::Log + 'static) -> Result<Database, Error> {
        let (store, recovered) = store::Store::open(Box::new(log))?;
        let store = Arc::new(store);
        sql::prepare_store(&store)?;
        Ok(Database { store, recovered })
    }

    /// A new session, with its own transactions. Each thread takes its own.
    ///
    /// The deepest statements need about 10 MiB of stack in a debug build, and a new thread of Rust has 2. So start
    /// one that runs SQL with `std::thread::Builder::new().stack_size(16 << 20)`.
    pub fn connect(&self) -> Connection {
        self.connect_as(sql::Login::new(sql::OWN_NAME, None))
    }

    fn connect_as(&self, login: sql::Login) -> Connection {
        Connection::new(self.store.clone(), login)
    }

    /// What was found when the database was opened.
    pub fn recovered(&self) -> Recovered {
        self.recovered
    }

    /// Waits until the database can't go on, since it couldn't write its log or a statement broke off, and says why.
    /// A server can end then, and be started again.
    pub fn failure(&self) -> Error {
        self.store.failure()
    }

    /// The bytes of the log so far. A database can be made again from them. A first part of them gives an earlier
    /// state, but after a VACUUM or a DROP INDEX it can also give half of a transaction.
    pub fn log_bytes(&self) -> Result<Vec<u8>, Error> {
        self.store.log_bytes()
    }
}

/// What a statement gave: rows, or only the tag that says what was done.
pub struct Answer {
    /// PostgreSQL's command tag, such as `INSERT 0 1`
    pub tag: String,
    /// `None` if the statement gives no rows, which isn't the same as giving none this time
    pub columns: Option<Vec<Column>>,
    pub rows: Vec<Vec<Value>>,
    /// Messages for a person, such as "relation already exists, skipping"
    pub notices: Vec<Error>,
    /// How the session printed dates and times when the statement ran
    pub(crate) style: Style,
}

#[derive(Clone, Debug)]
pub struct Column {
    pub name: String,
    pub kind: Type,
    /// The number of the table that it comes from, as `pg_class` has it, and that of the column there. Both are 0 if it
    /// is computed.
    pub origin: (u32, u16),
}

/// A prepared statement gives the same columns if its table was made anew, although that can have other numbers.
impl PartialEq for Column {
    fn eq(&self, other: &Column) -> bool {
        (&self.name, self.kind) == (&other.name, other.kind)
    }
}

impl Answer {
    /// A value as PostgreSQL prints it for this session, or `None` for a NULL.
    pub fn text(&self, row: usize, column: usize) -> Option<String> {
        self.columns.as_ref()?[column].kind.print_in(&self.rows[row][column], self.style)
    }
}

/// An error as PostgreSQL gives it.
#[derive(Clone, Debug, PartialEq)]
pub struct Error {
    /// The SQLSTATE, five characters. <https://www.postgresql.org/docs/18/errcodes-appendix.html>
    pub code: &'static str,
    pub message: String,
    pub detail: Option<String>,
    /// A `Box<str>` is smaller than a `String`, and all errors together have to stay small.
    pub hint: Option<Box<str>>,
    /// The end of what was read of a JSON text, up to the mistake in it
    pub context: Option<Box<str>>,
    /// Where in the SQL text, as a byte offset from 0
    pub at: Option<usize>,
    /// What refused a row, so that nobody has to look for the names in the message. In a box, since few errors have it
    pub names: Option<Box<Names>>,
}

/// The table that an error is about, and the column or the constraint in it that didn't allow a row
#[derive(Clone, Debug, PartialEq)]
pub struct Names {
    pub schema: String,
    pub domain: Option<String>,
    pub table: String,
    pub column: Option<String>,
    /// A key, a unique index or a CHECK
    pub constraint: Option<String>,
}

impl Error {
    pub fn new(code: &'static str, message: impl Into<String>) -> Error {
        Error { code, message: message.into(), detail: None, hint: None, context: None, at: None, names: None }
    }

    /// For what PostgreSQL has and LemmaDB doesn't.
    pub fn unsupported(what: impl fmt::Display) -> Error {
        Error::new("0A000", format!("{what} is not supported by LemmaDB yet"))
    }

    pub fn detail(mut self, detail: impl Into<String>) -> Error {
        self.detail = Some(detail.into());
        self
    }

    pub fn hint(mut self, hint: impl Into<String>) -> Error {
        self.hint = Some(hint.into().into());
        self
    }

    pub(crate) fn context(mut self, context: String) -> Error {
        self.context = Some(context.into());
        self
    }

    pub(crate) fn domain(mut self, domain: &str, constraint: Option<String>) -> Error {
        self.names = Some(Box::new(Names {
            schema: sql::schema::of(domain).into(),
            domain: Some(sql::schema::bare(domain).to_string()),
            table: String::new(),
            column: None,
            constraint,
        }));
        self
    }

    pub(crate) fn relation(mut self, table: &str) -> Error {
        self.names = Some(Box::new(Names {
            schema: sql::schema::of(table).into(),
            domain: None,
            table: sql::schema::bare(table).into(),
            column: None,
            constraint: None,
        }));
        self
    }

    pub(crate) fn column(mut self, table: &str, column: &str) -> Error {
        self.names = Some(Box::new(Names {
            schema: sql::schema::of(table).into(),
            domain: None,
            table: sql::schema::bare(table).into(),
            column: Some(column.into()),
            constraint: None,
        }));
        self
    }

    pub(crate) fn constraint(mut self, table: &str, constraint: &str) -> Error {
        self.names = Some(Box::new(Names {
            schema: sql::schema::of(table).into(),
            domain: None,
            table: sql::schema::bare(table).into(),
            column: None,
            constraint: Some(sql::schema::bare(constraint).into()),
        }));
        self
    }

    /// PostgreSQL's word for this as a notice. It warns about transactions, and the rest is for information.
    pub fn severity(&self) -> &'static str {
        if self.code.starts_with("25") || self.code.starts_with("01") { "WARNING" } else { "NOTICE" }
    }

    /// Keeps the first place that was set, which is the most exact one.
    pub fn at(mut self, at: usize) -> Error {
        self.at = self.at.or(Some(at));
        self
    }
}

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "ERROR {}: {}", self.code, self.message)
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Error {
        use std::io::ErrorKind::{FileTooLarge, InvalidData, QuotaExceeded, StorageFull, Unsupported};
        let code = match error.kind() {
            StorageFull | QuotaExceeded | FileTooLarge => "53100",
            // The log is damaged, or isn't one.
            InvalidData => "XX001",
            Unsupported => "0A000",
            _ => "58030",
        };
        Error::new(code, error.to_string())
    }
}
