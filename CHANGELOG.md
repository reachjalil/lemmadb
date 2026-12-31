# Changelog

What each version brings to somebody who uses LemmaDB. It is a research preview, so any version before 1.0 may
change SQL behavior, the Rust interface or the files on disk, and says so here. But each version opens the databases
of those before it, from 0.1.0 on.

## Unreleased

- Use `MERGE` to insert, update or delete rows from one input. Report
  each change with `RETURNING merge_action()`.
- Combine text functions in index keys and index the remainder of an
  integer column divided by a positive integer constant.
- Select lists and ranges in JSON paths and apply `type()`, `size()`,
  `abs()`, `floor()` and `ceiling()`.
- Calculate variance, standard deviation, bitwise aggregates and
  `every` over window frames.

- Read query results in batches with `DECLARE`, `FETCH`, `MOVE` and `CLOSE`.
  A cursor declared `WITH HOLD` stays open after commit.
- Use `@?` and `jsonb_path_query` to look up fields and array elements in JSON.
- Sort and compare composite values. Send named records as binary
  parameters or load them with binary `COPY`.
- Check hash partition membership with `satisfies_hash_partition`.
- Insert through a view of one table. Use `WITH CHECK OPTION` to keep
  inserted and updated rows visible through the view.
- Store composite values in columns, cast rows and read or update individual fields.
- Insert into array elements, slices and nested `jsonb` paths. Update array
  elements and slices, including in `ON CONFLICT DO UPDATE`.
- Partition a table by hash on an integer, boolean, text or varchar column.
- Create indexes on materialized views, leave them unpopulated with
  `WITH NO DATA`, and refresh a populated view with `CONCURRENTLY`
  while readers keep their snapshots.
- Partition a table by a list of values, including null. A default partition
  can receive rows whose key is absent from every list.
- Keep the UTC offset with `time with time zone` and use `CURRENT_TIME`.
- Create temporary views over constants, temporary tables and other temporary views.
- Update nested `jsonb` fields in place with subscripts. An assignment can create a
  missing object or fill gaps in an array with JSON nulls.
- Store `bit(n)` and `varbit` values, compare masks and shift or count bits.
- Store enum values in columns and indexes. Rename labels and insert new labels in order.
- Define functions in named schemas and overload them by argument type.
  A scalar SQL function can read one ordinary table with the caller's privileges.
- Audit changes with `AFTER` row triggers. Use `OLD TABLE` and `NEW TABLE`
  to read the changes from a whole statement.
- Count groups of tied rows with `GROUPS` and exclude rows from window frames.
  Earlier readers reject the new catalog entries for these features.

- Send and receive binary `COPY` streams over a PostgreSQL connection.
  Text and CSV imports use the same transaction and trigger rules.

- Subscribe with `LISTEN` and send messages with `NOTIFY` or `pg_notify`.
  An idle client can receive a message as soon as the sender commits.
  Embedded programs can call `Connection::notifications()`.

- Rename a user schema with `ALTER SCHEMA ... RENAME TO`. Tables, views,
  partitions, indexes, sequences and grants follow it. Sessions keep their
  last sequence values even if another connection reuses the old name.
- Rename enums and domains or move them between schemas. Inspect their labels, constraints
  and column dependencies through the system catalogs.
- Mix columns with `lower` and `upper` in a single index on a permanent or
  temporary table. Filters, `INCLUDE` and matching conflict targets work too.
  Range partitions inherit expression indexes. Rebuilding the parent index
  rebuilds those on its children.
- Run a statement trigger before or after an insert, update, delete or
  truncate. Use `UPDATE OF` to watch specific columns. A trigger can log an
  event, raise a notice or reject a change.
  Older readers reject the new entries for named types, mixed expression
  indexes and statement triggers.

- Use `WITH GRANT OPTION` and `GRANTED BY` on schemas. Revoke grant options
  with `RESTRICT` or follow dependent grants with `CASCADE`.
- Filter unique indexes on `lower` and `upper`. A matching `ON CONFLICT`
  target checks each qualifying unique index.
- Direct unique B-tree indexes accept `INCLUDE`. Only key columns determine
  uniqueness. Scans still read the table row.
- Table and view rows have type and array entries in the system catalogs.

- Create a schema for a role with `AUTHORIZATION`, change its owner and
  grant or revoke `CREATE`. A role can create tables, views, sequences
  and indexes in a schema where it has permission.
- Range partitions and their parent can live in different schemas.
  Dumps keep the names of indexes on attached partitions.
- Unique indexes on `lower(name)` and `upper(name)` support matching
  `ON CONFLICT` targets and `NULLS NOT DISTINCT`.
- Look up enum labels, their sort order and array types through `pg_enum`
  and `pg_type`. Existing enums keep their label order. Previously stored
  definitions lack the original fractional sort positions.
- The SQL syntax tree now records schema owners, schema grants and index
  expressions. Older readers reject the new catalog entries.

- Partial unique indexes enforce uniqueness among rows that match the filter.
  An `ON CONFLICT` target can include the same filter.
