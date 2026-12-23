---
title: Use it as a library
description: Run LemmaDB inside a Rust program, without a server. Sessions, parameters, answers and errors, and a log of your own.
part: Use it
order: 5
---

LemmaDB is a Rust library first, and its program is a thin layer over it. Inside your own program there is no server to start and no connection that can break.

## Add it to your program

It isn't on crates.io yet, so take it from the repository:

```toml
[dependencies]
lemmadb = { git = "https://github.com/reachjalil/lemmadb" }

[profile.release]
overflow-checks = true
```

The last two lines are needed because a package can't bring the settings of its build along. Without them a sum that doesn't fit goes on with a wrong number in a release build. In the engine's source a proof rules such a sum out, and in the code around it only this check does. If your project is a workspace, they belong in the `Cargo.toml` at its top.

LemmaDB brings its engine with it, `lemmadb-core`, and no package of anybody else. Here is a whole program:

```rust run
use lemmadb::Database;

fn main() -> Result<(), lemmadb::Error> {
    let db = Database::open("visits")?;
    let mut me = db.connect();
    me.run("CREATE TABLE IF NOT EXISTS visit (at timestamptz DEFAULT now())")?;
    me.run("INSERT INTO visit DEFAULT VALUES")?;
    let answers = me.run("SELECT count(*) FROM visit")?;
    println!("This is visit {}", answers[0].text(0, 0).unwrap_or_default());
    Ok(())
}
```

```text
This is visit 1
```

Run it again, and it is visit 2. `Database::open` takes a folder, and makes it if it isn't there. Only one program at a time can have it open. `Database::memory()` is for tests: it keeps its log in memory and is gone at the end.

## Sessions

`db.connect()` gives a `Connection`, which is one session with its own transactions. A `Database` can be cloned cheaply, and all clones are the same database. So give each thread a clone or a reference, and let it connect for itself.

Such a thread also needs more stack than Rust gives it. Expressions can stand 200 deep inside each other, and queries can wait for each other. In a debug build that takes up to 10 MiB, but a new thread has 2 MiB. If they run out, the whole program ends. So start it with `std::thread::Builder::new().stack_size(16 << 20)`, as LemmaDB's own server does. Only what is used of these 16 MiB takes memory. The first thread of a program has 8 MiB on Linux and on a Mac, and that is enough for a release build.

`run` takes one statement or several, with semicolons between them. Without a `BEGIN`, those in one call are one transaction together, as in PostgreSQL. When it returns, whatever it committed is on the disk.

```rust run
use lemmadb::Database;

fn main() -> Result<(), lemmadb::Error> {
    let db = Database::memory();
    let (mut ada, mut bo) = (db.connect(), db.connect());
    ada.run("CREATE TABLE note (id int PRIMARY KEY, text text)")?;

    ada.run("BEGIN; INSERT INTO note VALUES (1, 'not yet')")?;
    let before = bo.run("SELECT * FROM note")?;
    ada.run("COMMIT")?;
    let after = bo.run("SELECT * FROM note")?;
    println!("Bo saw {} notes", before[0].rows.len());
    println!("Bo sees {} note", after[0].rows.len());
    Ok(())
}
```

```text
Bo saw 0 notes
Bo sees 1 note
```

A statement that needs a row which another open transaction has changed waits until that one ends. `DROP TABLE`, `TRUNCATE`, `ALTER TABLE` and `CREATE INDEX` wait like this for everybody who has written to the table. So don't let one thread hold two sessions that change the same rows or tables. It would wait for itself. `SET lock_timeout = '2s'` puts an end to a wait, and with a `cancel_token()` of the session another thread can stop its statement.

## Values and parameters

Don't put values into the text of a statement. Write `$1`, `$2` and so on, prepare it once, and give the values each time:

```rust run
use lemmadb::{Database, Value};

fn main() -> Result<(), lemmadb::Error> {
    let db = Database::memory();
    let mut me = db.connect();
    me.run("CREATE TABLE account (name text PRIMARY KEY, balance int)")?;

    let insert = me.prepare("INSERT INTO account VALUES ($1, $2)", &[])?;
    for (name, balance) in [("Ada", 100), ("Bo'; DROP TABLE account", 7)] {
        let values = [Value::Text(name.into()), Value::Int(balance)];
        me.execute(&insert, &values)?;
    }
    me.sync()?;

    let answer = &me.run("SELECT * FROM account ORDER BY balance")?[0];
    for row in 0..answer.rows.len() {
        println!("{:?} has {:?}", answer.text(row, 0), answer.text(row, 1));
    }
    Ok(())
}
```

```text
Some("Bo'; DROP TABLE account") has Some("7")
Some("Ada") has Some("100")
```

