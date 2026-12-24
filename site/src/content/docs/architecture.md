---
title: Architecture
description: The parts of LemmaDB, what one statement does, what is kept where, and the log to the byte.
part: Understand it
order: 6
---

LemmaDB is one program, or a library inside your own. The whole database is in memory. What each transaction changed goes into a log in a folder, and when the database is opened again, it reads that log from the start.

```figure-layers
psql and drivers        your program
       |                      |
     wire                     |        PostgreSQL's protocol
       |                      |
      sql <-------------------+        text to words, to a statement, to calls of the engine
       |
     store                             sessions take turns, and an answer waits until what it rests on is durable
       |            \
  lemmadb-core      log                the engine | a folder, memory, or a place of your own
                      |
                     disk
```

## The engine

The engine is the part that the theorems are about. [What is proved](/proofs) lists them. Calls go in, and outcomes and log bytes come out. It never touches a disk, a network, a clock or a thread. So a test can repeat any run exactly, a browser can run it, and most theorems about it need no words about the world outside. Those about the files take for granted that a disk [keeps what it has confirmed](/docs/crash#what-is-proved-about-it-and-what-isnt).

It is written in [Rattle](https://github.com/anthropics/rattle), a language from Anthropic that looks like Rust, and in which a program carries a proof of what it does. Its functions have contracts, which say what they give for which input. The engine has nine parts:

| Part | What it does | Lines of Rattle |
|---|---|---:|
| `lemma_row` | Values, their order, and a row as bytes | {{lines of row}} |
| `lemma_key` | Index keys, whose bytes sort as the rows do | {{lines of key}} |
| `lemma_mvcc` | Snapshots: which version of a row a transaction sees | {{lines of mvcc}} |
| `lemma_lock` | Locks on tables and rows, and finding a deadlock | {{lines of lock}} |
| `lemma_index` | A sorted index in pages of up to 128 entries | {{lines of index}} |
| `lemma_wal` | The frames of the log, their checksum, and reading them after a crash | {{lines of wal}} |
| `lemma_exec` | Filter, sort, join and aggregates | {{lines of exec}} |
| `lemma_core` | Tables, transactions and queries, made of the seven above | {{lines of core}} |
| `lemma_file` | Which calls to the system put the log into its file, and what a start does with the file that it finds | {{lines of file}} |

In the repository, [`engine/`](https://github.com/reachjalil/lemmadb/tree/main/engine) has each part with its contracts, its definitions and its theorems. `crates/lemmadb-core` is the same code without the contracts, made by a script, so `cargo build` doesn't need Rattle.

## Around the engine

Everything else is ordinary Rust in [`crates/lemmadb`](https://github.com/reachjalil/lemmadb/tree/main/crates/lemmadb). It has no contracts. It is tested, and the theorems don't cover it.

| Part | What it does |
|---|---|
| `wire` | Speaks PostgreSQL's protocol, with one thread for each client |
| `sql` | Reads SQL, looks up tables and types, and turns each statement into calls of the engine |
| `store` | Lets the sessions share one engine, and holds back each answer until what it rests on is durable |
| `log` | Makes the calls that `lemma_file` asks for, one after another, and says whether they worked |

## What one statement does

Take `UPDATE account SET balance = balance - 30 WHERE id = 1`, sent by `psql`.

1. **Read it.** `wire` takes the message from the socket. `sql` cuts the text into words, reads the statement, and looks up the table, the columns and their types. A mistake ends it here, with PostgreSQL's error code and the place in the text.
2. **Take a turn.** Statements that only read share the engine. One that writes has it alone, so a session takes its turn for each statement. It lets go while it waits for another transaction or for the disk.
3. **Find the rows.** The transaction has a snapshot, which says whose changes it sees. Here the index of the primary key leads to the row. Where no index helps, the engine reads the whole table.
4. **Write new versions.** The engine keeps the old version of the row for those who can still see it, and adds the new one behind it. If another open transaction has changed the row, this one waits.
5. **Commit.** The engine appends one frame with all that the transaction did to its log, and from then on others who write see the new version. `store` writes the frame to the disk and waits until the disk says that it is there. Only then does the client hear `UPDATE 1`, and those who only read see the new version.

Without a `BEGIN`, a statement is a transaction of its own and all five steps happen. After a `BEGIN`, step 5 waits for the `COMMIT`.

## What is kept where

**In memory** are the versions of all rows, the indexes and the locks. Of the log only what isn't on the disk yet is there too. So the data has to fit in memory.

**In the folder** are these files:

| File | What it is |
|---|---|
| `log` | The database: what each transaction did, in the order of their commits. Behind them are zeros, as room for more |
| `lock` | An empty file that the running program holds, so that a second one can't open the folder |
| `name` | What a server with [several databases](/docs/connect#several-databases) calls this one. It has none before the first client uses a table |
| `databases` | A folder with the other databases of that server, each in a folder like this one |
| `log.first` | The log of a new database, until it is written and gets the name `log`. It is there before `lock` is. So a folder with a `lock` and neither of these two has lost its log |
| `log.new` | A shorter log that isn't finished yet. The next start deletes it |
| `name.new` | A name that a crash has left unfinished. The next one takes its place |
| `log.cut-1` | Bytes from the end of a log that were no whole commit, kept for a person to look at. The next ones go to `log.cut-2` |

There are no other files. Indexes aren't stored, and are built again when the log is read.

The room is there for speed. If each commit made the file longer, the disk would have to store the new length too, in another place. So the file grows ahead of the commits, to the next multiple of 64 KiB.

## The log, byte by byte

The file `log` begins with a head of 20 bytes. Numbers have their highest byte first, here and in the head of a frame:

| Offset | Bytes | What |
|---:|---:|---|
| 0 | 8 | `LemmaDB1`. The digit stands for the form of the whole file, and another form will have another one |
| 8 | 8 | How many bytes of frames were written in one piece when the file was made. It is 0 in a new database |
| 16 | 4 | A checksum, CRC-32C, of the 16 bytes before |

Behind that stands a row of frames. Each commit that changed something adds one. A new table, a new index and each new number of a sequence add frames of their own before that, which stay if the transaction is rolled back. A table can't get more or fewer columns. So `ALTER TABLE` makes a new one with all the rows, and the catalog gives it the name of the old one in the same commit:

| Offset | Bytes | What |
|---:|---:|---|
| 0 | 4 | `LMW1`, which is `4c 4d 57 31` |
| 4 | 4 | How many bytes the payload has, up to 64 MiB |
| 8 | 8 | The number of the frame: 1, 2, 3 and so on |
| 16 | 4 | A checksum, CRC-32C, of the length, the number and the payload |
| 20 | | The payload |

Behind the last frame comes one byte that is 1, the end mark, and then the zeros of the room. The mark is written together with its frame, and the next frame is written over it. A frame can end with zeros too, and the mark tells these from the room. So a frame of which only a first part was written never looks whole.

Whoever opens the log takes the frames 1, 2, 3 and so on, up to the first byte that isn't part of a whole and valid next frame. [What survives a crash](/docs/crash) says what follows from that. A log from before version 0.1 has neither a head nor an end mark. LemmaDB still reads it, and writes it anew in this form.

The payload says what the transaction did, one operation behind the other. From here on, each number takes eight bytes with the lowest first, unless the table says something else.

| First byte | What it does | What follows |
|---:|---|---|
| 1 | Makes a table | How many columns it has |
| 2 | Makes an index | The table, one byte that is 1 if the index is unique, how many columns it has, and which ones |
| 3 | Puts a row in a table | The table, the row's id, how many bytes the row has, and those bytes |
| 4 | Removes a row | The table and the row's id |

Tables and columns are counted from 0, and rows from 1. `INSERT` and `UPDATE` both put a row, since only the row that is there afterwards matters.

A row starts with one byte that says 1, the version of this format. Two bytes say how many columns there are, lowest first. Then comes one bit for each column, rounded up to whole bytes and with the first column in the lowest bit, which is set if the column is `NULL`. Each other column follows with a byte for its kind and its value:

| Kind | Value |
|---:|---|
| 1 | True or false, in one byte |
| 4 | A whole number, in eight bytes |
| 9 | A string of bytes: its length in groups of seven bits, the lowest first, and then the bytes. Each group is one byte, and its highest bit says that another group follows |

Each row has exactly one form: the reader refuses all that the writer doesn't write.

## One commit, byte by byte

Here is a commit that put one row in a table. `lemmadb inspect` lists the frames and where they are in the file. `hexdump` shows the bytes, first those of the head and then those of the last frame.

```console run
$ lemmadb shop -c "CREATE TABLE item (id int, name text)"
This is a new database. LemmaDB is a research preview, so don't keep data in it that matters.
CREATE TABLE
$ lemmadb shop -c "INSERT INTO item VALUES (7, 'lamp')"
INSERT 0 1
$ lemmadb inspect shop
  commit      offset       bytes  what it did
       1          20          29  add a table with room for 5 columns
       2          49          46  add a unique index on columns [1] of the catalog
       3          95          46  add an index on columns [2] of the catalog
       4         141          29  add a table with room for 3 columns
       5         170          54  add a unique index on columns [0, 1] of the counters
       6         224          29  add a table with room for 2 columns
       7         253         120  CREATE TABLE item (id integer, name text)
       8         373          64  write 1 row of item
The commits end at byte 437 of 65536. The rest of the file is room for more.
$ head -c 20 shop/log | hexdump -C
00000000  4c 65 6d 6d 61 44 42 31  00 00 00 00 00 00 00 00  |LemmaDB1........|
00000010  49 6c 76 52                                       |IlvR|
00000014
$ head -c 437 shop/log | tail -c 64 | hexdump -C
00000000  4c 4d 57 31 00 00 00 2c  00 00 00 00 00 00 00 08  |LMW1...,........|
00000010  4e 91 c7 86 03 02 00 00  00 00 00 00 00 01 00 00  |N...............|
00000020  00 00 00 00 00 13 00 00  00 00 00 00 00 01 02 00  |................|
00000030  00 04 07 00 00 00 00 00  00 00 09 04 6c 61 6d 70  |............lamp|
00000040
```

From the first byte of the frame to its last, they say:

| Hex | What it says |
|---|---|
| `4c 4d 57 31` | `LMW1`, a frame begins |
| `00 00 00 2c` | Its payload has 44 bytes |
| `00 00 00 00 00 00 00 08` | It is frame 8 |
| `4e 91 c7 86` | The checksum |
| `03` | Put a row |
| `02 00 00 00 00 00 00 00` | in table 2 |
| `01 00 00 00 00 00 00 00` | under the id 1. |
| `13 00 00 00 00 00 00 00` | The row has 19 bytes |
| `01` | in version 1 of the format. |
| `02 00` | It has two columns, |
| `00` | and neither is `NULL`. |
| `04 07 00 00 00 00 00 00 00` | The first is the whole number 7, |
| `09 04 6c 61 6d 70` | and the second is a string of 4 bytes, `lamp` |

Tables 0 and 1 belong to LemmaDB itself, and a new database begins with them. Table 0 is the catalog, which you can read with `SELECT * FROM lemma_schema`. It has a row for each table, each index, each sequence and each view, with the statement that makes it. Only an index of a `PRIMARY KEY` or a `UNIQUE` has none, since the statement of its table makes it too. Table 1 has the counters: one for each sequence, and one for each `serial` and identity column, whose sequence has no row in the catalog. A view has a table of the engine too, which stays empty. For a version of LemmaDB that knows no views, it is a table that it can't read, and it opens all the others.

## The log gets shorter

Each change makes the log longer, also when it takes something away. So from time to time LemmaDB writes a new log with only what is still there. It reads that log back as a start would, and compares each row of your tables with the database. Only then does it put the new log in the place of the old one. Everybody waits until that is done.

LemmaDB does this by itself after a commit, if the log is longer than 64 MiB and at least half of it is old. If more is still needed, it looks again when the log is twice as long. `VACUUM` always writes a new log, and a `DROP INDEX` by itself writes one without the index. Tables and indexes that have no name any more are left out too.

This needs a moment at which no transaction is open. Those under `READ COMMITTED` that have only read so far don't count, since they hold nothing between two statements. So new ones wait at a gate, and those that are open go on to their end. If that takes longer than a second, somebody may be idle in one of them. Then the gate opens again, and the log stays as it is. The next try comes when the log is half as long again, and `DROP INDEX` waits for at least ten seconds before it shuts the gate again.

## How SQL's types are kept

The engine knows only true and false, whole numbers and strings of bytes, and it sorts them. Each type of SQL is kept as one of these, in a way that keeps its order. So a new type needs no change of the engine.

| Type | Kept as |
|---|---|
| `boolean` | True or false |
| `smallint`, `integer`, `bigint` | A whole number |
| `numeric` | Bytes: the sign, then the size of the number, then its digits. If the column doesn't say how many digits are behind the point, that number comes last, and no comparison looks at it |
| `real`, `double precision` | A whole number, made of its bits so that the order is right |
| `text`, `varchar`, `name`, `bytea` | Its bytes |
| `char(n)` | Its bytes without the blanks at the end, which come back where a value is shown. A `bpchar` without a length keeps them, and no comparison looks at them |
| `uuid` | Its 16 bytes |
| `jsonb` | Bytes: what kind of value it is, and then the value, or how many entries it has and each of them in the same way. How many digits its numbers have behind the point comes last, and no comparison looks at it |
| `json` | Its bytes, as they came |
| `date` | Days since the beginning of 2000 |
| `time` | Microseconds since midnight |
| `timestamp`, `timestamptz` | Microseconds since the beginning of 2000 |
| `interval` | Bytes: how many microseconds it has if a month has 30 days and a day 24 hours, then its months and its days. No comparison looks at these two |
