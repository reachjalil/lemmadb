//! SQL text to statements, and statements to calls of the engine.
//!
//! | Module | What it does |
//! |---|---|
//! | `lex` | Text to words |
//! | [`parse`] | Words to statements |
//! | [`ast`] | What a statement says |
//! | `print` | A statement as SQL again |
//! | [`types`] | SQL types, and how the engine keeps them |
//! | `bind` | Names and types: which column is meant, and which operation of which type |
//! | `eval` | What an expression gives for a row |
//! | `from` | FROM: which names there are, and what is read for them in which order |
//! | `json` | Operators and functions on JSON |
//! | `text` | Functions that write a value in another way, such as `format` and `encode` |
//! | `sums` | md5 and SHA-2 |
//! | `select` | Queries: joins, groups, order, and which index helps |
//! | `subquery` | What a subquery gets from the query around it, and when it runs |
//! | `with` | The queries of a WITH, and the rounds of a recursive one |
//! | `run` | Changes of rows, and what happens if another transaction is in the way |
//! | `catalog` | What tables and indexes there are |
//! | `define` | CREATE, ALTER, DROP and TRUNCATE |
//! | `sequence` | What counts for `nextval`, `serial` and identities |
//! | `notify` | Subscriptions and messages between sessions |
//! | `locks` | Advisory locks, as `pg_advisory_lock` takes them |
//! | `view` | Queries with a name, and what becomes of them when a table changes |
//! | `check` | Whether the catalog fits the engine's tables |
//! | `compact` | A shorter log, with only what is still there |
//! | `savepoint` | SAVEPOINT, ROLLBACK TO and RELEASE |
//! | `settings` | SET and SHOW |
//! | `system` | PostgreSQL's catalog, made from this one |

mod arrays;
pub mod ast;
mod bind;
mod catalog;
mod check;
mod compact;
mod cursor;
mod define;
mod domains;
mod dump;
pub use dump::dump;
mod composite;
mod enums;
mod eval;
mod foreign;
mod from;
mod index;
mod json;
pub(crate) mod lex;
mod locks;
pub(crate) mod notify;
pub use notify::Notification;
pub mod parse;
mod partition;
mod pattern;
mod print;
mod roles;
mod routines;
mod run;
mod savepoint;
pub(crate) mod schema;
mod select;
mod sequence;
mod settings;
mod subquery;
mod sums;
mod system;
mod temporary;
mod text;
mod triggers;
pub mod types;
mod view;
mod window;
mod with;

use crate::databases;
use crate::store::{CancelToken, Limits, Store, Turn};
use crate::{Answer, Column, Error, Value};
use ast::{CreateIndex, CreateTable, Expr, Isolation, Mode, Name, Statement};
use bind::{Context, now};
pub(crate) use bind::{Login, OWN_NAME};
pub(crate) use catalog::Kept;
use catalog::Known;
pub(crate) use check::half_an_index;
use lemmadb_core::lemma_core::Outcome;
use lemmadb_core::lemma_row::{compare, copy_value};
use locks::Locks;
use run::{Transaction, Work};
use savepoint::Savepoints;
pub(crate) use settings::Settings;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use std::{iter, mem};
pub(crate) use sums::sha;
pub(crate) use text::{base64, from_base64};
use types::{NUMERIC, Style, Type};

/// Says what time it is, in microseconds since 1970, where Rust can't ask. That is so in a web page.
#[cfg(target_os = "unknown")]
pub fn set_clock(now: i64) {
    bind::CLOCK.store(now, std::sync::atomic::Ordering::Relaxed);
}

/// Where a session is, as the protocol's `ReadyForQuery` says it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    /// No transaction
    Idle,
    /// In a transaction
    Open,
    /// In a transaction that has failed, and only ROLLBACK and ROLLBACK TO are taken
    Failed,
}

/// The transaction of a session. The engine's own begins with the first statement that needs one, since that
/// is when PostgreSQL takes its snapshot too.
#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Idle,
    /// Statements that came together, or before a `sync`, are one transaction without a BEGIN.
    Implicit,
    Open,
    Failed,
}

/// A session with its own transactions.
pub struct Connection {
    store: Arc<Store>,
    login: Arc<Login>,
    state: State,
    isolation: Isolation,
    /// When the transaction began, which is what `now()` gives, and when the client's message came
    now: i64,
    came: i64,
    /// Once the transaction has taken a snapshot, its isolation can't change.
    has_begun: bool,
    /// The engine's transaction, if the next statement needs the same one
    transaction: Option<Transaction>,
    pub(crate) savepoints: Savepoints,
    /// How many advisory locks the transaction has asked for
    locks: u64,
    /// Whether the session has ever asked for one
    has_locks: bool,
    /// A READ COMMITTED transaction keeps its read locks between shared snapshots.
    has_reads: bool,
    /// The tables that it has looked up
    known: Known,
    committed_temp: temporary::Temporary,
    settings: Arc<Settings>,
    /// The settings before the transaction, which come back if it fails
    before: Arc<Settings>,
    limits: Limits,
    /// The prepared statements that the client has given a name, and the one without. The protocol and SQL share them.
    pub(crate) statements: HashMap<String, Arc<PreparedText>>,
    /// What to say about the text that was read last, before anything else is said about it
    pub(crate) notices: Vec<Error>,
}

/// What is kept as a prepared statement
pub(crate) struct PreparedText {
    /// What the protocol has sent, and nothing for a PREPARE
    pub text: String,
    /// How many bytes the statement has in SQL, also for a PREPARE
    pub size: usize,
    /// `None` if there is no statement in the text
    pub prepared: Option<Prepared>,
    /// The parameters that the client has named for one without a statement
    pub unused: Vec<Type>,
}

impl PreparedText {
    pub fn params(&self) -> &[Type] {
        self.prepared.as_ref().map_or(&self.unused, |prepared| &prepared.params)
    }

    pub fn columns(&self) -> Option<&[Column]> {
        self.prepared.as_ref()?.columns.as_deref()
    }

    pub fn statement(&self) -> Option<&Statement> {
        self.prepared.as_ref().map(|prepared| &prepared.statement)
    }
}

/// How many prepared statements or portals with a name a connection can keep
const KEPT: usize = 1000;
/// How many bytes of them a connection can keep before it takes no other large one
const MOST_KEPT: usize = 64 << 20;
/// One with less than this is always kept, since a connection can only have so many.
const LITTLE: usize = 64 << 10;

/// COPY sends one prepared insert per input row, between two statement events.
#[derive(Clone, Copy)]
pub(crate) enum CopyStep {
    Before,
    Row,
    After,
}

/// A statement that is ready to run, with the types of its parameters and of its answer.
pub struct Prepared {
    pub(crate) copy: Option<CopyStep>,
    cursor_text: Option<Arc<str>>,
    literals: Style,
    statement: Statement,
    pub params: Vec<Type>,
    /// `None` if it gives no rows
    pub columns: Option<Vec<Column>>,
    /// When a definition was changed last before all of this was settled, or `u64::MAX` if not all can see what this has
    seen: u64,
    cache: Option<Box<select::prepared::Cache>>,
}

/// Makes the catalog of a new database, or what a crash has left out of it.
pub(crate) fn prepare_store(store: &Arc<Store>) -> Result<(), Error> {
    let mut turn = store.enter()?;
    catalog::prepare(&mut turn)?;
    let has_nameless = check::check(turn.db())?;
    turn.forget_log();
    turn.finish()?;
    if has_nameless {
        // It would go on refusing rows if it is unique. The engine can't drop it, but a shorter log leaves it out. If
        // there is no room for one, the database opens all the same, and VACUUM can do it later.
        let _ = compact::compact(store, &Limits::default());
    }
    Ok(())
}

