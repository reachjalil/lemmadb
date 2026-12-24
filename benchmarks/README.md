# Benchmarks

LemmaDB beside PostgreSQL 18 and SQLite, on one machine and with the same promise: when a commit
returns, it is on the disk. One command measures everything and takes a few minutes.

```sh
python3 benchmarks/run.py --bin /usr/lib/postgresql/18/bin
```

It needs Rust, Python 3, a C compiler (for SQLite) and PostgreSQL 18 with its `pgbench`. `--bin` is the
folder of PostgreSQL's programs, and can be left out in the usual places. The databases are made in the
temporary folder, which has to be on the disk that you want to measure: `TMPDIR` names another one. The results
go to `benchmarks/results`, in one file for each run, and are printed as tables. If the name of a file ends in
`-after-0.2.0`, it is about commits after that version, and lemmadb.com keeps the numbers of the version itself.

> **PostgreSQL does far more than LemmaDB, and so does SQLite.** They keep more data than memory holds, plan
> any query, change tables that are in use, and have decades of work against rare failures in them. LemmaDB is a
> research preview with a small part of SQL. These numbers say what that small part costs. They don't say that
> one can take the place of the other.

## The same durability

| | What it is set to |
|---|---|
| LemmaDB | It has no setting. Each commit is written and flushed before it returns: `fdatasync` on Linux, `F_FULLFSYNC` on a Mac. |
| PostgreSQL | `fsync = on`, `synchronous_commit = on`, and on a Mac `wal_sync_method = fsync_writethrough`. The rest is as `initdb` leaves it. |
| SQLite | `journal_mode = WAL`, `synchronous = FULL`, and on a Mac `fullfsync = on`. On Linux it is compiled with `HAVE_FDATASYNC`, so that it flushes with the same call as the others. The rest is as Rust's package `rusqlite` builds it. |

Without those settings a Mac's `fsync` leaves the bytes in the memory of the disk, where a power cut loses
them. That is many times faster, and it is another promise.

## Speed

Each kind of work runs in two ways:

- **`server`**: `pgbench`, which comes with PostgreSQL, does the work over PostgreSQL's protocol, with the
  scripts in [`scripts`](scripts). LemmaDB and PostgreSQL get the same bytes from the same program.
- **`library`**: a small Rust program has the database inside it, and nothing goes over a network. There is
  one with LemmaDB and one with SQLite, and [`library/src/lib.rs`](library/src/lib.rs) is what they share.

There are 100,000 accounts, each with a number, an owner and a balance. Both columns that the work looks
rows up by have an index.

| Work | What one piece is |
|---|---|
| `insert` | One new row, and its commit |
| `read` | One account by its number |
| `transfer` | `BEGIN`, two updates of one account each, and `COMMIT` |
| `first-ten` | The first ten accounts in the order of their owners |

One client does this alone, and then 16 clients do it at once, each as fast as it can. SQLite is made for one
writer at a time: with 16, each waits for the flush of the one before, and in pauses, since it tries again after
1 ms, then after 2, 5, and up to 100. PostgreSQL and LemmaDB let commits share a flush. The databases take turns for several rounds, so that a busy minute of the machine doesn't hit
only one of them. No two of them ever work at the same time.

**What the timer includes.** For the server, from the first statement of a piece until its last answer is
back, with TCP between two programs on one machine. A transfer is four messages there and back. For the
library, from the call until it returns with all rows read. Each client prepares its statements once: with the
library before the clock starts, and with `pgbench` as part of its first piece.

| Field | What it means |
|---|---|
| `per_second` | How many pieces all clients did together each second, on average over the rounds |
| `per_second_by_round` | The same for each round. If these are far apart, the machine was busy with other things. The web site shows the middle one, since a single slow round changes the average a lot. |
| `median_us` | Half of the pieces were done within this many microseconds |
| `p95_us`, `p99_us` | 95 and 99 of 100 were |
| `count`, `failures` | How many pieces were done, and how many ended with an error |
| `times` | All times, as pairs of a time and how often it came up. Times are in steps of at most 1/64, so the percentiles are that exact. |

After each kind of work the program counts the rows and adds up the balances. If an insert is missing, or
money came or went, there is no result.

## Which build of LemmaDB this is

LemmaDB here uses the C library of the machine, glibc. `cargo install` and `cargo build` on an ordinary Linux make the same
program, and so the files for Linux whose names end in `gnu` are built. Those whose names end in `musl`, and the container,
have the C library musl in them instead, so that
they need nothing on the computer. Its `malloc` gives memory to one thread at a time, and that costs a lot if many clients
ask at once. The measurements didn't say so until December 24.

