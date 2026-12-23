---
title: Ten minutes with LemmaDB
description: Make a database, move money in a transaction, undo one, let two sessions see different moments, and kill the program to see what is left.
part: Start
order: 2
---

Two people have an account, and money moves between them. That is enough to see what a transaction is good for. You need [the program](/docs/install), and for the second half `psql`, which comes with PostgreSQL. To see the same without installing anything, use [LemmaDB on a page](/play). It has two sessions there, and a button that kills it.

## Make a database

A database is a folder. Name one that doesn't exist, and LemmaDB makes it and opens a shell:

```console run terminal=1
$ lemmadb bank
This is a new database. LemmaDB is a research preview, so don't keep data in it that matters.
LemmaDB {{version}}. Type \? for help.
```

Its prompt has the name of the folder. Make a table there, with an account for each of the two:

```console run terminal=1
bank=> CREATE TABLE account
bank->   (name text PRIMARY KEY, balance int CHECK (balance >= 0));
CREATE TABLE
bank=> INSERT INTO account VALUES ('Ada', 100), ('Bo', 0);
INSERT 0 2
bank=> SELECT * FROM account;
 name | balance
------+---------
 Ada  |     100
 Bo   |       0
(2 rows)
```

Each statement ends with a semicolon. `\?` lists what else the shell can do.

## Move money

Ada pays Bo 30. That takes two changes, and nobody should ever see only one of them. So put them into a transaction:

```console run terminal=1
bank=> BEGIN;
BEGIN
bank=*> UPDATE account SET balance = balance - 30 WHERE name = 'Ada';
UPDATE 1
bank=*> UPDATE account SET balance = balance + 30 WHERE name = 'Bo';
UPDATE 1
bank=*> COMMIT;
COMMIT
```

The star in the prompt says that a transaction is open. Until `COMMIT`, only this session sees its changes.

## Undo a transaction

Now Ada wants to pay 1000, which she doesn't have. The table has a rule about that, the `CHECK`:

```console run terminal=1
bank=> BEGIN;
BEGIN
bank=*> UPDATE account SET balance = balance + 1000 WHERE name = 'Bo';
UPDATE 1
bank=*> UPDATE account SET balance = balance - 1000 WHERE name = 'Ada';
ERROR:  new row for relation "account" violates check constraint "account_balance_check"
DETAIL:  Failing row contains (Ada, -930).
bank=!> ROLLBACK;
ROLLBACK
bank=> SELECT * FROM account;
 name | balance
------+---------
 Ada  |      70
 Bo   |      30
(2 rows)
bank=> \q
```

The second change broke the rule, so the transaction failed. The `!` says that nothing is left to do but go back. Bo had his 1000 for a moment, and nobody else ever saw them.

## Let two sessions look at different moments

Only one program at a time can have a database open. To let several work with it, start a server. Leave it running in its own terminal:

```console run terminal=1
$ lemmadb serve bank
Recovered 800 bytes of commits.
LemmaDB {{version}} listens on 127.0.0.1:5432. It is safe to stop it at any moment.
```

If it says `Address already in use`, a PostgreSQL may be running on your machine, since that takes the same port. Then start LemmaDB with `lemmadb serve bank --listen 127.0.0.1:5433`, and from here on add `-p 5433` to each `psql`.

It speaks PostgreSQL's protocol, so `psql` can talk to it. Start that in a second terminal:

```console run terminal=2
$ psql -h 127.0.0.1 bank
psql (…, server 18.0 (LemmaDB {{version}}))
Type "help" for help.
```

Begin a transaction there that keeps to one moment:

```console run terminal=2
bank=> BEGIN ISOLATION LEVEL REPEATABLE READ;
BEGIN
bank=*> SELECT sum(balance) FROM account;
WARNING:  the name of this database is "bank" from now on
HINT:  ALTER DATABASE bank RENAME TO gives it another one.
 sum
-----
 100
(1 row)
```

The warning comes only once. A server can have [several databases](/docs/connect#several-databases), and yours had no name in the shell.

Open a third terminal, for somebody else:

```console run terminal=3
$ psql -h 127.0.0.1 bank
psql (…, server 18.0 (LemmaDB {{version}}))
Type "help" for help.
```

They put 50 into Bo's account. It commits at once, since there is no `BEGIN`:

```console run terminal=3
bank=> UPDATE account SET balance = balance + 50 WHERE name = 'Bo';
UPDATE 1
```

The second terminal still sees the moment of its first `SELECT`, however long it stays there. After its `COMMIT` it sees the new one:

```console run terminal=2
bank=*> SELECT sum(balance) FROM account;
 sum
-----
 100
(1 row)
bank=*> COMMIT;
COMMIT
bank=> SELECT sum(balance) FROM account;
 sum
-----
 150
(1 row)
```

Such a view of one moment is called a snapshot. With it, a report can ask one question after the other while others write, and all its answers fit together.

## Kill it

Begin one more transfer in the third terminal, and don't commit it:

```console run terminal=3
bank=> BEGIN;
BEGIN
bank=*> UPDATE account SET balance = 0 WHERE name = 'Ada';
UPDATE 1
```

Leave `psql` in the second terminal:

```console run terminal=2
bank=> \q
```

Then end all of LemmaDB from there, in the hardest way there is. The program gets no chance to clean up:

```console run terminal=2
$ pkill -9 lemmadb
```

Start it again in the first terminal:

```console run terminal=1
Killed…
$ lemmadb serve bank
Recovered 862 bytes of commits.
LemmaDB {{version}} listens on 127.0.0.1:5432. It is safe to stop it at any moment.
```

Start `psql` again in the second:

```console run terminal=2
$ psql -h 127.0.0.1 bank
psql (…, server 18.0 (LemmaDB {{version}}))
Type "help" for help.
```

And look at what is there:

```console run terminal=2
bank=> SELECT * FROM account;
 name | balance
------+---------
 Ada  |      70
 Bo   |      80
(2 rows)
```

Each commit is there, and nothing of the transaction that was open. There was nothing to repair: the program read its log up to the last whole commit. [What survives a crash](/docs/crash) has the details, and what is proved about them.

## Where to go from here

- [Supported SQL](/docs/sql) lists what works, and what doesn't yet.
- [Connect](/docs/connect) is for your own programs, and for the drivers they use.
- [Extend it with an agent](/docs/agents) is for the day when something is missing.
