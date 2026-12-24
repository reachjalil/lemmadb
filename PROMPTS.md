# Ten prompts

Nine gaps of LemmaDB, each cut to a size that a coding agent can finish, and a search for a mistake that nobody knows
yet, which is good for a first evening. Start your agent at the top of this repository and paste one.
[AGENTS.md](AGENTS.md) tells it how the work goes here, and [skills/](skills) shows the steps.

What makes them hard is written down, since an agent that doesn't know it gives an answer that looks right.
You answer for what you send, so read the change before you do. [CONTRIBUTING.md](CONTRIBUTING.md) says how it
is judged, and an issue first saves two people from doing the same.

| | Gap | Where the work is |
|---|---|---|
| [1](#1-passwords) | Passwords | Protocol |
| [2](#2-like-through-an-index) | `LIKE 'ab%'` without reading the table | SQL, with a theorem |
| [3](#3-an-index-on-any-numeric) | An index on a `numeric` without a scale | SQL |
| [4](#4-generated-columns) | `GENERATED ALWAYS AS (..) STORED` | SQL |
| [5](#5-grouping-sets) | `ROLLUP`, `CUBE` and `GROUPING SETS` | SQL |
| [6](#6-merge) | `MERGE` | SQL |
| [7](#7-domains) | `CREATE DOMAIN` | SQL |
| [8](#8-range-types) | Range types, such as `daterange` | SQL |
| [9](#9-a-database-as-sql) | A database as a file of SQL, `lemmadb dump` | The program |
| [10](#10-find-a-wrong-answer) | A wrong answer that nobody knows yet | Tests |

## 1. Passwords

```text
Read AGENTS.md. Let LemmaDB's server ask for a password: SCRAM-SHA-256, as PostgreSQL does it over the messages
AuthenticationSASL, SASLContinue and SASLFinal. The rules are RFC 5802 and RFC 7677. Its place is `start` in
crates/lemmadb/src/wire.rs. SHA-256 is in sql/sums.rs and base64 in sql/text.rs. HMAC and PBKDF2 are yours to write,
since LemmaDB takes no dependencies. A file that is named on the command line has the names and passwords, and no
argument ever does. In memory only the salt, the StoredKey and the ServerKey of each stay.

What is hard: the password comes before everything else. `Hello::connect` opens a database, and its error for an unknown
name lists those that there are, so nobody may get that far without a password. The user is the one of the startup
message, since psql leaves the name inside of SCRAM empty. A user who isn't there and a wrong password look the same: the
same messages, a salt that stays the same for the same name, and 28P01. The proof is over the texts of the messages
exactly as they were sent, and the last message has to repeat the whole nonce and the c= of the first, or an old login
could be played again. Drivers send a password that isn't ASCII through SASLprep. Refuse such a one at the start, since
they could never log in with it. Before the login nobody may make the server take more than a short message or wait for
longer than now. Channel binding needs TLS, so don't offer it.

Done means: psql and the drivers in tests/drivers connect with the right password and are refused with a wrong one, and
without the file all is as before. The example in RFC 7677 is a test, and each message can be cut short or damaged
without a panic. The server still refuses an address that other machines reach, since without TLS all else can be read
on the way. SECURITY.md and `lemmadb serve --help` say what this protects and what not. ./check and ./check postgres pass.
```

## 2. LIKE through an index

```text
Read AGENTS.md and skills/state-a-theorem/SKILL.md. Let LemmaDB answer WHERE name LIKE 'ab%' from an index on name.
Today `pred` in crates/lemmadb/src/sql/select.rs has no words for LIKE that the engine knows, so every row is read, and
EXPLAIN shows a Seq Scan.

Texts are in the order of their bytes here. So those that begin with ab are the ones from 'ab' on and before 'ac', and
the engine finds such a range in an index already. Its code can stay as it is, and what is missing is the theorem that
this is the right range, and its use in SQL.

What is hard: whoever gets a `Pred` takes it for the whole condition, and asks no row again. That is right for 'ab%'. For
'ab%c' and 'ab_' the range only says which rows to read, and each of them is still asked for the whole pattern, also in an
OR, behind a NOT and with a LIMIT. The beginning ends at the first % or _, and behind a \ the next character means itself.
The pattern can be a parameter. The end of the range need not be a text in UTF-8, and a bytea that begins with nothing
but \xff has none. A character(4) is kept without the blanks at its end, so 'a %' would miss rows there: leave it out, as
well as NOT LIKE and ILIKE.

Done means: a theorem in engine/lemma_row/specs/Lemmas says that bytes are in this range exactly if they begin with the
given ones, for any bytes and any beginning but the empty one, and a claim in proofs/claims.json rests on it. EXPLAIN
names the index, tests/random_statements.py makes such patterns, and tests/sql/indexes.sql has PostgreSQL's own answers
for patterns with \, with _ and with characters of several bytes, and for NULL. ./check, ./check proofs and
./check postgres pass.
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
that holds the bare value, and the index is on that one. Then no *, no INSERT, no message and no table of sql/system.rs
shows it, UPDATE keeps it right, and VACUUM and a start still find it. An index on a table with rows has to write them
all again first. An interval, a bpchar, a jsonb and arrays of these are refused for the same reason. `bare` knows them
too, so they can come along.

Each release so far compares the columns of a table with its definition as it starts (`fits` in sql/check.rs). One column
too many is damage to it, and it refuses the whole database. So the definition needs a word that these releases can't
read. Then they refuse this one table by its name, as they should.

Done means: a PRIMARY KEY refuses 1.00 beside 1.0 with 23505 and PostgreSQL's DETAIL, which has the new value as it was
written. ON CONFLICT finds the row, ORDER BY with a LIMIT and a join use the index, a log from before is still read, and
what is no longer a difference has moved from tests/differences.sql to tests/sql/numeric.sql. ./check and
./check postgres pass.
```

## 4. Generated columns

```text
Read AGENTS.md and skills/add-a-statement/SKILL.md. Let a column of LemmaDB be made from the others of its row, as in
total numeric(12, 2) GENERATED ALWAYS AS (price * count) STORED, in CREATE TABLE and in ALTER TABLE .. ADD COLUMN.
Without the word STORED, PostgreSQL 18 makes one that is worked out when it is read. Leave that one refused by name, and
ALTER COLUMN .. SET EXPRESSION and DROP EXPRESSION too.

What is hard: the value is worked out from the new row, after its defaults and before NOT NULL and CHECK, and again with
each UPDATE. `new_row` in crates/lemmadb/src/sql/run.rs works out what SET says from the old row, so SET price = 2 would
leave the old total. `numbered` there gives a row its ids at the very end, and the total can use one. An index can be on
the column, so ON CONFLICT and a duplicate go by the new value, and DO UPDATE works it out once more. INSERT and UPDATE
take nothing but DEFAULT for it, not even with OVERRIDING. A column that it uses can't get another type, and takes it
along only with DROP COLUMN .. CASCADE, while a new name has to reach the expression.

The expression can use neither another such column nor what can change by itself: 42P17. That is more than now() and
random(). For a date a::text depends on a setting, as do concat() and date_trunc() of a timestamptz, and for an integer
it doesn't. Ask pg_proc.provolatile in PostgreSQL, for a cast from or to text that of the type's typinput and typoutput,
and for an operator that of its oprcode: a timestamptz + interval '1 day' is refused too.

Done means: PostgreSQL's errors 428C9, 42P17, 2BP01 and 0A000 with their DETAIL and HINT, pg_attribute and pg_attrdef
show the column as PostgreSQL's do, a log from before is still read, tests/sql/generated.sql has PostgreSQL's own answers,
and tests/random_statements.py makes such columns. ./check and ./check postgres pass.
```

## 5. Grouping sets

```text
Read AGENTS.md and skills/add-a-statement/SKILL.md. Let LemmaDB group in several ways at once: GROUP BY ROLLUP (a, b),
CUBE (a, b) and GROUPING SETS ((a, b), (a), ()), with () by itself, GROUP BY DISTINCT, and the function grouping(a, b).
Today `group` in crates/lemmadb/src/sql/parse.rs refuses them, and `Groups` in sql/select.rs has one list of keys.

What is hard: in the rows of a set, a key that isn't in it is NULL everywhere: in year + 1, in HAVING, in ORDER BY, and
for a column that is NOT NULL. But sum(year) still adds the values of the rows. The data can have NULLs too, and only
grouping() tells the two apart, with its first argument as the highest bit. () gives one row even if there is nothing to
group, and the other sets give none. Items beside each other multiply, so GROUP BY a, ROLLUP (a) gives each group twice,
and that is right. GROUPING SETS ((), ()) gives two rows, where `grouped` takes a short way to one if there are no keys.
ROLLUP (1) means the first column of the answer. A column that comes with a primary key needs that key in every set, or
it is 42803. count(DISTINCT x) of a total isn't the sum of its parts, so each set goes through the rows again. A CUBE of
12 columns is 4,096 sets: keep the rows only once, and call `limits.check()` between two sets.

Done means: PostgreSQL's errors 42803 for grouping() of something else, 54011 for a CUBE of 13 and 54001 for more than
4,096 sets, tests/sql/grouping_sets.sql has PostgreSQL's own answers, also for empty tables, 1.0 beside 1.00, FILTER and
two items, and tests/random_statements.py makes such groups. ./check and ./check postgres pass.
```

## 6. MERGE

```text
Read AGENTS.md and skills/add-a-statement/SKILL.md. Add MERGE INTO .. USING .. ON .. to LemmaDB, with WHEN MATCHED, NOT
MATCHED and NOT MATCHED BY SOURCE, each with AND and a condition, UPDATE, DELETE, INSERT and DO NOTHING, and with
RETURNING and merge_action(). Leave it refused inside of a WITH. Writes are in crates/lemmadb/src/sql/run.rs, where
`target` finds the table and refuses a view.

What is hard: what happens after a wait. Another session has changed the row, and commits. Under READ COMMITTED
PostgreSQL then asks ON again with the row as it is now, and tries the WHEN clauses from the first one on. If the row is
gone or doesn't match any more, it goes on with NOT MATCHED BY SOURCE and NOT MATCHED for the two sides. A row that no
source had stays NOT MATCHED BY SOURCE, even if one has it now. A key that somebody else has inserted in the meantime is
23505 and no UPDATE, also under REPEATABLE READ, where a row that was changed or is gone is 40001. Only a clause that
does something waits. Ask PostgreSQL with two sessions about each of these before you write the code.

The first clause that fits is the one that counts. No row may see what the same MERGE has written, so settle what to do
for all rows before the first write. A join in sql/select.rs drops the numbers of its rows, and a write needs them. The
second change of one row is 21000 with a HINT, and DO NOTHING is no change. An INSERT doesn't see the target's columns,
and NOT MATCHED BY SOURCE not those of the source: 42703 for v and 42P01 for t.v, both with a DETAIL. RETURNING * begins
with the columns of the source.

Done means: the tag MERGE 3 counts the rows that were changed, tests/sql/merge.sql has PostgreSQL's own answers with all
of these errors, tests/random_schedules.py lets two sessions MERGE into the same rows, and 10,000 rows into 10,000 by
their key don't make 100 million pairs. ./check and ./check postgres pass.
```

## 7. Domains

```text
Read AGENTS.md and skills/add-a-type/SKILL.md. Add domains to LemmaDB, as in CREATE DOMAIN age AS int NOT NULL CHECK
(VALUE >= 0), with DEFAULT, several named checks, ALTER DOMAIN and DROP DOMAIN. Leave arrays of a domain refused, also
those that ARRAY[..] and array_agg would make, and NOT VALID too.

What is hard: `kind` in crates/lemmadb/src/sql/parse.rs settles a type by its name alone, and only the catalog knows
this one. It can change under a statement that somebody has prepared. What you keep of it in lemma_schema has to be
something that an earlier LemmaDB refuses by name and doesn't take for damage: see sql/check.rs. A table and a domain
can't share a name: 42710. An index and a domain can, but lemma_schema has each name only once.

A value is checked wherever it becomes one of the domain: in a cast, a parameter, a default, a column. NULL::age is an
error too. But a NULL that an outer join or an empty subquery makes stays. All else sees the type below: age + 1 is an
integer. Drivers hear the number of integer for a column, and that of the domain for a parameter that becomes one.
varchar(3) below cuts a cast before the check. A domain over a domain has the checks of both, and the error names the
outer domain with the inner check. ALTER DOMAIN .. ADD CHECK and SET NOT NULL go through the rows of all tables that have
it, while others may write there.

Done means: 23514 and 23502 with PostgreSQL's words and the names of the type and the check in the fields of the error,
2BP01 for DROP DOMAIN while a column has it, and CASCADE takes the column along. pg_typeof, pg_type and pg_attribute show
a domain as PostgreSQL's do. A start after a crash knows all of them, tests/sql/domains.sql has PostgreSQL's own answers,
and tests/random_statements.py makes such columns. ./check and ./check postgres pass.
```

## 8. Range types

```text
Read AGENTS.md and skills/add-a-type/SKILL.md. Add int4range, int8range, numrange, daterange, tsrange and tstzrange to
LemmaDB, with their constructors, lower, upper, isempty and the like, and the operators @>, <@, &&, <<, >>, &<, &>, -|-,
+, * and -. Leave multiranges, range_agg, USING gist and EXCLUDE refused by name.

What is hard: a range is kept as bytes whose order is PostgreSQL's: the empty one first, then the lower bound, open
before all others and [1 before (1, and then the upper one, 5) before 5] and open last. A bound can have any length, and
sql/types/array.rs shows how such parts stay in order. Ranges of integers and dates are turned into [) as they come in,
so (3,4) is empty and [1,2147483647] is 22003. The other three keep their brackets, and [1.0,2) and [1.00,2) are equal
and print differently, so a numrange can have no key and no index, as a numeric without a scale can't.

'infinity' as a date is a value and no open side. lower('[1,5)') is the function for texts. x @> '3' reads the 3 as a
range, and a numrange @> 3 finds no operator, since 3 is an integer. A union or a difference in two pieces is 22000.

Done means: each malformed text gives 22P02 with PostgreSQL's DETAIL, drivers get PostgreSQL's numbers for the six types
and can send and receive them in binary, a daterange can be a PRIMARY KEY, and tests/sql/ranges.sql has PostgreSQL's own
answers for each operator with empty, open and touching ranges. tests/random_statements.py knows two of them. ./check and
./check postgres pass.
```

## 9. A database as SQL

```text
Read AGENTS.md. Add lemmadb dump FOLDER, which writes a database as SQL that PostgreSQL 18 and LemmaDB both read, and
that gives the same tables again. `inspect` in crates/lemmadb/src/main.rs shows how the program takes its words, and how
to read a log that a server has open. Never use Database::open for this: it locks the folder, cuts the log, and makes a
new database if the name has a typo. Read the file once, and open `Memory` in log.rs with what is `inside` it.

What is hard: lemma_schema has the SQL of each table, but not as it can run. Most columns that count have a sequence
without an entry there, and after a RENAME only a label in the SQL has its name: see sql/sequence.rs, and ask
pg_get_serial_sequence. So write an identity as IDENTITY (SEQUENCE NAME a_id_seq START WITH 100), and a serial as pg_dump
does, with its sequence before the table and OWNED BY behind it. SELECT last_value, is_called FROM a_id_seq says the next
number, which isn't the highest one plus one, and setval sets it. A column GENERATED ALWAYS takes its values only with
OVERRIDING SYSTEM VALUE. A view comes behind those that it reads, and since CREATE OR REPLACE an older one can read a
newer one. Its text says which columns of a table it knows, as in public.a AS a (id, name). Run again, it also sees those
that the table has got since: a * means more then, and a name can be ambiguous.

The text has to mean the same to somebody with other settings: t > '2024-01-01' in a CHECK is another moment in another
time zone. So first it sets TimeZone, DateStyle, IntervalStyle, search_path, client_encoding and
standard_conforming_strings. In quotes, each type reads back what it has printed. One transaction holds 64 MiB here, so a
single one around everything is too much for a large table. A server can be in the middle of a commit, and what is there
of it is no damage. What `inspect` calls damaged, or written by a newer version, is an error and never half of a database.

Done means: the status is 1 after any error, the last line of a whole file says that it is the last, and stderr names
the databases in FOLDER/databases, which aren't in it. tests/dumps.py goes the other way, with pg_dump. A test beside it
takes the tables there and random ones of tests/random_statements.py, loads their dump into both databases, and finds all
rows, keys, checks, defaults, indexes, views and next numbers again. The dump of what was loaded is the same text.
connect.md in site/src/content/docs shows the way out beside the way in. ./check and ./check postgres pass.
```

## 10. Find a wrong answer

```text
Read AGENTS.md and skills/find-a-difference/SKILL.md. Find SQL that LemmaDB answers unlike PostgreSQL 18 without saying
so. Choose a corner that tests/random_statements.py doesn't reach, write a generator for it, and ask both databases.
Four to begin with: texts that are nearly right for a type, such as '2024-02/29 12:34'::timestamp; functions with NULL,
empty, negative and huge arguments, and those that the generator never calls; what pg_get_viewdef shows, run again; and
what a driver hears of a column beside its name and type, such as its size and modifier, which tests/client.py steps
over. When this was written, each of them gave something within minutes.

What is hard: to know that your generator asks something. Count how many of its statements give rows in both. If few do,
it only compares errors. Plant a mistake in crates/lemmadb/src and see it found. A question with several right answers
isn't one: rows without ORDER BY, the last digit of a float, which of two errors comes first, or which of two things one
names. `random_sql.py --self` asks two PostgreSQL that plan otherwise, and whatever differs there is a mistake of the
generator. A refusal with 0A000 is no wrong answer, and neither is what site/src/content/docs/sql.md lists as a
difference. Hundreds of differences often have one cause, so make the smallest script of each, and then sort them.

Done means: each cause has a test in tests/sql with the answer that PostgreSQL wrote, and is repaired, or refused by
name if that is more than you can do. The generator is a part of tests/random_statements.py and finds nothing more in ten
minutes. If it never found anything, say how many statements it asked and which planted mistakes it noticed. That is
worth a pull request too. ./check and ./check postgres pass.
```