/// What a statement comes with: the values of its parameters, and where it stands among others.
struct Call<'a> {
    sql: Option<&'a str>,
    prepared: Option<&'a Prepared>,
    values: &'a [Value],
    /// Whether it is the only one of its transaction
    is_alone: bool,
    /// Whether a transaction without a BEGIN ends with it
    is_last: bool,
}

impl Connection {
    pub(crate) fn new(store: Arc<Store>, login: Login) -> Connection {
        let login = Login { session: store.next_session(), ..login };
        Connection {
            store,
            known: Known::default(),
            committed_temp: temporary::Temporary::default(),
            settings: Arc::new(Settings::of(&login)),
            login: Arc::new(login),
            state: State::Idle,
            isolation: Isolation::ReadCommitted,
            now: 0,
            came: 0,
            has_begun: false,
            transaction: None,
            savepoints: Savepoints::default(),
            locks: 0,
            has_locks: false,
            has_reads: false,
            before: Arc::default(),
            limits: Limits::default(),
            statements: HashMap::new(),
            notices: Vec::new(),
        }
    }

    /// What stops the statement that this session is at, from any thread.
    ///
    /// ```
    /// let db = lemmadb::Database::memory();
    /// let mut me = db.connect();
    /// let stop = me.cancel_token();
    /// let clock = std::thread::spawn(move || {
    ///     std::thread::sleep(std::time::Duration::from_millis(50));
    ///     stop.cancel();
    /// });
    /// let done = me.run("SELECT count(*) FROM generate_series(1, 9000) a, generate_series(1, 9000) b WHERE a > b + 9000");
    /// assert_eq!(done.err().unwrap().code, "57014");
    /// # clock.join().unwrap();
    /// ```
    pub fn cancel_token(&self) -> CancelToken {
        self.limits.token(&self.store)
    }

    pub(crate) fn cursors(&mut self) -> &mut cursor::Cursors {
        &mut self.known.cursors
    }

    /// Runs every statement in the text and gives an answer for each. Without a BEGIN, they are one
    /// transaction together, as in PostgreSQL.
    pub fn run(&mut self, sql: &str) -> Result<Vec<Answer>, Error> {
        let mut answers = Vec::new();
        self.run_each(sql, &mut |answer| answers.push(answer))?;
        Ok(answers)
    }

    /// Like `run`, but hands out each answer as it comes, so those before an error aren't lost. The last
    /// one comes after the commit is durable.
    pub fn run_each(&mut self, sql: &str, each: &mut dyn FnMut(Answer)) -> Result<(), Error> {
        self.begin_message();
        let statements = self.read(sql)?;
        let count = statements.len();
        for (at, (_, statement)) in statements.iter().enumerate() {
            let (is_alone, is_last) = (count == 1 && self.state == State::Idle, at + 1 == count);
            let call = Call { sql: Some(sql), prepared: None, values: &[], is_alone, is_last };
            each(self.step(statement, call).map_err(|error| self.refused(sql, error))?);
        }
        Ok(())
    }

    /// All that a message has us do is at the same time. A request to stop the one before comes too late now.
    fn begin_message(&mut self) {
        self.limits.forget();
        self.came = now();
    }

    /// The statements of a text
    fn read(&mut self, sql: &str) -> Result<Vec<(usize, Statement)>, Error> {
        self.notices.clear();
        let statements = parse::parse_in(&self.login.database, sql, &mut self.notices);
        self.settings.filter(&mut self.notices);
        statements.map_err(|error| self.refused(sql, error))
    }

    /// Ends the transaction after this error as `failed` does, unless the text is a query of PostgreSQL's catalog that
    /// LemmaDB refuses. `psql` sends one for each Tab and shows nothing of it, so nobody would know why the transaction
    /// is lost. It changes nothing, so the transaction lacks nothing without it.
    fn refused(&mut self, sql: &str, error: Error) -> Error {
        let goes_on = self.state == State::Open && parse::is_catalog_query(sql, &error);
        if goes_on { error } else { self.failed(error) }
    }

    /// Keeps notices that no answer has, for the next answer or for the error that comes instead.
    fn tell(&mut self, notices: Vec<Error>) {
        if !notices.is_empty() {
            self.notices.extend(notices);
            self.settings.filter(&mut self.notices);
        }
    }

    /// Reads one statement and settles its types. A parameter without a type gets one from where it stands.
    pub fn prepare(&mut self, sql: &str, params: &[Option<Type>]) -> Result<Prepared, Error> {
        let none = || Error::new("42601", "there is no statement in the text");
        self.prepare_any(sql, params)?.ok_or_else(none).map_err(|error| self.failed(error))
    }

    /// Like `prepare`, but gives `None` for a text without a statement. That is no error, which would end an
    /// open transaction: drivers send such a text at any time, to see if the server is there.
    pub fn prepare_any(&mut self, sql: &str, params: &[Option<Type>]) -> Result<Option<Prepared>, Error> {
        self.begin_message();
        let mut statements = self.read(sql)?;
        let several = Error::new("42601", "cannot insert multiple commands into a prepared statement");
        let last = statements.pop().map(|(_, statement)| statement);
        let prepared = if statements.is_empty() {
            last.map(|it| self.describe(it, params, Some(sql)))
        } else {
            Some(Err(several))
        };
        prepared.transpose().map_err(|error| self.refused(sql, error))
    }

    fn describe(
        &mut self,
        statement: Statement,
        params: &[Option<Type>],
        text: Option<&str>,
    ) -> Result<Prepared, Error> {
        let mut seen = self.store.defined();
        let mut cache = None;
        self.check_state(Some(&statement))?;
        self.start_clock();
        // As in PostgreSQL, a parameter has no length.
        let params = params.iter().map(|kind| kind.map_or(Type::Unknown, Type::plain)).collect();
        let mut context = self.context(params, None);
        let columns = if statement.is_query() {
            let store = self.store.clone();
            // Nobody keeps what this looks up, so outside of a transaction the snapshot that all share will do.
            let is_whole = self.state == State::Idle;
            let (turn, transaction, is_lent) = self.turn_for(&store, &statement, is_whole)?;
            seen = if self.known.temporary.is_empty() {
                transaction.definitions(&turn).unwrap_or(u64::MAX)
            } else {
                u64::MAX
            };
            let known = mem::take(&mut self.known);
            let mut work = Work::new(&store, turn, (transaction, known), context, self.limits.clone(), false);
            // PostgreSQL checks relation privileges at execution. Bind again with the active role then.
            work.describing = self.settings.selected_role().is_some();
            // As before it runs: it may have waited for its turn, and for longer than it has.
            let ready = work.limits.check().and_then(|()| work.bind(&statement));
            let columns = ready.map(|ready| {
                if !work.describing {
                    cache = select::prepared::Cache::new(&statement, &work, &ready).map(Box::new);
                }
                ready.columns().map(<[Column]>::to_vec)
            });
            let Work { mut turn, context: settled, transaction, known, notices, .. } = work;
            (context, self.known) = (settled, known);
            self.tell(notices);
            if is_lent {
                // All that it has seen was durable before.
                drop(turn);
            } else {
                if columns.is_err() {
                    turn.rest_on_all();
                }
                self.keep(&mut turn, transaction, is_whole_after(&statement, &columns))?;
                turn.answer()?;
            }
            columns?.filter(|_| !matches!(statement, Statement::Declare(_)))
        } else if let Statement::Fetch { name, moving: false, .. } = &statement {
            Some(self.known.cursors.columns(name)?)
        } else if let Statement::Execute(name, _) = &statement {
            // If it isn't there, that is an error once this runs.
            self.statements.get(&name.text).and_then(|named| Some(named.columns()?.to_vec()))
        } else {
            self.settings.columns(&statement).transpose()?
        };
        context.check_params()?;
        let cursor_text = text.filter(|_| matches!(statement, Statement::Declare(_))).map(Arc::from);
        Ok(Prepared {
            cursor_text,
            copy: None,
            literals: context.literals,
            statement,
            params: context.params,
            columns,
            seen,
            cache,
        })
    }

