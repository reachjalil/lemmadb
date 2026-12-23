# Ten prompts

Each of these is a real gap in LemmaDB, cut to a size that a coding agent can finish. Start your agent at the
top of this repository and paste one. [AGENTS.md](AGENTS.md) tells it how the work goes here, and
[skills/](skills) shows the steps.

What makes them hard is written down, since an agent that doesn't know it gives an answer that looks right.
You answer for what you send, so read the change before you do. [CONTRIBUTING.md](CONTRIBUTING.md) says how it
is judged, and an issue first saves two people from doing the same.

Somebody is at work on 2, 8 and 10 right now, so take another one.

| | Gap | Where the work is |
|---|---|---|
| [1](#1-json) | The type `json` | SQL |
| [2](#2-interval) | The type `interval` | SQL |
| [3](#3-an-index-on-any-numeric) | An index on a `numeric` without a scale | SQL |
| [4](#4-generated-columns) | `GENERATED ALWAYS AS (..) STORED` | SQL |
| [5](#5-update-from) | `UPDATE .. FROM` and `DELETE .. USING` | SQL |
| [6](#6-copy) | `COPY` | SQL and protocol |
| [7](#7-passwords) | Passwords | Protocol |
| [8](#8-for-update) | `SELECT .. FOR UPDATE` | SQL. The engine has the lock |
| [9](#9-like-through-an-index) | `LIKE 'ab%'` without reading the table | SQL, with a theorem |
| [10](#10-savepoints-in-sql) | `SAVEPOINT` | SQL. The engine has it |

## 1. json

```text
Read AGENTS.md and skills/add-a-type/SKILL.md. Add the type json to LemmaDB: text that is checked when it
comes in, and kept and printed exactly as it was written. Leave jsonb refused.

What is hard: PostgreSQL has no = and no order for json. So =, DISTINCT, GROUP BY, ORDER BY, a key and an
index on a json column are errors there, each with its own message, and have to be the same errors here.
LemmaDB would do them without complaint, since it compares any two texts. Ask PostgreSQL 18 for each message.
100,000 opening brackets give 54001 there, and must not run out of stack here.

Then add the operators -> and ->> with a name or a number on the right.

Done means: '{"a": [1, 2]}'::json -> 'a' ->> 1 gives 2, a wrong text gives 22P02 with PostgreSQL's DETAIL,
drivers get the oid 114 and can send and receive it in binary, and tests/sql/json.sql has all of this with
PostgreSQL's own answers. ./check and ./check postgres pass.
```

## 2. interval

```text
Read AGENTS.md and skills/add-a-type/SKILL.md. Add the type interval to LemmaDB, with + and - between it and
a date or a timestamp, and the interval that comes from subtracting two timestamps.

What is hard: PostgreSQL counts a month as 30 days when it compares, so '1 month' = '30 days' is true, and
still prints the two differently. A type here is kept as one value of the engine, which takes two values as
the same only if all of their bytes are. So keep a number to sort by in front, and months, days and
microseconds behind it. `Type::has_twins` and `Type::bare` in crates/lemmadb/src/sql/types.rs keep what is
behind out of each comparison, as they do for a numeric. Then ORDER BY, DISTINCT and GROUP BY are right, and
only a key and an index are refused. Months go first when they are added, and '2024-01-31' plus one month is
the last of February.

Done means: now() - interval '1 day 02:03' works, text goes in and out as with IntervalStyle postgres, the
binary format is PostgreSQL's 16 bytes, and tests/sql/interval.sql has PostgreSQL's own answers, with
negative parts, months of different lengths and the refusals. ./check and ./check postgres pass.
```

## 3. An index on any numeric

```text
Read AGENTS.md and skills/add-a-type/SKILL.md. Let a column of LemmaDB that is a numeric without a scale have an
index, a UNIQUE and a PRIMARY KEY. Today `check_scales` in crates/lemmadb/src/sql/define.rs refuses them, and a
numeric(20, 6) can have all three.

What is hard: 1.0 and 1.00 are equal and print differently. So both are kept as the same bytes with two more behind
them, which say how many digits to show, and `bare` in crates/lemmadb/src/sql/types.rs cuts those off before anything
is compared. The engine does its own comparing in an index, and there it looks at all bytes. So a UNIQUE would take
both, and a search for 1.0 would miss 1.00. The engine needs no change for this. A table can have a column more
that holds the bare value, and the index is on that one. Then no * shows it, no INSERT and no message names it, UPDATE
keeps it right, and VACUUM and a start still find it.

Done means: a PRIMARY KEY refuses 1.00 beside 1.0 with 23505 and PostgreSQL's DETAIL, ON CONFLICT finds the row,
ORDER BY with a LIMIT and a join use the index, a log from before is still read, and what is no longer a difference has
moved from tests/differences.sql to tests/sql/numeric.sql. ./check and ./check postgres pass.
```

## 4. Generated columns

```text
Read AGENTS.md and skills/add-a-statement/SKILL.md. Let a column of LemmaDB be made from the others of its row, as in
total numeric(12, 2) GENERATED ALWAYS AS (price * count) STORED, in CREATE TABLE and in ALTER TABLE .. ADD COLUMN.
Leave those that are not STORED refused.

What is hard: the value is worked out from the new row, after its defaults and before NOT NULL and CHECK, and again with
each UPDATE. An index can be on it, so ON CONFLICT and a duplicate go by the new value. INSERT and UPDATE take nothing but
DEFAULT for it. Its expression can use neither another such column nor what changes by itself, such as now(). A column
that it uses can't get another type, and takes it along only with DROP COLUMN .. CASCADE, while a new name has to reach
the expression.

Done means: PostgreSQL's errors 428C9, 42P17, 2BP01 and 0A000 with their DETAIL and HINT, a log from before is still
read, tests/sql/generated.sql has PostgreSQL's own answers, and tests/random_statements.py makes such columns. ./check
and ./check postgres pass.
```

## 5. UPDATE FROM

```text
Read AGENTS.md. Let UPDATE take its values from other tables in LemmaDB, as in UPDATE city SET people = c.people
FROM census AS c WHERE c.city = city.id, and let DELETE .. USING choose its rows in the same way. What can stand in
the FROM of a SELECT can stand there too.

What is hard: a row that goes with several others is changed once, and PostgreSQL doesn't say with which of them. So
no test may depend on that. The statement sees nothing of what it writes, so the join has to be done before the first
write, as `Stage` in crates/lemmadb/src/sql/subquery.rs does it for subqueries. If the statement has waited for a row
under READ COMMITTED, it looks at that row as it is then, and joins it once more with the others as they were when
the statement began. RETURNING can use the columns of all tables, and * gives those of the changed one first.

Done means: an index or a hash table finds the pairs, and EXPLAIN shows it. 100,000 rows that each get a value from
another table take less than twice as long as the join in a SELECT and an UPDATE without one together.
tests/random_statements.py and tests/random_schedules.py have such statements, and tests/sql/update_from.sql has
PostgreSQL's own answers, with 42712 for a name that is there twice. ./check and ./check postgres pass.
```

## 6. COPY

```text
Read AGENTS.md and skills/add-a-statement/SKILL.md. Add COPY t (columns) FROM STDIN and COPY t TO STDOUT to
LemmaDB in PostgreSQL's text format, so that psql's \copy works and a driver can load rows fast. Refuse the
CSV and binary formats, files on the server, and COPY of a query.

What is hard: during COPY FROM the client sends data and not statements, so crates/lemmadb/src/wire.rs gets
the messages CopyInResponse, CopyData, CopyDone and CopyFail, and the rows of one line can come in two of
them. An error in the middle has to undo all of it, and the rest of the data is read and dropped. Backslashes
have six meanings, \N is NULL and \. ends the data. Don't hold a whole COPY TO in memory twice.

Done means: PostgreSQL's errors for too many and too few columns (22P04) and for a wrong value, a round trip
of every type with odd values gives the same rows, a client that goes away in the middle leaves none, and a
test in crates/lemmadb/tests/ speaks the messages byte by byte. ./check and ./check postgres pass.
```

## 7. Passwords

```text
Read AGENTS.md. Add password authentication to LemmaDB's server: SCRAM-SHA-256, as PostgreSQL does it over
the messages AuthenticationSASL, SASLContinue and SASLFinal. The rules are RFC 5802 and RFC 7677.

What is hard: there are no dependencies here, so SHA-256, HMAC, PBKDF2 and base64 are yours to write, small
and clear, each with the test vectors of its RFC. A wrong user and a wrong password give the same answer,
28P01, after the same work. Compare secrets in a time that doesn't depend on them. The program reads the
password from a file that is named on the command line, never from an argument, and keeps only the salted
form in memory. Channel binding needs TLS, so don't offer it.

Done means: psql and the drivers in tests/ connect with the right password and are refused with a wrong one,
each message of the exchange can be cut short or damaged without a panic, and the server still listens only on
a loopback address, since without TLS everything else can be read on the way. SECURITY.md and
`lemmadb serve --help` say what this does and doesn't protect. ./check and ./check postgres pass.
```

## 8. FOR UPDATE

```text
Read AGENTS.md, skills/change-the-engine/SKILL.md and skills/state-a-theorem/SKILL.md. Add SELECT .. FOR UPDATE
to LemmaDB for a query of one table, with NOWAIT and SKIP LOCKED. Programs take work from a queue with it. Leave
FOR SHARE and the other two refused.

The engine can do it already: `lock` in engine/lemma_core/src/lib.rt locks a row by its id until the transaction
ends, waits and finds a deadlock as `update` does, and answers at once if `wait` is off. The theorems about it are
in engine/lemma_core/specs/Lemmas/Locked.antt. What is missing is in crates/lemmadb: the parser, the statement, and
the wait.

What is hard: after a wait under READ COMMITTED the condition is looked at again on the row as it is then, and LIMIT
counts only rows that were locked. Under REPEATABLE READ a row that was changed since the snapshot gives 40001.

Done means: a planted bug that keeps the lock after ROLLBACK is caught, tests/random_schedules.py uses it, and
tests/sql/for_update.sql has PostgreSQL's own answers, with 55P03 for NOWAIT and the refusals with DISTINCT,
GROUP BY and aggregates. ./check and ./check postgres pass.
```

## 9. LIKE through an index

```text
Read AGENTS.md and skills/state-a-theorem/SKILL.md. Let LemmaDB answer WHERE name LIKE 'ab%' from an index on name.
Today `pred` in crates/lemmadb/src/sql/select.rs has no words for LIKE that the engine knows, so every row is read, and
EXPLAIN shows a Seq Scan.

Texts are in the order of their bytes here. So those that begin with ab are the ones from 'ab' on and before 'ac', and
the engine finds such a range in an index already. Its code can stay as it is, and what is missing is the theorem that
this is the right range, and its use in SQL.

What is hard: the beginning ends at the first % or _, and behind a \ the next character means itself. With more behind
the beginning, as in 'ab%c', each row of the range is still asked for the whole pattern. The last byte and one more need
not be a text in UTF-8, but the engine only compares bytes. The pattern can be a parameter. NOT LIKE and ILIKE stay as
they are, and so does a pattern that has no beginning.

Done means: a theorem in engine/lemma_row/specs/Lemmas says that bytes are in this range exactly if they begin with the
given ones, for any bytes and any beginning but the empty one, and a claim in proofs/claims.json rests on it. EXPLAIN
names the index, tests/random_statements.py makes such patterns, and tests/sql/indexes.sql has PostgreSQL's own answers
for patterns with \, with _ and with characters of several bytes, and for NULL. ./check, ./check proofs and
./check postgres pass.
```

## 10. Savepoints in SQL

```text
Read AGENTS.md and engine/DESIGN.md. Add SAVEPOINT, ROLLBACK TO and RELEASE to LemmaDB's SQL, since several
drivers and ORMs use them for nested transactions.

The engine has them already, with theorems. `Db::mark` gives a number for this place in a transaction, and
`Db::undo_to` takes back every change after it, also after an error. What is missing is in crates/lemmadb: the
statements, the names and the session's state.

What is hard: an error behind a savepoint fails the transaction only until ROLLBACK TO. Tables and indexes that
were made behind the savepoint have to go too, and those that were dropped have to come back, since the engine
doesn't take those back. Another session that waits for a row that was changed behind the savepoint goes on as
soon as ROLLBACK TO has run, and not only at the end of the transaction. Names can repeat, and the last one
counts.

Done means: the random histories in tests/random_schedules.py use savepoints, and tests/sql/savepoints.sql has
PostgreSQL's own answers, with 25P01 outside of a transaction and 3B001 for a name that isn't there. A planted
bug that forgets a table made behind the savepoint is caught. ./check and ./check postgres pass.
```
