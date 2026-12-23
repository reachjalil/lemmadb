---
name: add-a-statement
description: Add an SQL statement or a clause to LemmaDB, such as ANALYZE, COPY or LISTEN, from the parser to PostgreSQL's answer and its errors.
---

# Add a statement

1. **Read its page** in PostgreSQL's documentation and choose the part that you will do. The rest is refused by name.
2. **Write the test** as `tests/sql/NAME.sql`: what works, each error, and the same in a transaction that is rolled
   back. PostgreSQL writes the answers, and LemmaDB's have to differ before the change:

```sh
python3 tests/compare.py analyze --postgres      # writes analyze.out. Read it
python3 tests/compare.py analyze                 # shows where LemmaDB differs
```

3. **Say what it says** in `crates/lemmadb/src/sql/ast.rs`, as a variant of `Statement`.
4. **Parse it** in `sql/parse.rs`: its word and an arm in `statement`, and the word out of `STATEMENTS`, which are
   refused. For a kind of CREATE or DROP that list is `OBJECTS`. `eat` takes a phrase if it is there, `expect` wants
   it, `list` reads several, and `without` refuses the options that you leave out.
5. **Print it** in `sql/print.rs`. What is printed has to parse as the same statement again, which
   `crates/lemmadb/tests/parse.rs` tests. If it was missing on purpose, `tests/missing.rs` beside it fails now. Take
   the statement out of that list, and out of its claim in `proofs/claims.json`.
6. **Run it.** What concerns the session or its transaction is in `step` in `sql/mod.rs`. What concerns tables is in
   `sql/run.rs`: `bind` settles names and types while nothing is written yet, and `run` then does the work. What makes,
   changes or drops a table is in `sql/define.rs`.
   - The engine answers `Outcome::Blocked` if another transaction is in the way. Call `self.wait()`, and then look
     again at all that you have read, since it may have changed.
   - Never hold the lock of `self.kept()` while you wait.
   - `self.table()` and `self.claim()` find a table, and `self.settle()` comes before you make one. All three also give
     the database the client's name if it has none yet, so nothing may reach a table without them.
7. **Two sessions.** Does it do the right thing while another session has changed the same table and not committed?
   If you can't make that right, refuse it. A test for it goes into `tests/random_schedules.py`.
8. `./check` and `./check postgres`. Then the statement goes into `CHANGELOG.md`.

## Example: ANALYZE

Tools send `ANALYZE` after they load data. LemmaDB has no statistics to renew, so all it can do is to look whether the
tables are there. It isn't in LemmaDB yet. These are the parts, in the order of the steps:

```rust
Analyze(Vec<Name>),                                              // in Statement: the tables that it names

Some("analyze") => self.analyze(),                               // in `statement`, and "|analyze" in its list of words
fn analyze(&mut self) -> Parsed<Statement> {
    self.expect("analyze")?;
    self.without("(|verbose")?;
    let tables = if self.is_name(Class::Name) { self.list(Self::table)? } else { Vec::new() };
    self.without("(")?;
    Ok(Statement::Analyze(tables))
}

Ready::Other(Statement::Analyze(tables)) => self.analyze(tables),      // in run.rs
fn analyze(&mut self, tables: &[Name]) -> Result<Answer, Error> {
    for name in tables {
        self.table(name).map_err(|error| Error { at: None, ..error })?;
    }
    Ok(self.answer("ANALYZE".to_string(), None, Vec::new()))
}
```

Only the comparison shows that this error has no place in the text (`at: None`), while a query's has one. One thing is
still wrong here: for the name of an index PostgreSQL gives a warning and no error.