`execute` starts a transaction if none is open, and `sync` commits it. Until `sync` has returned, what `execute` did isn't safe. For a single statement, `execute_and_sync` does both, and waits for the disk only once.

`prepare` settles the types. They are in `insert.params`, and `insert.columns` has the names and types of the columns that will come back. A `Value` is how the engine keeps something: `Null`, `Flag`, `Int` or `Text`, which has bytes in it. It has no `Clone` and no `Debug` yet, so take it apart with a `match`. [Architecture](/docs/architecture#how-sqls-types-are-kept) has the table of what each type is kept as, and `Type::parse` and `Type::print` go from PostgreSQL's text to a value and back.

## Answers

Each statement gives an `Answer`:

| Field | What it has |
|---|---|
| `tag` | What was done, in PostgreSQL's words, such as `INSERT 0 1` |
| `columns` | The name and the type of each column, or `None` for a statement that gives no rows |
| `rows` | The rows, each with one `Value` for each column |
| `notices` | Messages for a person, such as that a table was there already |

`answer.text(row, column)` gives one value as PostgreSQL would print it, and `None` for `NULL`.

## Errors

An `Error` has the parts that PostgreSQL's errors have: `code`, `message`, `detail`, `hint`, and in `at` the byte in the text where the trouble is. Decide by the `code`, since a message can change. If a constraint refused a row, `names` says which one, and of which table.

Two of them mean that nothing is wrong and that the transaction should run again from its beginning:

| Code | What happened |
|---|---|
| `40001` | Another transaction changed the same row first, under `REPEATABLE READ` |
| `40P01` | Two transactions waited for each other, and this one gave way |

`53100` says that the disk is full, and `58030` that something else is wrong with the folder or the disk, such as that another program has the folder open. `XX001` says that the log is damaged, and `0A000` that a newer version has written it. If a commit fails with one of them, the database takes no more work until you open it again, and [What survives a crash](/docs/crash#a-full-disk) says why. If a `VACUUM` or a `DROP INDEX` does, the work goes on as long as the old log is still in place.

## A log of your own

The engine makes bytes and stores nothing. What stores them is a `Log`, and `Database::on` takes yours. That is how LemmaDB can live in a place that has no folder, such as [the page on which you can try it](/play).

```rust from=crates/lemmadb/src/log.rs
pub trait Log: Send {
    …
    fn read(&mut self) -> io::Result<Vec<u8>>;
    …
    fn cut(&mut self, log: &[u8], rest: &[u8]) -> io::Result<()>;
    …
    fn append(&mut self, bytes: &[u8]) -> io::Result<()>;
    …
    fn replace(&mut self, bytes: &[u8]) -> io::Result<()>;
}
```

| Call | What it has to do |
|---|---|
| `read` | Give back all that is stored. It is called before anything else, and again if `replace` fails |
| `cut` | Keep `log`, which is the beginning of what `read` gave, drop the `rest` behind it, and see to it that all of `log` is durable |
| `append` | Add bytes at the end, and return once they are durable |
| `replace` | Put another log in place of this one, so that a crash leaves one or the other |

"Durable" is your word here. LemmaDB answers a commit as soon as `append` returns, so what `append` promises is what your users get. If `append` fails, the database takes no more work until it is opened again, since nobody can know then what is stored. If `replace` fails, it reads the log at once, and goes on if that is still the old one.

What `replace` gets is one state of the database in several commits. A part of it can have half of a transaction. So if some of these bytes are ever lost, `cut` has to fail and leave the log as it is.

This one shows what goes through it, and otherwise keeps everything in memory:

```rust run
use lemmadb::Database;
use lemmadb::log::{Log, Memory};
use std::io;

struct Loud(Memory);

impl Log for Loud {
    fn read(&mut self) -> io::Result<Vec<u8>> {
        self.0.read()
    }
    fn cut(&mut self, log: &[u8], rest: &[u8]) -> io::Result<()> {
        self.0.cut(log, rest)
    }
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        println!("a commit of {} bytes", bytes.len());
        self.0.append(bytes)
    }
    fn replace(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.replace(bytes)
    }
}

fn main() -> Result<(), lemmadb::Error> {
    let db = Database::on(Loud(Memory::default()))?;
    let mut me = db.connect();
    me.run("CREATE TABLE note (text text)")?;
    me.run("INSERT INTO note VALUES ('one')")?;
    me.run("SELECT * FROM note")?;
    me.run("BEGIN; INSERT INTO note VALUES ('two'), ('three'); COMMIT")?;
    Ok(())
}
```

```text
a commit of 204 bytes
a commit of 137 bytes
a commit of 54 bytes
a commit of 90 bytes
```

## The interface can still change

This is version {{version}}. Until 1.0, a new version may change these names and types.
