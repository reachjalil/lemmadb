---
title: Connect
description: Start the server and connect with psql or a driver. Which ORMs, migration tools and other programs work, with which setting, and what works of PostgreSQL's protocol.
part: Use it
order: 4
---

`lemmadb serve` speaks PostgreSQL's protocol, version 3. So you connect with `psql`, or with a PostgreSQL driver in your program. The tables further down say which [drivers](#with-a-driver) and which [ORMs, migration tools and other programs](#with-an-orm-or-another-tool) work, with which setting, and what doesn't.

## Start the server

```console run terminal=1
$ lemmadb serve shop
This is a new database. LemmaDB is a research preview, so don't keep data in it that matters.
LemmaDB {{version}} listens on 127.0.0.1:5432. It is safe to stop it at any moment.
```

It serves the database in the folder `shop`, and [others beside it](#several-databases), to up to 100 clients at once. `--listen 127.0.0.1:6000` takes another port. To stop it, press Ctrl-C. That is safe at any moment, as is a `kill`, since a commit is on the disk before its client hears of it.

## Only from this machine

By default anyone who can connect can read and change everything. There is no TLS. That is why it listens on `127.0.0.1`, which only programs on the same machine can reach, and refuses an address that others can reach:

```console run terminal=2
$ lemmadb serve other --listen 0.0.0.0:5432
lemmadb: won't listen on 0.0.0.0:5432, since other machines could reach it and there are no passwords and no TLS in this mode. Use 127.0.0.1 or [::1], or see `lemmadb serve --help` for a container.
```

To require a password, keep a private file called `users` with one `user:password` per line. Use printable ASCII passwords. Include `postgres` in the file. Start the server with `lemmadb serve shop --password-file users --login-roles`. It reads the file once, so restart it after editing the file. Connect as `postgres` to [create the other login roles](/docs/sql#roles) in each database. For these users, SQL password changes take effect at commit and override the file. SCRAM-SHA-256 checks the password at login. SQL statements, including password changes, and results still travel in plain text. Use only a trusted local connection.

Without a password file, `--anyone` lets it take every address. That is for a container whose port only your machine can reach. If the machine has other users, they can connect too. Don't put anything into the database that they may not see.

The server doesn't ask by itself whether a client is still there. If a client's container loses its network without a word, its session stays, with all the rows that it has locked. With `idle_in_transaction_session_timeout`, [a setting](/docs/sql#settings), such a transaction ends after some time, and its locks are free again. `idle_session_timeout` does the same for a session outside of a transaction, which would otherwise keep one of the 100 places for clients. Both are off unless a client sets them.

## With psql

```console run terminal=2
$ psql -h 127.0.0.1 shop
psql (19.…)
Type "help" for help.
```

Now it takes SQL:

```console run terminal=2
shop=> CREATE TABLE item (id serial PRIMARY KEY, name text, cents bigint);
CREATE TABLE
shop=> INSERT INTO item (name, cents) VALUES ('lamp', 1950), ('chair', 8900);
INSERT 0 2
shop=> SELECT name, cents FROM item ORDER BY cents DESC;
 name  | cents
-------+-------
 chair |  8900
 lamp  |  1950
(2 rows)
shop=> \q
```

[Local roles](/docs/sql#roles) with an SQL password setting require `--login-roles` to connect. A `NOLOGIN` role cannot connect.
Without `--login-roles`, names outside the role catalog have full access. Only use that mode with trusted clients. `session_user` shows the login and `current_user` shows the active role. The name of the database, here `shop`, says [which tables you get](#several-databases).

What `psql` does by itself works: files with `-f`, variables, `\gset`, `\if`, `\x`, `\bind`, `\watch` and every format of its output. The Tab key completes the names of tables and columns. `psql` asks [the catalog](/docs/sql#the-catalog) for them.

`\d`, `\dt`, `\di`, `\ds` and `\dv` list your tables, indexes, sequences and views, `\l` the databases, `\dn` the schemas and `\du` the users. `\d` also shows a sequence or a view that you name, and `\sv` the query of a view. `\d item` shows the columns of a table with their types and defaults, its indexes and its checks, and `\d+ item` a little more. `\dt+` and `\l+` don't work, since LemmaDB can't say how large a table is, and `\copy` works with text, CSV and binary files over a simple query. `SELECT * FROM lemma_schema` shows what tables there are too, and the shell that `lemmadb shop` opens has a `\d` of its own.

## Tables from PostgreSQL

`psql` loads what PostgreSQL's `pg_dump` writes, if it writes `INSERT` statements:

```console
$ pg_dump --rows-per-insert=1000 --no-owner --no-privileges -d old_shop > shop.sql
$ psql -h 127.0.0.1 -v ON_ERROR_STOP=1 -1 -f shop.sql shop
```

The tables come with their rows, keys, indexes, checks and defaults, and with their views, and their columns go on with the next number. What LemmaDB doesn't have, such as a foreign key or a trigger, stops it with an error that says what that is.

`-1` makes one transaction of the file, so either all of it is loaded or nothing. A transaction can write [64 MiB](/docs/sql#limits), and in this one each key and each index writes its table again. For more leave out the `-1`. Then what came before an error is there already, so drop those tables before you try again.

## Tables to PostgreSQL

`lemmadb dump` reads the log once. It leaves the folder alone, even while the server is running.

```console
$ lemmadb dump shop > shop.sql
```

Check that the command succeeded and the file ends with `-- End of LemmaDB dump.`. The dump covers the first database in the folder. The command lists any others on standard error.

Load the file into an empty PostgreSQL 18 database, or into a new LemmaDB folder:

```console
$ psql -X -v ON_ERROR_STOP=1 -d empty_shop -f shop.sql
$ lemmadb other-shop < shop.sql
```

Each row has its own `INSERT`, so a table can exceed the 64 MiB limit for one transaction. Leave out `-1` and start with an empty database again if a restore stops early.

## Several databases

Two names are never the same tables. So a test run that begins with dropping every table of `shop_test` leaves `shop` alone.

**In versions 0.1.0 and 0.2.0 that isn't so. There, every name leads to the same tables.** So never run the tests of a framework against a server of these versions with data that matters. Rails, Laravel, Django, Ecto and others keep a separate database for tests, and they empty or drop it. In PostgreSQL the other databases don't notice. In 0.2.0, a `DROP TABLE` in `shop_test` takes the table away from `shop`. Some of these tools stop before they get that far, since something else is missing. Don't count on that. Give the tests a server of their own, with another folder and another port:

```sh
lemmadb serve shop-test --listen 127.0.0.1:6000
```

The folder holds one database, and at first it has no name. The first client that uses a table, a sequence or a view gives it the name that it has connected with. Above, that was `shop`. Until then every name gets you in, so you don't have to make a database before you begin. From then on each other name is another database, and one that isn't there is an error:

```console run terminal=2
$ psql -h 127.0.0.1 shpo
psql: error: connection to server at "127.0.0.1", port 5432 failed: FATAL:  database "shpo" does not exist
HINT:  This server has "postgres", "shop". To make this one, connect to "postgres" and use CREATE DATABASE. If "shop" got its name by mistake, ALTER DATABASE shop RENAME TO shpo sets that right.
$ psql -h 127.0.0.1 postgres -c "CREATE DATABASE shop_test"
CREATE DATABASE
$ psql -h 127.0.0.1 shop_test -c "SELECT * FROM item"
ERROR:  relation "item" does not exist
LINE 1: SELECT * FROM item
                      ^
```

`postgres` is always there, since tools connect to it before they make another one. `pg_database` lists all of them, and some tools look for a name there first:

```console run terminal=2
$ psql -h 127.0.0.1 postgres -c "SELECT datname FROM pg_database WHERE datallowconn"
  datname
-----------
 postgres
 shop
 shop_test
(3 rows)
```

`DROP DATABASE` deletes a database with all that is in it. If somebody else is still connected to it after five seconds, that is an error (`55006`). `WITH (FORCE)` ends such connections. You can drop the first one too. Then the folder has an empty database without a name, as at the beginning:

```console run terminal=2
$ psql -h 127.0.0.1 postgres -c "DROP DATABASE shop_test"
DROP DATABASE
$ psql -h 127.0.0.1 shop -c "SELECT count(*) FROM item"
 count
-------
     2
(1 row)
```

What `CREATE DATABASE` and `DROP DATABASE` have done is on the disk before you get their answer, so no crash takes it back.

In the folder `shop`, the files `log` and `name` belong to the first database. The others are in `databases`, each in a folder of its own. The server opens one of them when its first client comes, and keeps it in memory from then on, with two open files. Where a program may have only 256 of those, as on a Mac, `ulimit -n 4096` before `lemmadb serve` makes room for more than a hundred databases. While the server is stopped, `lemmadb shop/databases/shop_test` opens the shell on one. In the name of such a folder, everything but a to z, digits, `_` and `-` is written as a number, so `Shop` is in `%53hop`.

A database can be older than names, since 0.1.0 and 0.2.0 had none, and since the shell and the library give it none. It gets its name in the same way, and that client hears of it in a warning. Until then nobody knows which name is the right one. So `DROP TABLE`, `DROP SCHEMA`, `TRUNCATE`, `ALTER TABLE`, `CREATE DATABASE` and `DROP DATABASE` have to wait (`55000`), since a test run can come before your program does. After an update, let your program connect before its tests do, and before you look into the database with a tool.

If the wrong one was first, your program hears that there is no `shop`. `ALTER DATABASE shop_test RENAME TO shop` sets that right, from any database as soon as nobody else is in `shop_test`. You can be in it yourself.

What differs from PostgreSQL:

- `CREATE DATABASE` takes only what is true of every database here: `ENCODING 'UTF8'`, `LOCALE 'C'`, `TEMPLATE template0` or `template1`, `OWNER` with your own user, and `DEFAULT` for everything. All else is refused.
- `ALTER DATABASE` has only `RENAME TO`, which can't be part of a transaction, and `SET timezone TO 'UTC'`, with which every session begins anyway.
- PostgreSQL never renames the database that you are in. LemmaDB does if you are alone there, and your connection ends with the next statement (`57P01`).
- Nobody can connect to `template1`, and `pg_database` says so.
- If you came with another name before the first use of a table, your connection ends with the next statement (`57P01`). A pool connects again by itself.
- As long as the first database has no name and nothing in it, every name gets you in. So `DROP DATABASE` with any name has nothing to do then, and says `DROP DATABASE`.
- The shell and the library have one database in each folder, so they refuse `CREATE DATABASE` and `DROP DATABASE`.

## With a driver

The address is the one that you would use for PostgreSQL:

```text
postgresql://you@127.0.0.1:5432/shop
```

Our test programs pass with four drivers: `node-postgres` for JavaScript, `psycopg` 3 for Python, `pgx` 5 for Go and `tokio-postgres` for Rust. They make a table, send values of most types and lists of them as parameters, prepare statements, and cause errors to see what comes back. The folder [`tests/drivers`](https://github.com/reachjalil/lemmadb/tree/main/tests/drivers) has them.

In Go, reading the table from above looks like this:

```go
package main

import (
	"context"
	"fmt"

	"github.com/jackc/pgx/v5"
)

func main() {
	ctx := context.Background()
	db, err := pgx.Connect(ctx, "postgresql://you@127.0.0.1:5432/shop")
	if err != nil {
		panic(err)
	}
	sql := "SELECT name, cents FROM item WHERE cents < $1"
	rows, _ := db.Query(ctx, sql, 5000)
	var name string
	var cents int64
	_, err = pgx.ForEachRow(rows, []any{&name, &cents}, func() error {
		fmt.Println(name, cents)
		return nil
	})
	if err != nil {
		panic(err)
	}
}
```

```text
lamp 1950
```

The top four in this table are those of our tests, which run with each change. All other drivers, ORMs and programs on this page were run by hand on one day, 23 December 2026, on GitHub's machines, with a PostgreSQL 18 beside them. So the tables say what LemmaDB 0.2.0 does, which came out on that day. **Version 0.3.0 does much more**, and [what has come since](#what-has-come-since) isn't in them. Another version of a tool can do something else. If yours does, [we want to know](/docs/contributing).

| Driver | Version | What it needs |
|---|---|---|
| `node-postgres` for JavaScript | 8.23.1 | Nothing |
| `psycopg` 3 for Python | 3.3.10 | Nothing |
| `pgx` for Go | 5.13.0 | `CopyFrom` and `WaitForNotification` work with the development build |
| `tokio-postgres` for Rust | 0.7.19 | Nothing |
| `postgres.js` 4 for JavaScript | 4.3.0 | Nothing |
| `postgres.js` 3 for JavaScript | 3.4.11 | `fetch_types: false` |
| `Bun.sql` for JavaScript | Bun 1.5.0 | Nothing |
| `psycopg2` for Python | 2.9.13 | Nothing |
| `asyncpg` for Python | 0.32.0 | Nothing. After an `ALTER TABLE`, a connection that is open already goes on failing at a `SELECT *` from that table. `statement_cache_size=0` prevents this |
| JDBC for Java, also through HikariCP 7.1.0 | 42.7.15 | Nothing, but read about [time zones](#time-zones) and [pools](#pools). `setDate` is refused, so use `setObject` with a `LocalDate`. `setReadOnly(true)` needs `readOnlyMode=ignore` in the address |
| Npgsql for .NET | 11.0.0 | `Server Compatibility Mode=NoTypeLoading` in the address |
| lib/pq for Go | 1.12.3 | `sslmode=disable` in the address |
| PDO for PHP | PHP 8.5.4 | Nothing. `lastInsertId()` doesn't work, so write `INSERT … RETURNING id` |
| Postgrex for Elixir | 0.23.1 | It can't connect yet, since it reads the catalog before anything else |

`pg` for Ruby worked too, on an earlier day, but we didn't write down its version.

Use a simple query for text, CSV or binary `COPY`. The binary stream uses the types and column order of the query. For example, use `COPY items TO STDOUT (FORMAT binary)` and `COPY items FROM STDIN (FORMAT binary)` with matching tables. Prepared statements cannot carry a copy stream. Keep a dedicated connection for [notifications](/docs/sql#notifications). In 0.2.0 you can't begin a read-only transaction, begin one inside of another, or send a list as one parameter either. [What most tools run into](#what-most-of-them-run-into) has more of that.

## With an ORM or another tool

With LemmaDB 0.2.0, these can't connect or can't begin their work, and no setting that they document helps: Rails, Ecto, TypeORM, Flyway, Liquibase, golang-migrate, dbt, PostgREST, pgAdmin, DBeaver, `pg_dump` and `pg_restore`. With 0.3.0, [some of them get further](#what-has-come-since). The others are here, by language: [JavaScript](#javascript-and-typescript), [Python](#python), [Java and .NET](#java-and-net), [Go](#go), [Rust](#rust), [PHP, Ruby and Elixir](#php-ruby-and-elixir), and [other programs](#other-programs).

The tables take two things apart. Nearly all of these tools read and write rows, if the tables are there already. "Yes" means that rows were read, added, changed and deleted, also in transactions, with PostgreSQL's answers. Most of the tools did that over ten connections at once. But few of them can make or change tables, since their migrations read PostgreSQL's catalog. Where it says no, make the tables with SQL of your own.

### What most of them run into

These parts of PostgreSQL are missing in 0.2.0. The one that stopped the most tools stands at the top, and the tables below don't repeat them:

- The catalog, `pg_catalog` and `information_schema`. Whatever asks which tables there are needs it, and most migrations do.
- Arrays: a list as one parameter, as in `= ANY ($1)`, and columns that hold lists.
- `json` and `jsonb`: columns, and the functions with which some ORMs fetch related rows.
- Savepoints. A transaction inside of another needs one, such as Django's `atomic()` within an `atomic()`.
- Foreign keys. Switch them off in the tool, or take them out of its SQL. Then nothing checks the references.
- `SELECT … FOR UPDATE`, which ORMs call `forUpdate()`, `with_for_update()` or a pessimistic lock.
- `WITH` in front of a query.
- Read-only transactions, as Go's `sql.TxOptions{ReadOnly: true}` begins one. Leave the option out, and it works.
- `ORDER BY` inside of an aggregate, enum types and window functions.

[The page about SQL](/docs/sql#what-is-missing) says what you can write instead, and has the rarer ones too.

### What has come since

Version 0.3.0 has this, and 0.2.0 doesn't:

- Most of [the catalog](/docs/sql#the-catalog): `pg_class`, `pg_attribute`, `pg_type` and others of `pg_catalog`, and the views of `information_schema` that most tools read.
- Arrays: a list as one parameter, as in `= ANY ($1)` and `unnest($1)`, and columns that hold lists.
- [`json` and `jsonb`](/docs/sql#json): columns, their operators, and the functions that make JSON of a row or a group, or take it apart.
- `LIKE … ESCAPE`. Because it was missing, the tables below say that `like`, `contains` or `startsWith` is refused.
- Times with a number of digits, such as `timestamp(3)`. Prisma, Hibernate, Laravel and Doctrine write them, and settings below prevent that for 0.2.0.
- `WITH`, also `RECURSIVE`, every kind of join, also in parentheses or with `LATERAL`, `DISTINCT ON`, and `ORDER BY` inside of an aggregate.
- Intervals, as in `now() - interval '1 day'`, and `time`, a time of day.
- Dates in other forms than `2026-12-23`, such as `20261223`, `23 Dec 2026`, and one with a zone behind it, as JDBC's `setDate` sends it.
- Savepoints, which most libraries use for a transaction inside of another. `psql` sends them if your `.psqlrc` sets `ON_ERROR_ROLLBACK`. In 0.2.0 a transaction fails with that, and `psql -X`, which doesn't read that file, helps.
- Read-only transactions, as Go's `sql.TxOptions{ReadOnly: true}` and Java's `setReadOnly(true)` begin them.
- [Advisory locks](/docs/sql#advisory-locks), which tools that change a schema take first, so that two of them never do it at once.
- After an `ALTER TABLE`, the error by which `asyncpg` and other drivers know that they have to prepare a statement again.
- A [time zone](/docs/sql#time-zones) for each session, which is the one that its client asks for, and `AT TIME ZONE`.
- Sequences, with `nextval`, `setval` and `lastval`, options for an identity column, and `OVERRIDING SYSTEM VALUE`.
- [Files that `pg_dump` has written](#tables-from-postgresql), if they have `INSERT` statements.
- `CREATE DATABASE`, `pg_database`, and [tables of its own](#several-databases) for each name.
- `SET LOCAL`, `current_setting` and `set_config`, also for [settings of your own](/docs/sql#settings) such as `request.jwt.claims`, which some programs set for each request.
- Any function in `FROM`, and `CREATE SCHEMA IF NOT EXISTS public`.

The tools for JavaScript have run again with it, and [a table of its own](#javascript-with-030) says what came of that. Of the others, we have only played back what they sent on that day. On tables without foreign keys, `jsonb` and enum types, only `SELECT … FOR UPDATE` was still in the way of these:

- Ecto with `migration_lock: false` in the settings of its `Repo`: its migrations, reading and writing, and its sandbox for tests.
- Rails, as it connects, reads and writes. Make the tables with SQL, since its migrations still stop.
- Django's `manage.py migrate`. A project with Django's own users still stops, since their tables have foreign keys.
- Laravel's `php artisan migrate`, `alembic upgrade head`, and `create_all(engine)` of SQLAlchemy and SQLModel, at every start.
- Without the settings that the tables ask for: SQLAlchemy, and Django's `bulk_create()`.
- sqlc with a `database:` section, and `sqlx database create`.
- A transaction inside of another, in each driver and ORM whose tables could be made.
- Diesel's `inner_join`, and its `diesel migration` without a `print_schema` in `diesel.toml` and without the migration `diesel_initial_setup`, which `diesel setup` writes.

### JavaScript and TypeScript

| Tool | Reads and writes rows | Makes and changes tables |
|---|---|---|
| Prisma 7.10.1 and 6.19.3 | Yes, with `relationMode = "prisma"` in the datasource and `@db.Timestamptz` on each `DateTime`. A cursor over a key of two columns is refused, and in version 6 also `updateMany` with such a key | No, neither `migrate` nor `db push`. It can write the SQL, see below |
| Prisma 8.0.1 | Yes, but `include()` is refused | No |
| Drizzle 0.45.4, drizzle-kit 0.31.11 | Yes, but `with:` in `db.query` is refused | No, neither `migrate()` nor `push`. `drizzle-kit generate` writes the SQL |
| TypeORM 1.1.4 | No option lets it connect | No |
| Sequelize 6.37.8, sequelize-cli 6.6.5 | Yes, with `timezone: "UTC", databaseVersion: "8.2.0"`. `findOrCreate` is refused | No, neither `sync()` nor migrations |
| Knex 3.3.0 | Yes | `createTable` works. Migrations and `hasTable()` don't |
| Kysely 0.29.10, kysely-codegen 0.20.0 | Yes | `createTable()` works, also with `ifNotExists()`. `Migrator` and kysely-codegen don't |
| MikroORM 7.2.16 | Yes, with `ensureDatabase: false`. A flush that changes several rows whose key has two columns is refused | No. `orm.schema.getCreateSchemaSQL()` writes the SQL |

Run the SQL that a tool writes with `psql`. Prisma 7 writes it with this command, and version 6 with `--to-schema-datamodel` in the place of `--to-schema`:

```sh
npx prisma migrate diff --from-empty --to-schema schema.prisma \
  --script --output shop.sql
```

For 0.2.0, take out the `CREATE SCHEMA` at the top of that file. With Drizzle, use `serial()` for a number that counts by itself, since an identity column comes with options that 0.2.0 refuses. MikroORM leaves out the foreign keys with `schemaGenerator: { createForeignKeyConstraints: false }`.

Sequelize's types don't know `databaseVersion`, so TypeScript needs a cast. TypeORM connects to 0.2.0 if your program sets a field that TypeORM doesn't document, with `Object.assign(source.driver, { searchSchema: "public" })` before `source.initialize()`. Then it reads and writes rows, but `synchronize` and its migrations still don't work.

### JavaScript with 0.3.0

Later on the same day, all of these ran again in the same versions, with LemmaDB's source as it was some hours before 0.3.0. Each of them connected without any of the settings above, and read and wrote rows as on PostgreSQL 18, also over ten connections. Only Prisma 6 and 7 still need `relationMode = "prisma"`, since there are no foreign keys. A transaction inside of another worked too, except in Prisma 6, which has none.

| Tool | What else it can do with 0.3.0 | What is still refused |
|---|---|---|
| Prisma 6 and 7 | `migrate deploy`, `migrate status` and `migrate reset`, with migrations that `migrate dev` has written on a PostgreSQL. A `DateTime` doesn't need `@db.Timestamptz` | `migrate dev`, `db push` and `db pull`. A cursor over a key of two columns, and in version 6 `updateMany` with such a key |
| Prisma 8 | `include()` | `db init`, `db update` and `db migrate` |
| Drizzle | `with:` in `db.query`, `migrate()` with `migrationsSchema: "public"`, and `drizzle-kit migrate` with `migrations: { schema: "public" }` | `push`, `pull`, and `update().from()` |
| TypeORM | `typeorm schema:drop` | `synchronize` and migrations |
| Sequelize | | `sync()`, migrations and `findOrCreate` |
| Knex | | Migrations, `hasTable()`, and `whereIn` with two columns |
| Kysely | `with()`, `jsonArrayFrom()` and `jsonObjectFrom()` | `Migrator`, kysely-codegen, and `in` with a `refTuple()` |
| MikroORM | | Making and changing tables, and a flush that changes several rows whose key has two columns |

In 0.3.0, `forUpdate()` was refused. The unreleased version accepts [`SELECT … FOR UPDATE` on one table](/docs/sql#row-locks). `postgres.js` 3 works without `fetch_types: false` now. With that setting, a list as a parameter fails on PostgreSQL 18 too.

### Python

| Tool | Reads and writes rows | Makes and changes tables |
|---|---|---|
| SQLAlchemy 2.1.10 and 2.0.59, SQLModel 0.0.51 | Yes, with `create_engine(url, use_native_hstore=False)`. Through `asyncpg` it needs no setting. `yield_per` and `contains(…, autoescape=True)` are refused | `create_all(engine, checkfirst=False)` works while the database is empty. Reflection doesn't work |
| Alembic 1.20.1 | | Not by itself, but `alembic upgrade head --sql \| psql -h 127.0.0.1 shop` works |
| Django 6.1.4 and 5.2.20 | In part, see below | No. `manage.py migrate` stops in every project |
| Peewee 4.5.4 | Yes | `create_tables()` works, at every start. Its migrator adds and renames columns and makes indexes. Drop a column or rename a table with SQL |
| Tortoise ORM 1.2.0, Aerich 0.10.1 | Yes, with `db_constraint=False` on each `ForeignKeyField`. `contains`, `startswith` and `update_or_create` are refused | `generate_schemas()` works, at every start. Aerich can't begin |
| pandas 3.1.2 | `read_sql_query` works, with an engine as for SQLAlchemy. `read_sql_table` and `to_sql` don't | No |
| dbt-core 1.12.8, dbt-postgres 1.11.0 | No. Only `dbt debug` works | No |

When a program with SQLAlchemy starts again, `create_all` fails, since the tables are there. What works at every start is `CreateTable(table, if_not_exists=True)` for each of `Base.metadata.sorted_tables`, and `CreateIndex(index, if_not_exists=True)` for its indexes.

Django's ORM works on tables that you make with SQL or with `schema_editor().create_model()`. Without `migrate` there are no users and no admin pages. Set `"DISABLE_SERVER_SIDE_CURSORS": True` in `DATABASES`, or `iterator()` fails. Give `bulk_create()` a `batch_size=1`, and leave out `django.contrib.postgres`. For `create_model()`, a `ForeignKey` needs `db_constraint=False`, and a text can't have `unique=True` or `db_index=True`, but a `UniqueConstraint(fields=["email"], name="…")` works. With 5.2.20 we didn't try these settings one by one.

Django gets a refusal for `update_or_create()`, `select_for_update()`, `get_or_create()` inside of `atomic()`, `JSONField`, `Now()`, `Count(…, filter=…)`, and `__date`, `__month` and `__regex` in a filter.

### Java and .NET

| Tool | Reads and writes rows | Makes and changes tables |
|---|---|---|
| Hibernate 7.4.18.Final, with Spring Boot and Spring Data JPA 4.2.1 | Yes, with the settings below. `like` in HQL and `findBy…Containing` are refused | `ddl-auto=create` works, and so does a `schema.sql`. `update` and `validate` don't |
| jOOQ 3.21.10 | Yes. A `LocalDate`, `startsWith`, `contains` and `multiset` are refused | `createTable` works. The code generator can't read the tables |
| Flyway 13.15.0 and Liquibase 5.0.5 | | No. They stop before they come to your migrations |
| Entity Framework Core with Npgsql 11.0.0, dotnet-ef 11.0.1 | Yes, with the settings below | No, neither `dotnet ef database update` nor `EnsureCreated`. `dotnet ef migrations script` writes the SQL |

With Spring Boot, put `readOnlyMode=ignore` into the JDBC address, since Spring Data marks each read as read-only, and these lines into `application.properties`:

```text
spring.jpa.properties.hibernate.boot.allow_jdbc_metadata_access=false
spring.jpa.properties.jakarta.persistence.database-product-name=PostgreSQL
spring.jpa.properties.jakarta.persistence.database-major-version=18
```

Let the database make the keys, with `@GeneratedValue(strategy = GenerationType.IDENTITY)`. If an entity has a `LocalDate`, add `spring.jpa.properties.hibernate.type.java_time_use_direct_jdbc=true`. Then it can't have a `ZonedDateTime`, with PostgreSQL either. For `ddl-auto=create`, a time needs `@Column(columnDefinition = "timestamptz")`, and a reference `@ForeignKey(ConstraintMode.NO_CONSTRAINT)`.

Entity Framework Core needs `Server Compatibility Mode=NoTypeLoading` in the address. If you call `SaveChanges` inside of a transaction, set `Database.AutoSavepointsEnabled = false`. A list, as in `ids.Contains(t.Id)`, needs `UseNpgsql(address, how => how.UseParameterizedCollectionMode(ParameterTranslationMode.MultipleParameters))`. `AddDays` on `DateTime.UtcNow` is refused, and so are `.Year` and `.Date` of a `timestamptz`.

The script for an empty database, as `dotnet ef migrations script` writes it, begins with a `DO` block. Put this in its place:

```sql run
CREATE TABLE IF NOT EXISTS "__EFMigrationsHistory" (
  "MigrationId" character varying(150) PRIMARY KEY,
  "ProductVersion" character varying(32) NOT NULL
);
```

A script from one migration to the next, as with `dotnet ef migrations script Old New`, runs as it is.

### Go

| Tool | Reads and writes rows | Makes and changes tables |
|---|---|---|
| GORM 1.31.2, its PostgreSQL driver 1.6.3 | Yes. If the address has a `TimeZone`, [make it `UTC`](#time-zones) | `AutoMigrate` works in an empty database, with the setting below. Once the tables are there it fails, so don't call it then |
| sqlc 1.31.1, over `pgx` | Yes, if `sqlc.yaml` has no `database:` section. `:copyfrom` is refused | |
| ent 0.14.6, over lib/pq | Yes | No. `client.Schema.Create` stops |
| goose 3.30.2 | | Yes, up and down, as a command and inside of a program |
| golang-migrate 4.20.1 | | No. It can't begin |

For `AutoMigrate`, open the database with `&gorm.Config{DisableForeignKeyConstraintWhenMigrating: true}`.

### Rust

| Tool | Reads and writes rows | Makes and changes tables |
|---|---|---|
| sqlx 0.9.1, sqlx-cli 0.9.1 | Yes. `query!` and the other macros need a PostgreSQL while they compile, see below | `sqlx migrate run` and `revert` work. `sqlx database create` doesn't |
| Diesel 2.4.1 | Yes, but `inner_join` is refused | No, neither `diesel setup` nor `diesel migration`. `diesel print-schema` doesn't work either |
| SeaORM 2.0.4 | Yes | Its migrator works with `up`, `status`, `refresh` and `reset`, but not with `fresh`. `sea-orm-cli generate entity` doesn't work |

Inside of a program, sqlx runs its migrations with `sqlx::migrate!("./migrations").set_locking(false).run(&pool)`. For `query!`, call `cargo sqlx prepare` with the address of a PostgreSQL that has the same tables, and then compile with `SQLX_OFFLINE=true`.

### PHP, Ruby and Elixir

| Tool | Reads and writes rows | Makes and changes tables |
|---|---|---|
| Laravel 13.49.0 | Yes, and its sign-in, sessions and cache work too. See below for what is refused | No. `php artisan migrate` stops, see below |
| Doctrine ORM 3.8.0, DBAL 4.6.0, Migrations 3.10.0 | Yes, if PHP makes the keys. A `flush()` inside of a transaction that you began yourself is refused, and so is its paginator | `orm:schema-tool:create` works, with the changes below. Migrations and `orm:schema-tool:update` don't |
| Rails 8.1.4.1 | No. It stops as soon as it has connected | No |
| Ecto 3.15.0 | No. It can't connect | No |

Laravel needs `Schema::defaultTimePrecision(null);` in `boot()` of its `AppServiceProvider`, and `CACHE_STORE=file` and `QUEUE_CONNECTION=sync` in `.env`. Its migrations can't have `json()`, `jsonb()` or foreign keys. This makes the tables of an empty database without `php artisan migrate`:

```sh
php artisan tinker --execute='foreach (glob("database/migrations/*.php") as $file) { (require $file)->up(); }'
```

Refused are `lockForUpdate()`, `updateOrInsert()` for a row that is there, `limit()` on a relation that is loaded together with its parents, and `->change()`. With the cache or the queue in the database, `Cache::increment()` and a queue worker fail too.

With Doctrine, write `#[ORM\Id, ORM\Column(type: 'guid')]` for a key, since `#[ORM\GeneratedValue]` asks for a function that 0.2.0 lacks. Write `#[ORM\Column(columnDefinition: 'TIMESTAMP DEFAULT now() NOT NULL')]` for a time. `orm:schema-tool:create` also needs a listener for `ToolEvents::postGenerateSchema` that calls `removeForeignKey()` for each foreign key.

### Other programs

| Program | What works | What doesn't |
|---|---|---|
| Grafana 13.4.1 | Dashboards, variables and alerts with SQL that you write, also with `$__timeFilter()` and `$__timeGroup()`. TLS/SSL Mode has to be `disable` | The query builder finds no tables |
| Metabase 0.66.3 | SQL that you write. "Use a secure connection (SSL)" has to be off | It finds no tables. So there are no questions without SQL, no filters and no x-rays |
| PostgREST 16.8 | It starts | Every request gets 503 |
| pgAdmin 4 9.20 | | It can't connect |
| DBeaver | | It can't connect. We tried CloudBeaver 26.3.1, the server from the same source, and not the desktop program |
| `pg_dump`, `pg_dumpall` and `pg_restore` 18.7 | | They stop as soon as they have connected |

For `psql` 18.7, see [above](#with-psql).

### Rows in and out

To take rows out, write each table into a file:

```console run terminal=2
$ psql -h 127.0.0.1 shop --csv -c "SELECT * FROM item" > item.csv
$ cat item.csv
id,name,cents
1,lamp,1950
2,chair,8900
```

To bring tables and rows in, [load a file of `pg_dump`](#tables-from-postgresql). Version 0.2.0 can't load one. There, make the tables with your own `CREATE TABLE`, without foreign keys, and with `BY DEFAULT` where a column says `GENERATED ALWAYS AS IDENTITY`:

```sql run
CREATE TABLE customer (
  id bigint GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY,
  name text
);
```

Then `pg_dump` reads the rows, and `sed` takes out what 0.2.0 refuses. Here LemmaDB listens on port 6000:

```sh
pg_dump --data-only --rows-per-insert 1000 shop |
  sed -e '1,/^-- Data for Name/{/^SET /d;/^SELECT /d;}' \
      -e '/^-- Name: .*; Type: SEQUENCE SET;/,/^SELECT /d' \
      -e 's/^\(INSERT INTO .*\) OVERRIDING SYSTEM VALUE VALUES$/\1 VALUES/' |
  psql -h 127.0.0.1 -p 6000 -X -q --single-transaction \
       -v ON_ERROR_STOP=1 -f - shop
```

This is one transaction, so the rows have to fit into its [64 MiB](/docs/sql#limits). Keep `ON_ERROR_STOP=1` in every such load. Without it, `psql` goes on after an error, leaves rows out, and ends with the status 0 as if nothing were missing.

A column that counts by itself still begins at 1 then, and the next `INSERT` can meet a number that is taken. There is no `setval` in 0.2.0. So use the numbers up, at least as many as the highest one, in a transaction that you roll back. It leaves no rows behind:

```sql run
BEGIN;
INSERT INTO customer (name) SELECT 'x' FROM generate_series(1, 1000)
  ON CONFLICT DO NOTHING;
ROLLBACK;
```

### Time zones

LemmaDB 0.2.0 has one time zone, UTC. A client that asks for another one as it connects gets UTC without an error, and no tool that we tried says so. Java's driver asks for the zone of the machine by itself, also under HikariCP, jOOQ and Hibernate. GORM asks for the `TimeZone` in its address, and `psql` for the one in `PGTZ`.

Then some answers aren't PostgreSQL's. A time without an offset, such as the text `2026-12-23 00:30:00` or Java's `LocalDateTime`, is taken for UTC. From Oslo it is stored an hour too late. And `::date`, `date_trunc`, `extract` and a comparison such as `at >= '2026-12-23'` go by the day in UTC, so other rows come out. With 0.2.0, let your program run in UTC: start Java with `-Duser.timezone=UTC`, and write `TimeZone=UTC` for GORM. With that, the zone made no difference any more. A time that comes with its offset, such as an `OffsetDateTime`, is stored right in any case.

Version 0.3.0 follows the zone, [as PostgreSQL does](/docs/sql#time-zones).

### Pools

A pool keeps connections open and lends them to one part of your program after another. What pools send in between works: `DISCARD ALL`, `RESET ALL`, `DEALLOCATE ALL`, `CLOSE ALL`, `UNLISTEN *` and `SELECT pg_advisory_unlock_all()`.

HikariCP, the pool of Spring Boot, closes a connection after each error with the code `0A000`. With this code LemmaDB refuses nearly everything that it lacks. The next statement of the transaction then only gets "Connection is closed". To keep the connection, write a class that implements `com.zaxxer.hikari.SQLExceptionOverride` and returns `DO_NOT_EVICT` for this code. Name it in `exceptionOverrideClassName`, or with Spring in `spring.datasource.hikari.exception-override-class-name`.

## What works of the protocol

| Part | Does it work? |
|---|---|
| Simple queries | Yes, also with several statements in one text |
| Extended queries | Yes: parameters, prepared statements, named portals, fetching some rows at a time, and pipelines |
| A simple query in the middle of a pipeline | It commits what the pipeline has done so far. In PostgreSQL a text with one statement leaves that to the `Sync` |
| The rows of a portal | They are those that are there at its first `Execute`. In PostgreSQL they are those of its `Bind`, which makes a difference if the rows change in between |
| An error that comes before any row is read, as for `SELECT 1 / 0` | It comes at the `Execute`, behind the `BindComplete`. In PostgreSQL it comes in the place of that |
| Text and binary formats | Both, for parameters and for results, for every type that LemmaDB has |
| The columns of an answer | With name, type and length. The numbers of the table and of the column in it [are always 0](/docs/sql#differences-from-postgresql) |
| Errors | With code, message, detail, hint and place. If a key, a `CHECK` or a `NOT NULL` refuses a row, the names of the table and of the constraint or the column have fields of their own, as in PostgreSQL. [Some other fields and a few hints](/docs/sql#differences-from-postgresql) are missing |
| Encoding | UTF-8. A client can also ask for `SQL_ASCII`, as `psql` does in a terminal with the locale `C`. Then nothing is converted, as in PostgreSQL: a text still goes both ways in UTF-8, and one that isn't UTF-8 is refused |
| Settings | The server says at the start how it is set, and again whenever one of these settings changes, as PostgreSQL does: `application_name`, `client_encoding`, `DateStyle`, `TimeZone`, `search_path` and others that drivers go by. A client can ask for each of them as it connects. If LemmaDB can't follow one, such as a [time zone](/docs/sql#time-zones) without rules, the connection ends with an error. `SET` and `RESET` [are on another page](/docs/sql#settings) |
| Settings in the address | Yes, as in `postgresql://you@127.0.0.1:5432/shop?options=-c%20statement_timeout%3D5s`. Other options of PostgreSQL's command line are refused |
| Protocol version | 3.0 to 3.2 |
| Canceling a statement | Yes, as with Ctrl-C in `psql`. It stops between two rows, but first it finishes a step such as reading a table or sorting. If it waits for another transaction, it stops at once. While it waits for its turn, it hears neither a cancel nor its `statement_timeout` until the statements at work have ended, and sometimes a few that came later. `VACUUM`, `CREATE INDEX` and `DROP INDEX` run to their end once they have begun |
| `COPY` | Send one simple query. Use `FROM STDIN` to load a table or `TO STDOUT` to export a table or a SELECT. Both support text, CSV and binary. An import buffers up to 64 MiB. Files on the server and programs are unavailable. |
| `LISTEN` and `NOTIFY` | The server sends the process number, channel and payload after commit. Idle listeners check the queue every 50 ms. |
| Passwords and TLS | Optional SCRAM-SHA-256 on loopback. A driver that insists on TLS can't connect |
| Replication | No |

A message can have 64 MiB. A connection can keep 1000 prepared statements and 1000 portals with a name, and one of each without. Once their texts and parameters have more than 64 MiB together, it takes no other one of 64 KiB or more until some are closed. The rows of a portal that the client hasn't fetched yet stay in memory beside that, until the portal is closed or the transaction ends.
