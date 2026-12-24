---
name: find-a-difference
description: Find SQL that LemmaDB answers unlike PostgreSQL 18, reduce it to the smallest script and one test, and settle it. For bug reports and for checking a new feature.
---

# Find a difference

PostgreSQL decides what is right. LemmaDB gives the same answer, or the same error, or refuses with SQLSTATE 0A000 and
the name of what is missing. Everything else is a difference, and a wrong answer is worse than any refusal.

You need the programs of PostgreSQL 18, which `./check postgres` looks for and says how to get. Each script here
starts its own server in a temporary folder and stops it.

1. **Let the machine look.** This asks both databases the same random questions, in one session and in several that
   get in each other's way, and kills LemmaDB now and then:

```sh
cargo build
python3 tests/random_sql.py --program target/debug/lemmadb --seconds 60
python3 tests/random_sql.py --program target/debug/lemmadb --seed 71 --rounds 1        # that round again
```

   At the first difference it takes away every statement that isn't needed for it, and prints what is left. Without
   `--program` it builds the program as it is released, which takes much longer.

2. **Or look for yourself**, where the random questions don't go. `tests/random_statements.py` shows what they cover.
   Good places are NULL, empty tables and texts, the ends of each number type, a literal without a type, a text that is
   almost a date, an error in the middle of a transaction, names in quotes, and two things that work alone, used together.
   If you teach these questions something new, run `random_sql.py --self` first. It asks two PostgreSQLs, one of which has
   to plan its queries otherwise. If they differ, the question has several right answers, such as rows without an order.
3. **Reduce it** by hand if you found it yourself: take away statements, columns and rows as long as it still differs. The
   two commands of step 4 ask both, also about a script of a new name there that you throw away in the end.
4. **Make it a test.** Put the script into the file of `tests/sql/` that it belongs to, with a comment that says what
   is easy to get wrong. PostgreSQL writes the answer, and never you:

```sh
python3 tests/compare.py null --postgres                         # writes tests/sql/null.out
git diff tests/sql/null.out                                      # did you expect that? If not, read PostgreSQL's pages
python3 tests/compare.py null --program target/debug/lemmadb     # shows the difference, until you have settled it
```

5. **Settle it.** Find the place with the map in [AGENTS.md](../../AGENTS.md#where-things-are). Correct it there, or
   refuse it with `Error::unsupported`, if the right way is more work than you have.
6. If LemmaDB answers otherwise on purpose, the script goes into `tests/differences.sql` with the reason instead, and
   `compare.py differences --accept` writes our side.
7. `./check && ./check postgres`, and run the random questions again for longer than it took to find this one.

## Example: a key that is about to be free

`random_sql.py` found this in the first version of `INSERT` within three seconds:

```text
Seed 1 gives different answers. The smallest script that still does:
    CREATE TABLE t (id int PRIMARY KEY, v int NOT NULL, u int UNIQUE);
    INSERT INTO t VALUES (1, 10, 1), (2, 20, 2), (3, 30, 3), (4, 40, NULL);
    B: BEGIN;
    B: DELETE FROM t WHERE id = 3;
    A: INSERT INTO t VALUES (3, 1, NULL);
PostgreSQL lets A wait
LemmaDB says to it
    ERROR 23505  duplicate key value violates unique constraint "t_pkey"
```

B may still commit, and then the key is free. `sql/run.rs` had looked for the key itself, and A still sees the old row.
Only the engine knows about B, so now it decides, and the look before the write only finds the name for the error.