    /// Settles a prepared statement again if a table has changed since. So a client hears before its first answer that
    /// something is missing by now, or that there are other columns, which is where PostgreSQL says it.
    pub(crate) fn describe_again(&mut self, name: &str, kept: Arc<PreparedText>) -> Result<Arc<PreparedText>, Error> {
        // What this transaction itself has changed, nobody else sees yet.
        let defines = self.transaction.as_ref().is_some_and(|transaction| transaction.defines);
        let is_old =
            |prepared: &&Prepared| !self.known.temporary.is_empty() || defines || prepared.seen != self.store.defined();
        let Some(prepared) = kept.prepared.as_ref().filter(is_old) else { return Ok(kept) };
        self.begin_message();
        let params: Vec<_> = prepared.params.iter().copied().map(Some).collect();
        let now = self.describe(prepared.statement.clone(), &params, prepared.cursor_text.as_deref());
        let now = now.and_then(|now| if now.columns == prepared.columns { Ok(now) } else { Err(other_columns()) });
        let prepared = Some(now.map_err(|error| self.failed(error))?);
        let (text, size) = (kept.text.clone(), kept.size);
        let kept = Arc::new(PreparedText { text, size, prepared, unused: Vec::new() });
        self.statements.insert(name.to_string(), kept.clone());
        Ok(kept)
    }

    /// Keeps a prepared statement by its name.
    pub(crate) fn add_statement(&mut self, name: &str, statement: PreparedText) -> Result<(), Error> {
        if !name.is_empty() && self.statements.contains_key(name) {
            return Err(Error::new("42P05", format!("prepared statement \"{name}\" already exists")));
        }
        check_room(&self.statements, name, "prepared statements")?;
        self.check_kept(statement.size, iter::empty())?;
        self.statements.insert(name.to_string(), Arc::new(statement));
        Ok(())
    }

    /// Refuses a large statement or portal if the connection keeps a lot already: its statements, and portals of these
    /// sizes.
    pub(crate) fn check_kept(&self, size: usize, portals: impl Iterator<Item = usize>) -> Result<(), Error> {
        let kept = self.statements.values().map(|statement| statement.size).chain(portals);
        if size < LITTLE || kept.sum::<usize>() <= MOST_KEPT {
            return Ok(());
        }
        let hint = "This connection keeps more than 64 MiB of them. Close some.";
        Err(Error::new("53400", "too many prepared statements and portals").hint(hint))
    }

    /// Runs a prepared statement. If no transaction is open it starts one, which `sync` commits.
    pub fn execute(&mut self, prepared: &Prepared, params: &[Value]) -> Result<Answer, Error> {
        self.call(prepared, params, false)
    }

    /// Does what `execute` and then `sync` do, and waits for one flush where those two can wait for two.
    pub fn execute_and_sync(&mut self, prepared: &Prepared, params: &[Value]) -> Result<Answer, Error> {
        self.call(prepared, params, true)
    }

    fn call(&mut self, prepared: &Prepared, params: &[Value], is_last: bool) -> Result<Answer, Error> {
        self.begin_message();
        let result = check_values(&prepared.params, params).and_then(|_| {
            let is_alone = self.state == State::Idle;
            let call = Call {
                sql: prepared.cursor_text.as_deref(),
                prepared: Some(prepared),
                values: params,
                is_alone,
                is_last,
            };
            self.step(&prepared.statement, call)
        });
        result.map_err(|error| self.failed(error))
    }

    /// Commits what `execute` started without a BEGIN, and returns once that is durable.
    pub fn sync(&mut self) -> Result<(), Error> {
        if self.state == State::Implicit { self.commit() } else { Ok(()) }
    }

    /// Ends the transaction as an error in a statement does, for an error that this session can't know of,
    /// such as a wrong message of the protocol. What `execute` started is rolled back, and after a BEGIN
    /// only ROLLBACK and ROLLBACK TO are taken. Without a transaction this does nothing. An error says that the disk has
    /// failed. The next start can give the numbers of `serial` columns again then that the transaction has got, so this
    /// error matters more.
    pub fn fail(&mut self) -> Result<(), Error> {
        let is_open = matches!(self.state, State::Open | State::Failed);
        let done = if self.savepoints.is_empty() { self.rollback() } else { self.go_back() };
        if is_open {
            self.state = State::Failed;
        }
        done
    }

    /// Ends the transaction after this error, and gives the one to tell.
    pub(crate) fn failed(&mut self, error: Error) -> Error {
        self.fail().err().unwrap_or(error)
    }

    /// Every table by its name, each with its indexes, as the statements that make them.
    pub fn tables(&mut self) -> Result<Vec<(CreateTable, Vec<CreateIndex>)>, Error> {
        let answers = self.run(
            "SELECT parent, sql FROM lemma_schema WHERE sql IS NOT NULL \
             AND kind IN ('table', 'index', 'decimal-index', 'decimal-unique', 'include-unique') \
             ORDER BY parent, kind DESC, name",
        )?;
        let mut tables: Vec<(CreateTable, Vec<CreateIndex>)> = Vec::new();
        for row in 0..answers[0].rows.len() {
            let sql = answers[0].text(row, 1).unwrap_or_default();
            match (parse::parse(&sql)?.pop(), tables.last_mut()) {
                (Some((_, Statement::CreateTable(table))), _) => tables.push((table, Vec::new())),
                (Some((_, Statement::CreateIndex(index))), Some((_, indexes))) => indexes.push(index),
                _ => {}
            }
        }
        Ok(tables)
    }

    /// How long the client may do nothing now, and the error with which its session ends after that.
    pub(crate) fn patience(&self) -> Option<(Duration, Error)> {
        let (name, code, idle) = match self.status() {
            Status::Idle => ("idle_session_timeout", "57P05", "idle-session"),
            _ => ("idle_in_transaction_session_timeout", "25P03", "idle-in-transaction"),
        };
        let time = self.settings.time(name)?;
        Some((time, Error::new(code, format!("terminating connection due to {idle} timeout"))))
    }

    pub fn status(&self) -> Status {
        match self.state {
            State::Idle | State::Implicit => Status::Idle,
            State::Open => Status::Open,
            State::Failed => Status::Failed,
        }
    }

    /// A setting that the client asks for as it connects. RESET goes back to this one.
    pub fn configure(&mut self, name: &str, value: &str) -> Result<(), Error> {
        self.set(name, Some(value), false)?;
        Arc::make_mut(&mut self.settings).keep();
        Ok(())
    }

    pub(crate) fn verifier(&self) -> Result<Option<String>, Error> {
        let turn = self.store.look()?;
        roles::verifier(turn.view(), turn.reader(), &self.login.user)
    }

    pub(crate) fn check_login(&mut self, strict: bool, authenticated: Option<&str>) -> Result<(), Error> {
        let turn = self.store.look()?;
        let role = &self.login.user;
        // A password change during the exchange must not admit the old credential.
        if roles::verifier(turn.view(), turn.reader(), role)?.as_deref() != authenticated {
            return Err(Error::new("28P01", format!("password authentication failed for user \"{role}\"")));
        }
        match roles::can_login(turn.view(), turn.reader(), role)? {
            Some(true) => Arc::make_mut(&mut self.settings).restricted = true,
            Some(false) => return Err(Error::new("28000", format!("role \"{role}\" is not permitted to log in"))),
            None if strict && role != "postgres" => {
                return Err(Error::new("28000", format!("role \"{role}\" does not exist")));
            }
            None => {}
        }
        Ok(())
    }

