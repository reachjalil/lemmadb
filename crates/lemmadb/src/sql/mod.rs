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
//! | `select` | Queries: joins, groups, order, and which index helps |
//! | `run` | Changes of rows, and what happens if another transaction is in the way |
//! | `catalog` | What tables and indexes there are |
//! | `check` | Whether the catalog fits the engine's tables |
//! | `compact` | A shorter log, with only what is still there |
//! | `settings` | SET and SHOW |

pub mod ast;
mod bind;
mod catalog;
mod check;
mod compact;
mod eval;
mod lex;
pub mod parse;
mod print;
mod run;
mod select;
mod settings;
pub mod types;

use crate::store::{CancelToken, Limits, Store, Turn};
use crate::{Answer, Column, Error, Type, Value};
use ast::{CreateIndex, CreateTable, Isolation, Name, Statement};
use bind::{Context, now};
pub(crate) use bind::{Login, OWN_NAME};
pub(crate) use catalog::Kept;
use catalog::Known;
pub(crate) use check::half_an_index;
use lemmadb_core::lemma_core::Outcome;
use lemmadb_core::lemma_row::copy_value;
use run::{Transaction, Work};
pub(crate) use settings::Settings;
use std::collections::HashMap;
use std::mem;
use std::sync::Arc;
use std::time::Duration;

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
    /// In a transaction that has failed, and only ROLLBACK is taken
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
    /// When the transaction began, which is what `now()` gives
    now: i64,
    /// Whether the transaction has had a statement that reads or writes, so that its isolation can't change any more
    has_begun: bool,
    /// The engine's transaction, if the next statement needs the same one
    transaction: Option<Transaction>,
    /// The tables that it has looked up
    known: Known,
    settings: Settings,
    /// The settings before the transaction, which come back if it fails
    before: Settings,
    limits: Limits,
    /// The prepared statements that the client has given a name, and the one without. The protocol uses them, and
    /// SQL can drop them.
    pub(crate) statements: HashMap<String, Arc<PreparedText>>,
    /// What to say about the text that was read last, before anything else is said about it
    pub(crate) notices: Vec<Error>,
}

/// A text that the protocol keeps as a prepared statement
pub(crate) struct PreparedText {
    pub text: String,
    /// `None` if there is no statement in the text
    pub prepared: Option<Prepared>,
}

/// A statement that is ready to run, with the types of its parameters and of its answer.
pub struct Prepared {
    statement: Statement,
    pub params: Vec<Type>,
    /// `None` if it gives no rows
    pub columns: Option<Vec<Column>>,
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
    params: &'a [Type],
    values: &'a [Value],
    /// What a prepared statement said about its answer
    columns: Option<&'a Option<Vec<Column>>>,
    /// Whether it is the only one of its transaction
    is_alone: bool,
    /// Whether a transaction without a BEGIN ends with it
    is_last: bool,
}

