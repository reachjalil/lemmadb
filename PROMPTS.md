# Ten prompts

Each of these is a real gap in LemmaDB, cut to a size that a coding agent can finish. Start your agent at the
top of this repository and paste one. [AGENTS.md](AGENTS.md) tells it how the work goes here, and
[skills/](skills) shows the steps.

What makes them hard is written down, since an agent that doesn't know it gives an answer that looks right.
You answer for what you send, so read the change before you do. [CONTRIBUTING.md](CONTRIBUTING.md) says how it
is judged, and an issue first saves two people from doing the same.

| | Gap | Where the work is |
|---|---|---|
| [1](#1-json) | The type `json` | SQL |
| [2](#2-interval) | The type `interval` | SQL |
| [3](#3-numeric) | Exact decimal numbers | SQL |
| [4](#4-add-column) | `ALTER TABLE .. ADD COLUMN` | SQL and storage |
| [5](#5-subqueries) | `EXISTS` and `IN` with a query | SQL |
| [6](#6-copy) | `COPY` | SQL and protocol |
| [7](#7-passwords) | Passwords | Protocol |
| [8](#8-for-update) | `SELECT .. FOR UPDATE` | Engine, with a theorem |
| [9](#9-max-through-an-index) | `max(a)` without reading the table | SQL, with a theorem |
| [10](#10-savepoints) | `SAVEPOINT` | Engine, with a theorem |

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
microseconds behind it. Then ORDER BY is right. Compare only the number for = and <, and refuse what needs
equal values to be one: a key, an index, DISTINCT and GROUP BY. Months go first when they are added, and
'2024-01-31' plus one month is the last of February.

Done means: now() - interval '1 day 02:03' works, text goes in and out as with IntervalStyle postgres, the
binary format is PostgreSQL's 16 bytes, and tests/sql/interval.sql has PostgreSQL's own answers, with
negative parts, months of different lengths and the refusals. ./check and ./check postgres pass.
```

## 3. numeric

```text
Read AGENTS.md and skills/add-a-type/SKILL.md. Add numeric(p, s) to LemmaDB for p up to 18, and make a
literal with a point a numeric, as in PostgreSQL. Today 0.1 is refused, unless a double precision is beside it.

What is hard: 1.0 = 1.00 is true and the two print differently. In a column that is no problem, since its type
says how many digits are behind the point: keep an integer that is 10^s times as large, which sorts right.
Refuse numeric without p and s as the type of a column, and p above 18. In an expression each value has its
own number of digits and has to carry it: + and - keep the larger one, * adds them, so 1.10 * 2.0 is 2.200,
and / has a rule of its own, select_div_scale in PostgreSQL's numeric.c, by which 1.0 / 3 has 20 digits. So 64
bits aren't enough in the middle of an expression. Never go through a double.

Done means: 0.1 + 0.2 gives 0.3, sum and avg of integers have PostgreSQL's type and digits, a half is rounded
away from zero, too many digits give 22003, and what is no longer a difference has moved from
tests/differences.sql to tests/sql/numeric.sql. ./check and ./check postgres pass.
```

## 4. ADD COLUMN

```text
Read AGENTS.md and skills/add-a-statement/SKILL.md. Add ALTER TABLE t ADD COLUMN [IF NOT EXISTS] to LemmaDB,
with DEFAULT, NOT NULL and CHECK. Refuse every other ALTER by its name, as now.

What is hard: a table of the engine has a fixed number of columns, and creating one commits at once. So the
rows go into a new table of the engine that is one column wider, with their indexes, and the catalog changes
over to it. A crash at any moment has to leave the old table or the new one, and nothing half done. Look at
how CREATE TABLE and VACUUM solve the same problem before you invent something. Other sessions may be in the
middle of a transaction that uses the table. Don't change the engine.

Done means: PostgreSQL's errors for a name that is taken (42701) and for NOT NULL without a DEFAULT on a
table with rows (23502), a crash test that kills the program during the statement and finds one of the two
tables, and tests/sql/alter_table.sql with PostgreSQL's own answers. ./check and ./check postgres pass.
```

## 5. Subqueries

```text
Read AGENTS.md. Add EXISTS (SELECT ..), x IN (SELECT ..), x NOT IN (SELECT ..) and a query as a value,
(SELECT max(a) FROM t), to LemmaDB. Do only those that don't use a column of the query around them, and refuse
the others with an error that says so.

What is hard: NOT IN with a NULL among the rows is never true, which surprises people and has to be so. A
query as a value gives NULL for no row, and 21000 for two. The inner query has to see the same snapshot as
the outer one under READ COMMITTED, with another session committing in between. It runs once and not once for
each row, and not at all where PostgreSQL doesn't run it either. A name is looked up inside first and then
outside, and what is found only outside is the case to refuse.

Done means: these work in WHERE, in the select list, in HAVING, and in UPDATE and DELETE, with parameters
inside of them too. tests/sql/subqueries.sql has PostgreSQL's own answers, and tests/random_statements.py
makes such queries. ./check and ./check postgres pass.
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

Today a transaction is in the way of another only by what it has written, which `update` in
engine/lemma_core/src/lib.rt finds out. So the engine needs a call that locks a row by its id until the
transaction ends. It waits and finds a deadlock as `update` does.

What is hard: a lock is no change. It isn't in the log, and after it another transaction under REPEATABLE READ may
still change the row without a 40001, so writing the same values again isn't the way. After a wait under READ
COMMITTED the condition is looked at again on the row as it is then, and LIMIT counts only rows that were locked.
Under REPEATABLE READ a row that was changed since the snapshot gives 40001.

Done means: a theorem says that a lock changes no row that any transaction sees. A planted bug that keeps the lock
after ROLLBACK is caught, tests/random_schedules.py uses it, and tests/sql/for_update.sql has PostgreSQL's own
answers, with 55P03 for NOWAIT and the refusals with DISTINCT, GROUP BY and aggregates. ./check, ./check engine,
./check bugs lemma_core, ./check proofs and ./check postgres pass.
```

## 9. max through an index

```text
Read AGENTS.md and skills/state-a-theorem/SKILL.md. Let LemmaDB answer SELECT max(a) FROM t, and min(a), from an
index on a. Today `total` in crates/lemmadb/src/sql/select.rs gives every row to `min_max` of
engine/lemma_exec, and EXPLAIN shows a Seq Scan.

The greatest value is in the first row of ORDER BY a DESC LIMIT 1 WHERE a IS NOT NULL, and `query` in
engine/lemma_core/src/plan.rt reads only the end of an index for that. So the engine's code can stay as it is, and
what is missing is the theorem that both are the same, and its use in SQL.

What is hard: the WHERE of the query stays and gets one more condition. min and max together are two such
queries, and both have to see the same snapshot. With no row left the answer is NULL and not no row. Do it only if
each aggregate is a min or max of a plain column of one table, without GROUP BY, since count(*) beside them has to
read everything anyway. A condition that can give an error has to give the same one as before.

Done means: a theorem in engine/lemma_exec/specs/Lemmas/Totals.antt says it about `min_max` and `sort_by`, for
every list of rows, and a claim in proofs/claims.json rests on it. EXPLAIN names the index,
tests/random_statements.py makes such queries, and tests/sql/aggregates.sql has PostgreSQL's own answers for an
empty table, only NULLs, and rows that the same transaction has just changed. ./check, ./check proofs and
./check postgres pass.
```

## 10. Savepoints

```text
Read AGENTS.md, skills/change-the-engine/SKILL.md and skills/state-a-theorem/SKILL.md. Add SAVEPOINT,
ROLLBACK TO and RELEASE to LemmaDB, since several drivers and ORMs use them for nested transactions.

An open transaction keeps the list of its changes, `ops` in `Active` in engine/lemma_core/src/lib.rt, until
COMMIT writes them to the log. So a savepoint can be a length of that list, and going back to it undoes the
changes behind it in reverse. Nobody else has seen them.

What is hard: a row can be changed twice, before and after the savepoint. Ids that were given out stay given
out. Another session that waits for a row that was changed behind the savepoint goes on as soon as ROLLBACK TO
has run, and not only at the end of the transaction. An error behind a savepoint fails the transaction only
until ROLLBACK TO, while today the engine rolls a transaction back when it fails, so there is nothing left to
come back to. Names can repeat, and the last one counts.

Done means: a theorem says that going back gives the rows that the transaction saw at the savepoint, and that
no other transaction sees a difference. A planted bug that forgets the second change of a row is caught, the
random histories in tests/random_schedules.py use savepoints, and tests/sql/savepoints.sql has PostgreSQL's
own answers, with 25P01 outside of a transaction and 3B001 for a name that isn't there. ./check, ./check engine,
./check bugs lemma_core, ./check proofs and ./check postgres pass.
```