    /// Whether the session still has its database, or why it has to end.
    pub(crate) fn check_seat(&self) -> Result<(), Error> {
        self.login.seat.as_ref().map_or(Ok(()), |seat| seat.check())
    }

    pub(crate) fn settings(&self) -> &Settings {
        &self.settings
    }

    /// Once a transaction has failed, only a statement that ends it or takes back what has failed can run.
    pub(crate) fn check_state(&self, statement: Option<&Statement>) -> Result<(), Error> {
        let is_end = matches!(statement, Some(Statement::Commit | Statement::Rollback | Statement::RollbackTo(_)));
        if self.state != State::Failed || is_end {
            return Ok(());
        }
        let message = "current transaction is aborted, commands ignored until end of transaction block";
        Err(Error::new("25P02", message))
    }

    /// How dates and times are read and printed now
    pub(crate) fn style(&self) -> Style {
        // Without a transaction, one would begin with this message.
        let now = if self.state == State::Idle { self.came } else { self.now };
        Style { now, came: self.came, ..self.settings.style() }
    }

    /// What the expressions of a statement can ask for
    fn context(&self, params: Vec<Type>, values: Option<Vec<Value>>) -> Context {
        Context::new(self.login.clone(), self.settings.clone(), self.isolation, self.style(), params, values)
    }

    /// Gives the next statement the time that the settings allow.
    fn start_clock(&mut self) {
        self.limits.start(self.settings.time("statement_timeout"), self.settings.time("lock_timeout"));
    }

    /// Does one statement. After an error the caller ends the transaction.
    fn step(&mut self, statement: &Statement, call: Call) -> Result<Answer, Error> {
        self.check_state(Some(statement))?;
        self.start_clock();
        let (is_alone, is_last) = (call.is_alone, call.is_last);
        if self.state == State::Idle && !matches!(statement, Statement::Commit | Statement::Rollback) {
            self.start();
        }
        if let Some(what) = statement.definition() {
            if let Some(who) = self.settings.selected_role()
                && let Statement::AlterRole(name, None, None, Some(_)) = statement
                && (name.text != who || self.settings.restricted && who != self.login.user)
            {
                return Err(Error::new("42501","permission denied to alter role").detail("To change another role's password, the current user must have the CREATEROLE attribute and the ADMIN option on the role."));
            }
            if let Some(who) = self.settings.selected_role()
                && !self.known.temporary.owns(who, statement)
                && !matches!(
                    statement,
                    Statement::Truncate(..)
                        | Statement::AlterTable(..)
                        | Statement::CreateIndex(..)
                        | Statement::CreateTable(..)
                        | Statement::CreatePartition(..)
                        | Statement::AttachPartition(..)
                        | Statement::DetachPartition(..)
                        | Statement::CreateSequence(..)
                        | Statement::CreateView(..)
                        | Statement::Refresh { .. }
                        | Statement::Function(..)
                        | Statement::DropFunction(..)
                        | Statement::SchemaGrant(..)
                        | Statement::AlterSchemaOwner(..)
                        | Statement::RenameSchema(..)
                        | Statement::Drop(ast::Drop {
                            what: "table" | "sequence" | "view" | "materialized view" | "schema" | "index",
                            ..
                        })
                        | Statement::TableGrant(..)
                        | Statement::Membership(..)
                        | Statement::AlterRole(_, None, None, Some(_))
                )
            {
                return Err(Error::new("42501", format!("permission denied for {what}")));
            }
            self.settings.check_writes(&what)?;
        }
        let mut answer = match statement {
            Statement::Begin(words, modes) => self.begin(words, modes)?,
            Statement::Commit | Statement::Rollback => self.end(*statement == Statement::Commit)?,
            Statement::Savepoint(name) => self.set_savepoint(name)?,
            Statement::RollbackTo(name) => self.rollback_to(name)?,
            Statement::Release(name) => self.release(name)?,
            Statement::SetModes(modes, false) => {
                let notice = Error::new("25P01", "SET TRANSACTION can only be used in transaction blocks");
                modes.iter().try_for_each(|mode| self.set_mode(*mode))?;
                tagged("SET", is_alone.then_some(notice))
            }
            Statement::SetModes(modes, true) => {
                let settings = Arc::make_mut(&mut self.settings);
                modes.iter().try_for_each(|mode| settings.set_default(*mode))?;
                tagged("SET", None)
            }
            Statement::Set(name, values, is_local) => {
                if *is_local && is_alone {
                    self.tell(vec![Error::new("25P01", "SET LOCAL can only be used in transaction blocks")]);
                }
                let value = values.as_ref().map(|values| settings::joined(&name.text, values)).transpose()?;
                if name.text.eq_ignore_ascii_case("role")
                    && value.as_deref().is_some_and(|v| v != "none" && v != self.login.user)
                {
                    self.work(statement, call)?
                } else {
                    self.set(&name.text, value.as_deref(), *is_local)?;
                    tagged("SET", None)
                }
            }
            Statement::Reset(name) => {
                match name {
                    Some(name) => self.set(&name.text, None, false)?,
                    None => Arc::make_mut(&mut self.settings).reset(false),
                }
                tagged("RESET", None)
            }
            Statement::Show(name) => self.settings.show(&name.text, self.isolation)?,
            Statement::Prepare(name, kinds, statement) => {
                let prepared = Some(self.describe((**statement).clone(), kinds, None)?);
                let size = statement.to_string().len();
                let kept = PreparedText { text: String::new(), size, prepared, unused: Vec::new() };
                self.add_statement(&name.text, kept)?;
                tagged("PREPARE", None)
            }
            Statement::Execute(name, args) => self.execute_named(name, args, call)?,
            Statement::Deallocate(name) => {
                // PostgreSQL takes a snapshot here even though the statements belong to this session alone.
                self.take_snapshot()?;
                self.deallocate(name.as_ref())?
            }
            Statement::Declare(declare) => self.declare(statement, declare, call)?,
            Statement::Fetch { name, direction, moving } => self.fetch(name, *direction, *moving, call.prepared)?,
            Statement::Close(name) => self.close_cursor(name.as_ref())?,
            Statement::Listen(name) => {
                self.known.events.get_mut().listen(&name.text);
                tagged("LISTEN", None)
            }
            Statement::Unlisten(name) => {
                self.known.events.get_mut().unlisten(name.as_ref().map(|name| name.text.clone()));
                tagged("UNLISTEN", None)
            }
            Statement::Notify(name, payload) => {
                self.known.events.get_mut().send(self.login.pid, &name.text, payload.as_deref().unwrap_or(""))?;
                tagged("NOTIFY", None)
            }
            Statement::Nothing(text, tag) => {
                match *text {
                    "discard temp" | "discard temporary" => self.known.temporary = temporary::Temporary::default(),
                    "discard sequences" => drop(self.known.given.take()),
                    _ => {}
                }
                tagged(tag, None)
            }
            Statement::Lock(..) if is_alone => {
                return Err(Error::new("25P01", "LOCK TABLE can only be used in transaction blocks"));
            }
            Statement::Vacuum(_) | Statement::DiscardAll if !is_alone => {
                let what = if *statement == Statement::DiscardAll { "DISCARD ALL" } else { "VACUUM" };
                return Err(Error::new("25001", format!("{what} cannot run inside a transaction block")));
            }
            Statement::DiscardAll => {
                Arc::make_mut(&mut self.settings).reset(true);
                self.known.given.take();
                self.known.events.get_mut().unlisten(None);
                self.known.temporary = temporary::Temporary::default();
                self.deallocate(None)?;
                self.close_cursor(None)?;
                self.unlock_session()?;
                // An error in the next statement of a pipeline doesn't take this back.
                self.commit()?;
                tagged("DISCARD ALL", None)
            }
            Statement::Vacuum(_) => {
                // This looks for the tables that it names.
                let looked = self.work(statement, Call { is_last: true, ..call })?;
                self.tell(looked.notices);
                vacuum(&self.store, &self.limits)?
            }
            // Whoever waits for a lock of this session can have a transaction open, and this would wait for all of them.
            Statement::Drop(drop)
                if drop.what == "index"
                    && self.settings.selected_role().is_none()
                    && is_alone
                    && is_last
                    && !self.has_locks
                    && self.known.temporary.is_empty() =>
            {
                let path = self.settings.path();
                match compact::drop_index(&self.store, drop, &self.login, &path, &self.limits)? {
                    Some(notices) => Answer { notices, ..tagged("DROP INDEX", None) },
                    None => self.work(statement, call)?,
                }
            }
            Statement::Database(name, action) => {
                if !is_alone {
                    let what = format!("{} cannot run inside a transaction block", action.tag());
                    return Err(Error::new("25001", what));
                }
                let notice = databases::act(&self.login, name, action, &self.limits)?;
                // As above, an error in the next statement doesn't take this back.
                self.commit()?;
                tagged(action.tag(), notice)
            }
            _ => self.work(statement, call)?,
        };
        if is_last && self.state == State::Implicit {
            self.commit()?;
        }
        self.settings.filter(&mut answer.notices);
        answer.notices.splice(..0, mem::take(&mut self.notices));
        Ok(answer)
    }