- Transfer a table, view or sequence to a role with `ALTER ... OWNER TO`.
  Indexes follow the table. Dumps preserve these owners.
- Create schemas, set the search path and grant or revoke schema `USAGE`.
  Tables, views, sequences and indexes can share names across schemas.
- Inspect schema names, constraint namespaces, index flags, materialized
  views and user row triggers through the system catalogs.
- Databases using the new definitions require a reader that supports them.
  Rust callers now get a `String` in `Names.schema`. The statement tree
  keeps the schema name, partial index tests and conflict filters.

- A foreign key can reference a range-partitioned table or apply to its
  partitions. Cascading updates can move rows between ranges. Partitions
  inherit checks and defaults that do not call sequences. After using
  these keys, open the database with a version that understands them.
- Temporary tables can reference each other in one session. Deferred checks
  run at commit, and a rollback restores the rows and constraints together.
- Name the grantor with `GRANTED BY` when granting or revoking role membership
  or privileges on a table, column or sequence.

- Comparisons and arithmetic can skip a scalar or array subquery or a sequence
  call when a constant `NULL` determines the result. For example,
  `SELECT nextval('ticket') + NULL::bigint` leaves the sequence unchanged.

- When `ALTER SEQUENCE` changes the type and reverses the increment, a bound at
  the old type's limit follows the new type's limit, including with `NO MAXVALUE`
  or `NO MINVALUE`. Explicit numeric bounds still take precedence.

- Primary keys and unique and nonunique indexes compare `numeric` and `numeric[]`
  by value. A unique key rejects `1.00` after `1.0`. Queries keep the original digits.
  `CREATE UNIQUE INDEX` also accepts `NULLS NOT DISTINCT`.
- Foreign keys can wait for `COMMIT` or `SET CONSTRAINTS ... IMMEDIATE`.
  Savepoints restore pending checks and their timing.
- Add a foreign key or `CHECK` with `NOT VALID` to enforce it on new writes.
  Run `VALIDATE CONSTRAINT` once older rows meet the rule. Composite foreign
  keys accept `MATCH FULL`.
- Grant table, column and sequence privileges to roles or to every role with
  `PUBLIC`. Memberships track
  `INHERIT` and `SET` separately. `RESET ROLE` restores the login's privileges.
- `CREATE USER` and `CREATE ROLE ... LOGIN` allow a database role to log in.
  Use `--password-file users --login-roles` to require a password and a matching
  login role in each database. The `postgres` account remains the owner.
- Delegate table, column and sequence privileges with `WITH GRANT OPTION`.
  Delegate role memberships with `WITH ADMIN OPTION`. Use `REVOKE ... CASCADE`
  to remove dependent grants.
- Set login passwords with `CREATE ROLE` or `ALTER ROLE` on a trusted local connection.
  An SQL password overrides the file in its database. Dumps reset it to `NULL`.
- Build indexes on range partitions. Unique keys must include the partition key.
- Temporary tables support primary keys, unique indexes and `ON COMMIT` actions.
  Older readers refuse logs with new decimal keys, constraint options, grants,
  password settings, indexed partitions or login roles.
- For `<@` and `@>`, an untyped container beside a scalar can mean a range or a
  multirange. LemmaDB now reports the ambiguity with SQLSTATE `42725`.

- On x86-64 Linux with glibc, `cbrt` now rounds like PostgreSQL 19.
  The prefix operators `|/`, `||/` and `@` compute roots and absolute values.
  The Rust interface adds `Node::QualifiedPrefix` for `OPERATOR(pg_catalog.…)`.
- Casts to `numeric` accept binary, octal and hexadecimal integers.
  Casts to `real` and `double precision` accept hexadecimal fractions.
- Time input accepts missing minutes or seconds. Intervals accept compact
  ISO 8601 forms, and `SET TIME ZONE INTERVAL` accepts hour qualifiers.
- Negative indexes in `json` paths now use the first sufficiently long array
  at that depth, as PostgreSQL does. A `jsonb` path still uses the selected array.
- `LOCK TABLE` accepts all eight modes, `ONLY` and `NOWAIT`. A rollback
  to a savepoint releases locks and upgrades acquired after it. The Rust
  interface adds `Statement::Lock`.
- `CREATE INDEX` and `REINDEX INDEX` now allow compatible explicit
  table locks. A table lock stays in effect when an index build
  replaces the table before the lock holder commits. A row locked
  with `FOR UPDATE` also stays locked across `CREATE INDEX`.
- `ALTER TABLE`, `TRUNCATE`, `DROP TABLE` and `DROP INDEX` wait for
  readers. While a change is pending, later reads wait for its outcome.
- A locking read distinguishes a concurrent delete from an update.
  At REPEATABLE READ, `FOR KEY SHARE` detects a key that another
  transaction changed and then changed back.
- A prepared `CASE` now uses its `ELSE` branch when a NULL parameter
  makes the comparison unknown.

