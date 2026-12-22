//! SQL text to statements, and statements to calls of the engine.
//!
//! | Module | What it does |
//! |---|---|
//! | `lex` | Text to words |
//! | [`parse`] | Words to statements |
//! | [`ast`] | What a statement says |
//! | `print` | A statement as SQL again |
//! | [`types`] | SQL types, and how the engine keeps them |

pub mod ast;
mod lex;
pub mod parse;
mod print;
pub mod types;

use crate::store::Store;
use crate::{Answer, Column, Error, Type, Value};
use ast::{CreateIndex, CreateTable};
use std::sync::Arc;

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

/// A session with its own transactions.
pub struct Connection {
    store: Arc<Store>,
}

/// A statement that is ready to run, with the types of its parameters and of its answer.
pub struct Prepared {
    pub params: Vec<Type>,
    /// `None` if it gives no rows
    pub columns: Option<Vec<Column>>,
}

/// Makes the catalog of a new database, and finishes what a crash left half done in an old one.
pub(crate) fn prepare_store(store: &Arc<Store>) -> Result<(), Error> {
    let _ = store;
    todo!()
}

impl Connection {
    pub(crate) fn new(store: Arc<Store>) -> Connection {
        Connection { store }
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
        let _ = (sql, each, &self.store);
        todo!()
    }

    /// Reads one statement and settles its types. A parameter without a type gets one from where it stands.
    pub fn prepare(&mut self, sql: &str, params: &[Option<Type>]) -> Result<Prepared, Error> {
        let _ = (sql, params);
        todo!()
    }

    /// Runs a prepared statement. If no transaction is open it starts one, which `sync` commits.
    pub fn execute(&mut self, prepared: &Prepared, params: &[Value]) -> Result<Answer, Error> {
        let _ = (prepared, params);
        todo!()
    }

    /// Commits what `execute` started without a BEGIN, and returns once that is durable.
    pub fn sync(&mut self) -> Result<(), Error> {
        todo!()
    }

    /// Ends the transaction as an error in a statement does, for an error that this session can't know of,
    /// such as a wrong message of the protocol. What `execute` started is rolled back, and after a BEGIN
    /// only ROLLBACK is taken. Without a transaction this does nothing.
    pub fn fail(&mut self) {
        todo!()
    }

    /// Every table by its name, each with its indexes, as the statements that make them.
    pub fn tables(&mut self) -> Result<Vec<(CreateTable, Vec<CreateIndex>)>, Error> {
        todo!()
    }

    pub fn status(&self) -> Status {
        todo!()
    }
}