    // ---- Transactions

    fn start(&mut self) {
        self.state = State::Implicit;
        self.now = self.came;
        self.isolation = self.settings.isolation();
        self.set_read_only(self.settings.default_read_only());
        self.has_begun = false;
        self.before = self.settings.clone();
    }

    /// Says whether the transaction may only read. Most of the time it is as the one before.
    fn set_read_only(&mut self, yes: bool) {
        if self.settings.read_only != yes {
            Arc::make_mut(&mut self.settings).read_only = yes;
        }
    }

    fn begin(&mut self, words: &str, modes: &[Mode]) -> Result<Answer, Error> {
        if self.state == State::Open {
            self.tell(vec![Error::new("25001", "there is already a transaction in progress")]);
        }
        // If this fails, no transaction has begun.
        modes.iter().try_for_each(|mode| self.set_mode(*mode))?;
        self.state = State::Open;
        Ok(tagged(words, None))
    }

    /// Runs the prepared statement with this name.
    fn execute_named(&mut self, name: &Name, args: &[Expr], call: Call) -> Result<Answer, Error> {
        let named = self.statements.get(&name.text).cloned().ok_or_else(|| no_statement(&name.text))?;
        let Some(prepared) = &named.prepared else { return Ok(tagged("EXECUTE", None)) };
        if let Statement::Execute(..) = prepared.statement {
            // The protocol can prepare one that would run itself, without end.
            return Err(Error::unsupported("EXECUTE of a statement that is an EXECUTE too").at(name.at));
        }
        if call.prepared.is_some_and(|outer| outer.columns != prepared.columns) {
            return Err(other_columns());
        }
        let values = self.arguments(name, args, &prepared.params)?;
        let call = Call { sql: prepared.cursor_text.as_deref(), prepared: Some(prepared), values: &values, ..call };
        let answer = self.step(&prepared.statement, call);
        // Its places are in the text that was prepared, and not in this one.
        answer.map_err(|error| Error { at: None, ..error })
    }

    /// The values that EXECUTE gives to parameters of these types. As in PostgreSQL, nobody looks at any if there are
    /// no parameters.
    fn arguments(&mut self, name: &Name, args: &[Expr], kinds: &[Type]) -> Result<Vec<Value>, Error> {
        if kinds.is_empty() {
            return Ok(Vec::new());
        }
        if args.len() != kinds.len() {
            let message = format!("wrong number of parameters for prepared statement \"{}\"", name.text);
            let counts = format!("Expected {} parameters but got {}.", kinds.len(), args.len());
            return Err(Error::new("42601", message).detail(counts));
        }
        let store = self.store.clone();
        let turn = store.look()?;
        // No subquery can be in them, so they see no table, and the snapshot that all share will do.
        let transaction = Transaction::new(turn.reader(), false);
        let context = self.context(Vec::new(), Some(Vec::new()));
        let mut work = Work::new(&store, turn, (transaction, Known::default()), context, self.limits.clone(), false);
        let values = work.limits.check().and_then(|()| work.arguments(args, kinds));
        self.settings = work.context.settings.into_inner();
        values
    }

    /// Forgets the prepared statement with this name, or all that have one. A rollback doesn't bring them back.
    fn deallocate(&mut self, name: Option<&Name>) -> Result<Answer, Error> {
        let Some(name) = name else {
            self.statements.retain(|name, _| name.is_empty());
            return Ok(tagged("DEALLOCATE ALL", None));
        };
        match self.statements.remove(&name.text) {
            Some(_) => Ok(tagged("DEALLOCATE", None)),
            None => Err(no_statement(&name.text)),
        }
    }

    fn set(&mut self, name: &str, value: Option<&str>, is_local: bool) -> Result<(), Error> {
        match settings::mode(name, value)? {
            Some(mode) => self.set_mode(mode),
            None => Arc::make_mut(&mut self.settings).set(name, value, is_local),
        }
    }

    /// Takes what a statement says about the transaction, unless that comes too late.
    fn set_mode(&mut self, mode: Mode) -> Result<(), Error> {
        let (is_late, is_inner) = (self.has_begun, !self.savepoints.is_empty());
        let reads = self.settings.read_only;
        let wrong = |message: &str| Err(Error::new("25001", message));
        match mode {
            Mode::Isolation(level) if level == self.isolation => {}
            Mode::Isolation(_) if is_late => return Err(settings::too_late(settings::LEVEL)),
            Mode::Isolation(_) if is_inner => {
                return wrong("SET TRANSACTION ISOLATION LEVEL must not be called in a subtransaction");
            }
            Mode::Isolation(level) => self.isolation = level,
            Mode::ReadOnly(false) if reads && is_inner => {
                return wrong("cannot set transaction read-write mode inside a read-only transaction");
            }
            Mode::ReadOnly(false) if reads && is_late => return Err(settings::too_late(settings::READ_WRITE)),
            Mode::ReadOnly(yes) => self.set_read_only(yes),
            Mode::Deferrable(_) if is_inner => {
                return wrong("SET TRANSACTION [NOT] DEFERRABLE cannot be called within a subtransaction");
            }
            Mode::Deferrable(_) if is_late => return Err(settings::too_late(settings::DEFERRABLE)),
            Mode::Deferrable(_) => {}
        }
        Ok(())
    }

    /// COMMIT and ROLLBACK
    fn end(&mut self, is_commit: bool) -> Result<Answer, Error> {
        let none = Error::new("25P01", "there is no transaction in progress");
        let notice = matches!(self.state, State::Idle | State::Implicit).then_some(none);
        let is_commit = is_commit && self.state != State::Failed;
        if is_commit {
            self.commit()?;
        } else {
            self.rollback()?;
        }
        Ok(tagged(if is_commit { "COMMIT" } else { "ROLLBACK" }, notice))
    }