impl Connection {
    pub(crate) fn new(store: Arc<Store>, login: Login) -> Connection {
        Connection {
            store,
            known: Known::default(),
            settings: Settings::of(&login),
            login: Arc::new(login),
            state: State::Idle,
            isolation: Isolation::ReadCommitted,
            now: 0,
            has_begun: false,
            transaction: None,
            before: Settings::default(),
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
        self.limits.forget();
        let statements = self.read(sql)?;
        let count = statements.len();
        for (at, (_, statement)) in statements.iter().enumerate() {
            let (is_alone, is_last) = (count == 1 && self.state == State::Idle, at + 1 == count);
            let call = Call { params: &[], values: &[], columns: None, is_alone, is_last };
            let mut answer = self.step(statement, call).inspect_err(|_| self.fail())?;
            answer.notices.splice(..0, mem::take(&mut self.notices));
            each(answer);
        }
        Ok(())
    }

    /// The statements of a text. If it can't be read, an open transaction fails as after any error, unless the text is
    /// a query of PostgreSQL's catalog. `psql` sends one for each Tab and shows nothing of it, so nobody would know why
    /// the transaction is lost. It changes nothing, so the transaction lacks nothing without it.
    fn read(&mut self, sql: &str) -> Result<Vec<(usize, Statement)>, Error> {
        self.notices.clear();
        let statements = parse::parse_with_notices(sql, &mut self.notices);
        self.settings.filter(&mut self.notices);
        statements.inspect_err(|error| {
            if self.state != State::Open || !parse::is_catalog_query(sql, error) {
                self.fail();
            }
        })
    }

    /// Reads one statement and settles its types. A parameter without a type gets one from where it stands.
    pub fn prepare(&mut self, sql: &str, params: &[Option<Type>]) -> Result<Prepared, Error> {
        let none = || Error::new("42601", "there is no statement in the text");
        self.prepare_any(sql, params)?.ok_or_else(none).inspect_err(|_| self.fail())
    }

    /// Like `prepare`, but gives `None` for a text without a statement. That is no error, which would end an
    /// open transaction: drivers send such a text at any time, to see if the server is there.
    pub fn prepare_any(&mut self, sql: &str, params: &[Option<Type>]) -> Result<Option<Prepared>, Error> {
        self.limits.forget();
        let statements = self.read(sql)?;
        self.describe(statements, params).inspect_err(|_| self.fail())
    }

    fn describe(
        &mut self,
        mut statements: Vec<(usize, Statement)>,
        params: &[Option<Type>],
    ) -> Result<Option<Prepared>, Error> {
        if statements.len() > 1 {
            return Err(Error::new("42601", "cannot insert multiple commands into a prepared statement"));
        }
        let Some((_, statement)) = statements.pop() else { return Ok(None) };
        self.check_state(&statement)?;
        self.start_clock();
        let params = params.iter().map(|kind| kind.unwrap_or(Type::Unknown)).collect();
        let mut context = Context::new(self.login.clone(), self.now, params, None);
        let columns = if statement.is_query() {
            let store = self.store.clone();
            // Nobody keeps what this looks up, so outside of a transaction the snapshot that all share will do.
            let is_whole = self.state == State::Idle;
            let (turn, transaction, is_lent) = self.turn_for(&store, &statement, is_whole)?;
            let known = mem::take(&mut self.known);
            let mut work = Work::new(&store, turn, (transaction, known), context, self.limits.clone(), false);
            let columns = work.bind(&statement).map(|ready| ready.columns().map(<[Column]>::to_vec));
            let Work { mut turn, context: settled, transaction, known, .. } = work;
            (context, self.known) = (settled, known);
            if is_lent {
                // All that it has seen was durable before.
                drop(turn);
            } else {
                if columns.is_err() {
                    turn.rest_on_all();
                }
                self.keep(&mut turn, transaction, columns.is_ok())?;
                turn.answer()?;
            }
            columns?
        } else {
            settings::columns(&statement).transpose()?
        };
        context.check_params()?;
        Ok(Some(Prepared { statement, params: context.params, columns }))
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
        self.limits.forget();
        let result = check_values(&prepared.params, params).and_then(|_| {
            let is_alone = self.state == State::Idle;
            let (types, columns) = (&prepared.params[..], Some(&prepared.columns));
            let call = Call { params: types, values: params, columns, is_alone, is_last };
            self.step(&prepared.statement, call)
        });
        result.inspect_err(|_| self.fail())
    }

    /// Commits what `execute` started without a BEGIN, and returns once that is durable.
    pub fn sync(&mut self) -> Result<(), Error> {
        if self.state == State::Implicit { self.commit() } else { Ok(()) }
    }

    /// Ends the transaction as an error in a statement does, for an error that this session can't know of,
    /// such as a wrong message of the protocol. What `execute` started is rolled back, and after a BEGIN
    /// only ROLLBACK is taken. Without a transaction this does nothing.
    pub fn fail(&mut self) {
        let is_open = matches!(self.state, State::Open | State::Failed);
        self.rollback();
        if is_open {
            self.state = State::Failed;
        }
    }

    /// Every table by its name, each with its indexes, as the statements that make them.
    pub fn tables(&mut self) -> Result<Vec<(CreateTable, Vec<CreateIndex>)>, Error> {
        let answers =
            self.run("SELECT parent, sql FROM lemma_schema WHERE sql IS NOT NULL ORDER BY parent, kind DESC, name")?;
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

    /// How long the client may do nothing, if a transaction is open.
    pub(crate) fn patience(&self) -> Option<Duration> {
        self.settings.time("idle_in_transaction_session_timeout").filter(|_| self.status() != Status::Idle)
    }

    pub fn status(&self) -> Status {
        match self.state {
            State::Idle | State::Implicit => Status::Idle,
            State::Open => Status::Open,
            State::Failed => Status::Failed,
        }
    }

    /// A setting that the client asks for as it connects. RESET goes back to this one.
    ///
    /// Some drivers always ask for the time zone of their machine. The server tells every client the zone that it
    /// has, so they learn that it is UTC, and there is no reason to turn them away.
    pub fn configure(&mut self, name: &str, value: &str) -> Result<(), Error> {
        let result = self.set(name, Some(value));
        self.settings.keep();
        if name.eq_ignore_ascii_case("timezone") { Ok(()) } else { result }
    }

    pub(crate) fn settings(&self) -> &Settings {
        &self.settings
    }

    fn check_state(&self, statement: &Statement) -> Result<(), Error> {
        if self.state != State::Failed || matches!(statement, Statement::Commit | Statement::Rollback) {
            return Ok(());
        }
        let message = "current transaction is aborted, commands ignored until end of transaction block";
        Err(Error::new("25P02", message))
    }

    /// Gives the next statement the time that the settings allow.
    fn start_clock(&mut self) {
        self.limits.start(self.settings.time("statement_timeout"), self.settings.time("lock_timeout"));
    }

    /// Does one statement. After an error the caller ends the transaction.
    fn step(&mut self, statement: &Statement, call: Call) -> Result<Answer, Error> {
        self.check_state(statement)?;
        self.start_clock();
        let (is_alone, is_last) = (call.is_alone, call.is_last);
        if self.state == State::Idle && !matches!(statement, Statement::Commit | Statement::Rollback) {
            self.start();
        }
        let mut answer = match statement {
            Statement::Begin(words, isolation) => self.begin(words, *isolation)?,
            Statement::Commit | Statement::Rollback => self.end(*statement == Statement::Commit)?,
            Statement::SetIsolation(isolation) => {
                let notice = Error::new("25P01", "SET TRANSACTION can only be used in transaction blocks");
                self.set_isolation(*isolation)?;
                tagged("SET", is_alone.then_some(notice))
            }
            Statement::Set(name, value) => {
                self.set(&name.text, value.as_deref())?;
                tagged("SET", None)
            }
            Statement::Reset(name) => {
                match name {
                    Some(name) => self.set(&name.text, None)?,
                    None => self.settings.reset(),
                }
                tagged("RESET", None)
            }
            Statement::Show(name) => self.settings.show(&name.text, self.isolation)?,
            Statement::Deallocate(name) => self.deallocate(name.as_ref())?,
            Statement::Nothing(_, tag) => tagged(tag, None),
            Statement::Vacuum(_) | Statement::DropIndex(_) | Statement::DiscardAll if !is_alone => {
                let what = match statement {
                    Statement::Vacuum(_) => "VACUUM",
                    Statement::DiscardAll => "DISCARD ALL",
                    _ => "DROP INDEX",
                };
                return Err(Error::new("25001", format!("{what} cannot run inside a transaction block")));
            }
            Statement::DiscardAll => {
                self.settings.reset();
                self.deallocate(None)?;
                // An error in the next statement of a pipeline doesn't take this back.
                self.commit()?;
                tagged("DISCARD ALL", None)
            }
            Statement::Vacuum(_) => {
                // This looks for the tables that it names.
                self.work(statement, Call { is_last: true, ..call })?;
                vacuum(&self.store, &self.limits)?
            }
            Statement::DropIndex(drop) => {
                Answer { notices: compact::drop_index(&self.store, drop, &self.limits)?, ..tagged("DROP INDEX", None) }
            }
            // The engine has the index at once, so its name may not wait for a later commit.
            Statement::CreateIndex(_) if is_alone => self.work(statement, Call { is_last: true, ..call })?,
            _ => self.work(statement, call)?,
        };
        if is_last && self.state == State::Implicit {
            self.commit()?;
        }
        self.settings.filter(&mut answer.notices);
        Ok(answer)
    }

    // ---- Transactions

    fn start(&mut self) {
        self.state = State::Implicit;
        self.now = now();
        self.isolation = self.settings.isolation();
        self.has_begun = false;
        self.before = self.settings.clone();
    }

    fn begin(&mut self, words: &str, isolation: Option<Isolation>) -> Result<Answer, Error> {
        let twice = Error::new("25001", "there is already a transaction in progress");
        let notice = (self.state == State::Open).then_some(twice);
        // If this fails, no transaction has begun.
        if let Some(isolation) = isolation {
            self.set_isolation(isolation)?;
        }
        self.state = State::Open;
        Ok(tagged(words, notice))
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

    fn set(&mut self, name: &str, value: Option<&str>) -> Result<(), Error> {
        match settings::isolation(name, value)? {
            Some(isolation) => self.set_isolation(isolation),
            None => self.settings.set(name, value),
        }
    }

    fn set_isolation(&mut self, isolation: Isolation) -> Result<(), Error> {
        if self.has_begun && isolation != self.isolation {
            return Err(Error::new("25001", "SET TRANSACTION ISOLATION LEVEL must be called before any query"));
        }
        self.isolation = isolation;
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
            self.rollback();
        }
        Ok(tagged(if is_commit { "COMMIT" } else { "ROLLBACK" }, notice))
    }

    fn commit(&mut self) -> Result<(), Error> {
        self.state = State::Idle;
        let Some(transaction) = self.transaction.take() else { return Ok(()) };
        let store = self.store.clone();
        let turn = store.enter()?;
        self.close(&store, turn, transaction)
    }

    /// Commits, and lets go of the engine once that is durable.
    fn close(&mut self, store: &Store, mut turn: Turn, transaction: Transaction) -> Result<(), Error> {
        self.transaction = None;
        let outcome = turn.commit(transaction.xid, transaction.written);
        let is_due = outcome == Outcome::Done && compact::is_due(store, &turn);
        if transaction.defines {
            turn.define();
        }
        turn.rest_on(transaction.numbers);
        turn.answer()?;
        if outcome != Outcome::Done {
            self.settings = self.before.clone();
            return Err(run::too_large());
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

    fn rollback(&mut self) {
        if self.state != State::Idle {
            self.settings = self.before.clone();
        }
        self.state = State::Idle;
        if let Some(transaction) = self.transaction.take()
            && let Ok(mut turn) = self.store.enter()
        {
            turn.abort(transaction.xid, transaction.written);
            // The numbers that it has taken aren't given again. An error here comes again with the next statement.
            turn.rest_on(transaction.numbers);
            let is_due = compact::is_due(&self.store, &turn);
            let _ = turn.answer();
            self.shorten(is_due);
        }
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
        let keeps_snapshot = self.isolation == Isolation::RepeatableRead && !is_whole;
        let shares = only_reads(statement) && (self.transaction.is_some() || !keeps_snapshot);
        let mut turn = if shares { store.look()? } else { store.enter()? };
        let is_lent = shares && self.transaction.is_none();
        let transaction = if is_lent { Transaction::new(turn.reader(), false) } else { self.take(&mut turn)? };
        if shares && !is_lent {
            // If a mistake in LemmaDB breaks off this read, the session still knows what it has to roll back.
            self.transaction = Some(transaction.clone());
        }
        Ok((turn, transaction, is_lent))
    }

    /// The transaction that is open, or a new one. That one can stay open while the statement waits for others.
    fn take(&mut self, turn: &mut Turn) -> Result<Transaction, Error> {
        if let Some(transaction) = self.transaction.take() {
            return Ok(transaction);
        }
        turn.pass(&self.limits, &mut None)?;
        let repeatable = self.isolation == Isolation::RepeatableRead;
        Ok(Transaction::begin(turn, repeatable))
    }

    /// Keeps a transaction for the next statement of the session, if there is one to come that needs it. Otherwise it
    /// ends here. For as long as the client does nothing, it would only be in the way of whoever has to be alone.
    fn keep(&mut self, turn: &mut Turn, transaction: Transaction, goes_on: bool) -> Result<(), Error> {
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
            // It waits for its own commit, and so for all before it.
            turn.rest_on_all();
        }
        let values = Some(call.values.iter().map(copy_value).collect());
        let context = Context::new(self.login.clone(), self.now, call.params.to_vec(), values);
        let known = mem::take(&mut self.known);
        let mut work = Work::new(&store, turn, (transaction, known), context, self.limits.clone(), call.is_alone);
        // It may have waited for its turn, and for longer than it has.
        let answer = work.limits.check().and_then(|()| work.bind(statement)).and_then(|ready| {
            if call.columns.is_some_and(|columns| columns.as_deref() != ready.columns()) {
                return Err(Error::new("0A000", "cached plan must not change result type"));
            }
            work.run(&ready)
        });
        let Work { mut turn, transaction, known, .. } = work;
        self.known = known;
        if is_lent {
            // All that it has seen was durable before.
            drop(turn);
        } else if answer.is_ok() && call.is_last && self.state == State::Implicit {
            self.state = State::Idle;
            turn.leave_others()?;
            self.close(&store, turn, transaction)?;
        } else {
            if answer.is_err() {
                turn.rest_on_all();
            }
            self.keep(&mut turn, transaction, answer.is_ok())?;
            let is_due = answer.is_err() && compact::is_due(&store, &turn);
            turn.answer()?;
            self.shorten(is_due);
        }
        answer
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.rollback();
    }
}

/// PostgreSQL's error for a prepared statement that isn't there
pub(crate) fn no_statement(name: &str) -> Error {
    Error::new("26000", format!("prepared statement \"{name}\" does not exist"))
}

/// Whether a statement can share the engine with others. EXPLAIN of a write waits for its table as the write does.
fn only_reads(statement: &Statement) -> bool {
    match statement {
        Statement::Select(_) => true,
        Statement::Explain(explained) => only_reads(explained),
        _ => false,
    }
}

/// An answer that is only a tag, and perhaps a notice
fn tagged(tag: &str, notice: Option<Error>) -> Answer {
    Answer { tag: tag.to_string(), columns: None, rows: Vec::new(), notices: notice.into_iter().collect() }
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
    for (at, (kind, value)) in types.iter().zip(values).enumerate() {
        let is_right = match value {
            Value::Null => true,
            Value::Flag(_) => *kind == Type::Bool,
            Value::Text(bytes) if kind.is_text() => types::check_text(bytes).is_ok(),
            Value::Text(bytes) => *kind == Type::Bytea || *kind == Type::Uuid && bytes.len() == 16,
            Value::Int(_) => !kind.is_text() && !matches!(kind, Type::Bool | Type::Bytea | Type::Uuid),
        };
        if !is_right {
            return Err(Error::new("42804", format!("parameter ${} is not a value of type {}", at + 1, kind.name())));
        }
        kind.fits(copy_value(value))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::Database;
    use crate::sql::parse::parse;
    use std::thread;

    /// A mistake in LemmaDB can break off any statement. One that only reads can't have changed anything.
    #[test]
    fn a_panic_in_a_read_ends_only_its_own_session() {
        let db = Database::memory();
        db.connect().run("CREATE TABLE t (id int); INSERT INTO t VALUES (1)").unwrap();
        let breaks_off = |sql: &str| {
            let (mut me, (_, statement)) = (db.connect(), parse(sql).unwrap().remove(0));
            me.run("BEGIN; UPDATE t SET id = 2").unwrap();
            let panics = thread::spawn(move || {
                let store = me.store.clone();
                let _work = me.turn_for(&store, &statement, false).unwrap();
                panic!("the test wants this panic");
            });
            assert!(panics.join().is_err());
        };
        let change = "SET statement_timeout = '10s'; UPDATE t SET id = id + 10; SELECT id FROM t";
        breaks_off("SELECT id FROM t");
        assert_eq!(db.connect().run(change).unwrap()[2].text(0, 0), Some("11".to_string()));
        breaks_off("DELETE FROM t");
        assert_eq!(db.connect().run(change).err().unwrap().code, "XX000");
    }
}
