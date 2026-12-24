# The engine: a small PostgreSQL core in Rattle

This folder is the core of LemmaDB: rows, index keys, snapshots, locks, indexes, a log and
query operators, the database that they make together, and what goes to its files. It is written in
[Rattle](https://github.com/anthropics/rattle), which is Rust with contracts that a proof
checker reads. LemmaDB is a research preview, and so is Rattle.

[What is known about LemmaDB, and how](../proofs/README.md) is the one list of what was proved,
what was tested and what is missing. In short:

- The theorems are about the definitions that the contracts name. The Rattle compiler has accepted
  the code against those contracts, and any change to the code or its proofs needs that run again.
- Rattle's authors advise to rely on contracts only from a program that is verified as a whole. So there is
  [one with this engine in it](#one-whole-program), and the compiler has given its verdict on that too.
- What people run is the same source without its contracts, built by `rustc`. That one is tested.

The engine began in a private project of the same makers and was taken out of it on 22 December 2026.
Its earlier history isn't public, so what stands here has to be judged by what can be checked here.

## Where things are

| Path | What it holds |
|---|---|
| `engine/CRATE/src/` | The code and its contracts. This is the only source of the engine |
| `engine/CRATE/specs/` | What the contracts mean, and in `Lemmas/` the theorems about that |
| `engine/CRATE/proofs/` | Loop invariants and tactics for the Rattle compiler, which checks them |
| `engine/CRATE/tests/` | Tests, and beside them `faults.json`, bugs that the tests have to catch |
| `engine/tools/` | The scripts that check all of this |
| `crates/lemmadb-core/` | The same code without its contracts, as Rust for cargo. `engine/tools/generate.py` writes it |
| `crates/lemmadb/` | SQL, sessions, the calls that change the files, and PostgreSQL's protocol, in ordinary Rust |

The engine is a state machine in memory. It opens no file, starts no thread and reads no
clock. `Db::log` shows the bytes to store before anyone hears that a transaction committed,
and `Db::hand_over` gives them away. Whoever calls the engine has to store them. `lemma_file` says
how: it gives a list of calls to the system, and makes none of them.

## Try it

`engine/tools/shell.sh OUT` compiles the engine and a small shell with `rustc`. Each line is
one command, and each answer is one line. `engine/lemma_shell/src/main.rt` lists them.

```text
table 1                             table 0
index 0 p 0                         done
begin rr                            begin 1
insert 1 0 i7                       row 1
commit 1                            done
begin rr                            begin 2
query 2 0 0 asc 10 cmp 0 4 i5       rows ,i7
```

The last line is `SELECT * FROM t WHERE c0 > 5 ORDER BY c0 LIMIT 10`.

## Crates

| Crate | Uses | What it does |
|---|---|---|
| `lemma_row` | | Values, their order, and the bytes of a row |
| `lemma_key` | row | Index keys: bytes that sort as the values do |
| `lemma_mvcc` | | Snapshots, which versions they see, and which versions VACUUM may remove |
| `lemma_lock` | | PostgreSQL's eight table lock modes, which the locks on rows use too, and finding deadlocks |
| `lemma_index` | | Pairs of a key and a row id in sorted pages |
| `lemma_wal` | | The log: records with a checksum, and reading them back after a crash |
| `lemma_exec` | row | WHERE, ORDER BY, LIMIT, equality joins, count, sum, min and max |
| `lemma_core` | all above | Tables, transactions, unique indexes, queries, COMMIT, VACUUM and recovery |
| `lemma_file` | wal | [Which calls put the log into its file](#what-a-crash-leaves), and what a start makes of the file that it finds |
| `lemma_restart` | all above | [A whole program](#one-whole-program) for the compiler's verdict |
| `lemma_shell` | all but file | The shell above. It has no contracts, and exists to compare the engine with PostgreSQL |

They share plain types, since Rattle's types can't be shared freely.

| Meaning | Type |
|---|---|
| Transaction id | `u64`. 0 is none, and real ids begin at 1 |
| Row id, the same for all versions of a row | `u64` |
| One value | `lemma_row::Value`: NULL, a boolean, a 64-bit integer or text |
| Text | `Vec<u8>`, compared by bytes, as with `COLLATE "C"` |
| A row | `Vec<Value>` |
| An index key | `Vec<u8>` |

## Rules for every crate

- `#![targets("x86_64-linux")]` and `#![total]`. No Rust dialect, no `unsafe`, no raw
  pointers, no traits of our own, and no closures that capture `&mut`. `lemma_restart` is
  `#![never_panics]` instead, since a program that reads may wait for ever. All of it but the reading
  is `#[total]`.
- Every contract covers every input. A public function has no `requires`, and returns an error
  value instead. There is one exception, the last part of
  [an index that is built in parts](#how-an-index-is-built-in-parts).
- Ask what a lazy implementation could return and still pass, and then close that gap.
- No `proved = False`, `unproved`, axiom, or weaker contract to get a pass. Only the shell has
  `proved = False`. `engine/tools/verify.py` looks for such words.

## One whole program

A crate that the compiler accepts can still have a contract that means less than it seems to. In a program it has to be
good enough for the next function, up to `main`, and the compiler's verdict is about all code that `main` reaches.

`lemma_restart` is such a program. It reads its standard input as a list of calls to the engine, eight bytes each, so that
every input is one. Whenever the list says so, and once more at the end, it makes a second database from the log and
compares what a new transaction sees in both: the tables, their rows, and the answers to some questions about them, through
indexes too. Then it goes on with the second one. If anything differs, its exit status is 1. This is the contract:

```rattle
#![never_panics]
fn main() -> u8
    always io { specs.OnlyReads io.log }
    ensures { result ≡ 0 }
```

So whatever it reads, it doesn't panic, each system call that its own code has made has read the standard input, and if it
ends, its exit status is 0. What it does with the input always ends, and only the reading may wait for ever. Memory or
stack may run out, as in any program. `proofs/Guarantee.antt` has the same in the words of Rattle's logic.

A `main` that gave 0 without a look would keep this contract too, so read the one of `restart` as well:

```rattle
fn restart(db: &mut Db, ask: &Questions) -> bool
    ensures same { result ≡ true ↔ specs.Survives db.old ask.now }
    ensures reach { specs.Reach db.new }
```

`Survives` says that the new database has read the whole log, has as many records and a log with the same checksum, and that
a new transaction sees the same tables and rows there and gets the same answers: the row with an id, the rows that an index
finds for a key, and the rows for a condition, with and without ORDER BY and LIMIT. The old database has handed its log over
by then, and answers without it. `restart` has to be right about any database, also about one that no calls could have
made, so it can't say yes without a look. That a database survives if calls have made it rests on the theorems `durable`,
`same_log` and `same_indexes`, and so does the exit status.

The list can also build an index in parts, with any other calls between them. For that, `build` and `act` promise more than
that the database is a good one: a draft is still one of this database after them.

It also asks `lemma_file` what would keep its log in a file, and doesn't do it. So the verdict covers the code of that
crate too: it always ends, and never panics.

The rest is said by the source alone, since the result is the same without it: that the program does each call that it has
read, starts again when the list says so, and would end with 1 if `restart` gave false. So is the comparison of joins,
counts and sums.

It reaches every public function of the engine but `filter`, `Index::pages` and `crc32c_by_bits`, which only tests use, and
`engine/tools/reached.py` notices if that changes. Its calls have small numbers, and tables of two columns, so that they
often meet. The contracts and the theorems have no such bounds. What a restart may change isn't compared: how many versions
are stored, and which index a query uses.

## How a query runs

The contract of `query` says scan, filter, sort and take, and nothing about indexes. The code
may be faster, as long as nobody can tell from the answer:

1. **Bounds.** What a condition says of the columns of an index gives the first key that a row
   can have, and the first one past them all. `a = 1 AND b > 2` gives both for an index on
   `a, b`. Leading columns count while `=` or `IS NULL` gives each of them one value, and then one
   more column with `<`, `<=`, `>`, `>=` or `IS NOT NULL`. The whole condition is checked again on
   each row.
2. **Rows by id.** The index with the fewest entries between its bounds gives the ids to look up.
   In a table of `n` rows at most `n / 32 + 64` ids are worth it, since looking one up costs several
   times as much as passing a row in a full scan. Past that the whole table is read.
3. **Early stop.** For `ORDER BY a LIMIT k`, with `k` up to 4096, an index whose last column is `a`
   has the order already, if the condition gives one value to each column before it. `DESC` reads
   the same entries from the end. A first try takes `k + 8` entries, and each one after it four
   times as many. If the rows don't come, it gives up before a try of `n / 128 + 64`.
4. **Top-k.** Otherwise one pass keeps the best `k` rows instead of sorting all.

`Lemmas/Reading.antt` bounds what a plan reads, counted in index entries and rows: with `i` indexes,
an early stop reads at most `4/3 * (i + 2) * (n / 128 + 64)` of them.

A program that makes plans of its own, for a join say, can ask how large everything is: `rows_stored` and `entries_in` give
the number of rows in a table and of entries in an index, without going through them.

## How a table is read in parts

A call that reads a large table takes a while, and nobody else has the engine meanwhile. So `plan::part` gives the rows for a
condition in parts. Each begins at a row id, ends once it has looked at so many versions, and says at which id the next one
begins. If an index leaves few rows, the first part has them all. `plan::early` gives the answer of an early stop if there is
one, and then the table needn't be read.

Each part by itself has every row from the id where it begins to the one where the next begins, as one read of the whole table
would give them at that moment (`part_has` in `Lemmas/Between.antt`). But others can change the table between two parts.
`Lemmas/InParts.antt` proves that a transaction with one snapshot gets the rows that one read at the start would have given,
whatever the others do, and that there is a last part. An example at the end of that file shows why it has to be one snapshot.

## How rows are lent

`scan`, `matching` and `part` copy each row that they give. Counting and adding up need no copy, and neither does sending rows
to a client. So `matching_lent` and `part_lent` give references to the rows as they are stored. A row takes 16 bytes in such a
list, whatever is in it. `count_sum_lent`, `min_max_lent` and `top_lent` in `lemma_exec` take the list and copy only what they
give back, and `push_row` in `lemma_row` writes a row behind others, without a buffer of its own.

While somebody has the list, nothing can change the database. Nobody has to keep that in mind, since the compiler refuses a
program that does it. If several threads share the engine, it means that whoever wants to write has to wait.

The contracts name the definitions that those of the copying calls name: `lent_rows` and `lent_part` in `specs/Plan.antt` only
read each reference. So both give the same rows, and what is proved about one holds for the other. A search by key and a join
still copy.

## How a row is locked

Two transactions can't change one row at once. The second has to wait until the first has ended. For that, every
UPDATE and DELETE takes a lock on its row, and so does `lock`, which changes nothing. There are PostgreSQL's four
modes. An UPDATE that keeps the row's keys in all unique indexes takes a weaker one than any other UPDATE, so
that a foreign key could still be checked meanwhile.

The locks are in memory only, since a crash ends every transaction. They are spread over 1024 short lists for each
table, by the row's id. A transaction notes which rows it has locked, and gives them back at its end.

`Lemmas/Locked.antt` proves that two open transactions never hold locks on one row that conflict, that whoever
waits has a reason, and that no lock outlives its transaction. `Lemmas/RowsTaken.antt` proves that after an answer
`Done` the transaction has the row, and `Lemmas/Unlocked.antt` that these locks change nothing that anybody reads.

## How a transaction goes back to a savepoint

A transaction keeps the list of its changes until COMMIT writes them to the log, and the list of the rows that it
has locked. So a savepoint is a number: how many of both there were. `mark` gives it, and `undo_to` takes back what
came after it, the newest first:

- A version that the transaction made goes away, and with it the index entries that no other version needs.
- A version that it replaced or deleted is the row's last one again.
- The change leaves the list, so COMMIT never writes it.
- A row that it locked since then is free again.

The entry of a key has to stay if another version of the row has the same key. For each change that goes, the engine looks at
all versions that are left. For many changes of one row that would take too long: 10,000 of them took two seconds, and 100,000
took minutes. So if more than eight changes go, and one of the rows has 32 versions or more, the engine writes their keys down
before it takes back the fifth change of that row, each with the place of the first version that has it. That takes about as
long as looking at all of them five times. The newest version goes first, so a key is gone when only versions are left that
stood before that place.
`Lemmas/Knowing.antt` proves that this gives the same answer.

One case stays slow. If a transaction has changed one row thousands of times, and then goes back over a single change of it
again and again, each time takes a look at all of these versions.

An error rolls a transaction back at once, unless it has a savepoint. Then the error only stops it: what it did
stays, others still wait for it, and every call is refused until `undo_to` or its end.

Row ids that were given out stay given out, as in PostgreSQL. The lock on a table stays too, which PostgreSQL
would release. The rows are free again, so whoever waits for them has to ask again. Tables and indexes don't
belong to a transaction in the engine, so the Rust around it has to take those back.

`Lemmas/Undoing.antt` proves that nobody else notices, and that COMMIT then logs only what came before the savepoint.
`Lemmas/Returning.antt` proves what the transaction itself reads after that, however many changes it takes back: with
REPEATABLE READ the rows that it read at the savepoint, and with READ COMMITTED its changes from before the savepoint, on
top of what is committed by now.

## How old versions go

A version can go once no snapshot sees it, now or later: its insert was rolled back, or its delete committed before anything
that a snapshot in use may still wait for. `vacuum` goes through every row of every table. It takes out all versions of a row
that can go together, and then each of their index entries, unless a version that stays has the same key. If 32 or more stay,
since somebody may still read them, and more than four go, the keys of those that stay are written down first, as for a
savepoint. So the time grows with the number of versions that a row had. Without that it would look at all that stay for each
one that goes.

`vacuum_rows` cleans the rows with certain ids, for a program that notes which ones were changed. A row that has no version
left stays in the list until `drop_empty`, since taking it out moves all rows behind it. `Lemmas/Isolation.antt` proves that
none of the three changes what anybody reads.

## How an index is built in parts

`create_index` builds an index in one call. For a large table there are three:

- `start_index` takes a lock on the table, for a transaction that has done nothing else. Until that one ends, nobody can write
  to the table, and everybody can read it. It gives a draft, which isn't in the database, so that no query uses it.
- `grow_index` puts the next rows into the draft, as many as it is told. A unique index goes through the table twice: first
  through what is committed, to find a key that is there twice, and then through all versions, since older snapshots use the
  index too.
- `finish_index` writes the index to the log, and gives the draft to the table.

While the lock is there, only VACUUM changes the rows of the table, by taking versions away (`same_rows` in
`Lemmas/Drafted.antt`). Without one, the end is the database that `create_index` would have made (`as_in_one_step`). With one,
the index has some entries more than it needs. That does no harm, and `finish_index` is still a call like any other
(`finish_is_call`), so all that is proved for every call holds for this one.

Nobody can make an index while an open transaction has changed the table, since that one keeps a lock on it to its end. This is
what `index_alone` says in `Lemmas/Writers.antt`, and `finish_alone` for an index in parts.

`finish_index` can't see whether a draft has an entry for each version without going through all of them again. So here a
contract asks for something: the draft has them. Only `start_index` makes drafts, and nobody outside can change one. That
leaves one mistake, which is to give a draft to another database. The Rattle compiler refuses a program that could do that. For
a program that `rustc` builds, it is up to the code around the engine.

`drop_last_index` takes the last index of a table away again, so that the others keep their numbers. Its entry in the log is of
a kind that LemmaDB 0.1.0 doesn't know. A program that calls it has to give its file a newer form first.

## How a start reads the log

`recover` goes through the log once. It keeps the newest values of each row in a map, puts them into the tables
when the log has ended, and then fills each index once, from sorted keys. So a row that was changed a million times
costs a million small steps, and never a pass over its table.

`specs/Replaying.antt` describes that code, and `Lemmas/Replaying.antt` proves that it gives the same database as
applying one record after another, which is what the theorems about recovery are about. No theorem is about time.

A start goes through all bytes of the log for the checksums. So these take eight bytes at a time, with eight tables in place of
one, and `Lemmas/Blocks.antt` in `lemma_wal` proves that this is the same checksum. Two keys in an index are compared eight
bytes at a time too, as numbers in which the first byte counts most (`Lemmas/Words.antt` in `lemma_index`).

## Who keeps the log

Once the log is on the disk, nobody needs it in memory. `hand_over` gives everything that the engine has added since the
last time, and keeps none of it. Only the number of the last commit stays, since the next one goes on from there.
LemmaDB's program takes the log at each flush, and once after a start, when it has compared the catalog with it.

`Lemmas/HandingOver.antt` proves that this changes nothing else, however often it happens and between any calls. With all
that was handed over in front of what is left, the database is one that has kept its whole log (`handed_reach`). So the
theorems about recovery hold for the pieces together: `handed_durable` says that they bring back what was committed, and
`handed_cut` what they give if they end too early. `Lemmas/Filing.antt` has the reason: each call does the same and gives the
same answer, whatever stands in front of the log. The models in the next two sections have a database that keeps its log, and
by `handed_reach` it is this one.

A log only grows, so from time to time a program writes a shorter one that takes its place. If no transaction is open, it can
go on with the database that it reads from there. `cut_log` is for doing this while some are open: the engine goes on behind
the new file, and is told how many records that has. The file has to give the same committed rows and the same indexes, which
is what `Stands_for` in `specs/Sound.antt` says. `Lemmas/Compacting.antt` proves it for a copy of what is committed
(`written_anew`), and for a copy from an earlier moment with all behind it that the log got since then (`carried_over`), so
that the copying can take its time.

## What a crash leaves

The engine opens no file, so the program around it has to get the log onto the disk before it answers. Which calls that
takes, with which bytes and in which order, is decided in `lemma_file`, and so is what a start does with the file that it
finds. For each step it gives a list of calls, and what comes next if one of them fails. In `crates/lemmadb/src/log.rs`,
`follow` makes these calls one after another. That it does so is tested and not proved.

The contracts say that each list is the plan for this step in `specs/Steps.antt`, call for call and byte for byte. A list
without the flush would break them, and so would one that gives a new file its name before the flush of that file.
`specs/Disk.antt` has what a system and its disk do with such calls, and what a crash leaves of the files. That is a model, and
nothing proves that a disk does the same. Its head has all that is taken for granted. These are the main points:

- After a flush without an error the disk has all that was written before it.
- What it has stays, also if a later write beside it or over it is cut short.
- A file gets the name of another one in one step, and the disk has that after a flush of the folder.
- Nobody else writes to these files.

It takes nothing else for granted about writes that no flush has confirmed. After a power cut any part of them can be there, in
any order, and anything whatever behind them. And a flush can fail. Then the system may forget that the disk lacks some bytes,
and go on showing them to everybody, also to the next program. No flush counts for these bytes after that, until they were
written again or the power was gone.

`specs/Store.antt` puts the engine to these files, with all that the program does: commits, starts, shorter logs, and what it
does after a failure, with kills and power cuts at any moment. `Lemmas/CodeKeeps.antt` has the theorem that all this is for,
`acknowledged_rows`. If an answer has waited until a flush has confirmed all that it rests on, nothing of that is ever missing
later, and no commit is there in part. It is about a program that makes the calls which the code gives. The other theorems say
what each step does for that:

| Theorem | What it says |
|---|---|
| `found_again` in `Lemmas/Histories.antt` | Whatever has happened, a start finds the log that was confirmed last |
| `nothing_made_up` in `Lemmas/Commits.antt` | Behind that, a killed program leaves the first ones of the commits that it was writing, whole. This holds only as long as no flush of the file has ever failed |
| `too_few` and `refuses_only` in `Lemmas/Starting.antt` | A start refuses a log that has lost a part of what was written in one piece, and what is no log of a form that it knows. Of the files themselves it refuses no others |
| `start_keeps` and `start_confirms` in the same file | A start takes nothing away that was confirmed. Once it is done, no crash takes anything of what it has read |
| `replaced_whole` in `Lemmas/Replacing.antt` | A crash leaves the old log or the shorter one, each as a whole |
| `no_false_alarm` and `loss_is_noticed` in `Lemmas/NamesTell.antt` | A start sees by the names in the folder if somebody has taken the log away, and no crash makes it look like that |

A flush that fails is why a start writes the end of the log again, up to 64 MiB of it, before it answers anybody. The program
before it can have been killed right after such a flush. The start writes the very bytes that the engine has recovered from, and
doesn't read the file a second time, since the system can drop what the disk never got at any moment.

`Lemmas/Needed.antt` has programs that do nearly the same and lose something, such as one that answers after a flush that was
tried a second time. It also shows that one flush isn't needed, which a start makes before it cuts something off. LemmaDB makes
it all the same, as the versions before did.

`store.rs` looks at no bytes to know what is safe. It compares how long the log was with how much of it a flush has confirmed,
and `acknowledged_rows` says that this is enough. That `store.rs` waits, and that a shorter log has the same rows, is tested.

`specs/Disk.antt` in `lemma_core` is a smaller model that came before this one. The file there is the log and nothing else.
`Lemmas/DiskKeeps.antt` has the same theorem for it in fewer lines, and `Lemmas/DiskOrders.antt` has five other orders of
write, flush and answer, with what each of them loses. The idea for both models is from
[Stele](https://github.com/larsgart/stele), and the models are ours.

## When an answer may go out

An answer tells of commits, and a power cut mustn't take these back afterwards. Which ones they are depends on the answer.
`Lemmas/Telling.antt` proves for each kind how much of the log the disk needs before it goes out:

| Answer | The log has to be on the disk up to |
|---|---|
| `Done` for a COMMIT | the end of this commit, and nothing if it changed nothing |
| Rows, with READ COMMITTED | the last commit that changed the table |
| Rows, with REPEATABLE READ | the last commit that changed the table before the transaction began |
| `Duplicate` | the last commit that changed the table |
| `Done` or a new row, if a unique index had to let it in | the last commit that took a key of that index away |
| `Conflict` | the last commit that changed the table |

Wherever the log ends behind that place, recovery gives the rows of that commit or of a later moment, and what the answer said
was true at that commit already. If a shorter log was written since, it has to be there as a whole. `Lemmas/Waiting.antt` has
a small database for each kind, in which one byte less would have been too few.

A transaction under REPEATABLE READ can tell of several tables, and for each of them another commit counts. If it has only read,
and each answer has waited for its own commit, they fit together all the same, as `Lemmas/Outlasting.antt` proves: after a power
cut the database is as it was at the snapshot or later, or else it has each of these tables as the transaction saw it.

Whether a unique index has a say at all is what `has_unique` tells of a table before an INSERT, and `moves_key` of an UPDATE.

`store.rs` waits for less than the whole log in these cases:

- A read outside a transaction, or in one under READ COMMITTED that has written nothing, looks at the engine as it was when the
  last finished flush began. A transaction of the program itself holds that snapshot (`Lemmas/Holding.antt`). The disk has all
  that it shows, so the answer waits for nothing.
- Any other SELECT, and each UPDATE, DELETE and INSERT, sees a newer state. If the state on the disk gives it the same rows, and
  during a flush also the state that this flush stores, the answer goes out at once. The table asks for more here.
- If they give it other rows, a transaction under REPEATABLE READ waits for the log as it was when its snapshot was taken.
- An INSERT tells a number of a `serial` column before that is on the disk. It is stored with the end of the transaction, and
  until then it can come again after a stop.

A COMMIT waits for its own bytes. Everything else waits for the whole log as it was when the statement had its answer, which is
enough for each line of the table. That the program does all this is tested and not proved. What it is worth is proved in
`Lemmas/ReadersSee.antt` of `lemma_file`, with the real files underneath. A read that waits for nothing shows only what no crash
takes back (`reads_what_is_kept`), and all that anybody was told of before (`told_is_shown`). And whoever looks again and again
with one snapshot gets answers that are all true of one moment, also if some of them went out at once since both states had the
same rows. No crash takes that moment back (`from_one_moment`).

## How a claim is checked

1. **The mathematics, with AnTT.** `engine/tools/lemmas.sh` checks `specs/` and the theorems in
   it. This is what proved-design means. It says nothing about the code.
2. **The code, as Rust.** `engine/tools/host.sh` compiles the same statements with `rustc`, with
   overflow checks on, and runs the tests. `engine/tools/faults.py` plants bugs that they have to
   catch. `postgres.py` in `engine/lemma_core/tests/`, `postgres_ops.py` in `engine/lemma_exec/tests/`
   and `postgres_locks.sh` in `engine/lemma_lock/tests/` compare the engine with PostgreSQL 18.
3. **The code against its contracts, by example.** `engine/tools/agree.py` makes random calls and
   has AnTT compute the same calls from the contracts. A contract that says something else than
   the code shows up here, unless the case is a rare one. It leaves out `lemma_file`.
4. **The code against its contracts, for every input.** That takes the Rattle compiler, on x86-64 Linux
   with AVX2. `engine/tools/verify.py` compiles each crate, tries its proofs, lists every goal that
   stays open, builds [the whole program](#one-whole-program) for its verdict, and plants the bugs again.
   Only this makes a claim proved-code, and `python3 proofs/record.py rattle` keeps the verdicts in
   `proofs/results/rattle.json`.

`./check engine`, `./check bugs`, `./check proofs` and `./check postgres` run the first three for a
quick answer. `proofs/record.py` runs them in full and keeps the results. Run it again after a change
to the engine: `proofs/table.py --check` fails while a result is about other sources.