    /// From here on no transaction is open, and what a SET LOCAL has set is over.
    fn leave(&mut self) {
        self.state = State::Idle;
        self.savepoints.end();
        if self.settings.has_local() {
            Arc::make_mut(&mut self.settings).end_local();
        }
    }

    fn release_reads(&mut self) -> Result<(), Error> {
        if self.has_reads {
            self.store.enter()?.release_reads(self.login.session);
            self.has_reads = false;
        }
        Ok(())
    }

    fn commit(&mut self) -> Result<(), Error> {
        let result = self.commit_transaction();
        self.known.cursors.finish(result.is_ok());
        result
    }

    fn commit_transaction(&mut self) -> Result<(), Error> {
        let store = self.store.clone();
        let mut ticket = None;
        if self.transaction.is_none() {
            let pending = self.known.events.take();
            ticket = match self.known.temporary.check_commit().and_then(|()| store.notifications.reserve(pending)) {
                Ok(ticket) => ticket,
                Err(error) => {
                    self.rollback()?;
                    return Err(error);
                }
            };
        }
        self.release_reads()?;
        self.leave();
        let Some(transaction) = self.transaction.take() else {
            self.unlock(0)?;
            self.known.temporary.commit();
            self.committed_temp = self.known.temporary.clone();
            if let Some(ticket) = ticket {
                ticket.publish(self.login.session, &mut self.known.channels);
            }
            return Ok(());
        };
        let turn = store.enter()?;
        self.close(&store, turn, transaction)
    }

    /// Commits, and lets go of the engine once that is durable.
    fn close<'a>(&mut self, store: &'a Store, mut turn: Turn<'a>, mut transaction: Transaction) -> Result<(), Error> {
        self.transaction = None;
        // Both an explicit COMMIT and the last statement of an implicit transaction come through here.
        let checked = if transaction.constraints.pending() {
            let context = self.context(Vec::new(), None);
            let known = mem::take(&mut self.known);
            let mut work = Work::new(store, turn, (transaction, known), context, self.limits.clone(), false);
            let result = work.check_pending(true);
            (turn, transaction, self.known) = (work.turn, work.transaction, work.known);
            result
        } else {
            Ok(())
        };
        let pending = self.known.events.take();
        let reserved = checked
            .and_then(|()| self.known.temporary.check_commit())
            .and_then(|()| store.notifications.reserve(pending));
        let ticket = match reserved {
            Ok(ticket) => ticket,
            Err(error) => {
                turn.abort(transaction.xid, transaction.written);
                turn.rest_on_all();
                self.settings = self.settings.back_to(&self.before);
                self.known.temporary = self.committed_temp.clone();
                turn.answer()?;
                self.unlock(0)?;
                return Err(error);
            }
        };
        // Validation and commit share the exclusive turn. Readers can be ordered at their snapshot.
        // A writer retries even for an unrelated commit, since this check covers every table and predicate.
        if self.isolation == Isolation::Serializable
            && (transaction.written > 0 || transaction.defines)
            && turn.changed_after(transaction.sees)
        {
            turn.abort(transaction.xid, transaction.written);
            turn.rest_on_all();
            self.settings = self.settings.back_to(&self.before);
            self.known.temporary = self.committed_temp.clone();
            turn.answer()?;
            self.unlock(0)?;
            return Err(Error::new("40001", "could not serialize access due to concurrent update")
                .detail("Another transaction committed after this snapshot was taken.")
                .hint("Retry the entire transaction."));
        }
        let outcome = turn.commit(transaction.xid, transaction.written);
        if outcome == Outcome::Done {
            for (old, new) in transaction.replacements {
                turn.replace_table(old, new);
            }
        }
        let is_due = outcome == Outcome::Done && compact::is_due(store, &turn);
        if transaction.defines {
            turn.define();
        }
        turn.rest_on(transaction.numbers);
        turn.answer()?;
        self.unlock(0)?;
        if outcome != Outcome::Done {
            self.settings = self.settings.back_to(&self.before);
            return Err(run::too_large());
        }
        self.known.temporary.commit();
        self.committed_temp = self.known.temporary.clone();
        if let Some(ticket) = ticket {
            ticket.publish(self.login.session, &mut self.known.channels);
        }
        self.shorten(is_due);
        Ok(())
    }

    /// Writes a shorter log if that is due. What was done before stands, whatever becomes of this.
    fn shorten(&self, is_due: bool) {
        if is_due {
            let _ = compact::compact_if_worth(&self.store, &self.limits);
        }
    }

    /// Ends the transaction without its changes. An error says that the disk doesn't have the numbers that it has taken.
    fn rollback(&mut self) -> Result<(), Error> {
        self.known.cursors.finish(false);
        self.known.events.take();
        self.release_reads()?;
        self.known.temporary = self.committed_temp.clone();
        if self.state != State::Idle {
            self.settings = self.settings.back_to(&self.before);
        }
        self.leave();
        let Some(transaction) = self.transaction.take() else { return self.unlock(0) };
        let store = self.store.clone();
        let mut turn = store.enter()?;
        turn.abort(transaction.xid, transaction.written);
        // These numbers aren't given again.
        turn.rest_on(transaction.numbers);
        let is_due = compact::is_due(&store, &turn);
        turn.answer()?;
        self.unlock(0)?;
        self.shorten(is_due);
        Ok(())
    }

    /// The engine for a statement, and the transaction that it runs in. Whoever only reads shares the engine. If no
    /// other statement needs the same snapshot, that can be the one that all share, and the result says whether it is.
    fn turn_for<'a>(
        &mut self,
        store: &'a Store,
        statement: &Statement,
        is_whole: bool,
    ) -> Result<(Turn<'a>, Transaction, bool), Error> {
        self.has_begun = true;
        let shares = only_reads(statement);
        if shares && !is_whole {
            self.take_snapshot()?;
        }
        let mut turn = if shares { store.look()? } else { store.enter()? };
        // A single read finishes before another session can take the engine to request
        // an exclusive lock. If somebody already asked, it needs its own place in line.
        let is_lent = shares && self.transaction.is_none() && self.savepoints.is_empty() && !turn.excludes_readers();
        if shares && !is_lent && self.transaction.is_none() {
            turn.leave_others()?;
        }
        let mut transaction = if is_lent { Transaction::new(turn.reader(), false) } else { self.take(&mut turn)? };
        // A query that asks for an advisory lock can keep waiting after giving
        // up the shared turn. Its table locks last through that wait.
        let advisory = matches!(statement, Statement::Select(select) if select.locks);
        if is_lent && (!is_whole || advisory) {
            self.has_reads = true;
            transaction.locks_as = Some(!self.login.session);
        }
        if shares && !is_lent {
            // If a mistake in LemmaDB breaks off this read, the session still knows what it has to roll back.
            self.transaction = Some(transaction.clone());
        }
        Ok((turn, transaction, is_lent))
    }

    /// Takes the snapshot that a REPEATABLE READ transaction keeps from here on, if it has none yet. No answer rests on
    /// that alone, so it waits for nothing.
    fn take_snapshot(&mut self) -> Result<(), Error> {
        self.has_begun = true;
        if self.transaction.is_none() && matches!(self.isolation, Isolation::RepeatableRead | Isolation::Serializable) {
            let store = self.store.clone();
            let mut turn = store.enter()?;
            self.transaction = Some(self.take(&mut turn)?);
        }
        Ok(())
    }

    /// The transaction that is open, or a new one. That one can stay open while the statement waits for others.
    fn take(&mut self, turn: &mut Turn) -> Result<Transaction, Error> {
        if let Some(transaction) = self.transaction.take() {
            return Ok(transaction);
        }
        turn.pass(&self.limits, &mut None)?;
        let repeatable = matches!(self.isolation, Isolation::RepeatableRead | Isolation::Serializable);
        let mut transaction = Transaction::begin(turn, repeatable);
        if self.has_locks || self.has_reads {
            turn.joins(self.login.session, transaction.xid);
            transaction.claims = std::mem::take(&mut self.has_reads);
        }
        self.savepoints.begin(&transaction, turn);
        Ok(transaction)
    }

    /// Keeps a transaction for the next statement of the session, if there is one to come that needs it. Otherwise it
    /// ends here. For as long as the client does nothing, it would only be in the way of whoever has to be alone. After
    /// an error it goes back to its newest savepoint, or ends if it has none.
    fn keep(&mut self, turn: &mut Turn, transaction: Transaction, goes_on: bool) -> Result<(), Error> {
        if !goes_on && !self.savepoints.is_empty() {
            self.transaction = Some(transaction);
            turn.leave_others()?;
            return self.go_back_in(turn);
        }
        self.transaction = None;
        if goes_on && self.state != State::Idle && transaction.is_needed() {
            self.transaction = Some(transaction);
        } else {
            turn.leave_others()?;
            turn.abort(transaction.xid, transaction.written);
            turn.rest_on(transaction.numbers);
        }
        Ok(())
    }

    /// Runs a statement in the engine. It has the engine from here to the end, except while it waits, and
    /// nothing is said before all that it rests on is durable, not even an error.
    fn work(&mut self, statement: &Statement, call: Call) -> Result<Answer, Error> {
        let store = self.store.clone();
        let is_whole = call.is_last && self.state == State::Implicit && self.transaction.is_none();
        let (mut turn, transaction, is_lent) = self.turn_for(&store, statement, is_whole)?;
        if is_whole && !is_lent {
            // It waits for its own commit, and so for all before it. If it writes nothing, it waits for these all the same.
            turn.rest_on_all();
        }
        if let Statement::Explain(_) = statement {
            // The indexes and the numbers of rows that a plan rests on are those of now, whatever the snapshot is.
            turn.rest_on_all();
        }
        let values = Some(call.values.iter().map(copy_value).collect());
        let mut context = self.context(call.prepared.map_or_else(Vec::new, |it| it.params.clone()), values);
        context.literals = call.prepared.map_or(context.literals, |it| it.literals);
        let is_alone = call.is_alone && call.is_last;
        let xid = (!is_lent).then_some(transaction.xid);
        let known = mem::take(&mut self.known);
        let mut work = Work::new(&store, turn, (transaction, known), context, self.limits.clone(), is_alone);
        work.locks = Locks::new(self.locks, xid);
        // It may have waited for its turn, and for longer than it has.
        let answer = work.limits.check().and_then(|()| {
            let ready = match call.prepared.and_then(|it| it.cache.as_ref()) {
                Some(cache) => cache.bind(&mut work, statement)?,
                None => work.bind(statement)?,
            };
            if !matches!(statement, Statement::Declare(_))
                && call.prepared.is_some_and(|it| it.columns.as_deref() != ready.columns())
            {
                return Err(other_columns());
            }
            work.run(&ready, call.prepared.and_then(|it| it.copy))
        });
        let Work { mut turn, transaction, known, context, mut notices, locks, .. } = work;
        self.known = known;
        (self.locks, self.has_locks) = (locks.count.get(), self.has_locks || locks.at.is_some());
        notices.extend(locks.notices());
        let wanted = locks.wanted.into_inner();
        let settings = context.settings.into_inner();
        // EXPLAIN runs a query too, but only to say how.
        if !matches!(statement, Statement::Explain(_)) {
            self.settings = if answer.is_ok() { settings } else { settings.back_to(&self.settings) };
        }
        // An answer has them already, and an error leaves them.
        self.tell(notices);
        if is_lent {
            // All that it has seen was durable before, except for what a plan rests on.
            turn.answer()?;
        } else if answer.is_ok() && call.is_last && self.state == State::Implicit && wanted.is_empty() {
            self.leave();
            turn.leave_others()?;
            let closed = self.close(&store, turn, transaction);
            self.known.cursors.finish(closed.is_ok());
            closed?;
        } else {
            if answer.is_err() {
                turn.rest_on_all();
            }
            // An error waits for the locks before it, and only then its transaction gives up what it has.
            self.keep(&mut turn, transaction, is_whole_after(statement, &answer) || !wanted.is_empty())?;
            // A shorter log has to wait until no transaction is open, and this one can be behind a savepoint.
            let is_due = answer.is_err() && self.transaction.is_none() && compact::is_due(&store, &turn);
            turn.answer()?;
            self.shorten(is_due);
        }
        self.lock(wanted)?;
        answer
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if !self.known.channels.0.is_empty() {
            self.store.notifications.leave(self.login.session);
        }
        let _ = self.rollback().and_then(|()| self.unlock_session());
    }
}

