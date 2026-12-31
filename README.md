# LemmaDB ■

**A very small, open-source, PostgreSQL-compatible database. Its core is written in [Rattle](https://github.com/anthropics/rattle), with proofs that a machine has checked.
It speaks PostgreSQL's protocol and [a growing part of its SQL](#postgresql-compatible-as-far-as-it-goes).**

Rattle is Anthropic's new Rust-like language in which a program carries a proof of what it does.
LemmaDB asks what that is worth on the kind of code people trust most: the core of a database.
Transactions, snapshots, locks, indexes, the log and crash recovery take **3,995 lines of Rattle**.
Beside them stand **32,915 lines of definitions and proofs**. On 29 December 2026 the Rattle compiler accepted the
source of all eight parts of this engine against their contracts, and a whole program that links them. The SQL, the files
and the network around the engine are tested, and not proved.
[What the proofs cover, and what they don't](#what-is-proved-and-what-isnt).

```sh
docker run --rm -it --init -v lemmadb:/data ghcr.io/reachjalil/lemmadb
```

That opens a SQL shell. Without Docker, [one file for Linux or a Mac](https://lemmadb.com/docs/install) does the same.

```sql
CREATE TABLE account (name text PRIMARY KEY, balance int CHECK (balance >= 0));
INSERT INTO account VALUES ('Ada', 100), ('Bo', 0);
BEGIN;
UPDATE account SET balance = balance - 30 WHERE name = 'Ada';
UPDATE account SET balance = balance + 30 WHERE name = 'Bo';
COMMIT;
```

Leave the shell with `\q`, or kill it. Start the same shell again and check the balances:

```sql
SELECT * FROM account ORDER BY name;
```

Ada has 70 and Bo has 30. If you stop before `COMMIT` on a fresh database, the balances stay at 100 and 0.
LemmaDB runs on Linux and Mac as one file of less than 4 MB, without a single dependency.

[![The engine writes four commits to its log. The log is cut at each byte in turn, and after every cut the two balances add up to what was committed.](docs/crash.gif)](https://lemmadb.com)

This is the engine itself, cut off at one point of its log after another. You can
[drag it yourself](https://lemmadb.com), or [run SQL against the whole database](https://lemmadb.com/play), in a demo
that needs nothing but your browser.

> **Research preview.** Commits are saved to disk, but don't keep anything in it that you can't lose.
> The box in the name is the sign that ends a proof. It's full as long as the Rattle compiler has accepted the engine as it is here.

## PostgreSQL-compatible, as far as it goes

Leave the shell with `\q` before starting the server. Only one process can open the database at a time.
Connect with `psql`:

```sh
docker run -d --name lemmadb -p 127.0.0.1:5432:5432 -v lemmadb:/data \
  ghcr.io/reachjalil/lemmadb serve /data --listen 0.0.0.0:5432 --anyone
psql postgresql://postgres@127.0.0.1:5432/lemmadb
```

If a PostgreSQL has that port already, [take another](docs/run.md#psql-and-drivers). Without Docker, start the server with
`lemmadb serve my-data`, and `psql` in another window. To require a password on a local server, add
[`--password-file users --login-roles`](SECURITY.md#local-passwords) and include the owner `postgres` in the file. The Docker example allows anyone on this machine to connect.

Programs connect with a driver for PostgreSQL. Four are tested with each change: `psycopg` 3, `node-postgres`, `pgx` and
`tokio-postgres`. [Connect](https://lemmadb.com/docs/connect) says what works through them, and what other tools need.

| | |
|---|---|
| **Works** | `CREATE DATABASE`, `CREATE TABLE`, `ALTER TABLE` and `CREATE INDEX`, `SELECT`, `INSERT`, `UPDATE`, `DELETE`, `MERGE`, `TRUNCATE`, text, CSV and binary `COPY`, transactions with savepoints, scrollable and holdable cursors, `LISTEN`, `NOTIFY`, advisory locks, partial and multi-column unique indexes, mixed indexes on columns, text functions and integer remainders, schema renames, enum columns, composite types, domains and overloaded functions in named schemas, row and statement triggers with transition tables on ordinary tables, decimal primary keys, delegated schema privileges, ownership of schemas, tables, sequences and views, deferrable foreign keys, `NOT VALID` and `VALIDATE CONSTRAINT`, login roles with local SQL passwords, role memberships with `ADMIN OPTION`, delegated grants with `GRANTED BY`, indexed range, list and hash partitions and temporary tables with foreign keys, `CHECK`, identity columns, sequences, persistent and temporary views, array slices, nested `jsonb` writes and simple JSON path queries, inner, cross and outer joins, subqueries, `WITH`, `UNION`, `INTERSECT`, `EXCEPT`, `VALUES`, `GROUP BY`, `HAVING`, `row_number`, `rank`, `dense_rank`, `GROUPS` window frames and frame exclusions, `RETURNING`, `ON CONFLICT` and `PREPARE` |
| **Types** | `boolean`, `smallint`, `integer`, `bigint`, `numeric`, `real`, `double precision`, `text`, `varchar`, `char`, `bytea`, `bit`, `varbit`, `uuid`, `date`, `time`, `timetz`, `timestamp`, `timestamptz`, `interval`, `json`, `jsonb`, arrays of these types, `int4range`, `int8range`, `daterange`, `numrange` and `int4multirange` |
| **Isolation** | `READ COMMITTED`, `REPEATABLE READ` and `SERIALIZABLE`. A serializable writer may need to retry after an unrelated commit |
| **Limits by design** | All rows are in memory, a start reads the whole log, and one statement at a time writes |
| **Not yet** | Some window functions, parts of `pg_catalog` (so `pg_dump` and some ORMs' schema tools), row-level security policies and TLS |

Error codes and messages follow PostgreSQL 19, and what isn't supported is refused with an error that names it.
It is not a drop-in replacement for PostgreSQL.

Run `python3 tests/corpus.py --live` to compare all 3,919 statements with PostgreSQL 19.
On [Linux](tests/corpus19.json) and macOS, 3,915 of 3,919 statements matched PostgreSQL 19.0 (99.90%).
All four differences come from `version()`. LemmaDB returns its own name and version in the server banner.
The comparison counts all four as misses. No statement was unsupported or returned a different error code.

The score covers those statements alone. Run `python3 tests/session_recovery.py` to compare
[concurrent sessions](tests/session_recovery.py) on two fresh databases. It checks all 64 pairs of table
lock modes and what a locking read sees after another session updates or deletes a row. It then stops
each server with transactions open and checks the ledger after restart. A separate test
[simulates power loss](tests/power_blocks.py).

For comparison, the authors of [rattleDB](https://github.com/Dampish0/rattledb), another database in Rattle, chose
3,919 SQL statements and recorded what PostgreSQL 17.11 answers. rattleDB gives the same answer to 3,882 of them by
their count, and LemmaDB to 3,899 by ours. [The historical comparison](proofs/results/corpus.json) lists the misses.
That Linux run lost one earlier match. The last digit of `cbrt(2.25)` agrees with PostgreSQL 19 on that host
and differs from the saved 17.11 result. The [binary comparison](tests/cube_roots.py) checks both servers
on the same machine because system math libraries can round differently.

## New to databases, proofs or Rattle?

You don't need to be technical. Paste this into Claude, or whichever assistant you use:

```text
Read https://lemmadb.com/llms.txt and teach me what LemmaDB is. I'm not a programmer.
Start with one everyday example, such as moving money between two accounts when the power fails.
Then explain what a proof adds that a test can't, and what has not been proved yet.
Use short steps, and ask me one question after each step to see if I followed.
If you can't open the page, tell me and don't guess.
```

There are [two more on the site](https://lemmadb.com/#learn), one of them to learn Rattle.

## The theorem

A database promises that a crash doesn't lose what you committed. Here that promise is a line of
mathematics, from [`Recovery.antt`](engine/lemma_core/specs/Lemmas/Recovery.antt):

```text
durable : committed (recover db.log).0 ≡ committed db
```

Take any database `db` that calls to the engine can reach. Recover from its log alone. The
committed rows are the same ones. A test tries some databases. This covers all of them.

Two more theorems, `crash` and `cut_was_there`, are about a log that ends too early. What comes back is what was
committed at some moment before, and never half a commit. A power cut can also leave later bytes of a commit
without those before them, and then a checksum has to show it. None of the three says anything about the disk.

And the theorems in [`Telling.antt`](engine/lemma_core/specs/Lemmas/Telling.antt) say for each kind of answer, such as rows
or "duplicate key", how much of the log has to be on the disk before it may go out, so that no power cut makes it wrong.

The code reads like Rust, and its functions have contracts. This one, from
[`lemma_mvcc`](engine/lemma_mvcc/src/lib.rt), decides whether a transaction sees a row:

```rattle
pub fn visible(status: &[u8], snap: &Snapshot, xmin: u64, xmax: u64) -> bool
    ensures { result ≡ specs.visible status.now snap.now xmin xmax }
{
    if !seen(status, snap, xmin) {
        return false;
    }
    xmax == 0 || !seen(status, snap, xmax)
}
```

The `ensures` line says that the code computes `specs.visible`, and the theorems are about `specs.visible`.
The Rattle compiler has proved every such line of the engine.

## The engine in numbers

![Lines of Rattle, lines of definitions and proofs, and planted bugs for each part of the engine](docs/parts.svg)

The counts describe this revision. The website counts the revision it was built from.
Run `python3 site/scripts/parts.py --check` to check these numbers against the source.

These are lines with code in them. Comments, empty lines, imports and tests don't count. Of the definitions and proofs,
431 lines are about a small model of the disk and the [proof for a batch of commits](engine/lemma_core/specs/Lemmas/Batch.antt).
The engine decides which operation comes next, how many bytes a flush confirms and when a reply can leave.
The ordinary Rust around the engine has about 45,800 lines, and no proof covers those. We test how it supplies the bytes,
performs the calls and checks the position needed by each reply.

A planted bug is a small mistake with a name, such as `last-table-entry-left-zero`. The tests get a copy of
the engine with that mistake in it, to find out whether they notice. The Rattle compiler gets the same ones, except for
two that make the engine slow and no answer wrong, since a contract doesn't speak of time. Two others show in no answer at
all, so only the compiler gets those. It refused all 368 in the engine and [12 more in the restart program](proofs/results/rattle-faults.json).

The proof checker accepts every file of definitions and proofs, from an empty cache.
[proofs/README.md](proofs/README.md#what-was-run) names the recorded run. Nothing in them is assumed, apart
from the checker's own arithmetic on numbers and strings. Another 3,937 lines hold loop invariants and answers to the
compiler's own questions. Only the Rattle compiler can check those, and it has.

## What is proved, and what isn't

| | What it means | What it covers |
|---|---|---|
| ■ **Proved code** | The Rattle compiler accepted a function against its contract. So for every input that the contract allows, it does what the contract says, it ends and it doesn't panic, unless memory or stack runs out. | The source of the whole engine: rows, keys, snapshots, locks, indexes, the log, operators, transactions, queries, recovery and cleanup |
| □ **Proved design** | The proof checker accepted a theorem about the definitions that the contracts name. | Recovery, what an answer has to wait for, snapshots, savepoints, index scans, query plans, key order, deadlocks, cleanup |
| **Tested** | Random tests, planted bugs, crashes, and answers compared with PostgreSQL. | The program that you run: the engine as Rust's compiler builds it, and the SQL, the files and the protocol around it |
| **Trusted** | Taken as given. | Rattle and its checker, Rust's compiler and library, the Rust around the engine, the operating system, the processor, the disk |

The first two belong together. The code does what its contracts say, and the theorems say what that is good for.

One of the tests is Jepsen's. We [ran its open-source list-append test](tests/jepsen/README.md#results) against one server,
and its checker found nothing that `READ COMMITTED` or `REPEATABLE READ` rules out. We ran it ourselves, and it leaves out
crashes. Jepsen's authors haven't tested LemmaDB.

One small program puts both to work, [`lemma_restart`](engine/DESIGN.md#one-whole-program). It takes any bytes for a list of
calls to the engine, starts again from the log whenever the list says so, and compares what the old and the new database
show. The compiler has given its verdict on this program as a whole, with all eight parts in it: whatever it reads, its exit
status is 0 when it ends, unless memory or stack runs out. That means that nothing was different. It is a demonstration, and
opens no file.

Three things to know before you rely on it:

- **Around the engine nothing is proved.** SQL text, sessions, files and the network are plain Rust with tests.
- **The proof is about the source in `engine/`.** Rattle makes programs for x86-64 Linux only. So the one that you run is
  built from the same source by Rust's compiler, after a script has taken out the contracts.
- **The judges are young.** Rattle and its proof checker are a research preview. Their authors say that both have known
  holes, and that nobody should use them for production. So the checker's second kernel, which they say they have verified,
  reads every theorem again, and all that the compiler has proved about that program.

[proofs/README.md](proofs/README.md) has every claim, with its exact condition and what it rests on. The compiler's run is
[on record](proofs/results/rattle.json), and with an x86-64 Linux machine [you can repeat it](docs/run.md#check-the-code).

READ COMMITTED is the default. REPEATABLE READ uses snapshot isolation and allows write skew.
SERIALIZABLE checks the snapshot before committing a write. Another commit anywhere in the database
since the snapshot can force the writer to retry the entire transaction with error `40001`.

## Why a database, and why so small

- **An agent can read all of its code.** The engine's lines fit in one conversation, so a coding agent can see every place
  that a change touches. So can you.
- **The agent doesn't get to judge its own work.** A proof checker and a compiler do, and PostgreSQL's own answers.
- **It runs in a web page.** Calls go in and log bytes come out. The engine opens no file, starts no thread and
  reads no clock. Compiled for the browser it is [the figure on lemmadb.com](https://lemmadb.com).

LemmaDB isn't the only database in Rattle. We read the others on 22 and 23 December 2026 and ran none of them, so this is what
their sources and their authors say. [Databases in Rattle](https://lemmadb.com/databases-in-rattle) has more about each, with links to
the lines that we read. [rattleDB](https://github.com/Dampish0/rattledb) speaks PostgreSQL's protocol too and takes far
more of its SQL, and its README says that the whole program is proved memory safe.
[Stele](https://github.com/larsgart/stele) is a key-value store with proofs that LemmaDB still lacks, about the code that
changes the file on the disk. [JomoDB_rattle](https://github.com/ryogrid/JomoDB_rattle) is one too, with every contract proved.
[QEDB](https://github.com/relationalproof/qedb) and [RattleSQL](https://github.com/RattleSQL/RattleSQL) have proofs about parts
of an SQL database and of a reader for SQLite's files. LemmaDB's theorems are about whole histories of transactions:
what one of them sees while others run, and what is left when the log is cut.

## Who makes it

LemmaDB is the open-source database engine from the makers of PostDurable. Claude, an AI model, writes most of it: the code,
the proofs, the tests and these pages. People decide what gets built and what may be claimed, and they answer for it.

The public history begins on 22 December 2026. That day the engine was taken out of a private project of the same makers, so
the commits here don't show how it came to be.

## Where things are

```mermaid
flowchart LR
  rt["engine/**/*.rt<br/>the engine, in Rattle"] -- "contracts taken out" --> rs["crates/lemmadb-core<br/>generated Rust"]
  antt["engine/**/*.antt<br/>definitions and proofs"] -- checked by AnTT --> ok["□ proved design"]
  rt -- "the Rattle compiler" --> full["■ proved code"]
  antt --> full
  rs --> rust["crates/lemmadb<br/>SQL, files and network, in plain Rust"]
  rust --> run["lemmadb<br/>one native program"]
```

- [`engine/`](engine) is LemmaDB. Everything in it that matters is Rattle. Start with [DESIGN.md](engine/DESIGN.md).
- `crates/lemmadb-core` is a copy of the engine that a script writes, so that `cargo` can build it on any
  machine. Nobody edits this copy.
- `crates/lemmadb` is the ordinary Rust that a proof doesn't reach: SQL text, files and the network. It is kept as
  small as it can be, and tested against PostgreSQL 19.
- `site/` is [lemmadb.com](https://lemmadb.com).

## What comes next

[ROADMAP.md](ROADMAP.md) has the whole list, and [PROMPTS.md](PROMPTS.md) has ten pieces of work that an agent can start
on today. First come these three:

1. More of PostgreSQL's SQL.
2. Extend the [proof for batches](engine/DESIGN.md#what-a-crash-leaves) to the Rust code that supplies the bytes,
   calls the operating system and publishes the result to waiting sessions.
3. More speed with many clients. [The benchmarks](https://lemmadb.com/benchmarks) show where PostgreSQL and SQLite are faster.

[docs/run.md](docs/run.md) has every way to run it, the engine alone too, and
[how to check the theorems yourself](docs/run.md#check-the-theorems).

## Prove us wrong

Make it lose a committed row, or plant a bug that our tests miss. [CONTRIBUTING.md](CONTRIBUTING.md) says how, and you
don't need to know how to write proofs.

Apache-2.0. Rattle is an unmaintained research preview from Anthropic. LemmaDB is an independent project and
isn't affiliated with Anthropic or PostgreSQL. Write to hello@lemmadb.com.