On that day [three of GitHub's machines](https://github.com/reachjalil/lemmadb/actions/runs/51475392475) ran both builds of
one commit in turns. This is how much the server built with musl did in a second, as a share of what the other one did:

| Work | 1 client | 16 clients |
|---|--:|--:|
| `insert` | 0.91 to 0.98 | 0.56 to 0.85 |
| `read` | 0.84 to 0.93 | 0.22 to 0.36 |
| `transfer` | 0.85 to 0.93 | 0.55 to 0.68 |
| `first-ten` | 0.69 to 0.82 | 0.08 to 0.13 |

GitHub's workflow measures the build with musl too from now on. Its numbers are under `other_builds` in the file of a result.
`--also NAME=PATH` does that for any other build of the program.

## The other numbers

| Field | What it means |
|---|---|
| `new_seconds` | From nothing to a database that has stored a row and read it back. For a server this has the start of its program in it, and for PostgreSQL `initdb` too. |
| `open_seconds` | After the program was killed: from the start until it has counted the 100,000 rows. PostgreSQL is stopped with `immediate`, which is the same to its data. |
| `open_after_work_seconds` | The same after all rounds, when there are more rows and many of them have changed. LemmaDB then also reads each change that is still in its log. The first published result doesn't have this field yet. |
| `memory_new_bytes` | What the program takes with an empty database. For PostgreSQL that is all its processes, and what they share counts once. On Linux this is `Pss`, on a Mac what `footprint` says. |
| `memory_filled_bytes` | The same once it has the 100,000 rows |
| `server_bytes` | The size of the program, without what only a debugger reads. PostgreSQL's also needs libraries and a folder of files that aren't counted here. |
| `library_bytes` | The size of the small program with the database inside |
| `code_lines` | Lines of source without comments, empty lines, imports and tests. The first published result has the imports in it, and the engine's test shell. PostgreSQL's source doesn't come with it, so it isn't counted. |
| `flush_us` | How long the disk takes to add 100 bytes to a file and flush them, with no database at all. LemmaDB's log did this when the first result was measured. |
| `flush_within_us` | The same inside a file that has its full length already, so that the file system has no new length to store. PostgreSQL's log does this, and LemmaDB's does it now too, unless it needs more room. The first published result doesn't have this field yet. |
| `load` | How many programs wanted to run, on average over the last 1, 5 and 15 minutes, before and after. If the first number is more than a quarter of the cores before it begins, the run is only a rehearsal. |

## Where LemmaDB loses

- **Everything is in memory.** A database has to fit, and its rows take more room there than in a file. The
  others keep in memory only what they use.
- **It reads its whole log to open.** That takes longer the more there is, and rows that have changed count each
  time until LemmaDB writes a shorter log. PostgreSQL reads what was written since its last checkpoint.
- **One statement at a time writes.** Statements that only read share the engine and run side by side, but one that
  writes has it alone. So a write waits for the queries that are under way, and a query that begins later waits until one
  such write has had its turn. PostgreSQL's readers and writers don't wait for each other. [`beside.py`](beside.py)
  measures that, and [two of GitHub's machines](https://github.com/reachjalil/lemmadb/actions/runs/51414492591) ran it on
  December 23:
  - One client changed one account after the other, and another one grouped all 100,000 accounts again and again.
    LemmaDB made 31 and 45 changes in a second. Half of them took 32 and 21 ms or more, which is as long as one such
    query. PostgreSQL made 4,947 and 5,718, and half of them took 0.2 ms at most. That query alone also ran three times
    as often in PostgreSQL.
  - 16 clients changed one account after the other, and another 16 read one after the other. LemmaDB made 13,894 and
    22,053 changes in a second, and PostgreSQL 13,595 and 24,200. But LemmaDB did 15,313 and 20,935 reads beside them,
    and PostgreSQL 33,134 and 85,222.

  Up to version 0.2.0 a query had the engine alone as well. There 16 clients of the server read 2.2 times as much as
  one client, and inside one program 16 threads read half as much as one. In the
  [first result after that version](results/2026-12-23-github-linux-x86-64-after-0.2.0.json) it is 4.1 and 2.7 times.
  With PostgreSQL it is 4 times in both.
- **Some answers wait for a commit of others that is still on its way to the disk.** A query outside a transaction
  shows what the disk has already, so it waits for nothing. But a transaction that has written sees the newest state.
  If the rows of an answer aren't on the disk yet, the answer waits for that flush, also if the transaction has
  changed them itself. PostgreSQL shows a commit to others only once it is there. Up to version 0.2.0 every
  statement waited for the commits before it, so both updates of a transfer could wait for a flush, and then its
  `COMMIT` for another.
- **Its log grew with each commit** when the first result was measured, and the file system had to write down the new
  length too. PostgreSQL writes into files that it made beforehand, and SQLite goes back to the beginning of its log
  once all of it is in the database's file. How much that is depends on the machine: compare `flush_us` with
  `flush_within_us`. LemmaDB makes room for 64 KiB at a time now, and did so in all later results.

## What isn't compared

- **More data than memory.** LemmaDB can't do that.
- **Large queries.** PostgreSQL picks the best of many plans, and LemmaDB knows a few.
- **PostgreSQL as a library, or SQLite as a server.** Neither is made for that.
- **Tuned databases.** Both would be faster at some of this with other settings, and nobody here has looked for them.
- **A network.** Between two machines it would take most of the time, and hide the difference.
- **Other machines.** Compare only numbers from the same file. How long a commit takes depends more on the disk
  than on the database.

The runs that count are made by a GitHub Actions machine. It is a virtual one with neighbours, so look at the
rounds before you trust a small difference.