/// What PostgreSQL says about a prepared statement that would give something else than when it was prepared
pub(crate) const OTHER_COLUMNS: &str = "cached plan must not change result type";

fn other_columns() -> Error {
    Error::new("0A000", OTHER_COLUMNS)
}

/// Refuses one more by a name if a connection has all that it can keep. The one without a name always has its place,
/// since drivers send most queries as that one.
pub(crate) fn check_room<T>(kept: &HashMap<String, T>, name: &str, what: &str) -> Result<(), Error> {
    if name.is_empty() || kept.len() - usize::from(kept.contains_key("")) < KEPT {
        return Ok(());
    }
    Err(Error::new("53400", format!("too many {what}")).hint(format!("A connection can keep {KEPT}. Close some.")))
}

/// PostgreSQL's error for a prepared statement that isn't there
pub(crate) fn no_statement(name: &str) -> Error {
    Error::new("26000", format!("prepared statement \"{name}\" does not exist"))
}

/// Whether a statement can share the engine with others. EXPLAIN of a write waits for its table as the write does.
fn only_reads(statement: &Statement) -> bool {
    match statement {
        Statement::Select(select) => !select.counts && select.locking.is_none(),
        Statement::Declare(_) => true,
        Statement::Explain(explained) => only_reads(explained),
        _ => false,
    }
}

/// Whether a transaction can go on after this. A query that LemmaDB refuses has changed nothing, and `refused` says
/// what becomes of the transaction then.
fn is_whole_after<T>(statement: &Statement, outcome: &Result<T, Error>) -> bool {
    outcome.as_ref().err().is_none_or(|error| {
        error.code == "0A000" && matches!(statement, Statement::Select(select) if select.locking.is_none())
    })
}

/// An answer that is only a tag, and perhaps a notice
fn tagged(tag: &str, notice: Option<Error>) -> Answer {
    let notices = notice.into_iter().collect();
    Answer { tag: tag.to_string(), columns: None, rows: Vec::new(), notices, style: Style::default() }
}

fn vacuum(store: &Store, limits: &Limits) -> Result<Answer, Error> {
    if compact::compact(store, limits)? {
        return Ok(tagged("VACUUM", None));
    }
    // The readers let go of old versions once everything is durable.
    store.enter()?.finish()?;
    store.enter()?.vacuum();
    let notice = Error::new("00000", "the log stays as long as it is, since other transactions are open");
    Ok(tagged("VACUUM", Some(notice)))
}