Before trying these features, keep a backup if you need to return to 0.3.0.
That release refuses to open a database with a range partition and refuses
to read a table with an index on `lower(column)`. Builds that only understand
`WHERE n > 0` cannot read indexes that use other comparisons.

- System schemas keep the owner `postgres` when a different user connects.
  The role catalogs distinguish that owner, the login and `pg_database_owner`.

- Tables can distribute rows among range partitions on one integer column.
  The Rust interface adds `CreateTable::range`, `Bounds`, `Statement::CreatePartition`
  and `Statement::AttachPartition`. `Statement::Truncate` now records which names use `ONLY`.

- Each connection can keep temporary tables in memory. Transactions and savepoints
  cover their rows and definitions. The Rust interface adds `Statement::CreateTemp`
  and a `schema` field on error `Names`.

- Equality searches can use a nonunique index on `lower(name)`, a partial index
  with one integer comparison or a hash index on text or integers. Each stores
  one extra field per row. The Rust `CreateIndex` structure has a new `key` field.
  `IndexKey::Partial` replaces the unreleased `IndexKey::Above` and records the operator.

- Nonunique B-tree indexes can store extra columns with `INCLUDE`. The Rust `CreateIndex`
  structure exposes those columns in `include`.

- Materialized views store their result until a transactional refresh. SQL restore recomputes
  that result. The Rust `CreateView` structure has a new `materialized` field.

- Stored generated columns support arithmetic on integer columns. The Rust `ColumnDef`
  structure now includes the optional expression in `generated`.

- `UPDATE` and `DELETE` can write through a single-table view with direct columns and a filter.

- Index definitions retain `DESC NULLS FIRST` when every key has that order. The Rust
  `CreateIndex` structure has a new `descending` field.
- Drivers can look up the row types of `pg_class`, `pg_type`, `pg_proc` and `pg_attribute`.

- Floating-point expressions and protocol results preserve negative zero. Both signs
  still compare equal. Table columns and arrays continue to store one zero.

- A write can join one source table or supply returned rows to a single `WITH` query.
  The Rust `Update` and `Delete` structures have a new `joined` field.

- `GROUP BY` accepts a single `ROLLUP`, `CUBE` or list of `GROUPING SETS`, including
  empty groups. `percentile_disc` accepts one literal fraction and one ordering key.
  The Rust `Select` structure has a new optional `grouping` field.

- Domains support casts, columns, defaults, `NOT NULL` and checks. Adding a domain check
  validates existing rows. Result metadata uses the base type. The Rust error details
  in `Names` now include an optional domain name.

- A `BEFORE` row trigger can assign one column of `NEW` on insert or update. Dumps restore triggers
  after the data so an imported row keeps the value it had when exported.

- Create, replace and drop scalar SQL functions and simple PL/pgSQL return blocks.
  A block can raise an exception or catch division by zero. Function bodies cannot modify data.

- Define enum labels, compare literals in declaration order and read the first, last or full
  range of labels. Enum columns and parameters remain unsupported.

- Use `FETCH FIRST ... WITH TIES` with an order and without row locks. Swap columns with
  `SET (x, y) = (y, x)`. The new `factorial(bigint)` returns an exact numeric.
- `REINDEX INDEX` rebuilds the table and all its indexes together. The rows must fit in one transaction.

- Use `UNIQUE NULLS NOT DISTINCT` to reject a second null key. This takes a table lock
  against other writers and scans for null keys. Equality exclusions work with `EXCLUDE USING btree`.

- `SERIALIZABLE` checks for concurrent commits across the database. A writer may need to retry
  even if the other transaction wrote to an unrelated table. Read-only transactions keep their snapshot.
- Regular expressions support character classes, alternatives and repetition. Try `SIMILAR TO`,
  `regexp_substr`, `regexp_count` and `regexp_replace` with literal replacements.

- Name a primary or unique key with `ON CONFLICT ON CONSTRAINT`. Test a Boolean with `IS UNKNOWN`,
  write Unicode escapes in `U&` strings, and choose SQL date output or escaped byte strings.

- Import and export text and CSV with `COPY FROM STDIN` and `COPY TO STDOUT` over a simple query.
  An import buffers up to 64 MiB and rolls back if a row fails.

- Store integer, date and numeric ranges. Test membership, overlap and adjacency, and take the union,
  intersection or difference of two ranges. Integer multirange literals merge adjacent and overlapping parts.

- PostgreSQL 19 is the SQL reference. The server reports 19.0 with the LemmaDB version.
  Functions and operators give more specific errors for invalid arguments.
- Window functions support `percent_rank()`, `cume_dist()` and the PostgreSQL 19 options
  `IGNORE NULLS` and `RESPECT NULLS` for `lag`, `lead`, `first_value`, `last_value` and `nth_value`.

- `SELECT` can lock rows of one table with `FOR UPDATE`, `FOR NO KEY UPDATE`, `FOR SHARE` or `FOR KEY SHARE`.
  Locks last until the transaction ends. Rolling back to a savepoint releases locks taken since that savepoint.
  Use `NOWAIT` to get an error at once or `SKIP LOCKED` to take the next free row. `OF` accepts the table name or its alias.
  Joins, views and subqueries with row locks are still refused.
