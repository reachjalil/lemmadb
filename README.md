# LemmaDB □

**A very small, open-source, PostgreSQL-compatible database, with its core written in [Rattle](https://github.com/anthropics/rattle) and its design checked by machine.
It speaks PostgreSQL's protocol and [a growing part of its SQL](#postgresql-compatible-as-far-as-it-goes).**

Rattle is Anthropic's new Rust-like language in which a program carries a proof of what it does.
LemmaDB asks what that is worth on the kind of code people trust most: the core of a database.
Transactions, snapshots, locks, indexes, the log and crash recovery take **3,532 lines of Rattle**.
Beside them stand **28,189 lines of statements and proofs**.

```sh
git clone https://github.com/reachjalil/lemmadb && cd lemmadb
docker compose run --rm shell            # or, with Rust 1.89: cargo run --release -- my-data
```

```sql
CREATE TABLE account (name text PRIMARY KEY, balance int CHECK (balance >= 0));
INSERT INTO account VALUES ('Ada', 100), ('Bo', 0);
BEGIN;
UPDATE account SET balance = balance - 30 WHERE name = 'Ada';
UPDATE account SET balance = balance + 30 WHERE name = 'Bo';
COMMIT;
```

Leave the shell with `\q` or stop the process with `kill -9`. Start the same shell again and check the balances:

```sql
SELECT * FROM account ORDER BY name;
```

Ada has 70 and Bo has 30. If you stop before `COMMIT` on a fresh database, the balances stay at 100 and 0.
LemmaDB runs on Linux and Mac as one file of less than 2 MB, without a single dependency.

[![The engine writes four commits to its log. The log is cut at each byte in turn, and after every cut the two balances add up to what was committed.](docs/crash.gif)](https://lemmadb.com)

This is the engine itself, cut off at one point of its log after another. You can
[drag it yourself](https://lemmadb.com), or [run SQL against the whole database](https://lemmadb.com/play), in a demo
that needs nothing but your browser.

> **Research preview.** Commits are saved to disk, but don't keep anything in it that you can't lose.
> The box in the name is the sign that ends a proof. It stays open until the Rattle compiler has
> accepted the code itself, which hasn't happened yet.

## PostgreSQL-compatible, as far as it goes

Leave the shell with `\q` before starting the server. Only one process can open the database at a time.
Connect with `psql` or with the driver that your program uses for PostgreSQL:

```sh
docker compose up -d                     # or: cargo run --release -- serve my-data
psql postgresql://postgres@127.0.0.1:5432/lemmadb
```

| | |
|---|---|
| **Works** | `CREATE TABLE` and `CREATE INDEX`, `SELECT`, `INSERT`, `UPDATE`, `DELETE`, transactions, unique and multi-column indexes, primary keys, `CHECK`, identity columns, inner, cross and left joins, `GROUP BY`, `HAVING`, `RETURNING` and `ON CONFLICT` |
| **Types** | `boolean`, `smallint`, `integer`, `bigint`, `double precision`, `text`, `varchar`, `bytea`, `uuid`, `date`, `timestamp`, `timestamptz` |
| **Isolation** | `READ COMMITTED` and `REPEATABLE READ` |
| **Not yet** | `ALTER TABLE`, foreign keys, subqueries, `WITH`, `UNION`, window functions, `numeric`, `json`, savepoints, `SERIALIZABLE`, `pg_catalog` (so `\d` in `psql` and most ORMs' schema tools), passwords and TLS |

Error codes and messages follow PostgreSQL 18, and what isn't supported is refused by name.
It is not a drop-in replacement for PostgreSQL.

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

Two more theorems there, `crash` and `cut`, are about a log that ends too early. What comes back is what was
committed at some moment before, and never half a commit. In a file zeros can stand where the end is missing, and
then a checksum has to show it. None of the three says anything about the disk.

The code is Rust with a contract on each function. This one, from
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

The theorems are about `specs.visible`. The `ensures` line says that the code computes the same thing.
Having the compiler prove every such line is the work ahead.

## The engine in numbers

![Lines of Rattle, lines of statements and proofs, and planted bugs for each part of the engine](docs/parts.svg)

A planted bug is a small mistake with a name, such as `last-table-entry-left-zero`. The tests get a copy of
the engine with that mistake in it, to find out whether they notice.

The proof checker accepts every file of statements and proofs, from an empty cache.
[This is the recorded run, with its time.](proofs/README.md#what-was-run) Nothing in them is assumed, apart
from the checker's own arithmetic on numbers and strings. Another 2,842 lines, the loop invariants and the
answers to the compiler's own questions, aren't counted here: only the Rattle compiler can check those.

## What is proved, and what isn't

| | What it means | What it covers |
|---|---|---|
| ■ **Proved code** | The Rattle compiler accepted a function against its contract. | Nothing yet |
| □ **Proved design** | The proof checker accepted a theorem about the definitions. The code isn't covered. | Recovery, snapshots, index scans, query plans, key order, deadlocks, cleanup |
| **Tested** | Random tests, planted bugs, crashes, and answers compared with PostgreSQL. | The engine's code, and the SQL, the files and the protocol around it |
| **Trusted** | Taken as given. | Rattle and its checker, the Rust around the engine, the operating system, the processor, the disk |

[proofs/README.md](proofs/README.md) has every claim, with its exact condition and the theorems and tests behind it.

Isolation is READ COMMITTED or REPEATABLE READ. The second is snapshot isolation, as in PostgreSQL,
so write skew is possible. There is no SERIALIZABLE.

## Why a database, and why so small

- **An agent can read all of it.** The engine fits in one conversation, so a coding agent can see every place
  that a change touches. So can you.
- **The agent doesn't get to judge its own work.** The proof checker does, within a minute or two, and it
  can't be talked round.
- **It goes anywhere.** Calls go in and log bytes come out. The engine opens no file, starts no thread and
  reads no clock. Compiled for the browser it is [the figure on lemmadb.com](https://lemmadb.com).

LemmaDB isn't the only database in Rattle. [rattleDB](https://github.com/Dampish0/rattledb) speaks PostgreSQL's protocol
too and takes far more of its SQL, and its whole program is proved memory safe.
[QEDB](https://github.com/relationalproof/qedb), [RattleSQL](https://github.com/RattleSQL/RattleSQL) and
[JomoDB_rattle](https://github.com/ryogrid/JomoDB_rattle) have proofs about the code of an SQL engine, a reader for SQLite's
files and a key-value store. So their authors say, and we haven't checked it. LemmaDB is the small one that you can
read, and its theorems are about what a transaction sees and what a crash leaves behind.

## Where things are

```mermaid
flowchart LR
  rt["engine/**/*.rt<br/>the engine, in Rattle"] -- "today: contracts taken out" --> rs["crates/lemmadb-core<br/>generated Rust"]
  antt["engine/**/*.antt<br/>statements and proofs"] -- checked by AnTT --> ok["□ proved design"]
  rt -. "next: the Rattle compiler" .-> full["■ proved code"]
  antt -.-> full
  rs --> rust["crates/lemmadb<br/>SQL, files and network, in plain Rust"]
  rust --> run["lemmadb<br/>one native program"]
```

- [`engine/`](engine) is LemmaDB. Everything in it that matters is Rattle. Start with [DESIGN.md](engine/DESIGN.md).
- `crates/lemmadb-core` is a copy of the engine that a script writes, so that `cargo` can build it on any
  machine. The Rattle compiler makes programs for x86-64 Linux only. Nobody edits this copy.
- `crates/lemmadb` is the ordinary Rust that a proof doesn't reach: SQL text, files and the network. It is kept as
  small as it can be, and tested against PostgreSQL 18.
- `site/` is [lemmadb.com](https://lemmadb.com).

## What comes next

[ROADMAP.md](ROADMAP.md) has the whole list, and [PROMPTS.md](PROMPTS.md) has ten pieces of it that an agent can start on
today. First come these three:

1. More of PostgreSQL's SQL, and version 0.1.
2. The Rattle compiler's verdict on each part, smallest first, with its log published here.
3. Benchmarks against PostgreSQL and SQLite at the same durability, including the ones we lose.

[docs/run.md](docs/run.md) has every way to run it, the engine alone too, and
[how to check the theorems yourself](docs/run.md#check-the-theorems).

## Prove us wrong

Make it lose a committed row, or plant a bug that our tests miss. [CONTRIBUTING.md](CONTRIBUTING.md) says how, and you
don't need to know how to write proofs.

Apache-2.0. Rattle is an unmaintained research preview from Anthropic. LemmaDB is an independent project and
isn't affiliated with Anthropic or PostgreSQL. Write to hello@lemmadb.com.
