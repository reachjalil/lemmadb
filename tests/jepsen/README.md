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

At the end, one client reads every list, so an append that got lost after its `COMMIT` was answered shows up there. A run
that ends without these reads counts as undecided.

`refusals` lists the errors that clients got. An upsert may be refused only with `40001` or `40P01`, as in PostgreSQL. A plain
`INSERT` may also get `23505`, since another client can add the same list first.

Don't loosen this table to get a pass. If a run fails, look at the transactions that it names, and then correct LemmaDB
or show why the checker is wrong.

## Results

GitHub's machines made [these runs](https://github.com/reachjalil/lemmadb/actions/runs/51401196766) on 23 December 2026, from commit
[`b63b34b`](https://github.com/reachjalil/lemmadb/commit/b63b34bb). Each took three minutes, and every list was read at the end.

| Runs | What the checkers said | Files |
|---|---|---|
| LemmaDB | Valid in 4 of 4, with 122,179 committed transactions | [`lemmadb.json`](results/lemmadb.json), and [every answer](results/lemmadb-histories.tar.xz) |
| PostgreSQL 18.7 | Valid in 3 of 4. No answer for a plain `INSERT` at `READ COMMITTED`, because Elle ran out of time | [`postgresql.json`](results/postgresql.json) |
| PostgreSQL, write skew forbidden | Found it in 2 of 2, as it has to | [`postgresql-write-skew.json`](results/postgresql-write-skew.json) |
| Planted: a repeatable read looks again for each statement | Noticed in 2 of 2 | [`mistake-snapshot.json`](results/mistake-snapshot.json) |
| Planted: a rollback counts as a commit | Noticed in 4 of 4 | [`mistake-rollback.json`](results/mistake-rollback.json) |
| Planted: the last updater wins | Noticed in 1 of 4, a plain `INSERT` at `REPEATABLE READ` | [`mistake-lost-update.json`](results/mistake-lost-update.json) |

GitHub marks the set as failed because of the run on PostgreSQL without an answer. The counts of transactions don't
compare the speed of the two databases.

[A newer set](https://github.com/reachjalil/lemmadb/actions/runs/51426614862) is from commit
[`7b4ac66`](https://github.com/reachjalil/lemmadb/commit/7b4ac668), the first one here with reads that run side by side.
Version 0.2.0 doesn't have that. LemmaDB was valid in 4 of 4 again, with 124,707 committed transactions, and every list was
read at the end. Elle finished only one of the four runs on PostgreSQL, which is valid. The first two planted bugs were
noticed as above. The third has no result, because GitHub stopped its runs after an hour.

Four sets came before the one in the table, and LemmaDB was valid in all four runs of each. **They lack the reads of every
list at the end.** That was a mistake in the test, and we published the fourth set before we noticed. Those runs would have missed an append
that got lost after the last read of its list. The first three also differ in how long Elle may search, and in its memory.

| Set | Limits | Runs without an answer |
|---|---|---|
| [First](https://github.com/reachjalil/lemmadb/actions/runs/51278750612) | 1 second | PostgreSQL, one at `READ COMMITTED` |
| [Second](https://github.com/reachjalil/lemmadb/actions/runs/51282749227) | 2 minutes, 2 GB | One with a planted bug, and all four with another, since GitHub stopped them after an hour. PostgreSQL was [valid in 4 of 4](results/postgresql-two-minutes.json) |
| [Third](https://github.com/reachjalil/lemmadb/actions/runs/51287114469) | 2 minutes, 8 GB | PostgreSQL, both at `READ COMMITTED`, and one with a planted bug |
| [Fourth](https://github.com/reachjalil/lemmadb/actions/runs/51292647852) | As in the runs above | PostgreSQL, both at `READ COMMITTED` |

## What it leaves out

- **Crashes.** The server keeps running. [Other tests](../../crates/lemmadb/tests/crash.rs) kill it, and
  [`power.py`](../power.py) cuts the power in a model of the disk.
- **Savepoints.** Jepsen can put one around each `INSERT`. LemmaDB had none at the time of these runs, so that part is
  switched off, on PostgreSQL too.
- **Proof.** A valid run found no problem in the histories that it made. It says nothing about others.