- `row_number()`, `rank()` and `dense_rank()` number rows within each partition. For example,
  `rank() OVER (PARTITION BY team ORDER BY points DESC)` gives tied scores the same rank.
- `lag()` and `lead()` read earlier and later rows. `first_value()`, `last_value()` and `nth_value()` read
  within the window frame. `ntile()` divides a partition into buckets of nearly equal size.
- Aggregates such as `sum(points) OVER (ORDER BY day)` include all rows tied on the current day.
  Without an order they cover the whole partition. `FILTER (WHERE ...)` limits which rows contribute.
- Name a window once with `WINDOW w AS (...)` and reuse it with `OVER w`. A `ROWS` frame counts rows.
  A `RANGE` frame uses the distance between ordering values, such as two days between dates.
- Foreign keys can reference one or more columns, including on the same table. LemmaDB checks both sides at
  the end of each statement. With `MATCH SIMPLE`, any null in the referencing columns exempts that row.
- `ON DELETE` and `ON UPDATE` accept `NO ACTION`, `RESTRICT`, `CASCADE`, `SET NULL` and `SET DEFAULT`.
  Cascaded changes roll back with the statement that started them.
- `ALTER TABLE` can add a foreign key after checking existing rows, or drop it by name.
  Dumps restore foreign keys after loading the rows so tables can refer to each other.

- **What tools ask the catalog**: `pg_settings`, `pg_roles`, `pg_user`, `pg_sequences`, `pg_extension` and
  `pg_language` are there too, and functions such as `has_table_privilege`. So `\l`, `\du` and `\dp` work in `psql`.
  And `\d city` shows the columns, indexes and checks of a table, word for word as with PostgreSQL 18.
  `CREATE EXTENSION IF NOT EXISTS plpgsql` gives the notice that it does in PostgreSQL, since files made there ask for it.
- **Functions that give many rows** can stand in the list of a query too, as in `SELECT id, unnest(tags) FROM post`.
  Several of them go side by side. SQLAlchemy, Prisma, Drizzle and TypeORM ask for the columns of a key in this way.
- **JDBC** gets its answers for `getPrimaryKeys` and `getIndexInfo`, which ask the catalog for the columns of a key, and
  for `getSQLKeywords`, which Hibernate asks as it starts.

## 0.3.0

Programs that read at the same time no longer wait for each other. One server keeps several databases. And there is much
more of PostgreSQL's SQL: `WITH` and all joins, arrays, `json`, views, savepoints, sequences, intervals and time zones, and
most of the catalog that drivers and tools ask before they do anything. A file that `pg_dump --inserts` has written loads.

**Let your program connect before its tests do.** Until now every database name reached the same tables. Now the first
client that reads or writes a table gives your database its name, and every other name is a database of its own.

It opens the databases of 0.1.0 and 0.2.0 as they are. The file keeps its form, so 0.2.0 can also go on with a folder that
this version has written. But it knows only the folder's first database, and **gives that one to every name**: a program that
empties `shop_test` there empties `shop`. It refuses a table that uses something new, such as an array or `timestamp(3)`,
says what it doesn't know and leaves the table as it is, and it can't VACUUM while there is one.

- **Files for Linux**: there are two for each processor now. The new one, with `gnu` in its name, uses the C library of the
  computer and is faster, above all if many clients ask at once. The one with `musl` runs on every Linux, as before. With
  that one, and in the container, a statement that a client hasn't prepared takes longer than in 0.2.0: a `SELECT` by key
  136 instead of 104 microseconds, and an `INSERT` of one row 276 instead of 222.
