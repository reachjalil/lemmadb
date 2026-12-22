<!-- Written by proofs/table.py from claims.json and results/. Change those, and run it again. -->

# What is known about LemmaDB, and how

LemmaDB is a research preview. This is the one list of what the project says about itself: each claim in a
sentence, the exact condition for it, and what it rests on.

## Five words

| Word | Meaning | Claims |
|---|---|---|
| proved-code | The Rattle compiler accepted the function against its contract, with no goal left open. | 0 |
| proved-design | Rattle's proof checker, AnTT, accepted a theorem about the definitions that the contracts name. It says that the design is right, and not that the code follows it. | 38 |
| tested | Compared with PostgreSQL, random tests, planted bugs or crash tests. | 6 |
| trusted | Taken as given: Rattle and its checker, rustc, the Rust around the engine, the operating system, the processor and the disk. | 0 |
| missing | Not supported yet. | 0 |

Nothing is proved-code, because no Rattle compiler has accepted the engine. It runs only on x86-64 Linux
with AVX2, where `engine/tools/verify.py` would ask it.

## What was run

| Check | Question | Counted | Outcome |
|---|---|---|---|
| [theorems](results/theorems.json) | Does the proof checker accept every definition and theorem, from nothing and with no gap? | 119 files, 2,960 declarations, 260 library files, 4,660 library declarations, 0 axioms, 0 holes, 0 taken from a cache, 0 files left out | passed, 2026-12-22 |
| [sources](results/sources.json) | Is every source free of the words that let a proof leave something out? | 148 files | passed, 2026-12-22 |
| [generated](results/generated.json) | Is crates/lemmadb-core the same code as engine/, with only the contracts removed? | 11 files | passed, 2026-12-22 |
| host | Does the engine's code pass its tests, with overflow checks on? | | **no result** |
| histories | Does a unique index hold in every short history of two transactions? | | **no result** |
| faults | Do the tests notice each bug that was planted in the code? | | **no result** |
| agree | Do the contracts say what the engine does, on random histories? | | **no result** |
| agree-parts | Do the contracts of the smaller crates say what their code does, on random calls? | | **no result** |
| postgres | Does the engine answer as PostgreSQL does, with several transactions at once and after crashes? | | **no result** |
| postgres-operators | Do WHERE, ORDER BY, LIMIT, joins and aggregates give PostgreSQL's rows? | | **no result** |
| [postgres-locks](results/postgres-locks.json) | Do the same table locks conflict as in PostgreSQL? | 64 pairs of modes | passed, 2026-12-22 |
| rattle | Does the Rattle compiler accept the engine's code against its contracts? | | **no result** |

