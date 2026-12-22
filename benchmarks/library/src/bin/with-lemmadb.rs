//! LemmaDB's side. The library in this folder says what the commands are.

use lemmadb::{Connection, Database, Prepared, Value};
use lemmadb_benchmark::{ADD, FIRST_TEN, INSERT, Problem, READ, Session};
use std::path::Path;

fn main() -> Result<(), Problem> {
    lemmadb_benchmark::main::<Lemma>()
}

struct Lemma(Database);

impl lemmadb_benchmark::Database for Lemma {
    fn open(path: &Path) -> Result<Lemma, Problem> {
        Ok(Lemma(Database::open(path)?))
    }

    fn session<T>(&self, body: impl FnOnce(&mut dyn Session) -> T) -> Result<T, Problem> {
        let mut connection = self.0.connect();
        let mut prepare = |sql| connection.prepare(sql, &[]);
        let (insert, read, add) = (prepare(INSERT)?, prepare(READ)?, prepare(ADD)?);
        let (first_ten, begin, commit) = (prepare(FIRST_TEN)?, prepare("BEGIN")?, prepare("COMMIT")?);
        Ok(body(&mut Ready { connection, insert, read, add, first_ten, begin, commit }))
    }

    fn run(&self, sql: &str) -> Result<(), Problem> {
        self.0.connect().run(sql)?;
        Ok(())
    }

    fn number(&self, sql: &str) -> Result<i64, Problem> {
        number(&self.0.connect().run(sql)?[0].rows[0][0])
    }
}

fn number(value: &Value) -> Result<i64, Problem> {
    match value {
        Value::Int(number) => Ok(*number),
        _ => Err("the answer is no number".into()),
    }
}

struct Ready {
    connection: Connection,
    insert: Prepared,
    read: Prepared,
    add: Prepared,
    first_ten: Prepared,
    begin: Prepared,
    commit: Prepared,
}

impl Session for Ready {
    fn insert(&mut self, account: i64) -> Result<(), Problem> {
        self.connection.execute(&self.insert, &[Value::Int(account)])?;
        Ok(self.connection.sync()?)
    }

    fn read(&mut self, id: i64) -> Result<i64, Problem> {
        let answer = self.connection.execute(&self.read, &[Value::Int(id)])?;
        self.connection.sync()?;
        number(&answer.rows[0][1])
    }

    fn transfer(&mut self, low: i64, high: i64, amount: i64) -> Result<(), Problem> {
        let steps = [
            (&self.begin, vec![]),
            (&self.add, vec![Value::Int(-amount), Value::Int(low)]),
            (&self.add, vec![Value::Int(amount), Value::Int(high)]),
            (&self.commit, vec![]),
        ];
        for (statement, params) in steps {
            if let Err(error) = self.connection.execute(statement, &params) {
                self.connection.run("ROLLBACK")?;
                return Err(error.into());
            }
        }
        Ok(self.connection.sync()?)
    }

    fn first_ten(&mut self) -> Result<usize, Problem> {
        let answer = self.connection.execute(&self.first_ten, &[])?;
        self.connection.sync()?;
        Ok(answer.rows.len())
    }
}
