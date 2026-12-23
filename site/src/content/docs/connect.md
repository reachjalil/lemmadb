---
title: Connect
description: Start the server and connect to it with psql or with a driver for your language, and see which parts of PostgreSQL's protocol work.
part: Use it
order: 4
---

`lemmadb serve` speaks PostgreSQL's protocol, version 3. So you connect with `psql`, or with a PostgreSQL driver in your program. [Four drivers](#with-a-driver) pass our tests.

## Start the server

```console run terminal=1
$ lemmadb serve shop
This is a new database. LemmaDB is a research preview, so don't keep data in it that matters.
LemmaDB {{version}} listens on 127.0.0.1:5432. It is safe to stop it at any moment.
```

It serves the database in the folder `shop`, and [others beside it](#several-databases), to up to 100 clients at once. `--listen 127.0.0.1:6000` takes another port. To stop it, press Ctrl-C. That is safe at any moment, as is a `kill`, since a commit is on the disk before its client hears of it.

## Only from this machine

There are no passwords yet and no TLS. Whoever can reach the server can read and change everything. That is why it listens on `127.0.0.1`, which only programs on the same machine can reach, and refuses an address that others can reach:

```console run terminal=2
$ lemmadb serve other --listen 0.0.0.0:5432
lemmadb: won't listen on 0.0.0.0:5432, since other machines could reach it and there are no passwords and no TLS yet. Use 127.0.0.1 or [::1], or see `lemmadb serve --help` for a container.
```

With `--anyone` it takes every address. That is for a container whose port only your machine can reach. If the machine has other users, they can connect too. Don't put anything into the database that they may not see.

The server doesn't ask by itself whether a client is still there. If a client's container loses its network without a word, its session stays, with all the rows that it has locked. With `idle_in_transaction_session_timeout`, [a setting](/docs/sql#settings), such a transaction ends after some time, and its locks are free again. `idle_session_timeout` does the same for a session outside of a transaction, which would otherwise keep one of the 100 places for clients. Both are off unless a client sets them.

## With psql

```console run terminal=2
$ psql -h 127.0.0.1 shop
psql (…, server 18.0 (LemmaDB {{version}}))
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

Any user name will do. Nobody looks at it, and `current_user` gives it back. The name of the database, here `shop`, says [which tables you get](#several-databases).

`\d` doesn't work in `psql` yet, nor do the others that look up tables, since they read PostgreSQL's catalog. `SELECT * FROM lemma_schema` shows what tables there are, and the shell that `lemmadb shop` opens has a `\d` of its own.

## Tables from PostgreSQL

`psql` loads what PostgreSQL's `pg_dump` writes, if it writes `INSERT` statements:

```console
$ pg_dump --rows-per-insert=1000 --no-owner --no-privileges -d old_shop > shop.sql
$ psql -h 127.0.0.1 -v ON_ERROR_STOP=1 -1 -f shop.sql shop
```

The tables come with their rows, keys, indexes, checks and defaults, and their columns go on with the next number. What LemmaDB doesn't have, such as a foreign key, a view or a `jsonb`, stops it with an error that says what that is.

`-1` makes one transaction of the file, so either all of it is loaded or nothing. A transaction can write [64 MiB](/docs/sql#limits), and in this one each key and each index writes its table again. For more leave out the `-1`. Then what came before an error is there already, so drop those tables before you try again.

The Tab key doesn't complete the names of tables and columns either. `psql` asks the catalog for them and doesn't show that it did, and in PostgreSQL an error would end your transaction there. So LemmaDB makes an exception: when it refuses a `SELECT` from `pg_catalog` or `information_schema`, an open transaction stays open. `psql -n` switches the Tab key off.

## Several databases

Two names are never the same tables. So a test run that begins with dropping every table of `shop_test` leaves `shop` alone.

The folder holds one database, and at first it has no name. The first client that uses a table or a sequence gives it the name that it has connected with. Above, that was `shop`. Until then every name gets you in, so you don't have to make a database before you begin. From then on each other name is another database, and one that isn't there is an error:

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

Both are on the disk before you get the answer, so no crash takes them back.

In the folder `shop`, the files `log` and `name` belong to the first database. The others are in `databases`, each in a folder of its own. The server opens one of them when its first client comes, and keeps it in memory from then on, with two open files. Where a program may have only 256 of those, as on a Mac, `ulimit -n 4096` before `lemmadb serve` makes room for more than a hundred databases. While the server is stopped, `lemmadb shop/databases/shop_test` opens the shell on one. In the name of such a folder, everything but a to z, digits, `_` and `-` is written as a number, so `Shop` is in `%53hop`.

A database can be older than names, since 0.1.0 and 0.2.0 had none, and since the shell and the library give it none. It gets its name in the same way, and that client hears of it in a warning. Until then nobody knows which name is the right one. So `DROP TABLE`, `TRUNCATE`, `ALTER TABLE`, `CREATE DATABASE` and `DROP DATABASE` have to wait (`55000`), since a test run can come before your program does. After an update, let your program connect before its tests do, and before you look into the database with a tool.

If the wrong one was first, your program hears that there is no `shop`. `ALTER DATABASE shop_test RENAME TO shop` sets that right, from any database as soon as nobody else is in `shop_test`. You can be in it yourself.

What differs from PostgreSQL:

- `CREATE DATABASE` takes only what is true of every database here: `ENCODING 'UTF8'`, `LOCALE 'C'`, `TEMPLATE template0` or `template1`, `OWNER` with your own user, and `DEFAULT` for everything. All else is refused.
- `ALTER DATABASE` has only `RENAME TO`, which can't be part of a transaction, and `SET timezone TO 'UTC'`, with which every session begins anyway.
- PostgreSQL never renames the database that you are in. LemmaDB does if you are alone there, and your connection ends with the next statement (`57P01`).
- Nobody can connect to `template1`, and `pg_database` says so.
- `pg_database` lacks the columns `oid`, `datdba`, `datlocprovider`, `datfrozenxid`, `datminmxid`, `dattablespace` and `datacl`, since LemmaDB doesn't have their types. `*` gives the others. `\l` in `psql` asks for some of them, so it doesn't work yet.
- If you came with another name before the first use of a table, your connection ends with the next statement (`57P01`). A pool connects again by itself.
- As long as the first database has no name and no tables, every name gets you in. So `DROP DATABASE` with any name has nothing to do then, and says `DROP DATABASE`.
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

These are all the drivers that we have tried:

| Driver | Version | What it needs |
|---|---|---|
| `node-postgres` for JavaScript | 8.23.1 | Nothing |
| `psycopg` 3 for Python | 3.3.10 | Nothing |
| `pgx` for Go | 5.13.0 | Nothing |
| `tokio-postgres` for Rust | 0.7.19 | Nothing |
| `psycopg2` for Python | 2.9.13 | Nothing |
| `asyncpg` for Python | 0.32.0 | Nothing |
| SQLAlchemy for Python | 2.1.10 | `create_engine(url, use_native_hstore=False, use_insertmanyvalues=False)`, and `create_all(engine, checkfirst=False)` |
| Django for Python | 6.1.4 | Nothing for simple models. Refused are an index on a text field, as `unique=True` and `SlugField` make one, and `bulk_create` with several rows |
| lib/pq for Go | 1.10.9 | `sslmode=disable` in the address |
| `sqlx` for Rust | 0.8.6 | Nothing for its functions. Macros such as `query!` read `pg_catalog` while they compile, so they fail |
| JDBC for Java | 42.7.13 | Nothing |
| Npgsql for .NET | 11.0.0 | `Server Compatibility Mode=NoTypeLoading` in the address. We only read a few rows with it, and didn't try its pool |

`postgres.js` for JavaScript, `pg` for Ruby and PDO for PHP worked too, but we didn't write down their versions. With PDO, write `INSERT … RETURNING id`, since `lastInsertId()` doesn't work.

Our tests run the first four. We tried each of the others by hand, with one small program that writes a few rows and reads them again. What such a program doesn't do can still fail. If something does, [we want to know](/docs/contributing).

Two things are missing that many programs ask for:

- `pg_catalog`, PostgreSQL's own tables about tables, apart from `pg_database`. Graphical clients read them, and so do most tools that make a schema for you.
- `BEGIN READ ONLY`, which Go's `sql.TxOptions{ReadOnly: true}` sends, for example. Leave the option out, and it works.

A pool keeps connections open and lends them to one part of your program after another. What pools send in between works: `DISCARD ALL`, `RESET ALL`, `DEALLOCATE ALL`, `CLOSE ALL`, `UNLISTEN *` and `SELECT pg_advisory_unlock_all()`.

## What works of the protocol

| Part | Does it work? |
|---|---|
| Simple queries | Yes, also with several statements in one text |
| Extended queries | Yes: parameters, prepared statements, named portals, fetching some rows at a time, and pipelines |
| A simple query in the middle of a pipeline | It commits what the pipeline has done so far. In PostgreSQL a text with one statement leaves that to the `Sync` |
| The rows of a portal | They are those that are there at its first `Execute`. In PostgreSQL they are those of its `Bind`, which makes a difference if the rows change in between |
| Text and binary formats | Both, for parameters and for results, for every type that LemmaDB has |
| Errors | With code, message, detail, hint and place. If a key, a `CHECK` or a `NOT NULL` refuses a row, the names of the table and of the constraint or the column have fields of their own, as in PostgreSQL |
| Encoding | UTF-8. A client can also ask for `SQL_ASCII`, as `psql` does in a terminal with the locale `C`. Then nothing is converted, as in PostgreSQL: a text still goes both ways in UTF-8, and one that isn't UTF-8 is refused |
| Settings | The server says at the start how it is set, and again whenever one of these settings changes, as PostgreSQL does: `application_name`, `client_encoding`, `DateStyle`, `TimeZone`, `search_path` and others that drivers go by. A client can ask for each of them as it connects. If LemmaDB can't follow one, such as a [time zone](/docs/sql#time-zones) without rules, the connection ends with an error. `SET` and `RESET` [are on another page](/docs/sql#settings) |
| Settings in the address | Yes, as in `postgresql://you@127.0.0.1:5432/shop?options=-c%20statement_timeout%3D5s`. Other options of PostgreSQL's command line are refused |
| Protocol version | 3.0 to 3.2 |
| Canceling a statement | Yes, as with Ctrl-C in `psql`. It stops between two rows, but first it finishes a step such as reading a table or sorting. If it waits for another transaction, it stops at once. While it waits for its turn, it hears neither a cancel nor its `statement_timeout` until the statements at work have ended, and sometimes a few that came later. `VACUUM`, `CREATE INDEX` and `DROP INDEX` run to their end once they have begun |
| `COPY`, `LISTEN` and `NOTIFY` | Not yet |
| Passwords and TLS | Not yet. A driver that insists on TLS can't connect |
| Replication | No |

A message can have 64 MiB. A connection can keep 1000 prepared statements and 1000 portals. Once their texts and parameters have more than 64 MiB together, it takes no other one of 64 KiB or more until some are closed. The rows of a portal that the client hasn't fetched yet stay in memory beside that, until the portal is closed or the transaction ends.