/// A caller of the library can pass any value, so this sees to it that each is one of its type.
fn check_values(types: &[Type], values: &[Value]) -> Result<(), Error> {
    if types.len() != values.len() {
        let counts = format!("{} parameters were given, but the statement has {}", values.len(), types.len());
        return Err(Error::new("08P01", counts));
    }
    for (at, (own, value)) in types.iter().zip(values).enumerate() {
        let kind = &own.outside();
        let is_right = match value {
            Value::Null => true,
            Value::Flag(_) => *kind == Type::Bool,
            // A record's four-byte field count starts with zero, which is never a valid
            // text parameter. The receiver checks the binary fields against the active catalog.
            Value::Text(bytes) if matches!(own, Type::Composite(_)) && bytes.first() == Some(&0) => true,
            Value::Text(bytes) if kind.is_bits() => bytes.iter().all(|b| matches!(b, b'0' | b'1')),
            Value::Text(bytes) if kind.is_text() => types::check_text(bytes).is_ok(),
            // Only one string of bytes stands for each of these, and that is what its text gives.
            Value::Text(_)
                if kind.bound().is_some()
                    || matches!(
                        *kind,
                        NUMERIC | Type::Interval | Type::Array(_) | Type::Json | Type::Jsonb | Type::Jsonpath
                    ) =>
            {
                kind.parse(&kind.print(value).unwrap_or_default()).is_ok_and(|same| compare(&same, value) == 1)
            }
            Value::Text(bytes) => *kind == Type::Bytea || *kind == Type::Uuid && bytes.len() == 16,
            Value::Int(_) => matches!(kind, Type::Timetz(_)) || matches!(kind.size(), 2 | 4 | 8),
        };
        if !is_right {
            return Err(Error::new("42804", format!("parameter ${} is not a value of type {}", at + 1, own.name())));
        }
        kind.fits(copy_value(value))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::sql::parse::parse;
    use crate::{Connection, Database, Error};
    use std::thread;
    use std::time::Duration;

    #[test]
    fn prepared_reads_reuse_names_but_never_values_or_another_catalog() {
        use crate::Value;
        let db = Database::memory();
        let mut me = db.connect();
        me.run("CREATE TABLE t (i int PRIMARY KEY, n int); INSERT INTO t VALUES (1, 10), (2, 20)").unwrap();
        let statement = me.prepare("SELECT n FROM t WHERE i = $1", &[]).unwrap();
        let read =
            |me: &mut Connection, n| me.execute_and_sync(&statement, &[Value::Int(n)]).unwrap().text(0, 0).unwrap();
        let at = db.store.defined();
        me.known.since(at).clear();
        assert_eq!(read(&mut me, 1), "10");
        db.connect().run("UPDATE t SET n = 21 WHERE i = 2").unwrap();
        assert_eq!(read(&mut me, 2), "21");
        assert!(me.known.since(at).is_empty(), "a bound query needs no name lookup");
        for set in ["SET DateStyle = 'ISO, DMY'", "SET TimeZone = '+03'"] {
            me.run(set).unwrap();
            assert_eq!(read(&mut me, 1), "10");
            assert!(me.known.since(at).remove("t").is_some());
            assert_eq!(read(&mut me, 2), "21");
            assert!(me.known.since(at).is_empty());
        }
        let mut other = Database::memory().connect();
        other.run("CREATE TABLE t (n int, i int PRIMARY KEY); INSERT INTO t VALUES (30, 1)").unwrap();
        assert_eq!(read(&mut other, 1), "30");
        assert_eq!(read(&mut me, 1), "10");
        db.connect().run("ALTER TABLE t RENAME n TO m").unwrap();
        let error = me.execute_and_sync(&statement, &[Value::Int(1)]).err().unwrap();
        assert_eq!((error.code, error.message.as_str()), ("42703", "column \"n\" does not exist"));
    }

    /// A driver prepares a statement and runs it in one go. So while somebody else is at work, it is the preparing
    /// that waits for its turn, and what is canceled then must not run after all.
    #[test]
    fn a_statement_can_be_canceled_before_it_is_prepared() {
        let db = Database::memory();
        let mut me = db.connect();
        let stop = me.cancel_token();
        let mut is_canceled = || {
            let turn = db.store.enter().unwrap();
            thread::scope(|scope| {
                let late = scope.spawn(|| me.prepare("SELECT 1", &[]).is_err_and(|error| error.code == "57014"));
                thread::sleep(Duration::from_millis(50));
                scope.spawn(|| stop.cancel());
                thread::sleep(Duration::from_millis(50));
                turn.finish().unwrap();
                late.join().unwrap()
            })
        };
        // On a busy machine the request can come before the statement, and then it is for nobody.
        assert!((0..10).any(|_| is_canceled()));
    }

    /// One that only reads shares the engine. It hears a cancel while others read beside it, and one that came while it
    /// waited for somebody who writes, also with a transaction of its own.
    #[test]
    fn a_cancel_reaches_a_statement_that_shares_the_engine() {
        let db = Database::memory();
        db.connect().run("CREATE TABLE t (id int)").unwrap();
        let mut me = db.connect();
        let (stop, others) = (me.cancel_token(), db.store.look().unwrap());
        thread::scope(|scope| {
            let long = scope.spawn(|| me.run("SELECT count(*) FROM generate_series(1, 9000000)").err());
            while !long.is_finished() {
                stop.cancel();
                thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(long.join().unwrap().unwrap().code, "57014");
        });
        drop(others);
        let is_canceled = |ask: fn(&mut Connection) -> Option<Error>| {
            let mut me = db.connect();
            me.run("BEGIN; INSERT INTO t VALUES (1)").unwrap();
            let (stop, writer) = (me.cancel_token(), db.store.enter().unwrap());
            thread::scope(|scope| {
                let late = scope.spawn(|| ask(&mut me));
                thread::sleep(Duration::from_millis(50));
                stop.cancel();
                drop(writer);
                late.join().unwrap().is_some_and(|error| error.code == "57014")
            })
        };
        // On a busy machine the request can come before the statement, and then it is for nobody.
        assert!((0..10).any(|_| is_canceled(|me| me.run("SELECT 1").err())));
        assert!((0..10).any(|_| is_canceled(|me| me.prepare("SELECT 1", &[]).err())));
        // One that changes something has the engine alone. This one doesn't look again whether it may go on.
        assert!((0..10).any(|_| is_canceled(|me| me.run("CREATE TABLE late (id int)").err())));
    }

    /// A mistake in LemmaDB can break off any statement. One that only reads can't have changed anything.
    #[test]
    fn a_panic_in_a_read_ends_only_its_own_session() {
        let db = Database::memory();
        db.connect().run("CREATE TABLE t (id int); INSERT INTO t VALUES (1)").unwrap();
        let breaks_off = |before: &str, sql: &str| {
            let (mut me, (_, statement)) = (db.connect(), parse(sql).unwrap().remove(0));
            me.run(before).unwrap();
            let panics = thread::spawn(move || {
                let store = me.store.clone();
                let _work = me.turn_for(&store, &statement, false).unwrap();
                panic!("the test wants this panic");
            });
            assert!(panics.join().is_err());
        };
        let wrote = "BEGIN; UPDATE t SET id = 2";
        let change = "SET statement_timeout = '10s'; UPDATE t SET id = id + 10; SELECT id FROM t";
        for (before, id) in [(wrote, "11"), ("BEGIN", "21"), ("BEGIN ISOLATION LEVEL REPEATABLE READ", "31")] {
            breaks_off(before, "SELECT id FROM t");
            assert_eq!(db.connect().run(change).unwrap()[2].text(0, 0), Some(id.to_string()), "after {before}");
        }
        breaks_off(wrote, "DELETE FROM t");
        assert_eq!(db.connect().run(change).err().unwrap().code, "XX000");
    }
}