The machine was Apple M4 Max, 14 cores, 36 GiB, macOS 26.5 arm64. A declaration is a definition or a theorem.
The proof checker came from [Rattle](https://github.com/anthropics/rattle) at 3237c1496bb7, and
started with an empty cache, so that it took nothing on trust from an earlier run. It works out numbers,
characters and strings by itself, which no proof covers.
Its authors stand by its answers on x86-64 Linux only, and this machine was another one.

## Rows

| | Claim | Exactly | Rests on |
|---|---|---|---|
| proved-design | A row that was written as bytes is read back unchanged. | For rows of fewer than 65,536 columns with each text under 4 GiB, and the reader accepts no other bytes than those that the writer makes; it doesn't say that damaged bytes are noticed, which is the work of the log's checksum. | Theorems: [decode_encode](../engine/lemma_row/specs/Lemmas/Format.antt#L139), [encode_decode](../engine/lemma_row/specs/Lemmas/Format.antt#L319)<br>Tests: host (**no result**), faults (**no result**), agree-parts (**no result**) |
| proved-design | Values have one total order, and only equal values tie. | For the engine's four kinds of value, which are NULL, boolean, 64-bit integer and text, with NULL last; text goes by its bytes, as with COLLATE "C" in PostgreSQL, and not by the rules of a language. | Theorems: [compare_total](../engine/lemma_row/specs/Lemmas/Order.antt#L233), [compare_equal](../engine/lemma_row/specs/Lemmas/Order.antt#L236), [compare_back](../engine/lemma_row/specs/Lemmas/Order.antt#L240), [compare_through](../engine/lemma_row/specs/Lemmas/Order.antt#L243), [compare_less_through](../engine/lemma_row/specs/Lemmas/Order.antt#L246)<br>Tests: host (**no result**), faults (**no result**), agree-parts (**no result**), postgres-operators (**no result**) |

## Keys

| | Claim | Exactly | Rests on |
|---|---|---|---|
| proved-design | The bytes of an index key sort as the rows do, for any mix of ascending and descending columns. | For two rows with one value for each column of the key, where a descending column puts NULL first; it doesn't cover an order by the rules of a language. | Theorems: [key_order](../engine/lemma_key/specs/Lemmas/Order.antt#L181)<br>Tests: host (**no result**), faults (**no result**), agree-parts (**no result**) |
| proved-design | Two rows have the same index key only if their values are the same, and no key is the beginning of another. | For keys over the same columns in the same directions; it doesn't say that a key is short. | Theorems: [key_equal](../engine/lemma_key/specs/Lemmas/Order.antt#L192), [key_no_prefix](../engine/lemma_key/specs/Lemmas/Order.antt#L202)<br>Tests: host (**no result**), faults (**no result**), agree-parts (**no result**) |

## Visibility

| | Claim | Exactly | Rests on |
|---|---|---|---|
| proved-design | A snapshot sees what had committed when it was taken, and besides that only its own transaction's changes, however much later it is used. | For a snapshot that lists exactly the transactions that had begun and not ended; it speaks of whose changes are seen, and the claims about isolation say which rows that gives. | Theorems: [sees_committed](../engine/lemma_mvcc/specs/Lemmas/Seeing.antt#L78), [sees_nothing_else](../engine/lemma_mvcc/specs/Lemmas/Seeing.antt#L92), [never_changes](../engine/lemma_mvcc/specs/Lemmas/Seeing.antt#L60)<br>Tests: host (**no result**), faults (**no result**), agree (**no result**), postgres (**no result**) |

## Isolation

| | Claim | Exactly | Rests on |
|---|---|---|---|
| proved-design | A REPEATABLE READ transaction reads the same rows each time, whatever other transactions do. | From any state that calls can reach, through any number of commits, deletes and VACUUMs by others, for as long as it changes nothing itself; it doesn't prevent write skew, and neither does PostgreSQL's REPEATABLE READ. | Theorems: [repeatable](../engine/lemma_core/specs/Lemmas/Isolation.antt#L195)<br>Tests: host (**no result**), faults (**no result**), agree (**no result**), postgres (**no result**) |
| proved-design | Every row that a transaction reads was written by itself or by a transaction that has committed. | In any state at all, where written means inserted or given its present values; it doesn't say that these are the latest such values, nor that no row is missing because of a delete that hasn't committed, which the claim about snapshots does. | Theorems: [no_dirty_read](../engine/lemma_core/specs/Lemmas/Isolation.antt#L289)<br>Tests: host (**no result**), faults (**no result**), agree (**no result**), postgres (**no result**) |
| proved-design | No snapshot shows two versions of one row. | In any state that calls can reach, for a new snapshot and for that of every open transaction that hasn't failed; it doesn't say which version is shown. | Theorems: [one_version](../engine/lemma_core/specs/Lemmas/Isolation.antt#L639)<br>Tests: host (**no result**), faults (**no result**), postgres (**no result**) |
| proved-design | Whatever is written or rolled back, new transactions see no change until some transaction commits. | Through any calls but COMMIT and CREATE TABLE, which commits by itself; it speaks of rows, so ids that a rolled-back INSERT took stay taken, and of a rollback beside somebody else's COMMIT it says nothing. | Theorems: [rolled_back](../engine/lemma_core/specs/Lemmas/Isolation.antt#L358)<br>Tests: host (**no result**), faults (**no result**), agree (**no result**), postgres (**no result**) |
| proved-design | A transaction that begins right after a COMMIT reads what the committing one saw, with all its changes. | In any state that calls can reach, if COMMIT succeeded and its transaction was READ COMMITTED; of REPEATABLE READ it isn't said, since that may not have seen what others had committed. | Theorems: [begin_sees](../engine/lemma_core/specs/Lemmas/Isolation.antt#L397), [commit_shows](../engine/lemma_core/specs/Lemmas/Isolation.antt#L462)<br>Tests: host (**no result**), faults (**no result**), agree (**no result**), postgres (**no result**) |
| proved-design | A READ COMMITTED statement that holds a snapshot reads one state from beginning to end. | Until it lets go it reads what it could read when it took the snapshot, whatever others do, and its transaction's writes are refused meanwhile; that a statement of SQL does hold one is up to the Rust around the engine. | Theorems: [held](../engine/lemma_core/specs/Lemmas/Holding.antt#L190), [hold_sees](../engine/lemma_core/specs/Lemmas/Holding.antt#L77), [insert_refused](../engine/lemma_core/specs/Lemmas/Holding.antt#L215), [update_refused](../engine/lemma_core/specs/Lemmas/Holding.antt#L218), [delete_refused](../engine/lemma_core/specs/Lemmas/Holding.antt#L221)<br>Tests: host (**no result**), faults (**no result**), agree (**no result**) |
| tested | With several transactions at once, the engine gave PostgreSQL's rows, conflicts and waits. | In random histories under READ COMMITTED and REPEATABLE READ with inserts, updates, deletes, queries, unique indexes and VACUUM; deadlocks can't be compared in this way, and other histories may differ. | Tests: postgres (**no result**) |
| tested | On random calls the engine's code gave what its contracts say. | The proof checker computed each answer from the contracts, for whole histories and for the smaller parts; it shows nothing about other calls, and only the Rattle compiler could show that none differs. | Tests: agree (**no result**), agree-parts (**no result**) |

## Locks

| | Claim | Exactly | Rests on |
|---|---|---|---|
| proved-design | No request for a table lock leaves two transactions with locks that conflict. | If there were none before, and whether the request is granted or not, and letting locks go keeps it so; it doesn't say that a request is ever granted. | Theorems: [tried_compatible](../engine/lemma_lock/specs/Lemmas/Table.antt#L189), [released_compatible](../engine/lemma_lock/specs/Lemmas/Table.antt#L243)<br>Tests: host (**no result**), faults (**no result**) |
| tested | The same table locks conflict as in PostgreSQL. | All 64 pairs of the eight modes were tried on a PostgreSQL 18 server; the engine itself asks for only two of the modes, and there is no LOCK TABLE. | Tests: [postgres-locks](results/postgres-locks.json), host (**no result**) |

## Waiting

| | Claim | Exactly | Rests on |
|---|---|---|---|
| proved-design | A wait is reported as a deadlock exactly when it leads back to the transaction that would wait. | For the waits that the engine knows at that moment, which are those between its own transactions; it can't know that a client is itself waiting for something else. | Theorems: [deadlock_exact](../engine/lemma_lock/specs/Lemmas/Deadlock.antt#L274)<br>Tests: host (**no result**), faults (**no result**), agree (**no result**) |

## Indexes

| | Claim | Exactly | Rests on |
|---|---|---|---|
| proved-design | An index in pages holds the same entries as one sorted list. | Adding or removing an entry does the same to the pages as to the list, and leaves the pages in order and within their size, which has to be two entries or more, if they were so before; it doesn't say how fast that is. | Theorems: [paged_put_is](../engine/lemma_index/specs/Lemmas/Paging.antt#L395), [paged_cut_is](../engine/lemma_index/specs/Lemmas/Paging.antt#L415)<br>Tests: host (**no result**), faults (**no result**), agree (**no result**) |
| proved-design | Reading a range of an index gives every entry between its bounds, in order, up to the limit. | For a sorted list, where walking on from the lower bound, which is included, to the upper one, which isn't, gives what looking at every entry would; it is about entries, and not about which rows a transaction sees through them. | Theorems: [range_is_walk](../engine/lemma_index/specs/Lemmas/Ranging.antt#L54)<br>Tests: host (**no result**), faults (**no result**) |
| proved-design | An index finds exactly the rows with a key that reading the whole table finds. | For the same transaction, in any state that calls can reach, and for a key with a NULL in it that is no row, as with = in SQL; it doesn't say when the engine uses an index. | Theorems: [index_scan_complete](../engine/lemma_core/specs/Lemmas/Scanning.antt#L299), [index_scan_answers](../engine/lemma_core/specs/Lemmas/Scanning.antt#L258), [answers_equal](../engine/lemma_core/specs/Lemmas/Scanning.antt#L308)<br>Tests: host (**no result**), faults (**no result**), agree (**no result**), postgres (**no result**) |
| proved-design | Every stored version of a row has its entry in each index of its table. | In any state that calls can reach; the same theorem says that row ids rise and that indexes are sorted, and nothing else about the database. | Theorems: [reach_sound](../engine/lemma_core/specs/Lemmas/Scanning/Reaching.antt#L376)<br>Tests: host (**no result**), faults (**no result**), agree (**no result**) |
| proved-design | A new transaction never reads two rows with the same key in a unique index. | Unless the key has a NULL in it, and for a database that only calls have made, restarts from its own log at any byte included; it isn't said of what a transaction reads with an older snapshot and changes of its own. | Theorems: [unique_holds](../engine/lemma_core/specs/Lemmas/Unique.antt#L259), [ran_reach](../engine/lemma_core/specs/Lemmas/Unique.antt#L52)<br>Tests: host (**no result**), faults (**no result**), histories (**no result**), postgres (**no result**) |
| tested | A unique index held in every short history of two transactions, and after recovering each of them. | Every sequence of moves on one small table up to the length in the result, where a move is an insert, update or delete with one of two keys, a commit, a rollback, CREATE INDEX, VACUUM or a restart; longer histories are only sampled. | Tests: histories (**no result**) |

## Operators

| | Claim | Exactly | Rests on |
|---|---|---|---|
| proved-design | WHERE keeps a row only if its condition is true, so one that is unknown is dropped, under NOT too. | For the engine's own conditions, which are a column compared with a value, IS NULL, AND, OR and NOT; all other expressions of SQL are worked out by the Rust around the engine. | Theorems: [where-true](../engine/lemma_exec/specs/Lemmas/Truth.antt#L71), [where-apart](../engine/lemma_exec/specs/Lemmas/Truth.antt#L76), [where-unknown](../engine/lemma_exec/specs/Lemmas/Truth.antt#L81)<br>Tests: host (**no result**), faults (**no result**), agree-parts (**no result**), postgres-operators (**no result**) |
| proved-design | ORDER BY gives the same rows in order, and rows that tie stay in the order in which they came. | For one column in either direction, with NULLs last if it ascends and first if it descends; it doesn't say how long sorting takes. | Theorems: [sort-permutes](../engine/lemma_exec/specs/Lemmas/Stable.antt#L50), [sort-sorted](../engine/lemma_exec/specs/Lemmas/Stable.antt#L93), [sort-stable](../engine/lemma_exec/specs/Lemmas/Stable.antt#L112), [rows-ordered](../engine/lemma_exec/specs/Lemmas/Comparing.antt#L89)<br>Tests: host (**no result**), faults (**no result**), agree-parts (**no result**), postgres-operators (**no result**) |
| proved-design | ORDER BY with LIMIT k needs to keep only the best k rows so far. | Cutting down to the first k after each batch gives the same rows as sorting all of them, and a row that doesn't come before any of k kept ones can be skipped; that the code does so is its contract, which is tested. | Theorems: [top-batch](../engine/lemma_exec/specs/Lemmas/TopK.antt#L93), [top-late](../engine/lemma_exec/specs/Lemmas/TopK.antt#L111)<br>Tests: host (**no result**), faults (**no result**), agree-parts (**no result**), postgres-operators (**no result**) |
| proved-design | An equality join may look for partners in a sorted copy of the right side without its NULLs. | The result has the same rows in the same order as comparing every pair, for an inner join on one column; that the code finds the partners in that copy is its contract, which is tested. | Theorems: [joined-sorted](../engine/lemma_exec/specs/Lemmas/Joining.antt#L60)<br>Tests: host (**no result**), faults (**no result**), agree-parts (**no result**), postgres-operators (**no result**) |
| tested | WHERE, ORDER BY, LIMIT, equality joins, count, sum, min and max gave PostgreSQL's rows on random queries. | On small tables of random booleans, 64-bit integers and text with COLLATE "C"; of a sum that doesn't fit into 64 bits the engine only says so, where PostgreSQL goes on with numeric. | Tests: postgres-operators (**no result**) |

## Queries

| | Claim | Exactly | Rests on |
|---|---|---|---|
| proved-design | The answer to a query is the same whether it goes through an index, stops early or reads the whole table. | For the engine's own query, which is one table, one condition, one column to order by and a limit, in any state that calls can reach and for values that the code's types can hold; joins and groups are put together outside the engine. | Theorems: [query_is](../engine/lemma_core/specs/Lemmas/Ordering.antt#L226), [query_answers](../engine/lemma_core/specs/Lemmas/Valuing.antt#L147)<br>Tests: host (**no result**), faults (**no result**), agree (**no result**), postgres (**no result**) |
| proved-design | Reading one row by its id gives what reading the whole table shows for it. | For the same transaction, if the ids of the table rise, which index-covers says that they do; ids belong to the engine, and SQL has no name for them. | Theorems: [get_is](../engine/lemma_core/specs/Lemmas/Getting.antt#L98), [get_none](../engine/lemma_core/specs/Lemmas/Getting.antt#L94)<br>Tests: host (**no result**), faults (**no result**), agree (**no result**) |

## Log

| | Claim | Exactly | Rests on |
|---|---|---|---|
| proved-design | A log that somebody wrote by hand can bring back two rows with one unique key. | Its checksums are right, so recovery accepts it, though no run of the engine writes such a log; so whoever can write to the database's folder is trusted. | Theorems: [forged_twice](../engine/lemma_core/specs/Lemmas/UniqueForged.antt#L51), [forged_reach](../engine/lemma_core/specs/Lemmas/UniqueForged.antt#L39), [forged_not_ran](../engine/lemma_core/specs/Lemmas/UniqueForged.antt#L60) |
| proved-design | What was appended to the log is read back, record by record, in order. | For records of up to 64 MiB, as a list of bytes; it doesn't say that a file or a disk keeps those bytes. | Theorems: [round_trip](../engine/lemma_wal/specs/Lemmas/Recovering.antt#L169)<br>Tests: host (**no result**), faults (**no result**), agree-parts (**no result**) |
| proved-design | A log that was cut anywhere gives back every whole record before the cut, and no part of another. | For a log that lost its end; it doesn't speak of bytes that are missing or wrong in the middle, which only the checksum can show. | Theorems: [torn](../engine/lemma_wal/specs/Lemmas/Recovering.antt#L222)<br>Tests: host (**no result**), faults (**no result**), agree-parts (**no result**) |
| proved-design | Reading the log stops at the first record that isn't right, and tells where the good part ends. | Right means its magic number, length, place in the count and checksum; bytes that have all of these are taken for a record, whoever wrote them. | Theorems: [bad_tail](../engine/lemma_wal/specs/Lemmas/Recovering.antt#L159), [wrong_lsn](../engine/lemma_wal/specs/Lemmas/Recovering.antt#L174)<br>Tests: host (**no result**), faults (**no result**), agree-parts (**no result**) |
| proved-design | One changed byte always changes the checksum, so a record with one damaged byte isn't read. | For a byte of what the record holds or of its header, but not of the length in it; several changed bytes, or a changed length, can still match by chance. | Theorems: [changed_byte](../engine/lemma_wal/specs/Lemmas/Checksum.antt#L245), [damaged_byte](../engine/lemma_wal/specs/Lemmas/Recovering.antt#L420), [changed_header](../engine/lemma_wal/specs/Lemmas/Recovering.antt#L352)<br>Tests: host (**no result**), faults (**no result**), agree-parts (**no result**) |
| proved-design | The changes in a commit's record are read back as they were written. | For changes whose numbers and values the format can hold; it doesn't say that they fit the tables, which recovery looks at before it applies them. | Theorems: [ops_round_trip](../engine/lemma_core/specs/Lemmas/Codec.antt#L175)<br>Tests: host (**no result**), faults (**no result**), agree (**no result**) |

## Recovery

| | Claim | Exactly | Rests on |
|---|---|---|---|
| proved-design | Restarting from the whole log gives back every committed row and no other. | In any state that calls can reach, and the log that recovery keeps is the same; the log is a list of bytes here, and that they are on the disk when COMMIT answers is up to the Rust around the engine, the operating system and the disk. | Theorems: [durable](../engine/lemma_core/specs/Lemmas/Recovery.antt#L52), [same_log](../engine/lemma_core/specs/Lemmas/Recovery.antt#L56)<br>Tests: host (**no result**), faults (**no result**), agree (**no result**), postgres (**no result**) |
| proved-design | A crash while a commit is being written leaves all of that commit or none of it. | For a crash that leaves the log from before and any first part of the commit's bytes; it doesn't cover bytes that reached the disk in another order, where the checksum has to show it. | Theorems: [crash](../engine/lemma_core/specs/Lemmas/Recovery.antt#L103)<br>Tests: host (**no result**), faults (**no result**), agree (**no result**) |
| proved-design | Wherever the log ends, recovery gives a state that was committed at some time, and never a mixture. | For a log that was cut after any number of bytes, of which it keeps every whole record; what came after the cut is gone, committed or not. | Theorems: [cut](../engine/lemma_core/specs/Lemmas/Recovery.antt#L157), [cut_keeps](../engine/lemma_core/specs/Lemmas/Recovery.antt#L217)<br>Tests: host (**no result**), faults (**no result**), agree (**no result**) |
| proved-design | Recovering the log that a recovery kept gives the very same database. | For any bytes to begin with, damaged and forged ones too; it doesn't say that the database is one that the engine could have made. | Theorems: [recover_again](../engine/lemma_core/specs/Lemmas/Replay.antt#L143)<br>Tests: host (**no result**), faults (**no result**), agree (**no result**) |
| proved-design | After recovery every index has one entry for each row that a new transaction sees, and no others. | For any bytes to begin with, and a log of the engine's own brings back the same indexes as before; it doesn't say that a unique index is unique, which needs a log that the engine wrote. | Theorems: [indexes_rebuilt](../engine/lemma_core/specs/Lemmas/RecoveryIndexes.antt#L201), [same_indexes](../engine/lemma_core/specs/Lemmas/UniqueIndexes.antt#L48)<br>Tests: host (**no result**), faults (**no result**), agree (**no result**), postgres (**no result**) |
| tested | After a crash the engine had the same rows as a PostgreSQL server that was stopped without warning. | Twice in each random history, which goes on after the first crash with the same tables and indexes; the engine lost everything but its log, which was in memory, so no disk was involved. | Tests: postgres (**no result**) |

## Cleaning

| | Claim | Exactly | Rests on |
|---|---|---|---|
| proved-design | What VACUUM may remove is seen by no snapshot, whether in use now or taken later. | For the rule by which it chooses, which is a version whose insert was rolled back or whose delete committed before anything that a snapshot in use may still wait for; a snapshot is in use until its transaction ends. | Theorems: [safe_now](../engine/lemma_mvcc/specs/Lemmas/Vacuum.antt#L84), [safe_later](../engine/lemma_mvcc/specs/Lemmas/Vacuum.antt#L93)<br>Tests: host (**no result**), faults (**no result**) |
| proved-design | VACUUM changes no answer: open transactions and new ones read the same rows after it as before. | In any state that calls can reach; it doesn't say how much VACUUM removes. | Theorems: [vacuum_unseen](../engine/lemma_core/specs/Lemmas/Isolation.antt#L100), [vacuum_commits_nothing](../engine/lemma_core/specs/Lemmas/Isolation.antt#L105)<br>Tests: host (**no result**), faults (**no result**), agree (**no result**), postgres (**no result**) |
| proved-design | An open transaction that holds no snapshot keeps no old versions, however long it stays open. | If no open transaction holds one, as REPEATABLE READ does for its whole life and READ COMMITTED for a statement, then VACUUM may remove every version whose delete has committed; it doesn't say when VACUUM runs. | Theorems: [idle_keeps_nothing](../engine/lemma_core/specs/Lemmas/Holding.antt#L299), [vacuum_reaches](../engine/lemma_core/specs/Lemmas/Holding.antt#L255)<br>Tests: host (**no result**), faults (**no result**) |

## SQL

Nothing is claimed yet.

## Storage

Nothing is claimed yet.

## Protocol

Nothing is claimed yet.

## Known gaps

- A proof covers only the piece that it names. The theorems are about definitions, and that the code follows them is tested, not proved.
- Recovery accepts damage that leaves a record's checksum right. One changed byte never does that, but several can.
- A forged log can hold two rows with one unique key, so whoever can write to the database's folder is trusted.
- REPEATABLE READ allows write skew, as PostgreSQL's does: two transactions can each change what the other has read, and both commit. SERIALIZABLE is refused.
- Everything lives in memory. A database has to fit there, and a restart reads the whole log.
- Nothing here says anything about the disk. That it keeps what it was told to flush is trusted.
- The proof checker is a research preview itself, and it is trusted. Its authors say that it may have holes.

## Check it all

```sh
python3 proofs/record.py && python3 proofs/table.py
```

`record.py` runs every check above and writes `results/`, and `table.py` writes this page from them. The
checks took 0 minutes on this machine, which had other work to do. They need Rust, Python, the
programs of PostgreSQL 18 in `PG_BIN`, Rattle's proof checker in `ANTT` and Rattle's source in `RATTLE`.
`record.py --list` says what there is, and `record.py CHECK` runs one.

`table.py --check` needs only Python. It fails if a claim names a theorem or a result that isn't there, if a
source has changed since it was checked, or if this page says something else than the results.

[statements.json](statements.json) has the exact statement of every theorem that is named here.
