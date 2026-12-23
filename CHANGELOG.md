# Changelog

What each version brings to somebody who uses LemmaDB. It is a research preview, so any version before 1.0 may
change SQL behavior, the Rust interface or the files on disk, and says so here. But each version opens the databases
of those before it, from 0.1.0 on.

## Unreleased

- **Dates and times** accept slash dates in the session’s date order, English month names, AM and PM, and fixed
  offsets such as UTC and PST. A prepared statement keeps the order it used to read its date literals.
- **Numbers** accept hexadecimal integers up to 128 bits as input for `real` and `double precision`.
- **Settings** include `work_mem` for caching subquery answers during reads and `IntervalStyle` for drivers.
  Sorts and joins still run in memory. There is no `interval` type yet.
- **Text**: `ascii` gives the Unicode code point of the first character, or zero for empty text. `chr` turns a
  code point into a character. PostgreSQL text cannot contain the zero character, so `chr(0)` raises an error.
- **Types**: `numeric`, also as `decimal` and `dec`, for exact decimal numbers. A number with a point is one now, and
  so are the mean of whole numbers and what `extract` gives. `real`, also as `float4` and `float(24)`. `char(n)`, also
  as `character(n)` and `bpchar`.
- **Queries**: `INTERSECT` and `EXCEPT` beside `UNION`, each also with `ALL`. `VALUES` as a query of its own and in
  FROM. Names for the columns behind an alias, as in `(SELECT ..) AS t(a, b)`, and a query in FROM without an alias.
  Subqueries can use the columns of the queries around them, and `ANY` and `ALL` compare with all values of one. The
  schema can stand in front of a column too, as in `public.city.name`.
- **Prepared statements** in SQL too: `PREPARE`, with and without the types of the parameters, and `EXECUTE`. A driver's
  statements can be executed by their names, and the other way round.
- **Making tables** of a query, with `CREATE TABLE .. AS`. `UNLOGGED` and `WITH (fillfactor = 75)` are taken too, and
  make no difference.
- **Changing tables**: `ALTER TABLE` for columns, their types and defaults, keys, checks and names, and `ALTER INDEX ..
  RENAME TO`. `CREATE INDEX` and `DROP INDEX` in a transaction with other statements. What gives a table other columns
  writes all of its rows again, and so it is refused for more than 64 MiB of them. `TRUNCATE` empties tables of any
  size, also with `RESTART IDENTITY`.
- **INSERT**: another name for the table, as in `INSERT INTO city AS c`, for ON CONFLICT and RETURNING.
- **Operators** on the bits of integers: `&`, `|`, `#`, `~`, `<<` and `>>`. And `^`, a power.
- **Functions**: `div`, `exp`, `gcd`, `lcm`, `ln`, `log` and `log10`, and a number of places for `round` and `trunc`.
  `cbrt`, `pi`, `sin` and the others for angles, `width_bucket`, and `random`, also between two integers. The
  aggregates `stddev` and `variance`, each also for all values and not only for a sample, and `bit_and`, `bit_or` and
  `bit_xor`.
- **VACUUM**, also when LemmaDB runs it by itself, no longer compares all old versions of a row with each other. When a
  transaction had changed an indexed column of one row 100,000 times, its COMMIT took five minutes in 0.1.0. With all
  its updates it takes a second now.
- **Many clients**: statements that only read run side by side, each on a processor core of its own. A SELECT outside a
  transaction shows what is on the disk already, so it never waits for it. In a transaction most answers wait only if
  they tell of something that isn't there yet.
- **Repairs**: a file `log` with nothing in it, as a copy to a full disk can leave it, is refused now, and stays as it is.
  0.1.0 opened a new database in its place. And an empty query commits what a pipeline has done before it. 0.1.0 said
  that no transaction was open, while the rows weren't committed yet.

## 0.1.0

The first version. `proofs/README.md` says for each claim what it rests on.

- **The engine**, in Rattle: snapshots, row versions, locks on tables and rows, deadlocks, unique indexes, a log with
  checksums, recovery and VACUUM, under READ COMMITTED and REPEATABLE READ. The proof checker has accepted theorems
  about its design, and about what a crash leaves on a disk that keeps what it has flushed. The Rattle compiler has
  accepted the engine's code against its contracts, and a whole program that links it. The checker's second kernel has
  read all of these proofs again.
- **SQL**: tables with keys, checks, defaults and identity columns, indexes, INSERT with ON CONFLICT, UPDATE,
  DELETE, RETURNING, joins, subqueries, UNION, grouping, ORDER BY and LIMIT, and functions for numbers, texts, dates and
  times, in PostgreSQL's words and with its errors. What is missing is refused with an error that names it. SQL, files
  and the network are plain Rust, tested and not proved.
- **Types**: boolean, smallint, integer, bigint, double precision, text, varchar, bytea, uuid, date, timestamp
  and timestamptz.
- **A log on disk**, flushed before anyone hears of a commit, and one flush for commits that come together. The file
  says which form it has. One that a newer version has written is refused, and stays as it is. One from before 0.1
  is read, and written anew in the form of 0.1.
- **The program `lemmadb`**: a shell, a server for `psql` and for drivers such as `psycopg`, `node-postgres`, `pgx` and
  `tokio-postgres`, and a look into the log. A client can cancel a statement or give it a time limit. There are no
  passwords and no TLS, so the server keeps to its own machine.
- **A Rust library** without dependencies.

All rows are held in memory, and a start reads the whole log.
