---
title: Supported SQL
description: The statements, types, operators, functions and settings that work, what is missing, and where LemmaDB answers unlike PostgreSQL.
part: Use it
order: 3
---

LemmaDB has a part of the SQL of PostgreSQL 19. What it has should give the same rows, and the same errors with the same words. What it doesn't have is refused, nearly always by its name and with the error code `0A000`:

```console run
$ lemmadb try -c "SELECT * FROM city TABLESAMPLE SYSTEM(1)"
This is a new database. LemmaDB is a research preview, so don't keep data in it that matters.
ERROR:  TABLESAMPLE is not supported by LemmaDB yet
LINE 1: SELECT * FROM city TABLESAMPLE SYSTEM(1)
                           ^
```

So if a statement runs, you can expect PostgreSQL's answer, apart from [the differences at the end](#differences-from-postgresql). To keep that so, the folder [`tests/sql`](https://github.com/reachjalil/lemmadb/tree/main/tests/sql) has {{scripts compared}} scripts with what a real PostgreSQL answered. If you find a difference that isn't on this page, it is a mistake, and [we want to hear of it](/docs/contributing).

For the current comparison, run `python3 tests/corpus.py --live` against PostgreSQL 19.
The [Linux result for 19.0](https://github.com/reachjalil/lemmadb/blob/main/tests/corpus19.json) counts every statement, including refusals.

The [historical comparison](https://github.com/reachjalil/lemmadb/blob/main/proofs/results/corpus.json) uses the same {{statements asked}} statements and the PostgreSQL 17.11 answers saved by the authors of [rattleDB](https://github.com/Dampish0/rattledb). LemmaDB matched {{statements passed}} of those answers. The report lists each miss. A separate diagnostic pass skips statements LemmaDB refuses when running PostgreSQL 19. That pass found {{real differences}} differences. It does not change either score.

Another script runs each example on this page and compares what comes out.

## Tables and indexes

Use `INCLUDE` to list extra columns on a B-tree index. Only the key columns
determine uniqueness and match an `ON CONFLICT` target. In a unique index
the extra values stay in the table row. In a nonunique index they also
follow the search keys. Scans still visit the table to check row visibility.
Use plain columns for a unique index with `INCLUDE`. A filter or an expression
on that index is unsupported.

```sql run
CREATE TABLE rack (slot int, item text);
CREATE UNIQUE INDEX one_item ON rack (slot) INCLUDE (item);
INSERT INTO rack VALUES (1, 'book');
INSERT INTO rack VALUES (1, 'lamp') ON CONFLICT (slot) DO UPDATE SET item = excluded.item;
SELECT * FROM rack;
DROP TABLE rack;
```

When an index includes `numeric` or `numeric[]` without a fixed scale, it stores
one extra field per row for equality searches. A lookup must supply every search key.
For example, a search for `1` finds both `1.0` and `1.00` and preserves the digits of each.
A primary key or unique index treats `1.0` and `1.00` as duplicates. Use
`CREATE UNIQUE INDEX … NULLS NOT DISTINCT` to treat two nulls as equal too.
Creating or dropping this index rewrites the table in one transaction, up to 64 MiB.
Older versions refuse to open a database with this index.

A partial index includes rows that pass its `WHERE` condition. A partial unique
index checks for duplicates only among those rows. For example, a ticket
number can belong to several closed tickets and one open ticket.

```sql run
CREATE TABLE tickets (number int, closed date);
CREATE UNIQUE INDEX open_ticket ON tickets (number) WHERE closed IS NULL;
INSERT INTO tickets VALUES (10, NULL), (10, CURRENT_DATE);
INSERT INTO tickets VALUES (10, NULL)
  ON CONFLICT (number) WHERE closed IS NULL DO NOTHING;
DROP TABLE tickets;
```

Use the same condition in the query or conflict target. Filters can combine
null tests, boolean flags and supported integer and text comparisons with
`AND`. More general expressions, including `OR`, remain unsupported.

For case-insensitive searches on ASCII letters, index `lower(name)` and
query `lower(name) = 'lima'`. Use a unique index to reject names that
differ only in case. Text keys can use `lower`, `upper`, `initcap`, `reverse`,
`btrim`, `ltrim` and `rtrim`, including combinations such as `lower(btrim(label))`.
Index a length with `length`, `char_length`, `character_length` or `octet_length`.
On an integer column you can index a remainder such as `(team % 4)`.
The divisor must be a positive integer constant. You can choose `DESC` or `NULLS NOT DISTINCT` and add a filter.
Use the same filter in the conflict target. The matching conditions can
appear in a different order. LemmaDB does not infer that one inequality
implies another.

You can mix these expressions with ordinary columns and add `INCLUDE`.
For example, this index allows the same label in different stores. Within
one store, `Blue` and `BLUE` conflict. Temporary tables support the same
checks and keep their rows local to the session.

```sql run
CREATE TABLE product_labels (store int, label text, price int);
CREATE UNIQUE INDEX by_store ON product_labels (store, lower(label)) INCLUDE (price);
INSERT INTO product_labels VALUES (1, 'Blue', 5), (2, 'Blue', 9);
INSERT INTO product_labels VALUES (1, 'BLUE', 7)
  ON CONFLICT (store, lower(label)) DO UPDATE SET price = excluded.price;
SELECT * FROM product_labels ORDER BY store;
DROP TABLE product_labels;
```

Lookups use equality on every key. Mixed sort directions are unsupported.

```sql run
CREATE TABLE colors (name text);
CREATE UNIQUE INDEX color_name ON colors (lower(name));
INSERT INTO colors VALUES ('Blue');
INSERT INTO colors VALUES ('BLUE') ON CONFLICT (lower(name)) DO NOTHING;
SELECT name FROM colors;
DROP TABLE colors;
```

A hash index on `name` finds the bucket for
`name = 'Lima'` in a tree and checks the original values for collisions.
These computed keys and partial indexes store an extra field in each row.
Building or removing them rewrites the table in one transaction of up to 64 MiB.

```sql run
CREATE TABLE country (
  code varchar(2) PRIMARY KEY,
  name text NOT NULL UNIQUE
);
CREATE TABLE IF NOT EXISTS city (
  id serial PRIMARY KEY,
  name text NOT NULL,
  country varchar(2),
  people int DEFAULT 0 CHECK (people >= 0),
  added timestamptz DEFAULT now(),
  UNIQUE (country, name)
);
CREATE INDEX ON city (country, people);
CREATE UNIQUE INDEX IF NOT EXISTS city_name ON city (name, country);
DROP INDEX city_name;
CREATE INDEX folded ON city (lower(name));
CREATE INDEX populated ON city (id) WHERE people > 0;
CREATE INDEX exact_name ON city USING hash (name);
DROP INDEX folded, populated, exact_name;
```

| Constraint | What works |
|---|---|
| `PRIMARY KEY`, `UNIQUE` | On one column or several. With `UNIQUE NULLS NOT DISTINCT`, two nulls count as equal. LemmaDB scans for null keys and allows one writer at a time on that table. A stale snapshot may need a retry |
| `EXCLUDE USING btree` | Named columns with `WITH =` on each. Other operators and index methods are unsupported |
| `REFERENCES`, `FOREIGN KEY` | A non-null value must match a primary or unique key in the referenced table. By default, you cannot delete or change that key while another row references it |
| `NOT NULL` | As in PostgreSQL |
| `CHECK` | On a column or on the table. The condition can use each column of the row |
| `DEFAULT` | Any expression without columns |
| `serial`, `GENERATED … AS IDENTITY` | Numbers from 1 on, `BY DEFAULT` or `ALWAYS`. An identity can have the options of a [sequence](#sequences), as in `GENERATED ALWAYS AS IDENTITY (START WITH 100)` |

Use `REFERENCES parent(id) DEFERRABLE INITIALLY DEFERRED` to insert a child before
its parent in one transaction. The parent must exist by `COMMIT`. With just
`DEFERRABLE`, checks start at the end of each statement. `SET CONSTRAINTS ALL DEFERRED`
postpones them. Use `ALTER TABLE child ALTER CONSTRAINT name DEFERRABLE`
to change the rule for an existing foreign key. To check one constraint early, run `SET CONSTRAINTS name IMMEDIATE`.
A missing parent gives SQLSTATE `23503`. A failed commit rolls back the transaction.
`RESTRICT`, `CASCADE`, `SET NULL` and `SET DEFAULT` still act during the statement.

To start enforcing a foreign key before cleaning up old rows, run
`ALTER TABLE child ADD CONSTRAINT link FOREIGN KEY (parent_id) REFERENCES parent(id) NOT VALID`.
New references must match. The first update to an old row in a transaction can
leave its reference unchanged. A second update checks the reference again, even
if it only changes another column. After fixing old rows, run `ALTER TABLE child VALIDATE CONSTRAINT link`.
If validation fails, `pg_constraint.convalidated` stays false. With `MATCH FULL`,
a composite key must have either all its values or none.

You can also add a `CHECK` with `NOT VALID`. Each insert or update must pass
the check, even if it changes only a column outside the condition.

A server can have [several databases](/docs/connect#several-databases), each with tables of its own.

A table can also be made of a query. It has the columns of that with their types, and no keys, checks or defaults:

```sql run
CREATE TABLE large (id, title) AS
  SELECT id, name FROM city WHERE people > 1000000;
CREATE TABLE IF NOT EXISTS small AS SELECT * FROM city WITH NO DATA;
DROP TABLE large, small;
```

`WITH (fillfactor = 75)` behind a table or an index changes nothing, since LemmaDB has no pages that could keep room.

Whatever makes, changes or drops a table or an index is part of the transaction it is in, so a `ROLLBACK` undoes it. If the table is there already, it first waits until every transaction that has written to the table has ended. Whoever begins to write to it meanwhile waits for it in turn.

`REINDEX INDEX by_name` rebuilds the table and its indexes in one transaction. All rows must fit in the transaction size limit.

An index is a sorted one, as PostgreSQL's `btree`. LemmaDB uses it for three things:

- To find rows. The `WHERE` has to give the first column a value with `=`, or a range such as `people > 1000`. After a column with `=`, the same goes for the next one. For `IN` and `OR`, LemmaDB looks up each value or each condition by itself, if there are at most 1000 and an index helps with every one of them. The values can come from a subquery, if they have no more than 1 MiB together. `LIKE` doesn't use an index.
- To begin with the first rows of an order. The query has to read one table, with a small `LIMIT` and `ORDER BY` with one column. That has to be the last column of the index, and the `WHERE` has to give each column before it a value with `=`. `min` and `max` of a column are found in the same way, in a query with no `GROUP BY` and no other aggregates.
- To join. The join has to give the first columns of the index a value with `=`. Tables are joined in the order in which you write them, and only an index of the next one can help. It does so for up to 1000 rows of the tables before it. For more, LemmaDB reads the whole next table. So begin with the table that gives few rows. With a `RIGHT JOIN`, that is the one on its right, and a `FULL JOIN` uses no index. If joins in parentheses or a query in `FROM` stand in place of the next table, an index of the first table in there helps. For a subquery that uses columns of the query around it, the same goes for the first 1000 times that it runs.

Otherwise it reads the whole table. It does so too if a `WHERE` finds more than a small part of a table, since that is quicker. `EXPLAIN` says which way a statement takes.

### Range partitions

Choose one `smallint`, `integer` or `bigint` column. Each child includes the
lower bound and excludes the upper bound. A query on the parent reads all
children. Inserts and updates through the parent send each row to the child
that covers its key. A null key or a key outside every range gives
error `23514`.

```sql run
CREATE TABLE events (id integer, label text) PARTITION BY RANGE (id);
CREATE TABLE early_events PARTITION OF events FOR VALUES FROM (0) TO (10);
CREATE TABLE late_events PARTITION OF events FOR VALUES FROM (10) TO (20);
INSERT INTO events VALUES (9, 'first'), (10, 'second');
SELECT * FROM late_events;
DROP TABLE events;
```

### List partitions

Use `PARTITION BY LIST (zone)` to route rows by a single integer, text, varchar or boolean column. A child declared with `FOR VALUES IN ('north', 'west')` takes those two values. A list can include `NULL`. Use `DEFAULT` for one child that receives the remaining values. A key cannot belong to more than one child.

### Hash partitions

Use `PARTITION BY HASH (id)` for one integer, boolean, text or varchar column. For two partitions, give one child `FOR VALUES WITH (MODULUS 2, REMAINDER 0)` and the other `FOR VALUES WITH (MODULUS 2, REMAINDER 1)`. The remainder comes from the hash of the value. Hash partitions have no default child. An insert fails if no child accepts its hash.

### Managing partitions

Use `ALTER TABLE ... ATTACH PARTITION` to attach a table with the same columns.
LemmaDB checks every existing row against the new bounds first.
A write to a child must stay within its bounds. Dropping or truncating the
parent also drops or truncates its children. Range partitions need finite
integer bounds. All three methods use a single key column. A primary key or unique index on the parent must
include that column as a plain key. An `INCLUDE` column does not count.
Indexes on the parent apply to current and future children. For example,
`CREATE UNIQUE INDEX by_label ON events (id, lower(label))` checks each
pair in its partition. Run `REINDEX INDEX by_label` outside a transaction
block to rebuild the child indexes. Drop the parent index to remove the attached indexes together.
Children can also have their own indexes.

Define a foreign key on the parent to enforce it in every partition, including
tables you attach later. A foreign key can also reference the parent. If a
cascading update changes the partition key, LemmaDB moves the row to the
matching partition. If no partition accepts it, the statement fails.

New partitions inherit `CHECK` constraints and column defaults. A table you
attach must already have the same checks and defaults. Triggers, defaults
that call sequences, generated columns, row locks on the parent and nested
partitions are unsupported.

### Temporary tables

A temporary table belongs to one connection. If a permanent table has the same
name, use `public.name` to reach it. Rows survive a commit by default (`ON COMMIT PRESERVE ROWS`).
Choose `ON COMMIT DELETE ROWS` to empty the table at commit or `ON COMMIT DROP`
to remove it. Use an explicit transaction with either option. Rollback and savepoints
restore the previous rows and definitions. Closing the connection, `DISCARD TEMP`
or `DISCARD ALL` removes the tables.

```sql run
CREATE TEMP TABLE notes (id int NOT NULL, note text DEFAULT 'unread');
INSERT INTO notes (id) VALUES (1);
SELECT * FROM notes;
DROP TABLE notes;
```

Rows stay in memory and never enter the database log or dump. You can use
`DEFAULT`, `NOT NULL`, `CHECK`, primary keys, unique constraints and direct
column indexes. Temporary indexes enforce uniqueness by scanning local rows.
The session catalog and errors use the schema name `pg_temp` without a session number.
A temporary table can reference another temporary table in the same session.
Use `ALTER TABLE` to add, validate, defer or drop a foreign key. If the parent
uses `ON COMMIT DELETE ROWS`, give the child the same setting to prevent a
commit from leaving rows without a parent.

Keep temporary and permanent tables in separate `DROP` and `TRUNCATE` statements.
Other `ALTER TABLE` operations, domains, identity and generated columns and triggers
on temporary tables are unsupported.

### Scalar functions

`CREATE FUNCTION triple(int) RETURNS int LANGUAGE sql AS 'SELECT $1 * 3'` defines a function you can call as `triple(4)`.
SQL bodies can return an expression or select one value from one ordinary table. PL/pgSQL bodies accept a `BEGIN` block with a `RETURN` expression,
an optional `IF ... THEN RAISE EXCEPTION` guard and a handler for `division_by_zero`.
A `DO` block can raise one literal notice.

Functions can share a name when their argument types differ. Qualify a function with its schema or let `search_path` find it. Use `DROP FUNCTION triple(int)` to remove that signature. Definitions are in `lemma_schema`.

For a lookup, use a SQL body such as `SELECT price FROM products WHERE id = $1`. Named arguments work too. The caller needs permission to read the table. A direct query returns the first row, or null for no rows. Use `ORDER BY` to control which row comes first. An explicit scalar subquery such as `SELECT (SELECT price FROM products WHERE id = $1)` raises an error if several rows match. Joins, row locks, writes and calls to other user functions in these bodies are unsupported.

### Domains

Use `CREATE DOMAIN score AS int DEFAULT 7 CHECK (VALUE BETWEEN 0 AND 10)` to share a rule across columns.
Casts and writes check the value. The default applies when a column has none of its own.
`ALTER DOMAIN score ADD CHECK (VALUE < 9)` checks existing rows before changing the rule.
Drop dependent tables before dropping the domain. Results have the underlying type.
`ALTER TABLE` on tables with domain columns is unsupported.

### Stored generated columns

Use `total integer GENERATED ALWAYS AS (units * price) STORED` for integer arithmetic on
other integer columns of the row. Omit the column when writing, or pass `DEFAULT`.
The value is computed after row triggers and before constraints. Virtual columns, chained
expressions, foreign keys on the same table and altering the table are unsupported.

### Row triggers

A `BEFORE INSERT` or `BEFORE UPDATE` trigger can assign one column of `NEW` and return the changed row.
The expression can use the proposed values. LemmaDB runs the triggers in name order before checking constraints.
Use `ALTER TABLE ... DISABLE TRIGGER name` or `ENABLE TRIGGER name` to change one.
An `AFTER` row trigger can log changes once the statement has finished changing rows. Use `OLD` for the row before an update or delete and `NEW` for the row after an insert or update. The new row includes stored generated values. An exception rolls back the statement and its audit rows.

For row or statement triggers, use `UPDATE OF qty, price` to watch particular
columns. Even `SET qty = qty` counts as an update of `qty`. If you watch a
stored generated column, assigning one of its inputs counts too.

### Statement triggers

On ordinary permanent tables a statement trigger runs once per event, even
when no rows change. It can run before or after `INSERT`, `UPDATE`, `DELETE`
or `TRUNCATE`. An upsert with `DO UPDATE` fires both insert and update events.
`COPY FROM` fires one insert event for the whole copy.

```sql run
CREATE TABLE shipments (id int);
CREATE TABLE changes (operation text, source_table text);
CREATE FUNCTION record_change() RETURNS trigger LANGUAGE plpgsql AS $$
  BEGIN INSERT INTO changes VALUES (TG_OP, TG_TABLE_NAME); RETURN NULL; END $$;
CREATE TRIGGER changed AFTER INSERT OR DELETE ON shipments
  FOR EACH STATEMENT EXECUTE FUNCTION record_change();
INSERT INTO shipments VALUES (1), (2);
DELETE FROM shipments WHERE id = 3;
SELECT * FROM changes ORDER BY operation;
DROP TABLE shipments;
DROP FUNCTION record_change();
DROP TABLE changes;
```

Use a no-argument trigger function. The supported PL/pgSQL block can insert an audit row, raise a notice or raise an exception before returning.

An `AFTER UPDATE` trigger can use `REFERENCING OLD TABLE AS prior NEW TABLE AS fresh` to read all the rows that changed. For an insert use only `NEW TABLE`, and for a delete use only `OLD TABLE`. An audit function can run `INSERT INTO totals SELECT count(*) FROM fresh`, even if the count is zero. Its query can join the transition tables, filter rows and use selected aggregates. Other source tables, subqueries, chained trigger writes, `WHEN` and statement triggers on cascading foreign key changes are unsupported.

### Enum expressions

Use `CREATE TYPE mood AS ENUM ('low', 'high')` to compare literals in declaration order.
For example, `'low'::mood < 'high'` is true. Use `enum_first`, `enum_last` or `enum_range` with
`NULL::mood` to read the labels. You can add a value before or after another, rename a value,
or drop the type. Commit a newly added label before using it.

Use an enum as a column type, with a literal default if needed. Sorts and indexes follow the order of the labels. Adding or renaming a label updates stored values and defaults. Enum arrays and some alterations with dependent views, checks or triggers are unsupported.
The type identifiers can change after compaction.

Use `CREATE TYPE point_pair AS (x integer, y integer)` to name a group of fields. Cast a row with `ROW(3, 4)::point_pair` and read the first field with `(ROW(3, 4)::point_pair).x`. Use the type for a column, for example `CREATE TABLE dots (id int, position point_pair)`. Write the whole value with `INSERT INTO dots VALUES (1, ROW(3, 4))`, change one field with `UPDATE dots SET position.x = 5 WHERE id = 1` and read it with `SELECT (position).x FROM dots`. The row or an individual field can be null.

You can rename a type or move it to a different schema. Changes to its fields are restricted while table columns depend on it. Use one field assignment per column in an update. You can compare records of the same type and sort them by their fields. Binary parameters and binary `COPY` accept records whose field types match the declaration. LemmaDB rejects unknown field type IDs even in cases where PostgreSQL accepts them. Whole-record indexes, non-null defaults and nested composite fields are unsupported.

To see what tables there are, ask for `SELECT * FROM lemma_schema`. It has the name of each table, each index, each sequence and each view, and the statement that makes it. An index of a `PRIMARY KEY` or a `UNIQUE` has none, since the table's statement makes it too, and the sequence of a `serial` column isn't listed for the same reason. Tools ask [PostgreSQL's catalog](#the-catalog) instead.

## Changing tables

```sql run
ALTER TABLE city
  ADD COLUMN IF NOT EXISTS mayor text DEFAULT 'nobody' NOT NULL,
  ALTER COLUMN country SET NOT NULL,
  ADD CONSTRAINT much CHECK (people < 100000000);
ALTER TABLE city RENAME COLUMN mayor TO head;
ALTER TABLE city
  ALTER COLUMN country DROP NOT NULL,
  ALTER COLUMN head TYPE varchar(40) USING left(head, 40),
  DROP CONSTRAINT much;
ALTER TABLE city DROP COLUMN head;
ALTER INDEX city_country_people_idx RENAME TO city_people;
```

| Action | What works |
|---|---|
| `ADD COLUMN` | With all that `CREATE TABLE` takes for a column |
| `DROP COLUMN` | Each index, key and check that has the column in it goes too |
| `ALTER COLUMN` | `SET` and `DROP` of `DEFAULT` and `NOT NULL`, and `TYPE` with or without `USING` |
| `ALTER COLUMN` for an identity | `ADD GENERATED ALWAYS AS IDENTITY` or `BY DEFAULT`, `DROP IDENTITY`, `SET GENERATED`, `RESTART WITH 100`, and `SET` with an option of its [sequence](#sequences), such as `SET INCREMENT BY 10` |
| `ADD CONSTRAINT`, `DROP CONSTRAINT` | For `CHECK`, `UNIQUE` and `PRIMARY KEY`, also `USING INDEX` |
| `RENAME` | For the table, a column or a constraint, and in `ALTER INDEX` for an index |
| `OWNER TO` | Changes nothing. It takes the name of the user who is connected, since there is no other one |

Dropping a column, a key or, in a transaction with other statements, an index writes all rows of the table again. So does a new column, a type that is kept in another way, another type for a column in one of several unique indexes, and an index or a key that is made in such a transaction. All of them have to fit into the [64 MiB](#limits) of one transaction. For a larger table there is an error, and it stays as it was. Then make a new table, copy the rows in several transactions, drop the old one, and rename the new one.

A new name, default, check or `NOT NULL`, a type with more room, such as `bigint` for an `int`, and an index or a key that is made by itself leave the rows where they are. So they work for a table of any size.

## Sequences

A sequence gives one number after the other to whoever asks. LemmaDB makes one for each `serial` and each identity column, and you can make others:

```sql run
CREATE SEQUENCE ticket AS integer START WITH 1000 INCREMENT BY 10;
CREATE TABLE visitor (
  number int DEFAULT nextval('ticket') PRIMARY KEY,
  name text
);
INSERT INTO visitor (name) VALUES ('Ann'), ('Ben') RETURNING number;
SELECT currval('ticket'), lastval();
SELECT nextval('ticket') AS number, name FROM city;
SELECT setval('city_id_seq', coalesce(max(id), 1)) FROM city;
ALTER SEQUENCE ticket OWNED BY visitor.number;
ALTER SEQUENCE ticket RESTART WITH 2000;
SELECT last_value, is_called FROM ticket;
DROP TABLE visitor;
```

| Statement or function | What it does |
|---|---|
| `CREATE SEQUENCE`, `ALTER SEQUENCE` | They take `AS` with a type of whole numbers, `INCREMENT BY`, `MINVALUE`, `MAXVALUE`, `START WITH`, `CYCLE` and `OWNED BY`. `ALTER SEQUENCE` has `RESTART` and `RENAME TO` too |
| `DROP SEQUENCE` | If the default of a column uses the sequence, it only goes with `CASCADE`, which takes that default away |
| `nextval('ticket')` | Gives the next number |
| `currval('ticket')`, `lastval()` | Give the last number that this session got from `nextval`, for one sequence or for any |
| `setval('ticket', 50)` | Makes 50 the last number, so that the next one comes after it. With `false` behind the 50, it is the next one itself |
| `pg_get_serial_sequence('city', 'id')` | Gives the name of the sequence behind a column, which is `public.city_id_seq` here |

The sequence of a `serial` or an identity column has the names of its table and its column in its own, as in `city_id_seq`, and all of this works for it too. It goes together with the column. So does one that you have given to a column with `OWNED BY`.

A number that was used isn't given again, even after a `ROLLBACK`. Only those of a transaction that is still open when LemmaDB stops can come again. What `ALTER SEQUENCE` has done is undone by a `ROLLBACK`, and what `setval` has done isn't.

`nextval` and `setval` can stand in `VALUES`, behind `SET` and `DEFAULT`, and in the list of a query without `ORDER BY` and `DISTINCT`. Elsewhere they are refused, since it would depend on LemmaDB's way through the rows who gets which number. The name of the sequence can be a text or a parameter, but can't come from a row.

## Changing rows

```sql run
INSERT INTO country VALUES ('NO', 'Norway'), ('IT', 'Italy');
INSERT INTO city (name, country, people)
  VALUES ('Oslo', 'NO', 709000), ('Rome', 'IT', DEFAULT)
  RETURNING id, people;
INSERT INTO city (name) SELECT 'Town ' || n FROM generate_series(1, 3) AS n;
INSERT INTO country VALUES ('IT', 'Italia') ON CONFLICT DO NOTHING;
INSERT INTO country VALUES ('IT', 'Italia')
  ON CONFLICT (code) DO UPDATE SET name = excluded.name;
UPDATE city AS c SET people = people + 1, added = DEFAULT
  WHERE c.country = 'NO' RETURNING *;
DELETE FROM city WHERE name LIKE 'Town%';
```

`ON CONFLICT` can name the columns of a unique index or a key with `ON CONSTRAINT`, and `DO UPDATE` can have a `WHERE`. `INSERT INTO … DEFAULT VALUES` works too. After `INSERT INTO city AS c`, `DO UPDATE` and `RETURNING` call the table `c`.

A column with `GENERATED ALWAYS AS IDENTITY` takes no number of yours, unless `OVERRIDING SYSTEM VALUE` stands in front of `VALUES`. With `OVERRIDING USER VALUE`, each identity gets its next number instead of the one that you give.

`TRUNCATE city, country` empties both tables at once, and it does so for tables of any size. The numbers of their columns go on, or start over if `RESTART IDENTITY` stands behind the names.

## Queries

Use `GROUP BY ROLLUP(a,b)` for subtotals and a grand total, `CUBE(a,b)` for every combination
or `GROUPING SETS ((a),(b),())` for an explicit list. Each query accepts one such clause.
A cube has at most 12 keys and an explicit list has at most 4,096 sets. For a discrete median,
use `percentile_disc(0.5) WITHIN GROUP (ORDER BY price)` with one literal fraction and one key.

`UPDATE … FROM` and `DELETE … USING` accept one additional table. Each target row changes once.

### MERGE

Use a table or a query as the source of changes. For each candidate row, the first applicable `WHEN` decides what to do.

```sql
MERGE INTO stock AS t
USING (VALUES (1, 4), (2, 9)) AS s(id, qty) ON t.id = s.id
WHEN MATCHED AND s.qty = 0 THEN DELETE
WHEN MATCHED THEN UPDATE SET qty = s.qty
WHEN NOT MATCHED THEN INSERT (id, qty) VALUES (s.id, s.qty)
RETURNING merge_action(), t.id, t.qty;
```

`NOT MATCHED BY SOURCE` acts on target rows missing from the input. `DO NOTHING` skips a row. Changing a target row twice in one statement fails the statement and undoes its changes. LemmaDB reads both inputs into memory and compares each source row with every target row. If a target changes during a wait, the transaction may need a retry. Use `merge_action()` as a separate output column. View targets, correlated subqueries in actions and `RETURNING WITH` aliases are unsupported.
Make the match unique when the source provides values. Only target columns can be returned.
A single `INSERT`, `UPDATE` or `DELETE` with `RETURNING` can supply a `WITH` query.
The outer `SELECT` can read those rows, with no other tables or subqueries.
An outer `LIMIT` leaves the number of changed rows alone.

```sql run
SELECT DISTINCT country FROM city WHERE people > 0
  ORDER BY country DESC NULLS LAST LIMIT 10 OFFSET 0;
SELECT c.name, co.name AS country
  FROM city c
  LEFT JOIN country co ON co.code = c.country
  ORDER BY 2, 1 FETCH FIRST 5 ROWS ONLY;
SELECT people FROM city ORDER BY people DESC FETCH FIRST 2 ROWS WITH TIES;
SELECT country, count(*) AS cities, sum(people) AS people
  FROM city
  GROUP BY country
  HAVING count(*) > 0
  ORDER BY people DESC;
EXPLAIN (COSTS OFF) SELECT * FROM city WHERE id = 1;
```

`DISTINCT ON` keeps the first row for each value of what stands in its parentheses. Which one is the first, `ORDER BY` says, and it has to begin with the same. So this gives the largest city of each country:

```sql run
SELECT DISTINCT ON (country) country, name FROM city
  ORDER BY country, people DESC NULLS LAST;
```

A window function keeps each city in the result. Here the largest city in each country ranks first.
Tied cities share a rank. After two cities tie for first, `rank()` gives the next city 3 and `dense_rank()` gives it 2.
`row_number()` gives each row its own number.
`percent_rank()` gives the fraction of rows before the first tie, dividing by the partition size minus one.
It gives zero for a single row. `cume_dist()` includes ties and divides by the full partition size.
Use `IGNORE NULLS` before `OVER` to skip null values in `lag`, `lead`, `first_value`, `last_value` and `nth_value`.
The default, `RESPECT NULLS`, counts them.

Aggregate windows also accept `every`, `bit_and`, `bit_or`, `bit_xor`, `var_pop`, `var_samp`, `variance`, `stddev_pop`, `stddev_samp` and `stddev`. For reproducible floating-point results, include a unique tie breaker in the window order.

A `GROUPS` frame counts sets of tied rows. For example, `GROUPS BETWEEN 1 PRECEDING AND CURRENT ROW` includes the current group and the previous group. With `ROWS`, `RANGE` or `GROUPS`, use `EXCLUDE CURRENT ROW` to skip the current row, `EXCLUDE GROUP` to skip its entire group or `EXCLUDE TIES` to keep the current row and skip its peers. The default is `EXCLUDE NO OTHERS`.

```sql run
SELECT name, rank() OVER (PARTITION BY country ORDER BY people DESC NULLS LAST)
  FROM city ORDER BY country, id;
```

Tables are joined with `JOIN`, `LEFT JOIN`, `RIGHT JOIN` or `FULL JOIN` and a condition behind `ON`, with `CROSS JOIN` or with a comma. Join large tables by equations with one of them on each side, such as `c.country = co.code`. LemmaDB takes all of these together, and finds the rows that fit with a hash table. Any other condition is tested for each pair of rows that the equations leave. As in PostgreSQL, a `FULL JOIN` has to have such an equation, or a condition without any column.

`USING (code)` in place of `ON` compares the columns called `code` of both sides, and `NATURAL` in front of a join does so for each name that they share. Such a column is there only once behind the join. After a `FULL JOIN`, it has its value from the side that has one. A join can also stand in parentheses on either side of another one, with a name of its own if you like:

```sql run
SELECT code, c.name, country.name AS country
  FROM (SELECT country AS code, name FROM city) AS c FULL JOIN country USING (code)
  ORDER BY code, 2;
SELECT country.name, seen.name AS city, visits
  FROM country LEFT JOIN (
    city NATURAL JOIN (VALUES ('Rome', 3), ('Oslo', 1)) AS v (name, visits)
  ) AS seen ON seen.country = country.code
  ORDER BY 1, 2;
```

Behind a `LEFT JOIN` or a `FULL JOIN`, what is in parentheses is joined by itself, and so is what stands before a `RIGHT JOIN`. So write the table first there that has [an index](#tables-and-indexes) for the condition behind `ON`.

A schema groups tables and other objects under one name. You can name the schema in a query, even before a column reference.

```sql run
SELECT public.city.name FROM public.city WHERE public.city.id = 1;
```

In front of `public` the name of the database can stand, as in `shop.public.city`. One statement can't reach another database.

Use `CREATE SCHEMA` for a separate set of tables, views, indexes, sequences, enums, composite types and domains.
The first available schema on `search_path` receives new tables. For reads,
LemmaDB searches in order and skips missing schemas and those the role
cannot use. Each session has its own path.

```sql run
CREATE SCHEMA inventory;
CREATE TABLE inventory.products (id int PRIMARY KEY);
SET search_path = inventory, public;
INSERT INTO products VALUES (7);
SELECT current_schema(), id FROM inventory.products;
RESET search_path;
DROP TABLE inventory.products;
DROP SCHEMA inventory;
```

Grant `USAGE` on the schema and the appropriate privileges on each object.
For example, a reader needs both `GRANT USAGE ON SCHEMA inventory TO reader`
and `GRANT SELECT ON inventory.products TO reader`. To let a role create
its own objects, grant `CREATE` too. Removing that grant leaves its existing
tables in place. Range partitions can live in a different schema from their parent.

```sql run
CREATE ROLE dispatcher;
CREATE ROLE packer;
CREATE SCHEMA shipments AUTHORIZATION dispatcher;
GRANT USAGE, CREATE ON SCHEMA shipments TO packer;
SET ROLE packer;
CREATE TABLE shipments.boxes (id serial PRIMARY KEY);
INSERT INTO shipments.boxes DEFAULT VALUES;
RESET ROLE;
ALTER SCHEMA shipments OWNER TO packer;
DROP SCHEMA shipments CASCADE;
DROP ROLE packer, dispatcher;
```

To let a role pass on a schema privilege, add `WITH GRANT OPTION`.
Use `GRANTED BY` to name the grantor. Revoking the option keeps the
privilege itself. If other grants depend on it, `RESTRICT` refuses the
change and `CASCADE` removes grants that lose their last source of authority.

Changing the owner of `public` and revoking its default `USAGE` from
`PUBLIC` are unsupported.

The database owner can rename a user schema. Grants, views and foreign keys
follow the rename, including references from other schemas. A session's
`search_path` keeps its original list of names. Update it if needed.

```sql run
CREATE SCHEMA supply;
CREATE DOMAIN supply.units AS int CHECK (VALUE > 0);
CREATE TYPE supply.phase AS ENUM ('packed', 'sent');
CREATE TABLE stock_count (n supply.units);
ALTER SCHEMA supply RENAME TO dispatch;
INSERT INTO stock_count VALUES (2);
SELECT pg_typeof(n), enum_range(NULL::dispatch.phase) FROM stock_count;
DROP TABLE stock_count;
DROP SCHEMA dispatch CASCADE;
```

Use `ALTER TYPE dispatch.phase RENAME TO stage` to rename an enum and
`ALTER DOMAIN dispatch.units SET SCHEMA public` to move a domain.
Both commands accept `RENAME TO` and `SET SCHEMA`. Columns keep using
their original domain. Its existing constraints keep their names.

Remove dependencies in other schemas before dropping a domain's schema.
Functions and triggers keep their bindings through a schema rename. Renaming `public` is unsupported.
Dropping `public` with `CASCADE` clears
its contents and leaves the schema available. Identifiers cannot contain U+001F.

A query in parentheses can stand for one value, behind `IN`, behind `EXISTS`, behind `ANY` or `ALL` of a comparison, behind `ARRAY`, and in `FROM`:

```sql run
SELECT name FROM city WHERE people = (SELECT max(people) FROM city);
SELECT name FROM city
  WHERE country IN (SELECT code FROM country WHERE name LIKE 'I%');
SELECT code, (SELECT count(*) FROM city WHERE country = c.code) AS cities
  FROM country c
  WHERE EXISTS (SELECT 1 FROM city WHERE country = c.code);
SELECT name FROM city c
  WHERE people >= ALL (SELECT people FROM city WHERE country = c.country);
SELECT code, ARRAY(SELECT name FROM city WHERE country = c.code ORDER BY name)
  FROM country c;
SELECT round(avg(c.cities), 1)
  FROM (SELECT country, count(*) AS cities FROM city GROUP BY country) AS c;
```

Such a query can use the columns of the queries around it. If it uses none, LemmaDB runs it once, before it reads the tables of the statement around it. Otherwise it is asked for each row, and what it gave is remembered for the same values. Tie it to the row by an equation, as `country = c.code` does. Then its rows are found with an index or a hash table, and without one, every row of the one table is compared with every row of the other.

In `FROM`, a query can use the columns of all that stands on its left only with `LATERAL` in front of it. Then it runs for each row there, and each gets rows of its own, such as the largest ones of a group. Behind `LEFT JOIN LATERAL`, a row stays even if it gets none:

```sql run
SELECT co.name, big.name AS city
  FROM country co LEFT JOIN LATERAL (
    SELECT name FROM city WHERE country = co.code ORDER BY people DESC LIMIT 1
  ) AS big ON true
  ORDER BY 1;
```

A condition about a query in `FROM` works as if it stood in there, so an index can help with it. If the query has `GROUP BY`, `DISTINCT`, `LIMIT` or `UNION`, or if it comes from a `WITH`, put the condition inside yourself. For `NOT IN`, leave out what is `NULL` with a `WHERE`, since nothing is `NOT IN` a list with a `NULL`.

`UNION` gives the rows of several queries, `INTERSECT` those that are in both of two, and `EXCEPT` those of the first that aren't in the second:

```sql run
SELECT name FROM city UNION SELECT name FROM country ORDER BY name;
SELECT code FROM country EXCEPT SELECT country FROM city;
SELECT count(*) FROM (
  (SELECT people FROM city ORDER BY id LIMIT 1) UNION ALL SELECT 0
) AS x;
```

Each of them gives equal rows only once. With `ALL` behind it, `UNION` gives all rows, and a row in one query of the other two stands for a single one in the other. `INTERSECT` binds more tightly than the others. An `ORDER BY` or a `LIMIT` at the end is for all rows together. Put a query in parentheses to give it its own.

`VALUES` is a query too, with rows that you write yourself. Its columns are called `column1`, `column2` and so on. In `FROM`, a list behind the alias gives the columns of anything other names:

```sql run
VALUES (1, 'one'), (2, 'two') ORDER BY column1 DESC;
SELECT c.name, x.visits
  FROM city c JOIN (VALUES ('Rome', 3), ('Oslo', 1)) AS x (town, visits) ON x.town = c.name;
```

A function can stand in `FROM` as well. Its column is called like the function, or like the alias if it has one. It can use the columns on its left without `LATERAL`, and `WITH ORDINALITY` behind it numbers its rows:

```sql run
SELECT * FROM current_schema();
SELECT code, n, letter
  FROM country, generate_series(1, length(code)) AS n, substr(code, n, 1) AS letter
  WHERE name = 'Italy';
SELECT * FROM generate_series(10, 30, 10) WITH ORDINALITY AS g (value, place);
SELECT day::date FROM generate_series(date '2026-02-27', '2026-03-01', '1 day') AS day;
```

`unnest` gives a row for each entry of an array. Several arrays stand side by side, and `NULL` fills up the shorter ones:

```sql run
SELECT * FROM unnest(ARRAY['PE', 'UA', 'AT'], ARRAY['Peru', 'Ukraine']) AS new (code, name);
```

So `INSERT INTO country SELECT * FROM unnest($1::text[], $2::text[])` adds any number of rows with two parameters.

In the list of a query, a function that gives rows makes so many of each row, and none of a row for which it gives nothing. Several of them go side by side too:

```sql run
SELECT name, generate_series(1, length(code)) AS n, unnest(string_to_array(code, NULL)) AS letter
  FROM country WHERE name LIKE 'I%' ORDER BY name, n;
```

In a query with groups, it can only stand in what `GROUP BY` names, as in `SELECT unnest(tags) AS tag, count(*) FROM post GROUP BY tag`.

`WITH` gives names to queries for the statement behind it, which can be a `SELECT`, `INSERT`, `UPDATE` or `DELETE`. After `RECURSIVE`, such a query can read its own rows too, in the last part of a `UNION`. That part runs again for the rows that it has just made, until there are no new ones:

```sql run
WITH small AS (SELECT * FROM city WHERE people < 1000)
  SELECT name, (SELECT count(*) FROM small) AS of FROM small;
WITH RECURSIVE powers (n, two) AS (
  VALUES (0, 1) UNION ALL SELECT n + 1, two * 2 FROM powers WHERE n < 10
) SELECT * FROM powers WHERE n > 8;
```

Each of these queries runs once, when its rows are first needed, and everybody gets the same ones, also from `gen_random_uuid()`. All of its rows stay in memory until the statement ends. So put a condition inside of it and not behind it, as for a query in `FROM`. `MATERIALIZED` and `NOT MATERIALIZED` change nothing about that. A recursion without an end goes on until the rows are enough for a `LIMIT`, or until `statement_timeout` or the limit for memory stops it. With `UNION` instead of `UNION ALL`, a row that is there already isn't new, and that ends one that goes in a circle.

## Views

Use `CREATE TEMP VIEW current_rows AS SELECT * FROM scratch` for a temporary table named `scratch`. A view that reads a temporary table or view is temporary even if you omit `TEMP`. The session can rename it, drop it or remove it and its dependents with `CASCADE`. Other sessions cannot see it. A temporary view can also select constants. Permanent source tables and temporary materialized views are unsupported.

A view is a query with a name. Other queries read it like a table, and it shows what its own query gives at that moment:

```sql run
CREATE VIEW large AS SELECT name, people FROM city WHERE people > 1000000;
SELECT name FROM large ORDER BY people DESC;
CREATE OR REPLACE VIEW large AS
  SELECT name, people, country FROM city WHERE people > 1000000;
CREATE VIEW per_country (code, cities) AS
  SELECT country, count(*) FROM large GROUP BY country;
SELECT * FROM per_country ORDER BY code;
DROP VIEW large, per_country;
```

A view keeps its columns. A `*` in it means those that the table had then, also after the table has got another one. The view goes on to read its tables if they or their columns are called otherwise later. `CREATE OR REPLACE` gives a view another query, which has the same columns with the same types, and maybe more behind them. `ALTER VIEW` has `RENAME TO` and `RENAME COLUMN`.

What a view uses can't be dropped, and the error names the view. With `CASCADE`, the views go too. So `DROP TABLE city CASCADE` drops all views that read the table, and `ALTER TABLE city DROP COLUMN people CASCADE` those that use the column. A column that a view uses can't get another type. Drop the view first, and make it again in the same transaction.

A condition about a view works as if it stood in there, as it does for a query in `FROM`, so an index of the table helps with it. A view with `GROUP BY`, `DISTINCT`, `LIMIT` or `UNION` runs to its end first. So put the condition into such a view if its table is large.

`CREATE MATERIALIZED VIEW totals AS SELECT ...` stores the query result. Changes to the source tables
appear after `REFRESH MATERIALIZED VIEW totals`. A refresh replaces the rows in a transaction.
The result must fit the transaction limit. A SQL dump recreates the view from the restored tables,
so restoring can bring an old materialized view up to date.

Use `WITH NO DATA` at creation or refresh to leave the view unpopulated. Run a regular refresh before reading it. You can create indexes on the view. To use `REFRESH MATERIALIZED VIEW CONCURRENTLY totals`, populate the view first and create a unique index on ordinary columns that covers all rows. Readers keep their snapshots during the refresh. The engine still replaces the whole result. You must own the view or be a superuser. Grants of `MAINTAIN` are unsupported.

You can insert, update or delete through a view that selects columns directly from one table. The view can filter those rows and give the columns other names. Use `WITH CHECK OPTION` to reject inserts and updates that would leave the new row outside the view. Without it a write can succeed even if the row is then invisible. `LOCAL` and `CASCADED` apply the same condition for a single view. Writes through joined, nested or grouped views and `ON CONFLICT` through a view are unsupported. A view can't read a sequence or a parameter, use `nextval` or an advisory lock, or have a name as a `regclass` in it, as in `'city'::regclass`. If only a schema tells two entries of `FROM` apart, as `public.city` and `country AS city`, give one of them another alias. It can't make JSON out of the whole row of a table either, as `to_jsonb(city)` does, but it can with the row of a subquery: `SELECT to_jsonb(a) FROM (SELECT id, name FROM city) AS a`.

## Transactions

```sql run
BEGIN ISOLATION LEVEL REPEATABLE READ;
COMMIT;
START TRANSACTION;
SET TRANSACTION ISOLATION LEVEL REPEATABLE READ;
ROLLBACK;
VACUUM;
```

| Level | What a statement sees | What can still happen |
|---|---|---|
| `READ COMMITTED`, if you don't say | What was committed when the statement began, and the transaction's own changes | Two reads in one transaction can differ |
| `REPEATABLE READ` | What was committed when the transaction's first statement began, and its own changes | Write skew: two transactions each read what the other one changes, and both commit |
| `READ UNCOMMITTED` | The same as `READ COMMITTED`, as in PostgreSQL | |
| `SERIALIZABLE` | A fixed snapshot and the transaction’s own changes | A writer gets `40001` if another transaction commits changes anywhere in this database after the snapshot. Retry the whole transaction. |

`REPEATABLE READ` is what the literature calls snapshot isolation. If such a transaction wants to change a row that another one has changed since its snapshot, it fails with `40001` and has to start over. When two transactions wait for each other, one of them fails with `40P01`.

After an error, a transaction only takes its end, as in PostgreSQL, with [one exception](#differences-from-postgresql). A `COMMIT` rolls it back then, just as a `ROLLBACK` does.

If only a part of a transaction can go wrong, put a `SAVEPOINT` before it. `ROLLBACK TO` takes back everything that came after, also after an error, and then the transaction goes on:

```sql run
BEGIN;
INSERT INTO country (code, name) VALUES ('PT', 'Portugal');
SAVEPOINT cities;
DELETE FROM city;
SELECT count(*) FROM city;
ROLLBACK TO cities;
SELECT count(*) > 0 AS are_back FROM city;
RELEASE cities;
COMMIT;
```

That goes for rows, tables, indexes and settings, and whoever waited for one of them goes on at once. `RELEASE` keeps the changes and only forgets the savepoint, as `COMMIT` does with all of them. Names can repeat, and then the last one counts.

`BEGIN READ ONLY` begins a transaction in which nothing can write. `INSERT`, `CREATE TABLE`, `nextval` and all others that would do so fail with `25006`:

```sql run
BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;
SELECT count(*) > 0 AS any_cities FROM city;
COMMIT;
```

`SET TRANSACTION READ ONLY` says the same about a transaction that is open, and `SET default_transaction_read_only = on` about every transaction of the session that isn't begun with `READ WRITE`. That guards against mistakes, and makes nothing faster. `DEFERRABLE` can stand there too. A serializable reader can use its first snapshot immediately because a concurrent serializable writer must validate its snapshot at commit.

`VACUUM` frees the versions of rows that nobody can see any more, and [writes a shorter log](/docs/architecture#the-log-gets-shorter). LemmaDB does both by itself too, when there is much to gain. While it writes a shorter log everybody waits, for 3 to 5 seconds with a million rows on a laptop. That needs a moment at which no transaction is open, so new ones wait for a second at most, until the others have ended. If somebody is idle in a transaction for longer, the log stays as it is and grows, and `VACUUM` says so. To prevent that, let each session `SET idle_in_transaction_session_timeout = '1min'`. That ends a session that has been idle in a transaction for a minute. An ordinary read under `READ COMMITTED` can keep a table lock between statements without keeping its snapshot. An explicit lock, a savepoint or a wait for an exclusive lock can keep a transaction open.

## Table locks

Use `LOCK TABLE` inside a transaction. This example lets other sessions read the table
while you check it, and returns error `55P03` immediately if a writer already holds it.

```sql run
BEGIN;
LOCK TABLE city IN SHARE MODE NOWAIT;
SELECT count(*) FROM city;
COMMIT;
```

Without `NOWAIT` the statement waits, subject to `lock_timeout`. Without a mode it
takes `ACCESS EXCLUSIVE`, which blocks even a plain `SELECT`. All eight PostgreSQL
modes are available. You can name several tables in order. Locking a view also locks
the tables it reads. Locking a partitioned table includes its partitions unless you
write `ONLY` before its name.

Commit or rollback releases the locks. Rolling back to a savepoint gives up locks and
upgrades taken since that point. Ordinary schema changes still allow readers to see
the previous definition. Use an explicit lock if readers must wait too.

## Row locks

In the unreleased version, `SELECT … FOR UPDATE` locks rows of one table. Other transactions can still read them. An `UPDATE`, a `DELETE` or another `SELECT … FOR UPDATE` on the same row waits until you commit or roll back. Rolling back to a savepoint releases only the locks taken since then.

```sql run
BEGIN;
SELECT id, name FROM city WHERE name = 'Oslo' FOR UPDATE;
ROLLBACK;
```

Under `READ COMMITTED`, if the other transaction changes the row while you wait, LemmaDB checks the new row against your `WHERE` clause. A row that no longer matches stays locked but drops out of the answer. Under `REPEATABLE READ`, a change since your snapshot gives `40001`. Start the transaction again.

The other three modes let more transactions work on the same row. `FOR NO KEY UPDATE` allows `FOR KEY SHARE`. `FOR SHARE` allows both kinds of share lock but blocks updates and deletes. `FOR KEY SHARE` allows updates that keep the keys unchanged, but blocks key changes and deletes.

When another transaction holds a conflicting row lock, `NOWAIT` gives `55P03` immediately. `SKIP LOCKED` leaves that row out and keeps looking. To name the table, write `FOR UPDATE OF city`. If you gave it an alias, use the alias instead.

`ORDER BY` sorts before locking. `OFFSET` locks the rows it skips, and `LIMIT` stops locking once it has enough rows. LemmaDB refuses row locks with joins, views, subqueries and aggregates.

## Advisory locks

An advisory lock is only a number. What it stands for is up to the programs that use it, so two of them can agree not to do the same thing at once. Most tools that change a schema take one before they begin.

```sql run
SELECT pg_try_advisory_lock(42) AS got_it;
SELECT pg_advisory_unlock(42) AS had_it;
```

| Function | What it does |
|---|---|
| `pg_advisory_lock(42)` | Takes the lock, and waits as long as another session has it |
| `pg_try_advisory_lock(42)` | Takes it if no other session has it, and says whether it did |
| `pg_advisory_unlock(42)` | Gives it back. A session that doesn't have it gets `false` and a warning |
| `pg_advisory_unlock_all()` | Gives back all that the session has |
| `pg_advisory_xact_lock(42)`, `pg_try_advisory_xact_lock(42)` | The same as the first two for the transaction, whose end gives it back. So does a `ROLLBACK TO` a savepoint from before |

A session has a lock until it has given it back as often as it took it, or until its connection ends. `COMMIT`, `ROLLBACK` and errors change nothing about that. Those who wait for one get it in the order in which they came. `lock_timeout`, `statement_timeout` and a cancel end the wait, and if two sessions wait for each other, one of them fails with `40P01`.

The number is a `bigint`. `hashtext('schema')` makes one of a text, the same as in PostgreSQL.

## Cursors

Use a cursor to read a query a few rows at a time. `FETCH` returns rows. `MOVE` changes the position without returning them.

```sql
BEGIN;
DECLARE places SCROLL CURSOR FOR SELECT id FROM city ORDER BY id;
FETCH FORWARD 2 FROM places;
MOVE BACKWARD 1 FROM places;
FETCH NEXT FROM places;
CLOSE places;
COMMIT;
```

`SCROLL` allows backward movement. Add `WITH HOLD` after `CURSOR` to continue reading after commit on the same connection. `pg_cursors` lists open cursors. LemmaDB runs the query at declaration and keeps the results in memory, up to 64 MiB per connection. Binary cursors, row locks and volatile functions in cursor queries are unsupported. A query error may surface at declaration. Specify `SCROLL` or `NO SCROLL` explicitly when movement matters. Without either, LemmaDB estimates whether the query allows backward movement. Use the wire protocol to fetch a portal opened by a Bind message.

## Notifications

Run `LISTEN orders` on one connection and commit before checking for new orders. On another connection, run `NOTIFY orders, '42'` in the transaction that writes order 42. The first connection receives the message once both transactions have ended. A rollback on the sending side cancels the message. You can also send a parameter with `SELECT pg_notify('orders', $1)`.

A session subscribes and unsubscribes at commit. Use `SELECT pg_listening_channels()` to list its channels, `UNLISTEN orders` to leave one, or `UNLISTEN *` to leave all of them. `DISCARD ALL` and disconnecting remove all subscriptions. A session can hear its own messages. Within a transaction, the first copy of each channel and payload pair takes its place in line and later copies are ignored.

Any session in the database can listen. Keep private data out of the payload. A channel name takes up to 63 bytes and the payload up to 7,999 bytes in UTF-8. The database keeps a shared 64 MiB queue in memory. A listener that stays in a transaction can fill it and cause a sending transaction to fail. `pg_notification_queue_usage()` gives the fraction in use. The queue does not survive a restart. Store the order in a table so a listener can catch up when it reconnects.

## Prepared statements

`PREPARE` gives a query or a change a name, and `EXECUTE` runs it with values for its parameters:

```sql run
PREPARE larger (int) AS SELECT name FROM city WHERE people > $1 ORDER BY name;
EXECUTE larger(1000000);
DEALLOCATE larger;
```

The list of types can be left out, and then each parameter takes its type from what stands beside it. It has only one, so using it for columns of two types is an error. What a driver has prepared can be executed by its name in SQL, and the other way round. A prepared statement lasts until `DEALLOCATE`, `DEALLOCATE ALL`, `DISCARD ALL` or the end of the connection, and a `ROLLBACK` leaves it there.

## Pattern matching

Use `~` for a regular expression and `~*` to ignore ASCII case. `SIMILAR TO` matches the whole string
and accepts the SQL wildcards `%` and `_`. Patterns can use alternatives, groups, character classes,
ranges and the repetitions `*`, `+` and `?`. Backreferences and counted repetitions are unavailable.

## Types

| Type | Also written | Values |
|---|---|---|
| `boolean` | `bool` | true and false |
| `smallint` | `int2` | Whole numbers of 16 bits |
| `integer` | `int`, `int4` | Whole numbers of 32 bits |
| `bigint` | `int8` | Whole numbers of 64 bits |
| `numeric(p, s)` | `decimal(p, s)`, `dec(p, s)` | Decimal numbers that are exact, as for money. They have at most `p` digits, and `s` of these are behind the point. There is `NaN` too |
| `numeric` | `decimal`, `dec` | The same, and each value keeps the digits that it comes with, up to 131072 before the point and 16383 behind it. There is `Infinity` of both signs too |
| `real` | `float4`, `float(24)` and less | Floating point of 32 bits, with `NaN`, and with `Infinity` of both signs |
| `double precision` | `float8`, `float`, `float(25)` and more | The same with 64 bits |
| `text` | | Characters in UTF-8 |
| `varchar(n)` | `character varying(n)` | At most `n` characters. Without `(n)` it is like `text` |
| `char(n)` | `character(n)`, `bpchar(n)` | `n` characters. A shorter text gets blanks at its end, which count for nothing in a comparison and in `length`. `char` is `char(1)`, and `bpchar` takes any length |
| `name` | | Characters of at most 63 bytes together. The rest is cut off. `current_user` and the like give it |
| `bytea` | | Bytes |
| `bit(n)` | `bit` for one bit | Exactly `n` bits. For example, `B'0110'` has four bits. |
| `bit varying(n)` | `varbit(n)` | Up to `n` bits. Omit the length for variable-length strings. Each bit takes one byte internally and the usual expression size limits apply. |
| `uuid` | | 16 bytes |
| `int4range`, `int8range`, `daterange`, `numrange` | | Ranges of integers, dates or decimal numbers |
| `int4multirange` | | A sorted set of integer ranges. Touching ranges merge. |
| `date` | | Days, from 24 November 4714 BC to the end of the year 5874897, and `infinity` of both signs |
| `timetz(p)` | `time(p) with time zone` | A time of day and its UTC offset, with up to six fractional digits. Use `CURRENT_TIME` for the transaction start time with its offset. |
| `time(p)` | `time(p) without time zone` | A time of day, from `00:00` to `24:00`, with `p` digits of a second as below |
| `timestamp(p)` | `timestamp(p) without time zone` | A day and a time, up to the end of the year 294276. It keeps `p` digits of a second, from 0 to 6, and all six without `(p)` |
| `timestamptz(p)` | `timestamp(p) with time zone` | The same, as a moment. It is shown in the [time zone](#time-zones) of the session |
| `interval` | | [How long something takes](#intervals): months, days and microseconds, and `infinity` of both signs |
| `jsonb` | | A [JSON](#json) value. It is kept in a form of its own, so the blanks between its parts are gone, its keys come in another order, and of two equal keys in an object the last one counts |
| `json` | | A JSON text, kept as it came. Two of them can't be compared, sorted or grouped, as in PostgreSQL |
| `integer[]`, `text[]`, and so on for each type above | `integer ARRAY`, `integer[3]` | An array: any number of values of one type, also with `NULL` among them, and with up to 6 dimensions. A size in the brackets changes nothing, as in PostgreSQL |
| `smallserial`, `serial`, `bigserial` | `serial2`, `serial4`, `serial8` | A `smallint`, `integer` or `bigint` that is counted for you |

| Example | Result |
|---|---|
| `'yes'::boolean` | `t` |
| `CAST('42' AS integer)` | `42` |
| `0.1 + 0.2` | `0.3` |
| `0.1::float8 + 0.2::float8` | `0.30000000000000004` |
| `1234.565::numeric(10, 2)` | `1234.57` |
| `1.0 = 1.00` | `t` |
| `'abcdef'::varchar(3)` | `abc` |
| `'ab'::char(4) = 'ab'` | `t` |
| `octet_length('ab'::char(4))` | `4` |
| `'ab'::char(4) \|\| 'c'` | `abc` |
| `'\xDEADBEEF'::bytea` | `\xdeadbeef` |
| `'A0EEBC99-9C0B-4EF8-BB6D-6BB9BD380A11'::uuid` | `a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11` |
| `date '2026-12-22' + 10` | `2027-01-01` |
| `date '2026-12-22' - date '2026-01-01'` | `355` |
| `'2026-12-22 10:00:00+02'::timestamptz` | `2026-12-22 08:00:00+00` |
| `'2026-12-22T10:00:00.25'::timestamp` | `2026-12-22 10:00:00.25` |
| `'2026-12-22 10:00:00.25'::timestamp(1)` | `2026-12-22 10:00:00.3` |
| `timestamp '2026-03-01 10:00' - timestamp '2026-02-27 12:30'` | `1 day 21:30:00` |
| `date '2026-12-23' + time '10:15'` | `2026-12-23 10:15:00` |
| `time '23:30' + interval '1 hour'` | `00:30:00` |
| `'1.5 hours'::interval` | `01:30:00` |
| `'{sql, "two words", NULL}'::text[]` | `{sql,"two words",NULL}` |
| `'{1.005, 2}'::numeric(10, 2)[]` | `{1.01,2.00}` |
| `'{1.4,2.6}'::numeric[]::int[]` | `{1,3}` |
| `'{1,2}'::int[] < '{1,NULL}'` | `t` |
| `'{"name": "Oslo", "id": 1, "id": 2.50}'::jsonb` | `{"id": 2.50, "name": "Oslo"}` |
| `'{"name": "Oslo", "id": 1, "id": 2.50}'::json` | `{"name": "Oslo", "id": 1, "id": 2.50}` |

A cast to `numeric` accepts binary, octal and hexadecimal integers. For example, `'0b11111'::numeric`, `'0o37'::numeric` and `'0x1F'::numeric` all give `31`. A cast to `real` or `double precision` also accepts hexadecimal fractions. The exponent after `p` is a power of two, so `'0x1.8p1'::real` gives `3`.

A number with a point or an exponent is a `numeric`, and so is one that is too large for a `bigint`. Together with a `double precision` it becomes one. So does a `real`, also together with a `numeric` or an integer, and then `1.1::real = 1.1` is false: write `x = '1.1'` for a column of type `real`.

## Operators

Use `|/` for the square root, `||/` for the cube root and `@` for the absolute value. These operators apply after addition and multiplication. For example, `|/ 9 + 7` gives `4` and `(|/ 9) + 7` gives `10`.

| Example | Result |
|---|---|
| `7 / 2` | `3` |
| `-7 % 3` | `-1` |
| `7 / 2.0` | `3.5000000000000000` |
| `7 / 2::float8` | `3.5` |
| `2 ^ 10` | `1024` |
| `12 & 10` | `8` |
| `12 \| 10` | `14` |
| `12 # 10` | `6` |
| `~12` | `-13` |
| `1 << 4` | `16` |
| `-16 >> 2` | `-4` |
| `'Lemma' \|\| 'DB'` | `LemmaDB` |
| `1 < 2 AND NOT 2 <> 2` | `t` |
| `5 BETWEEN 1 AND 10` | `t` |
| `'b' IN ('a', 'b')` | `t` |
| `'b' = ANY ('{a,b}')` | `t` |
| `3 <> ALL ('{1,2}')` | `t` |
| `ARRAY[1, 2] \|\| 3` | `{1,2,3}` |
| `(ARRAY['a', 'b', 'c'])[2]` | `b` |
| `(ARRAY['a', 'b', 'c'])[2:3]` | `{b,c}` |
| `ARRAY[1, 2, 3] @> ARRAY[3, 1]` | `t` |
| `ARRAY[1, 2] && ARRAY[2, 3]` | `t` |
| `'Banana' LIKE 'B_n%'` | `t` |
| `'Banana' ILIKE '%AN%'` | `t` |
| `'100%' LIKE '100!%' ESCAPE '!'` | `t` |
| `NULL IS NULL` | `t` |
| `(1 > 2) IS NOT TRUE` | `t` |
| `1 IS DISTINCT FROM NULL` | `t` |
| `CASE WHEN 1 > 2 THEN 'more' ELSE 'less' END` | `less` |

`NOT` works in front of `BETWEEN`, `IN`, `LIKE` and `ILIKE`, and `IS NOT` in front of `NULL`, `TRUE`, `FALSE` and `DISTINCT FROM`. The bounds, the lists and the patterns can be any expression. `LIKE` and `ILIKE` can also be written as `~~` and `~~*`, and as `!~~` and `!~~*` with `NOT`, which is what `pg_dump` does.

`ANY` and `ALL` stand behind any comparison, and the array can be a parameter. A driver sends a list as one, so `WHERE id = ANY ($1)` asks for many rows at once, and each is looked up in an index just as with `IN`.

Use `UPDATE scores SET marks[2] = 9` to change one element or `SET marks[2:3] = ARRAY[9, 8]` to replace a slice. A one-dimensional array can grow at either end. New gaps contain nulls. A multidimensional array keeps its bounds. To start an array at position 3, write `INSERT INTO scores (marks[3]) VALUES (9)`. A subscripted insert starts from a null value even when the column has a default. You can also insert at a `jsonb` path, as in `INSERT INTO items (data['tags'][0]) VALUES ('"red"')`.

`ARRAY[…]` makes an array of some values, and `ARRAY(SELECT …)` one of all that a query gives. `tags[1]` is the first entry of the column `tags`, or `NULL` if there is none, and `tags[2:3]` is a part of it. `||` puts another array or one entry at either end. `@>` asks whether an array has all entries of another, `<@` asks the same the other way round, and `&&` whether both have an entry in common. An index doesn't help with these three.

`&`, `|`, `#`, `~`, `<<` and `>>` are there for the bits of integers, and `#` sets those that only one side has. `^` is a power. It gives a `double precision`, or a `numeric` beside one.

## JSON

A `jsonpath` starts at `$`. Use `.name` or `."field name"` for a field, `.*` for all fields, `[*]` for array elements and `[0]` or `[last - 1]` for one item. For example, `SELECT jsonb_path_query_array('{"items":[{"id":3},{"id":5}]}', '$.items[*].id')` returns `[3, 5]`.

`@?` and `jsonb_path_exists` check for a match. `jsonb_path_query` returns one row per match and `jsonb_path_query_first` gives the first value. Paths use lax mode by default. Prefix the path with `strict` to report structural errors with the functions. The operator suppresses those errors. A path can have up to 1,000 steps in 64 KiB. A list such as `$[last, 0 to 2, 0]` keeps the specified order and repeated elements. Range endpoints are inclusive. Supported methods include `.type()`, `.size()`, `.abs()`, `.floor()` and `.ceiling()`. One evaluation can visit up to 10 million steps across values and scan 1 GiB. Arrays and sets can collect up to 2,000,000 matches in 64 MiB.

An update such as `UPDATE country SET data['cities'][2]['name'] = '"Hill"'` assigns a JSON value to a nested field. A missing array grows to the requested index, filling gaps with JSON nulls. Negative indexes count from the end of an existing array. Assigning SQL null writes JSON null. Trying to walk through a scalar raises an error and leaves the row unchanged.

| Example | Result |
|---|---|
| `'{"tags": ["a", "b"]}'::jsonb -> 'tags'` | `["a", "b"]` |
| `'{"tags": ["a", "b"]}'::jsonb -> 'tags' ->> 0` | `a` |
| `'{"tags": ["a", "b"]}'::jsonb #>> '{tags,-1}'` | `b` |
| `('{"tags": ["a", "b"]}'::jsonb)['tags'][1]` | `"b"` |
| `'{"tags": ["a", "b"]}'::jsonb @> '{"tags": ["b"]}'` | `t` |
| `'{"tags": ["a", "b"]}'::jsonb ? 'tags'` | `t` |
| `'{"tags": ["a", "b"]}'::jsonb ?\| '{names,tags}'` | `t` |
| `'{"id": 1}'::jsonb \|\| '{"name": "Oslo"}'` | `{"id": 1, "name": "Oslo"}` |
| `'{"id": 1, "name": "Oslo"}'::jsonb - 'id'` | `{"name": "Oslo"}` |
| `'{"tags": ["a", "b"]}'::jsonb #- '{tags,0}'` | `{"tags": ["b"]}` |
| `('{"id": 7}'::jsonb -> 'id')::integer + 1` | `8` |
| `'[1, 2]'::jsonb = '[1.0, 2]'` | `t` |
| `jsonb_build_object('id', 1, 'tags', ARRAY['a', 'b'])` | `{"id": 1, "tags": ["a", "b"]}` |
| `jsonb_build_array(1, 'a', NULL)` | `[1, "a", null]` |
| `to_jsonb(ARRAY[1, 2])` | `[1, 2]` |
| `jsonb_set('{"id": 1}', '{name}', '"Oslo"')` | `{"id": 1, "name": "Oslo"}` |
| `jsonb_insert('["a", "b"]', '{0}', '"c"')` | `["c", "a", "b"]` |
| `jsonb_strip_nulls('{"id": 1, "name": null}')` | `{"id": 1}` |
| `jsonb_extract_path_text('{"tags": ["a", "b"]}', 'tags', '1')` | `b` |
| `jsonb_typeof('[1, 2]')` | `array` |
| `jsonb_array_length('[1, 2]')` | `2` |

`->` gives what is at a key or at a place, and `->>` gives it as a text. `#>` and `#>>` do the same for a path. The first place is 0 and the last one -1, and what isn't there is `NULL`. All four work with both types.

For `jsonb`, a negative index counts from the end of the selected array. For `json`, PostgreSQL turns it into a position using the first array at that depth long enough to have that index. In `{"a":[1,2,3],"b":[4,5]}`, the path `{b,-1}` gives `5` for `jsonb`. For `json` it gives `NULL` because position 2 is past the end of `b`.

The rest is for `jsonb`. `@>` asks whether a value has all that is in another, and `<@` the same the other way round. `?` asks for one key, `?|` for one of several and `?&` for all of them. `||` puts two values together, `-` takes out a key, several keys or a place, and `#-` what is at a path. A `jsonb` can also be compared and sorted, and `1.0` and `1` are equal in it. `jsonb_set` puts another value at a path, `jsonb_insert` adds one to an array or an object, and `jsonb_pretty` prints a value with a line for each part.

The other functions that take a value apart have a form for each type, such as `json_typeof` and `jsonb_typeof`. In `FROM`, some of them make rows of an array or an object:

```sql run
SELECT tag, count(*)
  FROM (VALUES ('{"tags": ["a", "b"]}'::jsonb), ('{"tags": ["b"]}')) AS doc (body),
       jsonb_array_elements_text(body -> 'tags') AS tag
  GROUP BY tag ORDER BY tag;
```

`json_to_recordset` gives the keys of each object as columns with types. So one parameter can bring any number of rows with several columns, as in `INSERT INTO city (name, people) SELECT * FROM json_to_recordset($1) AS new (name text, people integer)`:

```sql run
SELECT * FROM json_to_recordset('[{"name": "Bergen", "people": 291940}, {"name": "Molde"}]') AS new (name text, people integer);
```

`to_jsonb` makes a value out of any other one, `jsonb_build_object` out of keys and values in turns, and `jsonb_build_array` out of a list. `jsonb_agg` makes an array out of many rows, and `jsonb_object_agg` an object. All five are there for `json` too, with names such as `json_agg`. For these functions, and for `row_to_json`, the name of a table or a subquery is its whole row, an object with a value for each column:

```sql run
SELECT to_jsonb(c) FROM country c WHERE code = 'NO';
SELECT name, (SELECT json_agg(x ORDER BY x.people)
    FROM (SELECT name, people FROM city WHERE country = c.code) x) AS cities
  FROM country c;
```

A row that an outer join lacks is `NULL`. LemmaDB knows it by the primary key, so on that side of the join it refuses the whole row of something that has none.

A value can be 1,000 levels deep. A `jsonb` can have 64 MiB, and its numbers 67 million digits together. What is larger is an error (`54001`, `54000`). An index can't hold a `jsonb`, and doesn't help with these operators.

## Functions

| Function | Example | Result |
|---|---|---|
| `abs` | `abs(-5)` | `5` |
| `sign` | `sign(-0.5)` | `-1` |
| `mod` | `mod(17, 5)` | `2` |
| `div` | `div(17.5, 5)` | `3` |
| `gcd`, `lcm` | `gcd(12, 18)` | `6` |
| `floor`, `ceil`, `ceiling` | `ceil(1.2)` | `2` |
| `round`, `trunc` | `round(2.345, 2)` | `2.35` |
| `round` of a `double precision` | `round(2.5::float8)` | `2` |
| `sqrt` | `sqrt(2.0)` | `1.414213562373095` |
| `power`, `pow` | `power(2, 10)` | `1024` |
| `exp` | `exp(1.0)` | `2.7182818284590452` |
| `ln` | `ln(2.0)` | `0.6931471805599453` |
| `log`, `log10` | `log(1000)` | `3` |
| `log` to another base | `log(2, 64)` | `6.0000000000000000` |
| `cbrt` | `cbrt(8)` | `2` |
| `pi` | `pi()` | `3.141592653589793` |
| `degrees`, `radians` | `degrees(pi())` | `180` |
| `sin`, `cos`, `tan`, `cot` | `sin(radians(90))` | `1` |
| `asin`, `acos`, `atan`, `atan2` | `degrees(atan2(1, 1))` | `45` |
| `width_bucket` | `width_bucket(35, 0, 100, 4)` | `2` |
| `random` | `random() < 1` | `t` |
| `random` between two integers | `random(6, 6)` | `6` |
| `greatest`, `least` | `greatest(3, NULL, 7)` | `7` |
| `coalesce` | `coalesce(NULL, 'default')` | `default` |
| `nullif` | `nullif('', '')` | `NULL` |
| `ascii` | `ascii('😀abc')` | `128512` |
| `chr` | `chr(128512)` | `😀` |
| `length`, `char_length`, `character_length` | `length('Zürich')` | `6` |
| `octet_length` | `octet_length('Zürich')` | `7` |
| `bit_length` | `bit_length('Zürich')` | `56` |
| `lower`, `upper` | `upper('oslo')` | `OSLO` |
| `initcap` | `initcap('new york')` | `New York` |
| `left`, `right` | `right('LemmaDB', 2)` | `DB` |
| `substring`, `substr` | `substring('LemmaDB', 1, 5)` | `Lemma` |
| `substring … FROM … FOR` | `substring('LemmaDB' FROM 6 FOR 1)` | `D` |
| `strpos` | `strpos('LemmaDB', 'DB')` | `6` |
| `position` | `position('DB' IN 'LemmaDB')` | `6` |
| `starts_with` | `starts_with('LemmaDB', 'Lemma')` | `t` |
| `split_part` | `split_part('a-b-c', '-', 2)` | `b` |
| `replace` | `replace('a-b-c', '-', '+')` | `a+b+c` |
| `translate` | `translate('a-b_c', '-_', '+')` | `a+bc` |
| `overlay` | `overlay('Lemma--' PLACING 'DB' FROM 6)` | `LemmaDB` |
| `reverse` | `reverse('LemmaDB')` | `BDammeL` |
| `repeat` | `repeat('ab', 3)` | `ababab` |
| `lpad`, `rpad` | `lpad('42', 5, '0')` | `00042` |
| `trim` | `trim(LEADING 'x' FROM 'xxhixx')` | `hixx` |
| `btrim`, `ltrim`, `rtrim` | `btrim('xxhixx', 'x')` | `hi` |
| `concat` | `concat('a', NULL, 1)` | `a1` |
| `concat_ws` | `concat_ws(', ', 'Oslo', NULL, 'Norway')` | `Oslo, Norway` |
| `format` | `format('INSERT INTO %I VALUES (%L)', 'My table', 'it''s')` | `INSERT INTO "My table" VALUES ('it''s')` |
| `quote_ident` | `quote_ident('My table')` | `"My table"` |
| `quote_literal`, `quote_nullable` | `quote_literal('it''s')` | `'it''s'` |
| `to_hex` | `to_hex(255)` | `ff` |
| `encode`, `decode` | `encode('Oslo'::bytea, 'base64')` | `T3Nsbw==` |
| `convert_to`, `convert_from` | `convert_to('é', 'UTF8')` | `\xc3a9` |
| `get_byte`, `get_bit` | `get_byte('Oslo'::bytea, 0)` | `79` |
| `set_byte`, `set_bit` | `set_byte('\x0000'::bytea, 1, 255)` | `\x00ff` |
| `md5` | `md5('Oslo')` | `f4830432874f86d2e2a1a5f2dbebbc80` |
| `hashtext` | `hashtext('Oslo')` | `-1429538855` |
| `sha224`, `sha256`, `sha384`, `sha512` | `length(sha256('Oslo'))` | `32` |
| `lower`, `upper` | `upper(int4range(1, 5, '[]'))` | `6` |
| `isempty`, `lower_inc`, `upper_inc`, `lower_inf`, `upper_inf` | `lower_inf('(,2)'::int4range)` | `t` |
| `regexp_count` | `regexp_count('abc123', '[0-9]')` | `3` |
| `regexp_substr` | `regexp_substr('abc123', '[0-9]+')` | `123` |
| `regexp_replace` | `regexp_replace('abc123', '[0-9]', 'x', 'g')` | `abcxxx` |
| `gen_random_uuid` | `length(gen_random_uuid()::text)` | `36` |
| `now`, `transaction_timestamp`, `current_timestamp` | `now() = current_timestamp` | `t` |
| `localtimestamp`, `localtime` | `localtime = now()::time` | `t` |
| Each of the three words with fewer digits of a second | `current_timestamp(0) = now()::timestamptz(0)` | `t` |
| `statement_timestamp` | `statement_timestamp() = now()` | `t` |
| `clock_timestamp` | `clock_timestamp() >= now()` | `t` |
| `current_date` | `current_date > '2026-01-01'` | `t` |
| `date`, and the other short names of types | `date(timestamp '2026-12-22 10:20:30')` | `2026-12-22` |
| `extract` | `extract(year FROM '2026-12-22'::date)` | `2026` |
| `date_part` | `date_part('second', '2026-12-22 10:20:30.5'::timestamp)` | `30.5` |
| `date_trunc` | `date_trunc('month', '2026-12-22 10:20:30.5'::timestamp)` | `2026-12-01 00:00:00` |
| `age` | `age(date '2026-12-22', date '2024-02-29')` | `2 years 9 mons 22 days` |
| `justify_days`, `justify_hours`, `justify_interval` | `justify_interval('36 hours')` | `1 day 12:00:00` |
| `make_interval` | `make_interval(days => 10, secs => 1.5)` | `10 days 00:00:01.5` |
| `make_date`, `make_time`, `make_timestamp`, `make_timestamptz` | `make_date(2026, 12, 23)` | `2026-12-23` |
| `to_timestamp`, for the seconds since 1970 | `to_timestamp(1766484923)` | `2025-12-23 10:15:23+00` |
| `AT TIME ZONE`, `timezone` | `'2026-07-01 12:00:00+00'::timestamptz AT TIME ZONE 'Europe/Oslo'` | `2026-07-01 14:00:00` |
| `cardinality` | `cardinality(ARRAY[[1, 2], [3, 4]])` | `4` |
| `array_length` | `array_length(ARRAY[[1, 2, 3], [4, 5, 6]], 2)` | `3` |
| `array_lower`, `array_upper` | `array_upper(ARRAY['a', 'b'], 1)` | `2` |
| `array_ndims`, `array_dims` | `array_dims(ARRAY[[1, 2, 3], [4, 5, 6]])` | `[1:2][1:3]` |
| `array_position`, `array_positions` | `array_positions(ARRAY['a', 'b', 'a'], 'a')` | `{1,3}` |
| `array_append`, `array_prepend`, `array_cat` | `array_append(ARRAY[1, 2], 3)` | `{1,2,3}` |
| `array_remove` | `array_remove(ARRAY[1, 2, 1], 1)` | `{2}` |
| `array_replace` | `array_replace(ARRAY[1, 2, 1], 1, 5)` | `{5,2,5}` |
| `array_fill` | `array_fill(0, ARRAY[3])` | `{0,0,0}` |
| `array_to_string` | `array_to_string(ARRAY[1, NULL, 3], ',', '?')` | `1,?,3` |
| `string_to_array` | `string_to_array('a,b,c', ',')` | `{a,b,c}` |
| `pg_typeof` | `pg_typeof(1::bigint)` | `bigint` |
| `current_schema` | `current_schema()` | `public` |
| `current_database`, `current_catalog` | `current_database()` | `lemmadb` |
| `current_user`, `session_user` | `current_user` | `lemmadb` |
| `version` | `version() LIKE '%LemmaDB%'` | `t` |
| `current_setting` | `current_setting('DateStyle')` | `ISO, MDY` |
| `set_config` | `set_config('work_mem', '8MB', false)` | `8MB` |

`format` puts its other arguments where a `%` stands: `%s` as they are, `%I` as a name and `%L` as a literal, each with quotes where it needs them. `%2$s` is the second of them. `%10s` makes it 10 characters wide, and `%-10s` puts the blanks behind it. LemmaDB refuses `%*s`, where the width is an argument too.

A `bytea` can stand in place of a text in `length`, `octet_length`, `bit_length`, `substring`, `position`, `overlay`, `reverse`, `trim(x FROM y)`, `md5`, `string_agg` and `LIKE`, which then go by its bytes. `encode` and `decode` know `hex`, `base64` and `escape`, and `convert_to` and `convert_from` only `UTF8`. For `get_bit` and `set_bit`, the first bit is the least one of the first byte.

An empty array has no dimension, so `array_length(tags, 1)` is `NULL` for `{}`, where `cardinality(tags)` is `0`. `array_to_string` leaves out each `NULL`, unless a third argument says what to write for it.

`now()` stays the same for a whole transaction, `statement_timestamp()` is when the statement came, and `clock_timestamp()` goes on while it runs. `date_trunc` goes back to the beginning of a `millennium`, `century`, `decade`, `year`, `quarter`, `month`, `week`, `day`, `hour`, `minute`, `second`, `milliseconds` or `microseconds`. For a `timestamptz` the day is that of the session's [time zone](#time-zones), or of one that comes as a third argument, as in `date_trunc('day', added, 'Asia/Tokyo')`. `extract` and `date_part` take these too, and `isoyear`, `dow`, `isodow`, `doy` and `epoch`, and for a `timestamptz` also `timezone`, `timezone_hour` and `timezone_minute`. Of an `interval`, only `week` can't be a beginning, and `isoyear`, `dow`, `isodow`, `doy` and the parts of a zone are missing. `extract` gives a `numeric`, and `date_part` a `double precision`.

For a client, `current_user` and `current_database()` are the names that it [connected with](/docs/connect#with-psql). In the shell and in the library both are `lemmadb`.

`nextval`, `currval`, `lastval`, `setval` and `pg_get_serial_sequence` are for [sequences](#sequences), and `pg_advisory_lock` and those like it for [advisory locks](#advisory-locks).

These take many rows and give one value. `DISTINCT` and `ORDER BY` work inside of each, as in `string_agg(name, ', ' ORDER BY people DESC)`. `FILTER` behind one leaves rows out of it, as in `count(*) FILTER (WHERE people > 1000000)`:

| Function | What it gives |
|---|---|
| `count(*)`, `count(x)` | How many rows, or how many where `x` isn't `NULL` |
| `sum(x)` | The sum: a `bigint` for `smallint` and `integer`, a `numeric` for `bigint` and `numeric`, and the same type for `real`, `double precision` and `interval`. For `time` it is an `interval` |
| `avg(x)` | The mean: a `double precision` for `real` and `double precision`, an `interval` for `interval` and `time`, and a `numeric` for the others |
| `stddev(x)`, `variance(x)` | The standard deviation and the variance of a sample, in the type that `avg` gives. They are also there as `stddev_samp` and `var_samp`, and for all values as `stddev_pop` and `var_pop` |
| `min(x)`, `max(x)` | The least and the greatest value, of any type but ranges, multiranges, `boolean`, `uuid`, `json` and `jsonb` |
| `bool_and(x)`, `every(x)`, `bool_or(x)` | Whether all are true, or one is |
| `bit_and(x)`, `bit_or(x)`, `bit_xor(x)` | The bits that are set in all integers, in one, or in an odd number of them |
| `string_agg(x, ', ')` | The texts or the bytes, one behind the other. Without an `ORDER BY` inside they come in no certain order |
| `array_agg(x)` | An array of the values, in the same way. It has each `NULL` too. Arrays become the rows of one with a dimension more |
| `json_agg(x)`, `jsonb_agg(x)` | A [JSON](#json) array of the values, also with each `NULL` |
| `json_object_agg(key, x)`, `jsonb_object_agg(key, x)` | A JSON object with a value for each key |

These give many rows, in `FROM` or in the list of a query. The ones with several columns only stand in `FROM`:

| Function | What it gives |
|---|---|
| `generate_series(first, last)`, `generate_series(first, last, step)` | Whole numbers, or times with an `interval` as the step |
| `unnest(array)`, `unnest(array, other)` and so on | The entries of the arrays, with a column for each array |
| `jsonb_array_elements(j)`, `jsonb_array_elements_text(j)` | The entries of a [JSON](#json) array, as they are or as texts |
| `jsonb_each(j)`, `jsonb_each_text(j)` | The pairs of a JSON object, in the columns `key` and `value` |
| `jsonb_object_keys(j)` | The keys of a JSON object |
| `jsonb_to_recordset(j) AS t (a integer, b text)`, `jsonb_to_record(j) AS …` | A row for each object in a JSON array, or for one object, with a column for each of these keys. These two and the ones above for JSON are there for `json` too, such as `json_each` |
| `generate_subscripts(array, 1)` | The numbers that the entries of an array have. The second argument is the dimension, and with `true` behind it they come backwards |

## The catalog

Drivers, ORMs and tools for schemas ask PostgreSQL's catalog what tables there are. LemmaDB makes the rows of it from its own definitions, as the transaction sees them:

```sql run
SELECT attname, format_type(atttypid, atttypmod), attnotnull
FROM pg_attribute WHERE attrelid = 'city'::regclass AND attnum > 0
ORDER BY attnum;

SELECT conname, pg_get_constraintdef(oid) FROM pg_constraint
WHERE conrelid = 'city'::regclass ORDER BY conname;
```

These have the columns that PostgreSQL 19 has, and rows for your tables: `pg_namespace`, `pg_class`, `pg_attribute`, `pg_attrdef`, `pg_index`, `pg_constraint`, `pg_sequence`, `pg_depend`, `pg_tables`, `pg_views`, `pg_indexes` and `pg_sequences`. `pg_depend` links keys to indexes, columns to sequences, enums to schemas and array types to enums. `pg_database` lists [the databases](/docs/connect#several-databases), and `pg_settings` [the settings](#settings). `pg_user` lists local login roles, the current login and the system owner `postgres`. `pg_roles` also lists local roles and `pg_database_owner`, which owns the public schema. The system schemas belong to `postgres` even when another user connects. Tables created by a role show that role as owner until ownership changes. These catalog entries grant no permissions. `pg_type`, `pg_am`, `pg_collation` and `pg_opclass` have PostgreSQL's rows for what LemmaDB has. `pg_proc` lists user functions and the functions behind these types. Its list of built-in functions is incomplete. `pg_trigger` lists row and statement triggers. `pg_description` is empty. `pg_inherits` links a partition to its parent. Use `pg_partitioned_table` for the partition method, `pg_get_partkeydef` for the key and `pg_partition_root` for the root. For tables and views, `pg_class.reltype` links to the composite row type in `pg_type`. Its `typarray` identifies the array type. Use names for long-lived references because a rewrite or compaction can change local type numbers. Standalone composite types are unsupported. For enums and domains, `pg_type` lists the type and its array type. `pg_enum` lists labels and sort positions. Sort by `enumsortorder` to get the labels in order. A dump preserves their order and can renumber their positions. `pg_extension` and `pg_available_extensions` have one row, for `plpgsql`, since every database of PostgreSQL has that. Files made there can ask for it with `CREATE EXTENSION IF NOT EXISTS plpgsql`, and you can write simple return blocks in it.

`information_schema` has the same in the words of the SQL standard, which other databases have too:

```sql run
SELECT column_name, data_type, is_nullable, column_default
FROM information_schema.columns WHERE table_name = 'city'
ORDER BY ordinal_position;
```

Its views are `tables`, `columns`, `schemata`, `sequences`, `domains`, `domain_constraints`, `column_domain_usage`, `domain_udt_usage`, `table_constraints`, `check_constraints`, `referential_constraints`, `key_column_usage`, `constraint_column_usage`, `constraint_table_usage`, `table_privileges`, `column_privileges`, `role_table_grants`, `role_column_grants`, `views`, `triggers`, `triggered_update_columns`, `routines` and `information_schema_catalog_name`. As in PostgreSQL, they list the catalog's own tables too, so a query should say `table_schema = 'public'`.

Some tables of `pg_catalog` are missing, such as `pg_operator` and `pg_stat_activity`, and some views of `information_schema`. A query of these is refused, and an open transaction stays open then, unlike after any other error.

An answer says for each of its columns which column of which table it is, by the numbers that both have here, so a driver can ask more about it. An expression has none.

A name gives the number of a table with `'city'::regclass`, and a number gives the name with `number::regclass`. `regtype`, `regnamespace`, `regrole` and `regproc` do the same for types, schemas, users and functions. A table can't have a column of these types, but `oid`, `name` and `"char"` are types like any other.

| Function | Example | Result |
|---|---|---|
| `format_type` | `format_type(1043, 24)` | `character varying(20)` |
| `pg_get_expr`, `pg_get_constraintdef`, `pg_get_indexdef`, `pg_get_viewdef` | `pg_get_indexdef(0)` | `NULL` |
| `to_regclass`, `to_regtype`, `to_regnamespace`, `to_regrole`, `to_regproc` | `to_regtype('int')` | `integer` |
| `pg_table_is_visible`, `pg_type_is_visible`, `pg_collation_is_visible`, `pg_function_is_visible` | `pg_table_is_visible('pg_class'::regclass)` | `t` |
| `has_table_privilege`, `has_schema_privilege`, `has_sequence_privilege`, `has_column_privilege`, `has_any_column_privilege` | `has_schema_privilege('public', 'CREATE')` | `t` |
| `pg_has_role` | `pg_has_role(current_user, 'USAGE')` | `t` |
| `pg_get_userbyid` | `pg_get_userbyid(10) = 'postgres'` | `t` |
| `current_schemas` | `current_schemas(true)` | `{pg_catalog,public}` |
| `oidvectortypes` | `oidvectortypes('23 25')` | `integer, text` |
| `pg_encoding_to_char` | `pg_encoding_to_char(6)` | `UTF8` |
| `pg_sequence_last_value` | `pg_sequence_last_value(1259)` | `NULL` |
| `obj_description`, `col_description`, `shobj_description`, `pg_get_triggerdef`, `pg_get_statisticsobjdef_columns` | `obj_description(1259, 'pg_class')` | `NULL` |
| `pg_get_functiondef`, `pg_get_function_arguments`, `pg_get_function_identity_arguments`, `pg_get_function_result` | `pg_get_functiondef(0)` | `NULL` |
| `pg_is_in_recovery`, `pg_is_other_temp_schema`, `row_security_active` | `pg_is_in_recovery()` | `f` |
| `pg_relation_is_publishable` | `pg_relation_is_publishable('pg_class')` | `f` |
| `pg_backend_pid` | `pg_backend_pid() > 0` | `t` |

JDBC asks for the columns of a key or an index with `information_schema._pg_expandarray(array)`, which gives a row for each entry of an array, with the entry in `x` and its place in `n`. `(information_schema._pg_expandarray(array)).n` takes one of both. In `FROM`, `pg_get_keywords()` gives the words of PostgreSQL's SQL. Use `pg_partition_ancestors('early_events')` to follow a partition to its parent. `SELECT * FROM pg_partition_tree('events')` lists a partitioned table and its children. These functions also work on partitioned indexes. `pg_get_partition_constraintdef` shows a child's condition. For a hash partition, `satisfies_hash_partition(parent_oid, modulus, remainder, key)` checks the same rule as an insert. Give the key its declared type, even for a null value.

## Roles

Use [a password file and `--login-roles`](/docs/connect) to require a login role in each
database. Include `postgres` in the password file and connect as that owner to set up
the other users. Without `--login-roles`, a name outside the role catalog gets full access.

`CREATE USER reporter` is short for `CREATE ROLE reporter LOGIN`. The password comes
from the file unless you set it with `CREATE USER`, `CREATE ROLE`, `ALTER USER` or
`ALTER ROLE` and the `PASSWORD` clause. Users can change their own passwords.
Use printable ASCII on a trusted local connection. SQL travels in plain text.
The log stores a salted SCRAM-SHA-256 verifier. `PASSWORD NULL` disables password
login, including the file entry. Set passwords again after restoring an SQL dump.
`ALTER ROLE reporter NOLOGIN` stops new logins. Existing sessions stay open.
A login can switch to another role only through memberships that allow `SET`.
`RESET ROLE` restores the privileges of the original login.

`CREATE ROLE reader` creates a local role that cannot log in. It starts with only
the privileges granted to `PUBLIC`. Run `GRANT SELECT ON city TO reader`, then `SET ROLE reader`.
`SELECT current_user, session_user` shows the active role and original login.
`SET LOCAL ROLE reader` lasts until the transaction ends. `RESET ROLE` returns to
the login. Use `REVOKE SELECT ON city FROM reader` before `DROP ROLE reader`.

A grant to `PUBLIC` applies to every role, including roles created later and roles with
`NOINHERIT`. For example, `GRANT SELECT (name) ON city TO PUBLIC` lets everyone read
the names. `REVOKE SELECT (name) ON city FROM PUBLIC` leaves separate grants to individual
roles and groups in place.

To give several roles the same permissions, grant them membership in a group.

```sql
CREATE ROLE editors;
CREATE ROLE contributor;
GRANT SELECT, INSERT, UPDATE, DELETE ON city TO editors;
GRANT editors TO contributor;
SET ROLE contributor;
UPDATE city SET people = people + 1 WHERE id = 1;
RESET ROLE;
REVOKE editors FROM contributor;
```

Each link in a membership chain must allow inheritance for the member to use the
group's privileges. A new link takes its default from the member's `INHERIT` or
`NOINHERIT` setting. Use `WITH INHERIT FALSE, SET TRUE` to set those options
separately. Inspect them in `pg_auth_members` or with `pg_has_role`.

A write that reads a target column in a filter, assignment or `RETURNING` needs
`SELECT` too. `TRUNCATE` has its own grant. To limit a writer to specific columns,
use `GRANT SELECT (id, people), UPDATE (people) ON city TO contributor`. A table
grant still applies if you revoke just one column. Revoking a privilege on the
whole table also removes that role's grants for the same privilege on its columns.

A table grant gives no rights over a `serial` sequence. Grant `USAGE` on the
sequence separately, for example `GRANT USAGE ON SEQUENCE city_id_seq TO contributor`.
`nextval` accepts `USAGE` or `UPDATE`. `currval` and `lastval` accept `USAGE` or
`SELECT`. `setval` requires `UPDATE`. Generating an identity value needs no sequence grant.

Add `WITH GRANT OPTION` to let a role pass a table, column or sequence privilege to
another role. Use `REVOKE GRANT OPTION FOR SELECT ON city FROM contributor` to
withdraw that right while keeping read access. If other grants depend on it, the
command fails unless you add `CASCADE`. Independent grants still apply.

Roles belong to one database. Use `GRANT editors TO reporter WITH ADMIN OPTION`
to let `reporter` grant membership in `editors`. Use
`REVOKE ADMIN OPTION FOR editors FROM reporter CASCADE` to remove that ability
and grants that rely on it. The role keeps its membership. `pg_auth_members`
shows who issued each grant and the separate `ADMIN`, `INHERIT` and `SET` flags.
Use `GRANTED BY` to name the role issuing a grant or the grant to revoke.
For example, `REVOKE editors FROM reporter GRANTED BY manager` leaves any
independent grant from another role in place. You must have the privileges of
the named grantor. To grant membership, that role needs the `ADMIN` option.
You can also use `CURRENT_ROLE`, `CURRENT_USER` or `SESSION_USER`.
Use `ALTER TABLE city OWNER TO editors` to transfer a table and its indexes.
The new owner can change the table and grant privileges. `ALTER VIEW` and
`ALTER SEQUENCE` accept the same clause. Transfer or drop the objects a
role owns before dropping the role.
A dump cannot replay a dependent membership if the grantor lost its last
`ADMIN` option through `GRANT ... WITH ADMIN FALSE`. Use `REVOKE` with
`CASCADE` to remove dependent grants together.

## Settings

`SHOW`, `SET` and `RESET` work, and `SHOW ALL` lists the settings. What a transaction has set is undone by its `ROLLBACK`, and by a `ROLLBACK TO` a savepoint from before. LemmaDB has only one encoding, one way to write a date and so on, so many settings take only the value that they already have, and the rest is an error:

| Setting | What it takes |
|---|---|
| `transaction_isolation`, `default_transaction_isolation` | `read committed`, `repeatable read` and `read uncommitted` |
| `transaction_read_only`, `default_transaction_read_only` | `on` and `off` |
| `application_name` | Anything. Nothing depends on it. Letters outside of ASCII are written out as `\xc3`, as in PostgreSQL |
| `search_path` | An ordered list of schema names. The default is `"$user", public`. |
| `client_min_messages` | PostgreSQL's levels. With `warning` you get no notices |
| `TimeZone` | The name of a [time zone](#time-zones), or how many hours one is ahead of UTC |
| `client_encoding` | `UTF8`, and `SQL_ASCII`, with which nothing is converted. Every text is in UTF-8 with both |
| `bytea_output` | `hex` or `escape` |
| `DateStyle` | `ISO` or `SQL`, with `MDY`, `DMY` or `YMD` for dates written with slashes. A date in a default or a check stays the day that it was for the session that wrote it |
| `IntervalStyle` | `postgres`, `postgres_verbose`, `sql_standard` or `iso_8601`: how an [interval](#intervals) is shown |
| `work_mem` | Defaults to `4MB`. Limits the answers cached for repeated subqueries in a read, up to 256 MiB. Sorts and joins stay in memory under the existing query limits. Writes keep the answers they need for a consistent view |
| `synchronous_commit` | `on`, `off`, `local`, `remote_write` and `remote_apply`. A commit waits for the disk with each of them |
| `role`, `session_authorization` | The login for `session_authorization`. For `role`, the login, a [local role](#roles) or `none` |
| `check_function_bodies`, `default_table_access_method`, `default_tablespace`, `jit`, `plan_cache_mode`, `row_security`, `synchronize_seqscans`, `transaction_timeout`, `xmloption` | What the files of pg_dump and some drivers set. None of the values changes anything here, and those that would are errors |
| `statement_timeout`, `lock_timeout`, `idle_in_transaction_session_timeout`, `idle_session_timeout` | A time such as `5s` or `2min`, or a number of milliseconds. `0` means no limit, and is what each starts with. `CREATE INDEX`, `DROP INDEX`, a key that `ALTER TABLE` adds, `VACUUM` and a `COMMIT` go on until they are done. A statement that has to wait while another one reads or writes hears of its limit, or of a cancel, only when it gets its turn |

```sql run
SET default_transaction_isolation = 'repeatable read';
SHOW transaction_isolation;
RESET default_transaction_isolation;
SET search_path TO public;
SET client_min_messages TO warning;
SET TIME ZONE 'UTC';
SET statement_timeout TO '5s';
SHOW ALL;
RESET ALL;
```

`SET LOCAL` changes a setting only until the transaction ends, also if that is a `COMMIT`. Outside of a transaction block it does nothing, and says so with a warning.

A name with a dot in it, such as `shop.country`, is for your own use, and takes any text. So a program can tell a transaction for whom it works, and a query, a default or a view can ask for that:

```sql run
CREATE VIEW own_city AS SELECT * FROM city WHERE country = current_setting('shop.country', true);
BEGIN;
SET LOCAL shop.country = 'NO';
SELECT name FROM own_city;
COMMIT;
DROP VIEW own_city;
```

`current_setting(name)` gives in a query what `SHOW` shows, and `set_config(name, value, false)` does what `SET` does. With `true` it does what `SET LOCAL` does, and can take the value from a parameter. A name of your own is an error before the first `SET`, or `NULL` for a `current_setting` with `true` behind the name. After that the session knows it, and it has an empty text once its value is gone. Key words need quotes there, as in `app."user"`.

## Dates and times

A date can be written in the forms that people and programs use. These four are the same day:

```sql run
SELECT date '2026-12-23' AS iso, date '20261223T101500Z' AS compact, date '23 Dec 2026' AS named, date 'Wed, 23 Dec 2026 10:15:00 GMT' AS http;
```

| Text | What it means |
|---|---|
| `2026-12-23 10:15:30.5`, `2026-12-23T10:15Z` | A date, and then a time behind a blank or a `T`. A [time zone](#time-zones) can follow, as `Z`, `+01`, `+0100`, `+01:00` or a name |
| `20261223`, `20261223T101530` | The same with nothing between the numbers |
| `23 Dec 2026`, `December 23, 2026`, `23-Dec-2026` | The month has its English name, or three letters of it. The name of a weekday can stand in front, and isn't checked |
| `'12/23/2026'`, `'12.23.2026'` | The month comes first, unless `DateStyle` says otherwise. After `SET datestyle = 'ISO, DMY'` it is `'23/12/2026'`. A year with two digits is one from 1970 to 2069 |
| `12::45`, `04:05:` | A missing minute or second counts as zero |
| `10:15 PM`, `10:15:30 pm` | The time on a clock with twelve hours |
| `now`, `today`, `yesterday`, `tomorrow` | When the transaction began, and the beginning of a day in the session's zone. As a default they mean the moment when the table was made, so write `DEFAULT now()` for the time of each row |
| `epoch`, `infinity`, `-infinity` | 1970-01-01 in UTC, and what is later or earlier than every other date |

A `timestamp` or a `date` leaves out the zone in a text, and a `date` also the time. A `time` leaves out a date and a zone, if a blank stands between the date and the time. For example, `SET DateStyle = 'SQL, DMY'` displays 29 February 2024 as 29/02/2024.

## Time zones

A session begins in UTC, unless its client asks for another zone as it connects. Drivers for Java do, and `psql` does if `PGTZ` is set. `SET TIME ZONE` changes it. A `timestamptz` is a moment. Each session sees it as the clocks in its zone show it, and reads a text without a zone in the same way:

```sql run
SET TIME ZONE 'Europe/Oslo';
SELECT '2026-07-01 12:00:00'::timestamptz AS here, '2026-07-01 12:00:00 America/New_York'::timestamptz AS from_there,
  '2026-07-01 12:00:00'::timestamptz AT TIME ZONE 'Asia/Tokyo' AS clocks_there;
RESET TIME ZONE;
```

`AT TIME ZONE` goes both ways. It gives the time that the clocks of a zone show at a moment, and of a `timestamp` the moment when they show it. As in PostgreSQL, a time that they skip in spring is an hour later, and of two that look the same in autumn the later one is meant.

| Zone | What it means |
|---|---|
| `'Europe/Oslo'` | A place. Capital letters don't matter |
| `'EST'`, `'CEST'` | What this abbreviation means in the zone of the session, or else one of about 40 that are common. PostgreSQL knows more of them, such as `'MSK'` |
| `SET TIME ZONE -3`, `SET TIME ZONE '5.5'` | So many hours ahead of UTC |
| `'+05:30'`, `'UTC+3'` | So far **behind** UTC, as POSIX has it. A text with a date and a time is an exception: there `+05:30` is ahead of UTC. So it is everywhere after `SET TIME ZONE '+05:30'`, as in PostgreSQL 18 |
| `'CET-1CEST,M3.5.0,M10.5.0/3'` | A zone with the rules of its summer time written out. PostgreSQL takes it, and LemmaDB refuses it with `22023` |

The rules of the zones aren't part of LemmaDB. It reads them from the files of the system in `/usr/share/zoneinfo`, or in the folder that the environment variable `TZDIR` names, when somebody asks for a zone for the first time. After an update of these files, start the server again. LemmaDB's container has them. Where they are missing, as in some small containers, UTC, the abbreviations and the numbers work, and each other zone is an error (`22023`), also for a client that asks for it as it connects. The package is mostly called `tzdata`.

## Intervals

An `interval` has months, days and microseconds. They stay apart, since a month has no certain number of days, and a day on which the clocks are changed doesn't have 24 hours. So a day later is the same time on the next day in the session's [time zone](#time-zones), and 24 hours later can be another one:

```sql run
SET TIME ZONE 'America/New_York';
SELECT timestamptz '2026-03-07 12:00' + interval '1 day' AS a_day, timestamptz '2026-03-07 12:00' + interval '24 hours' AS hours,
  date '2026-01-30' + interval '1 month 1 day' AS a_month_and_a_day;
RESET TIME ZONE;
```

The months count first, then the days. A day that a month doesn't have becomes its last one. The difference of two dates is a number of days, and that of two timestamps an `interval` in days and hours. `age` gives it in years, months and days. To a `time` only the hours of an `interval` count, and midnight comes after `23:59`.

| Written as | What it means |
|---|---|
| `'1 year 2 months 3 days 04:05:06'`, `'1.5 hours'`, `'3 days ago'` | Numbers with units, from `microseconds` to `millennia`, and one time of hours, minutes and seconds |
| `'P1Y2M3DT4H5M6S'` | The same in ISO 8601. You can also write `'P0001-02-03T04:05:06'` or `'P00010203T040506'` |
| `'1-2'` | A year and two months |
| `INTERVAL '90' MINUTE`, `INTERVAL '1-2' YEAR TO MONTH` | The unit stands behind the text |

A comparison takes a month for 30 days, and a day for 24 hours. So `interval '1 month' = interval '30 days'` is true, though both look different and do different things, and no key and no index can have an `interval`. A sum, a product or a difference that is too large is an error (`22008`).

## What is missing

Each of these is refused by name:

| Refused | What to do instead |
|---|---|
| `CREATE TABLE a (LIKE city INCLUDING ALL)` | `CREATE TABLE a AS SELECT * FROM city WITH NO DATA`, and `ALTER TABLE` for its keys, checks and defaults |
| `CREATE TEMP TABLE a AS SELECT 1` | Create the temporary table first, then use `INSERT INTO a SELECT 1` |
| `SELECT name INTO a FROM city` | `CREATE TABLE a AS SELECT name FROM city` |
| `SELECT nextval('ticket'), name FROM city ORDER BY name` | `SELECT nextval('ticket'), name FROM (SELECT name FROM city ORDER BY name) AS c`. A query in `FROM` puts the rows in order before they get their numbers |
| `SELECT id FROM city WHERE pg_try_advisory_lock(id)` | `SELECT id, pg_try_advisory_lock(id) FROM city`, and leave out the rows with an `f` in your program. Such a function can only stand in the list of a query, without `ORDER BY` and `DISTINCT` |
| `SELECT pg_advisory_lock(1, 2)` | One number for both, as in `pg_advisory_lock(1 * 4294967296 + 2)` |
| `SELECT pg_advisory_lock_shared(1)` | `pg_advisory_lock(1)`, which only one session can have |
| `SELECT * FROM city WHERE (country, name) IN (('NO', 'Oslo'))` | `country = 'NO' AND name = 'Oslo'`, with `OR` between several of them. A whole row can't be a value either, as in `SELECT c FROM city AS c` |
| `SELECT * FROM city WHERE name LIKE ANY ('{R%,O%}')` | `name LIKE 'R%' OR name LIKE 'O%'` |
| `SELECT count(*), generate_series(1, 2) FROM city` | `SELECT * FROM (SELECT count(*) FROM city) AS all_of_them, generate_series(1, 2)` |
| `SELECT (SELECT max(c.people)) FROM city c` | `SELECT max(people) FROM city`. In a subquery, an aggregate has to use a column of the subquery's own tables, or none |
| `UPDATE city SET name = (SELECT gen_random_uuid() WHERE id > 1)` | `CASE WHEN id > 1 THEN gen_random_uuid() END`. In a statement that writes, a subquery can't use both the row and a random value |
| `SELECT (WITH a AS (SELECT c.people) SELECT * FROM a) FROM city c` | `SELECT (SELECT * FROM (SELECT c.people) AS a) FROM city c`. A query of a `WITH` can't use a column of a query around it |
| `WITH RECURSIVE a (n) AS (SELECT 1 UNION ALL SELECT n FROM a) CYCLE n SET b USING c SELECT * FROM a` | `UNION` instead of `UNION ALL`. In place of `SEARCH`, count the steps in a column of their own and order by that |
| `SELECT * FROM country c, LATERAL (SELECT c.*) AS x` | Name each column, as in `SELECT c.code, c.name`. `c.*` is there only in the query that has `c` in its own `FROM` |
| `SELECT * FROM city JOIN country ON city.country = country.code FOR UPDATE` | Lock rows of [one table](#row-locks) at a time |
| `SELECT ctid FROM city` | The primary key. `tableoid`, `xmin` and their like are missing too |
| `EXPLAIN EXECUTE one` | `EXPLAIN` in front of the statement itself, with values in the place of its parameters |
| `COPY` in the embedded interface | Use a simple query over a PostgreSQL connection for `COPY city FROM STDIN`, or use `INSERT` with many rows |
| `CREATE RECURSIVE VIEW a (n) AS SELECT 1` | `CREATE VIEW a AS WITH RECURSIVE a (n) AS (SELECT 1) SELECT * FROM a` |
| `CREATE INDEX CONCURRENTLY ON city (people DESC)` | `CREATE INDEX ON city (people DESC)`. All columns can use `DESC NULLS FIRST` or all can use `ASC NULLS LAST`. The same tree supports both directions. Other `WHERE` predicates, `COLLATE` and classes such as `text_pattern_ops` are missing too |
| `CREATE TABLE a (b interval PRIMARY KEY)` | Use a separate key. Indexes also exclude `bpchar` without a length and arrays of these types |
| `CREATE TABLE a (b interval day to second)` | `interval`, which keeps every part, and six digits of a second |
| `CREATE TABLE a (b jsonb PRIMARY KEY)` | A column of its own for what you look for, such as `id bigint PRIMARY KEY`. An index can't hold a `jsonb`, also not one with `USING gin` |
| `SELECT '{"id": 1}'::jsonb @? '$.id ? (@ > 0)'` | Test the value in a SQL `WHERE` clause. Filters, recursive descent, path variables, general arithmetic, `@@`, `JSON_TABLE` and `JSON_VALUE` are unsupported. |
| `CREATE TABLE a (b int, c int GENERATED ALWAYS AS (b) VIRTUAL)` | Use `STORED` with integer arithmetic or work the value out in the query |
| `SELECT CASE random(1, 2) WHEN 1 THEN 'yes' WHEN 2 THEN 'no' END` | Give the number a name, as in `FROM (SELECT random(1, 2) AS n) AS drawn`, and compare that. The same goes for `NULLIF` |
| `SELECT to_char(added, 'YYYY-MM') FROM city` | `left(added::text, 7)` |
| `UPDATE city SET people = 0 RETURNING old.people` | `SELECT` it first, in the same `REPEATABLE READ` transaction |
| `SET LOCAL SESSION CHARACTERISTICS AS TRANSACTION READ ONLY` | `SET LOCAL default_transaction_read_only = on` |
| `DO $$ BEGIN END $$` | Send the statements from your program |
| `COMMENT ON TABLE city IS 'All cities'`, and a `COLLATE` in `CREATE TABLE` | Leave it out |

Extensions are unsupported.

A function that PostgreSQL has and LemmaDB doesn't, such as `to_char`, is refused by its name too. But a setting that LemmaDB doesn't have, such as `maintenance_work_mem`, is unknown to it (`42704`).

## Differences from PostgreSQL

The last digit of a floating-point result can depend on the system. For example, both servers returned `3.0000000000000004` for `cbrt(27)` on x86-64 Linux with glibc 2.39 and `3` on macOS. Builds from this workspace on GNU/Linux link the system math library through `.cargo/config.toml`. Custom `RUSTFLAGS` can override that setting. Run `python3 tests/cube_roots.py` to compare the binary results on your machine.

These behaviors can differ from PostgreSQL.

| What | In PostgreSQL | In LemmaDB |
|---|---|---|
| The order of text | By the rules of a language, unless the database has the locale `C` | By its bytes, as in the locale `C`: `Z` comes before `a`, and `é` after `z` |
| The last digit of `power`, `exp`, `ln`, `log`, `cbrt` and the functions of angles, for a `double precision` | From the C library of its system | From the libraries that LemmaDB was built with |
| The last digits of `stddev`, `variance` and their kin, for a `double precision` | Depend on the processor. On ARM, its compiler can round one step less: there the `stddev_pop` of four times `0.1` is `5.665583147960493e-18` | Are the same on each processor: here `0` |
| `lower`, `upper`, `initcap`, `ILIKE` | They know the letters of all languages, unless the database has the locale `C` | They know the letters from A to Z |
| `-0` in a stored `real` or `double precision` column or an array, or a `NaN` with bits of its own, which a driver can send and some processors make | Is stored, and `-0` is shown | Is stored as `0`, or as the usual `NaN`, which it is equal to |
| The rows of a table that was made with `CREATE UNLOGGED TABLE`, after a crash | Are gone | Are there, as in any other table |
| `DROP INDEX` by itself, while other transactions are open | Waits for those that use the table, and new ones that use it wait behind it | Waits until no other transaction is open, but not for one under `READ COMMITTED` that has only read so far. New ones wait for a second at most, and then `DROP INDEX` tries it again later |
| `DROP TABLE`, `TRUNCATE` and `ALTER TABLE`, and transactions that only read the table | Whoever comes later waits for the other | Neither waits. Until the change is committed, others read the table as it was, and a `REPEATABLE READ` transaction does so until it ends |
| `DROP TABLE` in a `REPEATABLE READ` transaction, after somebody has made an index on the table, or has made, renamed or dropped a view that reads it | Knows of all that | Fails with `40001`, so the transaction has to start over |
| `ALTER TABLE` or `CREATE INDEX` in a `REPEATABLE READ` transaction, after the table or its rows have changed since the transaction began, also by its own statements | Works | Is refused with `0A000` |
| An `INSERT`, `UPDATE` or `DELETE` in a `REPEATABLE READ` transaction, if another one has emptied the table with `TRUNCATE` since it began, or has [written all rows of it again](#changing-tables), as a `CREATE INDEX` with other statements in its transaction does | Works, but after a `TRUNCATE`, or if PostgreSQL has written the rows again too, those from before are gone for the transaction | Fails with `40001`, so the transaction has to start over |
| `ALTER COLUMN … TYPE` for a column with a check that has a value of another type in it, as `day > '2024-01-01'` has a text | Works, and that value keeps the type that it became | Is refused with `0A000`, unless the new type only has more room. The check can be dropped before and added again in the same statement |
| A table that somebody makes after a `REPEATABLE READ` transaction has begun | Is there, and empty | Isn't there. Its name is taken all the same, so `CREATE TABLE IF NOT EXISTS` fails with `42P07` |
| `CACHE 20` for a sequence, and `log_cnt` in `SELECT * FROM ticket` | A session takes 20 numbers at once, so those of two sessions don't come in order. `log_cnt` says how many are in the log before their use | Each number is taken alone, and written to the log by itself. So `CACHE` changes nothing, and `log_cnt` is `0` |
| Two transactions that make a table with the same name at the same time | The second fails with `23505`, for a duplicate key in PostgreSQL's own catalog | The second fails with `42P07`, since the table exists |
| Two `CREATE INDEX` for one table at the same time, with the same name or both without one | The second fails with `23505` too | The second runs once the first is done. So it fails with `42P07`, does nothing with `IF NOT EXISTS`, or chooses another name |
| `DROP TABLE` or `TRUNCATE … RESTART IDENTITY`, if somebody else has taken a number of the table's `serial` column and gone back to a savepoint from before | Waits until that transaction has ended | Doesn't wait |
| Two transactions that wait for each other, a deadlock | One of them fails after a second | The one that began to wait last fails at once |
| An `INSERT` or `UPDATE` that waits, because another transaction is adding the same key | Its new row is there already, and others wait for it in turn | Its new row isn't there yet, so one that comes later can go first |
| The next number of a sequence in a `REPEATABLE READ` transaction, if `ALTER SEQUENCE` has changed the sequence since it began | Comes, by the new rules | Fails with `40001`, so the transaction has to start over |
| An `UPDATE`, `DELETE` or `INSERT` that has waited for a row, and then asks a subquery about values that the row didn't have before | Asks it about what was committed when the statement began | Fails with `40001`, so the transaction has to start over |
| `ON CONFLICT DO UPDATE` for a row that a `REPEATABLE READ` transaction has added itself, where it still sees an older one that is deleted by now | Changes the new row | Fails with `40001`, so the transaction has to start over |
| `ON CONFLICT DO NOTHING` in a `REPEATABLE READ` transaction, if somebody has updated the row that is there since its snapshot, but to the same values | Fails with `40001`, so the transaction has to start over | Works, as if nobody had updated the row |
| `CLOSE ALL`, or `DISCARD` with `TEMP`, `PLANS` or `SEQUENCES`, at the beginning of a transaction | Begins it as a query does: a `REPEATABLE READ` transaction sees what is committed by then, and the isolation level can't change any more | Doesn't, just as `SET` and `SHOW` don't in either |
| The number of a table, an index or a constraint in the catalog, its `oid` | Is the next free one, and stays the same after a `RENAME` | Follows from the name. So it is the same after a restart, a `VACUUM` or an `ALTER TABLE`, and also if a table is dropped and made again. A `RENAME` gives another one |
| A column that was renamed, in the rows of `pg_attribute` for its indexes | Still has the old name there | Has the new one |
| The numbers of columns, `attnum` and `ordinal_position`, once one before them was dropped | Leave out the number of the one that is gone | Go on without a gap |
| How many dimensions a column's array has in the catalog, its `attndims` | As many as its definition says, such as 2 for `int[][]`, and 0 in a table that is made with `AS` | Always 1. Neither database lets that decide what the column can keep |
| A `CHECK`, or an expression in a `DEFAULT`, in the catalog | Has a cast for each value that changes its type, and parentheses around each part | Stands there as it was written, so `price > 0` isn't `price > (0)::numeric`, and `1 + 2 * 3` isn't `1 + (2 * 3)` |
| The query of a view in the catalog | Is written anew, with a line for each part | Stands on one line, and says of each table which columns the view knows, as in `FROM public.city AS city (id, name)`. If somebody runs that text again after the table has got another column, a `*` in it means that one too |
| `is_updatable` and `is_insertable_into` for a simple view, in `information_schema` | `YES` | `NO`, since nobody can write to a view |
| `CREATE OR REPLACE VIEW` with a query that reads the view itself, also through others | Works, and then every query of the view fails with `42P17` | Fails with `42P17` |
| `xmin`, `ctid`, `tableoid` and the others that every table has beside its own columns | Are there, and `pg_attribute` has them with numbers below 0 | Are missing |
| What `pg_settings` says about a setting beside its value, its unit and who can change it | Its type, what it takes and a description, for example | Is `NULL` |
| Whom a table belongs to, in the catalog | The user who made it | Whoever asks |
| A `SELECT` from a table of the catalog that LemmaDB lacks, in a transaction | Works | Is refused, and the transaction stays open. After any other error it fails, as in PostgreSQL. `psql` sends such a `SELECT` for some words behind which somebody presses Tab |
| `INSERT INTO pg_class` and other changes of the catalog | A superuser can make them | Are refused with `42501` |
| An expression that fails and has no column in it, such as `1 / 0`, if no row needs it | Is an error, since it is worked out before any row is read | Is no error, since it is worked out for each row that needs it. Only the values of an `INSERT` or an `UPDATE` come first here too, unless a column is in them |
| An expression that fails next to a constant that settles the result, such as `1 / n + NULL` or `1 / n > 0 AND false` | Is no error, since the constant is looked at first | Is an error, since the parts are worked out from left to right. Only the conditions of a `WHERE` that have no column in them come first here too |
| An error in a row or a column that the rest of the statement doesn't use, such as one of a query in `FROM` or in a `WITH`, or of a table that is joined with an empty one | Often isn't met, since only what is used is worked out | Ends the statement, unless it is on the right side of a join, an `INTERSECT` or an `EXCEPT` that has no rows on its left |
| What a driver is told about the column of `coalesce(price, NULL)` or `CASE WHEN true THEN price END`, if `price` is a `numeric(10, 2)` | `numeric(10, 2)` when the query runs, and `numeric` when it is only prepared | `numeric` both times |
| A few statements whose grammar or types PostgreSQL is stricter about, such as `CREATE TABLE a (b boolean DEFAULT 1 BETWEEN 0 AND 2)` | Are an error | Run |
| `DROP SCHEMA public CASCADE` | Drops the schema too, so nobody can make a table until somebody has made the schema again | Drops all that is in it. The schema itself stays, and `CREATE SCHEMA public` is an error only if there is something in it. A table that another transaction is making at that moment stays, too |
| The numbers of the table and of the column in it, which a driver is told for each column of an answer | Are there, if it comes from a table | Are `0`. So JDBC's `isNullable()` doesn't know the answer |
| The length of `coalesce(n, NULL)` in the answer to a simple query, if `n` is a `varchar(10)` or a `numeric(10, 2)`, and that of `n` in a query with an `EXCEPT` or `INTERSECT` behind which stands something of another length | Is that of `n` | Is missing. The values are the same |
| An `INSERT` with a value that doesn't fit its column, such as a text that is too long | Fails, and uses up no number of a `serial` or identity column | Fails, and uses one up |
| The file, the line and the routine of PostgreSQL's source in an error | Are there | Are missing. Only the error for a prepared statement whose columns have changed names the routine, since some drivers go by it |
| The context of an error | Says which parameter it was, or which row a statement was waiting for | Only says which parameter it was |
| The detail and the hint of a deadlock, and the hint that guesses a column behind `ON CONFLICT` | Come | Don't come |
| `SHOW is_superuser` | Is `on` for a superuser | Is `off`. A trusted login still has full access |
| `EXPLAIN` | Has costs, unless you write `COSTS OFF`, and doesn't run the statement | Never has costs, and its plans are LemmaDB's own. It reads all that the statement would read, so it can take as long and meet the same errors, but it changes nothing |

Rows come in no certain order unless you write `ORDER BY`. That is so in both, and the order you happen to get can differ. So can what follows from it, such as the last digit of a `sum` of `double precision`, or whether `UPDATE t SET id = id + 1` meets a key that is still taken.

## Limits

| What | How much |
|---|---|
| All data together | What fits in memory twice, since a [shorter log](/docs/architecture#the-log-gets-shorter) is read back while the old rows are still there. A million rows with a number, a short text and another number, whose log had 63 MB, took 430 MB at a start and 620 MB at a `VACUUM` |
| Memory that each transaction leaves behind, and also each `SELECT` | One byte, and a few for each new row whose key is taken, until the next start or the next shorter log. With 1000 of them a second that is 86 MB in a day, and `VACUUM` frees it |
| What one transaction writes | 64 MiB, also for what [writes all rows of a table again](#changing-tables) |
| A text that an expression makes | 64 MiB |
| Entries of an array | 2 million |
| All texts that an expression needs at once | 256 MiB |
| Rows that a join or `generate_series` gives | 10 million |
| Memory for the rows that a query makes, beside those that it reads. What a query in a `UNION`, in an `IN` or in a `WITH` gives counts in any case, and so do the rows that a subquery keeps to run again | 1 GiB |
| Memory for what a statement reads and writes | No limit of its own. With the million rows from above, a `SELECT` of all took 90 MB beside them, `count(DISTINCT ..)` 150 MB, a `DELETE` of all 180 MB, a `GROUP BY` with a group for each row 300 MB, an `UPDATE` of all 510 MB, and a join of the table with itself 610 MB |
| Pairs of rows that the equations in the joins and subqueries of a statement leave | 1 billion |
| Columns of an answer, and entries of `GROUP BY` or `ORDER BY` | 1664, as in PostgreSQL |
| Columns of a table | 1600, as in PostgreSQL |
| Keys and checks of a table | 1600 |
| Columns of an index | 32, as in PostgreSQL |
| Advisory locks that sessions have or wait for | 10,000 |
| Settings of your own, such as `shop.customer`, with what is in them | 1 MiB in each session |
| Letters in a name | 63 bytes. The rest is cut off with a notice, as in PostgreSQL |
| Expressions inside each other, as `a + b` is inside of `a + b + c` | 200 deep. A subquery counts as 10, and so does a `UNION` |
| Queries of a `WITH` that each read the one before | Some 200, or fewer if there is much in each |
| Views that each read the one before | Some 100, or fewer if there is much in each |
| Views that a statement reads, each one as often as it is read | 10,000 |
| Outer joins that each wait for a join in parentheses, or for the one before, as in a chain of `RIGHT JOIN` | 100, or fewer if there is much in each |
| Statements at work at the same time | As many as only read. One that writes works alone, so it waits for the queries under way, and a query that begins after it lets it go first. So while a long query runs, one write can hold up everybody else until that query has ended. Those who wait come in no certain order |
