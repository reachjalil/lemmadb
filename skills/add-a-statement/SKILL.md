---
name: add-a-statement
description: Add an SQL statement or a clause to LemmaDB, such as ANALYZE or LISTEN, from the parser to PostgreSQL's answer and its errors.
---

# Add a statement

1. **Read its page** in PostgreSQL's documentation and choose the part that you will do. The rest is refused by name.
2. **Write the test** as `tests/sql/NAME.sql`: what works, each error, and the same in a transaction that is rolled
   back. PostgreSQL writes the answers, and LemmaDB's have to differ before the change:

```sh
python3 tests/compare.py analyze --postgres                         # writes analyze.out. Read it
python3 tests/compare.py analyze --program target/debug/lemmadb     # shows where the last `cargo build` differs
```

3. **Say what it says** in `crates/lemmadb/src/sql/ast.rs`, as a variant of `Statement`.
4. **Parse it** in `sql/parse.rs`: its word and an arm in `statement`, and the word out of `STATEMENTS`, which are
   refused. For a kind of CREATE or DROP that list is `OBJECTS`. `eat` takes a phrase if it is there, `expect` wants
   it, and `list` reads several. What you leave out is refused with `without`, which names the word that stands there, or
   with `refuse`, which takes words of your own.
5. **Print it** in `sql/print.rs`. What is printed has to parse as the same statement again.
   `crates/lemmadb/tests/parse.rs` tries that with random statements, and with yours once its `statement` makes some. If
   `tests/missing.rs` beside it fails now, take the statement out of that list, and out of its claim in
   `proofs/claims.json`.
6. **Run it.** What concerns the session or its transaction is in `step` in `sql/mod.rs`. What concerns tables is in
   `sql/run.rs`: `bind` settles names and types while nothing is written yet, and `run` then does the work. What makes,
   changes or drops a table is in `sql/define.rs`.
   - If it answers with rows, `Ready::columns` has to know them. A driver asks for the columns before it runs anything.
   - The engine answers `Outcome::Blocked` if another transaction is in the way. Call `self.wait()`, and then look
     again at all that you have read, since it may have changed.
   - Never hold the lock of `self.kept()` while you wait.
   - `self.table()` and `self.claim()` find a table, and `self.settle()` comes before you make one. All three also give
     the database the client's name if it has none yet, so nothing may reach a table without them.
   - What changes beside rows, such as a setting, has to come back with ROLLBACK, and with ROLLBACK TO in
     `sql/savepoint.rs`.
   - It runs alone, except while it waits. Only what `only_reads` in `sql/mod.rs` names runs beside others, and that may
     write nothing at all.
7. **Two sessions.** Does it do the right thing while another session has changed the same table and not committed?
   If you can't make that right, refuse it. A test for it goes into `tests/random_schedules.py`.
8. `./check` and `./check postgres`. Then the statement goes into `CHANGELOG.md`.

## Example: ANALYZE

Tools send `ANALYZE` after they load data. LemmaDB has no statistics to renew, so all it can do is to look whether the
tables are there. These are the parts, in the order of the steps, and the compiler asks for the one in `print.rs`:

```rust
Analyze(Vec<Name>),                                              // in Statement: the tables that it names

Some("analyze") => self.analyze(),                               // in `statement`, and "|analyze" in its list of words
fn analyze(&mut self) -> Parsed<Statement> {
    self.expect("analyze")?;
    self.without("verbose")?;
    if self.is("(") {
        return self.refuse("ANALYZE with options in parentheses");
    }
    let tables = if self.is_name(Class::Name) { self.list(Self::table)? } else { Vec::new() };
    if self.is("(") {
        return self.refuse("ANALYZE with the names of columns");
    }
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

Only the comparison shows that this error has no place in the text (`at: None`), while a query's has one. Two things are
still wrong here. For the name of an index PostgreSQL gives a warning and no error, and for a sequence a warning too.
