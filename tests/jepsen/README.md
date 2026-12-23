# Jepsen's list-append test

[Jepsen](https://github.com/jepsen-io/jepsen) looks for databases that break the promises of their isolation levels.
Many clients send random transactions at the same time, and every answer is written down. Then its checker,
[Elle](https://github.com/jepsen-io/elle), looks for answers that can't all be true.

Here that happens to one LemmaDB server. Each transaction reads lists and appends numbers to them, through
PostgreSQL's driver for Java.

We run the open-source test ourselves. The people who make Jepsen haven't tested LemmaDB, and this is no certificate.

## Run it

You need Java 21, [Leiningen](https://leiningen.org), Rust and Python 3.10 or later. The first run downloads Jepsen.

```sh
python3 tests/jepsen/run.py
```

That builds LemmaDB and makes four runs of a minute, each on a new database. `--help` lists the options for load and
length. Check the test itself on PostgreSQL 18, where all four runs should be valid too:

```sh
python3 tests/jepsen/run.py --postgres
```

The next command has to fail. `REPEATABLE READ` allows write skew, and here Elle is told to forbid it. So the checker can
find a problem.

```sh
python3 tests/jepsen/run.py --postgres --levels repeatable-read --writes upsert --expect strict-serializable
```

This one plants a bug from a `faults.json` of the engine in a copy of LemmaDB, and succeeds only if a run notices it:

```sh
python3 tests/jepsen/run.py --levels repeatable-read --mistake 'a repeatable read looks again for each statement'
```

Histories, results and logs are in the folder `target` beside this file. The [workflow](../../.github/workflows/jepsen.yml)
makes all of these runs on GitHub's machines, with more bugs.

## What has to hold

| Isolation level | Elle's model | Write skew |
|---|---|---|
| `READ COMMITTED` | `strong-read-committed` | Allowed |
| `REPEATABLE READ` | `strong-snapshot-isolation` | Allowed, as in PostgreSQL |
| `SERIALIZABLE` | None. LemmaDB doesn't have it, and has to refuse it | |

A second checker, `rules`, looks at each read at both levels:

- It shows every append that some client knew was committed before the reading transaction began.
- It shows only numbers that somebody appended, each of them once.
- If the transaction appended to that list before, the read ends with what it appended.

At the end, one client reads every list, so an append that got lost after its `COMMIT` was answered shows up there.

`refusals` lists the errors that clients got. An upsert may be refused only with `40001` or `40P01`, as in PostgreSQL. A plain
`INSERT` may also get `23505`, since another client can add the same list first.

Don't loosen this table to get a pass. If a run fails, look at the transactions that it names, and then correct LemmaDB
or show why the checker is wrong.

## What it leaves out

- **Crashes.** The server keeps running. [Other tests](../../crates/lemmadb/tests/crash.rs) kill it, and
  [`power.py`](../power.py) cuts the power in a model of the disk.
- **Savepoints.** Jepsen can put one around each `INSERT`. LemmaDB doesn't have them yet, so that part is switched off,
  on PostgreSQL too.
- **Proof.** A valid run found no problem in the histories that it made. It says nothing about others.