- **Many clients**: statements that only read run side by side, each on a processor core of its own. A SELECT outside a
  transaction shows what is on the disk already, so it never waits for it. In a transaction most answers wait only if
  they tell of something that isn't there yet. A statement that writes still has the database to itself: it waits for
  the queries that run by then, and whoever comes after it waits too. So [one long query can hold up all
  others](https://lemmadb.com/docs/sql#limits), and their `statement_timeout` ends that wait only once their turn comes.
- **Queries**: `WITH`, also `RECURSIVE`, before a query and before a statement that writes. `RIGHT JOIN`, `FULL JOIN`,
  `NATURAL JOIN` and `USING`, and joins in parentheses, also with a name of their own. `LATERAL`, for a query in FROM
  that uses the columns on its left. `DISTINCT ON`, for the first row of each group. A condition about a query in FROM
  or about a view works as if it stood in there, so an index helps with it, and a value that it rules out can't fail any
  more. Any function can stand in FROM, as in `FROM current_schema()`. It can use the columns on its left without that
  word, and `WITH ORDINALITY` numbers its rows.
- **Arrays** of every type, such as `text[]`, `numeric(10, 2)[]` and `int ARRAY`: as columns, as parameters in the text
  and the binary format, in casts and comparisons, and in keys and indexes. `= ANY (array)`, `<> ALL (array)` and the
  other comparisons with each entry. A list in a parameter is looked up in an index, as one behind `IN` is.
  `ARRAY[1, 2]` and `ARRAY(SELECT ..)`, entries and parts as in `tags[1]` and `tags[2:3]`, `||`, `@>`, `<@` and `&&`.
  Functions such as `array_length`, `cardinality`, `array_position`, `array_append`, `array_remove`, `array_fill`,
  `array_to_string` and `string_to_array`. In FROM, `unnest` makes rows of one array or of several side by side, so an
  INSERT can add any number of rows with a few parameters, and `generate_subscripts` gives the numbers of the entries.
  `array_agg` makes an array of the values in a group, also with `DISTINCT`, `ORDER BY` and `FILTER`.
- **JSON**: the types `jsonb` and `json`, as columns, as parameters in the text and the binary format, and in casts. `->`,
  `->>`, `#>` and `#>>` take a value out of both. A `jsonb` can be compared and sorted too, and has `@>`, `<@`, `?`, `?|`,
  `?&`, `||`, `-`, `#-` and subscripts such as `data['tags'][0]`. `to_jsonb`, `jsonb_build_object` and
  `jsonb_build_array` make a value out of others, also out of a whole row by the name of its table, and `jsonb_agg` and
  `jsonb_object_agg` out of many rows. `jsonb_typeof`, `jsonb_array_length`, `jsonb_extract_path` and
  `jsonb_strip_nulls` look into a value, and `jsonb_array_elements`, `jsonb_each`, `jsonb_object_keys` and
  `jsonb_to_recordset` make rows of it in `FROM`. All of these are there for `json` too. `jsonb_set`, `jsonb_insert` and `jsonb_pretty` are for `jsonb`.
- **Aggregates**: `ORDER BY` inside of each, as in `string_agg(name, ', ' ORDER BY id DESC)`, and `FILTER (WHERE ..)`
  behind it.
- **Parameters** in a list have the type of the column in front of `IN`, as in PostgreSQL. Beside a `varchar` they were
  described as `text`, and with another column in the list they could have the type of that one.
- **Sequences**: `CREATE`, `ALTER` and `DROP SEQUENCE`, `nextval`, `currval`, `lastval` and `setval`, and defaults such as
  `nextval('ticket')`. The sequence behind a `serial` or an identity column has PostgreSQL's name for it, such as
  `city_id_seq`, and works like any other. `pg_get_serial_sequence` gives that name. An identity can have options, as in
  `GENERATED ALWAYS AS IDENTITY (START WITH 100)`. `ALTER TABLE` can make a column an identity and a plain one again, and
  change how it counts. `INSERT` takes `OVERRIDING SYSTEM VALUE` and `OVERRIDING USER VALUE`.
- **Files of `pg_dump`**: `psql` loads what `pg_dump --inserts` writes, with its keys, checks, defaults and next numbers.
  [Connect](https://lemmadb.com/docs/connect#tables-from-postgresql) shows how. `ALTER TABLE … OWNER TO` is there for that,
  and changes nothing.
- **Views**: `CREATE VIEW`, also with `OR REPLACE`, `ALTER VIEW … RENAME` and `DROP VIEW`. A view goes on to read its
  tables if these get other columns or other names. What it uses only goes with `CASCADE`, which drops the view too.
  Nobody can write to a view. 0.1.0 and 0.2.0 open a folder with views, and refuse only those.
- **Savepoints**: `SAVEPOINT`, `ROLLBACK TO` and `RELEASE`, so that a part of a transaction can be taken back, also
  after an error. Drivers and ORMs use them for a transaction inside of another one, and so does `psql` for
  `ON_ERROR_ROLLBACK`. Rows, tables, indexes and settings are as they were, and whoever waited for them goes on at once.
- **The catalog** that tools ask before they do anything: `pg_class`, `pg_attribute`, `pg_type`, `pg_index`,
  `pg_constraint`, `pg_attrdef`, `pg_namespace` and the smaller ones beside them, with the columns that PostgreSQL 18 has
  and the rows that a transaction sees. `'city'::regclass` and its kind, and functions such as `format_type`,
  `pg_get_constraintdef` and `pg_get_indexdef`. So the Tab key completes names in `psql`. If LemmaDB refuses a query of
  the rest, an open transaction stays open, however the query is written.
- **`information_schema`** with its views `tables`, `columns`, `table_constraints`, `key_column_usage`, `sequences`,
  `schemata` and the others that most tools read.
- **The columns of an answer** say which column of which table they are, by their numbers in the catalog. `sqlx` and the
  JDBC driver ask with them whether a column can be `NULL`.
- **`pg_typeof`** gives a `regtype`, as in PostgreSQL, and no longer a `text`. The types `oid`, `name` and `"char"`.
- **Advisory locks**: `pg_advisory_lock`, `pg_try_advisory_lock`, `pg_advisory_unlock` and `pg_advisory_unlock_all`, and
  `pg_advisory_xact_lock` and `pg_try_advisory_xact_lock` for a transaction, each with one `bigint`. Most tools that
  change a schema take one first, so that two of them never do it at once. `hashtext` makes the same number of a text as
  in PostgreSQL. `pg_advisory_unlock_all()` was there before, and did nothing.
- **Transactions that only read**: `BEGIN READ ONLY`, `SET TRANSACTION READ ONLY`, `SET SESSION CHARACTERISTICS AS
  TRANSACTION` and `default_transaction_read_only`. What would write fails in them with `25006`. Drivers have an option
  for this, such as `sql.TxOptions{ReadOnly: true}` in Go and `setReadOnly(true)` in Java.
- **Schemas**: `CREATE SCHEMA IF NOT EXISTS public` and `DROP SCHEMA IF EXISTS` of one that isn't there give a notice, as
  in PostgreSQL. Tools that keep a history of their changes begin with the first. The name of the database can stand in
  front of a schema, as in `shop.public.city`. `DROP SCHEMA public CASCADE` and then `CREATE SCHEMA public`, with which
  tools start anew, drop all tables, sequences and views.
- **Functions** for texts and bytes: `format`, `quote_ident`, `quote_literal`, `quote_nullable`, `translate`, `overlay`,
  `to_hex`, `bit_length`, `encode`, `decode`, `md5`, `sha224`, `sha256`, `sha384` and `sha512`. For bytes alone
  `get_byte`, `set_byte`, `get_bit`, `set_bit`, `convert_to` and `convert_from`. `substring`, `position`, `overlay`,
  `reverse`, `trim`, `string_agg` and `LIKE` take a `bytea` too.
- **Operators**: `LIKE` and `ILIKE` take `ESCAPE`, with another character than the backslash or with none, and can be
  written as `~~` and `~~*`, which is what `pg_dump` does. An operator can stand in `OPERATOR(pg_catalog.=)`, and
  `COLLATE "C"` asks for the order that every text has. `~` takes the simple patterns that tools send, such as `^pg_`.
- **Times of day**: `time` and `time(p)`, from `00:00` to `24:00`, as columns, in keys and indexes, as parameters, and with
  dates and intervals, as in `date '2026-12-23' + time '10:15'` and `time '23:30' + interval '1 hour'`. `localtime`, and the
  time of a timestamp with `at::time`. `timetz`, which has a time zone too, is refused by name.
- **Types**: `timestamp(p)` and `timestamptz(p)` keep `p` digits of a second, from 0 to 6, and a driver hears how many a
  column has. `current_timestamp(p)` and `localtimestamp` work too, also as defaults.
- **Time zones**: a session has the zone that its client asks for, or that `SET TIME ZONE 'Europe/Oslo'` names. 0.2.0
  told every client that it is UTC, and a driver that didn't look got times that were hours off. `AT TIME ZONE` goes
  from a moment to the time that the clocks of a zone show and back, a text can name a zone, and `date_trunc` and
  `extract` go by the clocks of the session. The rules come from the files of the system, and the container has them. A
  zone without rules is an error, also as a client connects.
- **Intervals**: the type `interval`, in the text and the binary format and in all four forms that `IntervalStyle` names.
  `now() - interval '1 day'`, the difference of two timestamps, an interval times a number, `sum` and `avg`, `age`,
  `justify_days`, `justify_hours` and `justify_interval`. A month after 31 January is the last day of February, and a day
  later is the same time on the next day in the session's zone, also if the clocks are changed in between.
  `generate_series` gives a row for each day, hour or month between two times, and `make_interval(days => 10)` makes an
  interval of numbers.
- **Dates and times in texts**: `20261223`, `20261223T101500Z`, `23 Dec 2026`, `2026-12-23Z`, `23.12.2026` after
  `SET DateStyle TO 'DMY'`, `Wed, 23 Dec 2026 10:15:00 GMT`, `+0100` for a zone, and the words `now`, `today`,
  `yesterday` and `tomorrow`. They are read as PostgreSQL reads them, also in arrays, parameters and defaults.
- **Times**: `statement_timestamp()`, `clock_timestamp()`, `to_timestamp` for the seconds since 1970, `make_date`,
  `make_time`, `make_timestamp` and `make_timestamptz`, and casts such as `date(added)`. `extract`, `date_part` and
  `date_trunc` know `decade`, `century` and `millennium`, and short names of units such as `mins`.
- **Errors** about a literal with its type, such as `date '2026-12-23'`, point to the literal. The detail of a key that is
  there already has quotes around a name such as `"time"`, as in PostgreSQL.
- **Defaults and checks** can have dates with slashes in them. Such a date, and a time without a zone, stays what it was
  for the session that wrote it.
- **The Rust library**: `Type::Timestamp` and `Type::Timestamptz` have in them how many digits of a second there may be.
  A program that names them has to be changed. `Type::Time`, `Type::Interval`, `Type::Json` and
  `Type::Jsonb` are new.
  `Connection::fail` gives a `Result`, which says if the disk has failed. `Error` also has a `context`, and its `hint`
  is an `Option<Box<str>>` as that is.
- **Settings**: `current_setting` and `set_config` read and change settings in a query. `SET LOCAL` changes one until the
  transaction ends, and so does `set_config` with `true`. A name with a dot in it, such as `shop.customer`, takes any
  text, so that a program can tell its queries for whom they run. `search_path` can also be empty,
  as in the files that pg_dump writes, and then only a name such as `public.city` finds a table. The settings with
  which such a file begins are there, and so are `jit`, `plan_cache_mode`, and `SET ROLE` and
  `SET SESSION AUTHORIZATION` with the name of the one who has connected. `idle_session_timeout` ends a session whose
  client says nothing for that long, for example since its machine is gone.
- **Several databases** in one server. Until now every name reached the same tables, so a test run on `shop_test` would
  have emptied `shop`. Now the first client that uses a table gives the database its name, and each other name is
  another one. `CREATE DATABASE`, `DROP DATABASE` and `ALTER DATABASE … RENAME TO` work as in PostgreSQL, and `postgres`
  is always there. `pg_database` lists them, for tools that look for a name before they make it. A database of 0.1.0 or
  0.2.0 gets its name from the first client that reads or writes a table there. So after the update, let your program
  connect before its tests. If another name came first, whoever is alone in that database can rename it. Both versions
  still open the folder, but there every name leads to its first database again.
- **A parameter for two types**, as in `SET price = $1, priority = $1` with a double precision and an integer, is an
  error, as in PostgreSQL. 0.2.0 gave it the type of the first column, and could write a rounded value into the second.
- **Drivers**: an empty statement keeps the parameters that the client names for it. In a transaction that has failed,
  only the statement that ends it can be bound. So a driver hears the error before it takes a statement for one that
  has begun, as with PostgreSQL. If the columns of a prepared statement have changed, the error comes before the first
  answer too, and names PostgreSQL's routine. That name is how some drivers, such as asyncpg and pgjdbc, know that they
  have to prepare the statement again.
- **Hints**: if a column isn't there and another one is called nearly so, the error names it, as in `Perhaps you meant to
  reference the column "city.name".` An error in the value of a parameter says which of them it is, such as
  `unnamed portal parameter $2`, and never what stands in it.
- **A thousand prepared statements**: a connection that keeps them can still send other queries with parameters. Until
  now each of those got the error "too many prepared statements".
- **Nothing to join**: if there are no rows on the left of a join, or in the first query of an `INTERSECT` or `EXCEPT`,
  nobody reads the other side any more. An error in it no longer ends the statement either, as in PostgreSQL.
- **Values that don't fit** in an `INSERT` or `UPDATE` are found before the first row is written, as in PostgreSQL. So
  that is the error even if another row has a key that is taken, and a `serial` hasn't used up a number for it.
- **Time limits**: an `UPDATE` or `INSERT` that asks a subquery for each of many rows ends once its `statement_timeout`
  is over or somebody cancels it. Until now it went through all of the rows first, while everybody else waited.
- **A text in the place of an operator**, as in `SELECT true 'and' false`, is an error, as in PostgreSQL. Until now such
  an `and` or `or` kept a processor core busy without end, and no time limit stopped it.
- **A value in quotes in front of `IN`**: `'07' IN (n, '7')` with an integer `n` is true only where `n` is 7, as in
  PostgreSQL, since `'07'` and `'7'` are two texts. Until now they were compared as integers, and every row had it true.
- **A disk that fails**: if the disk can't store the numbers that a transaction has got from a `serial` column, any error
  that ends the transaction says so. An error that had nothing to do with it, such as one in the syntax, hid that, and
  after the next start another row could get the same numbers. A server that can't write its log ends at once, also if
  nobody reads what it says. Until now it could wait forever for room in the pipe behind its stderr.
- **Memory**: the log no longer stays in memory once it is on the disk. The 100,000 accounts of
  [the benchmark](https://lemmadb.com/benchmarks) take 38 MB now, and took 44 MB in 0.2.0. Once the prepared statements
  and portals of a connection have more than 64 MiB of texts and parameters, it takes no other large one, also not
  with `PREPARE`. Until now it could keep 1000 with 64 MiB each. An `INSERT`, `UPDATE` or `DELETE` makes no second list
  of its rows any more. One `INSERT` of ten million rows, which is refused in the end, took 2.1 GB beside the database,
  and now 0.8 GB. [The limits](https://lemmadb.com/docs/sql#limits) say what a statement needs.
- **Speed**: a database opens in little more than half the time, with a million rows in 0.8 instead of 1.3 seconds. An
  `INSERT` into a table with two indexes on texts takes a fifth less time, and a `SELECT` by such a key a seventh less.
- **Long transactions** with `REPEATABLE READ` hold back the old versions of rows. When one of them had ended and another
  was open, LemmaDB compared all versions of a row with each other, and everybody waited for that. For a row that had
  changed 50,000 times, with an index on the column, it could be more than a second. Now it is 15 milliseconds.
- **A lost log**: if the file `log` is gone from the folder of a database, LemmaDB says so and doesn't open it. Until now
  only a database with a name did that. Any other one began anew, without a word that all its rows were gone.
- **A damaged end of a log**: if a start cuts one off, the warning names the file that keeps it.

## 0.2.0

LemmaDB takes much more of PostgreSQL's SQL now, and needs less memory. It opens the databases of 0.1.0 as they are. The
file keeps its form, so 0.1.0 can also go on with a database that this version has written. It refuses a table that has
one of the new types, or a new operator in a check or a default, and can't VACUUM while there is one. With a new function
there it reads the table, and refuses a change that needs the function. Each time it names what it doesn't know, and
leaves the table as it is. If `ALTER TABLE` gave a table a second key over the same columns, 0.1.0 doesn't open the
database at all, until this version has dropped one of the two.

- **Types**: `numeric`, also as `decimal` and `dec`, for exact decimal numbers. A number with a point is one now, and
  so are the mean of whole numbers and what `extract` gives. `real`, also as `float4` and `float(24)`. `char(n)`, also
  as `character(n)` and `bpchar`.
- **Changing tables**: `ALTER TABLE` for columns, their types and defaults, keys, checks and names, and `ALTER INDEX ..
  RENAME TO`. `CREATE INDEX` and `DROP INDEX` in a transaction with other statements. What gives a table other columns
  writes all of its rows again, and so it is refused for more than 64 MiB of them. `TRUNCATE` empties tables of any
  size, also with `RESTART IDENTITY`. `CREATE TABLE .. AS` makes a table of a query. `UNLOGGED` and `WITH (fillfactor =
  75)` are taken too, and make no difference.
- **Queries**: subqueries can use the columns of the queries around them, and `ANY` and `ALL` compare with all values of
  one. `INTERSECT` and `EXCEPT` beside `UNION`, each also with `ALL`. `VALUES` as a query of its own and in FROM. Names
  for the columns behind an alias, as in `(SELECT ..) AS t(a, b)`, and a query in FROM without an alias. The schema can
  stand in front of a column too, as in `public.city.name`.
- **Prepared statements** in SQL too: `PREPARE`, with and without the types of the parameters, and `EXECUTE`. A driver's
  statements can be executed by their names, and the other way round.
- **INSERT**: another name for the table, as in `INSERT INTO city AS c`, for ON CONFLICT and RETURNING.
- **Operators** on the bits of integers: `&`, `|`, `#`, `~`, `<<` and `>>`. And `^`, a power.
- **Functions**: `div`, `exp`, `gcd`, `lcm`, `ln`, `log` and `log10`, and a number of places for `round` and `trunc`.
  `cbrt`, `pi`, `sin` and the others for angles, `width_bucket`, and `random`, also between two integers. `ascii` and
  `chr` go from a character to its number in Unicode and back. The aggregates `stddev` and `variance`, each also for all
  values and not only for a sample, and `bit_and`, `bit_or` and `bit_xor`.
- **Dates, times and numbers in texts**: dates with slashes in the order of `DateStyle`, the names of months, AM and PM,
  and zones such as UTC and PST that have one distance from UTC all year. `real` and `double precision` read hexadecimal
  integers. A prepared statement goes on reading its dates in the order that it began with.
- **Settings**: `IntervalStyle`, which some drivers set as they connect, and `work_mem`, up to which a query keeps the
  answers of its subqueries. There is no type `interval` yet, and sorts and joins stay in memory whatever `work_mem` says.
- **Memory**: a row takes only the room that it needs, and the pages of an index with rising keys stay full. The 100,000
  accounts of [the benchmark](https://lemmadb.com/benchmarks) take 44 MB now, and took 64 MB in 0.1.0.
- **VACUUM**, also when LemmaDB runs it by itself, no longer compares all old versions of a row with each other. When a
  transaction had changed an indexed column of one row 100,000 times, its COMMIT took five minutes in 0.1.0. With all
  its updates it takes a second now.
- **Repairs**: a file `log` with nothing in it, as a copy to a full disk can leave it, is refused now, and stays as it is.
  0.1.0 opened a new database in its place. An empty query commits what a pipeline has done before it. 0.1.0 said that no
  transaction was open, while the rows weren't committed yet. A prepared `INSERT .. ON CONFLICT` finds the index that it
  names when it runs, also one that was made after it. `DEALLOCATE` as the first statement of a `REPEATABLE READ`
  transaction takes its snapshot, as in PostgreSQL. Such a transaction can see two rows with one primary key, one that
  somebody else has deleted since its snapshot and one of its own. `GROUP BY` that key makes one group of them now.
- **The Rust library**: `Type` also has `Float4` and `Char`, and `Numeric` has in it how many digits there may be. So a
  program that names `Type::Numeric`, or goes through all types, has to be changed. A `sum` of bigints and what `extract`
  gives are a `Value::Text` now, and no longer a `Value::Int`. `Answer::text` still gives what PostgreSQL prints.
- **Tests**: [Jepsen's test for transactions](https://lemmadb.com/notes/jepsen) runs against LemmaDB, and its results are in
  the repository.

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
