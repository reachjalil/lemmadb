<!-- Written by proofs/table.py from claims.json and results/. Change those, and run it again. -->

# What is known about LemmaDB, and how

LemmaDB is a research preview. This is the list of what the project claims about itself: each claim in a
sentence, the exact condition for it, and what it rests on.

## Five words

| Word | Meaning | Claims |
|---|---|---|
| proved-code | The Rattle compiler accepted the function against its contract, with no goal left open. | 0 |
| proved-design | Rattle's proof checker, AnTT, accepted a theorem about the definitions that the contracts name. It says that the design is right, and not that the code follows it. | 40 |
| tested | Compared with PostgreSQL, random tests, planted bugs or crash tests. | 23 |
| trusted | Taken as given: Rattle and its checker, rustc, the Rust around the engine, the operating system, the processor and the disk. | 2 |
| missing | Not supported yet. | 9 |

Nothing is proved-code, because no Rattle compiler has accepted the engine as it is here. It runs only on
x86-64 Linux with AVX2, where `python3 proofs/record.py rattle` would ask it.

## What was run

| Check | Question | Counted | Outcome |
|---|---|---|---|
| rattle | Does the Rattle compiler accept the engine's code against its contracts? | | **no result** |
| [theorems](results/theorems.json) | Does the proof checker accept every definition and theorem, from nothing and with no gap? | 127 files, 3,217 declarations, 260 library files, 4,660 library declarations, 0 axioms, 0 holes, 0 taken from a cache, 0 files left out | passed at `43188e7`, 2026-12-22 |
| [sources](results/sources.json) | Is every source of the proofs and of the engine free of the words that let a proof leave something out? | 166 files | passed at `43188e7`, 2026-12-22 |
| [generated](results/generated.json) | Is crates/lemmadb-core the code of engine/ without its contracts, and with one constant changed for 32-bit machines? | 11 files | passed at `95b30ac`, 2026-12-22 |
| [host](results/host.json) | Does the engine's code pass its tests, with overflow checks on? | 8 crates, 62 tests, 5 left out as slow | passed at `759126c`, 2026-12-22 |
| [histories](results/histories.json) | Does a unique index hold in every short history of two transactions? | 28,021,866 histories, 6 moves | passed at `759126c`, 2026-12-22 |
| [faults](results/faults.json) | Do the tests notice each bug that was planted in the code? | 214 planted, 214 caught, 0 caught by a crash, 0 caught by a test that never ends | passed at `00f107c`, 2026-12-22 |
| [agree](results/agree.json) | Do the contracts say what the engine does, on random histories? | 2,508 calls, 21 functions | passed at `1d771b3`, 2026-12-22 |
| [agree-parts](results/agree-parts.json) | Do the contracts of the smaller crates say what their code does, on random calls? | 3,000 calls, 26 functions | passed at `1d771b3`, 2026-12-22 |
| [postgres](results/postgres.json) | Does the engine answer as PostgreSQL does, with several transactions at once and after crashes? | 20,515 answers, 5,196 after a crash, 1,255 through an index after a crash, 783 blocked or refused | passed at `7a8179c`, 2026-12-22 |
| [postgres-operators](results/postgres-operators.json) | Do WHERE, ORDER BY, LIMIT, joins and aggregates give PostgreSQL's rows? | 3,000 queries, 67,472 rows | passed at `759126c`, 2026-12-22 |
| [postgres-locks](results/postgres-locks.json) | Do the same table locks conflict as in PostgreSQL? | 64 pairs of modes | passed at `c61715c`, 2026-12-22 |
| [tests](results/tests.json) | Does the Rust around the engine pass its tests? | 151 tests | passed at `7056ef7`, 2026-12-22 |
| [crashes](results/crashes.json) | Does a program that is killed 250 times in each of two tests keep every commit that it acknowledged? | 7 tests | passed at `134b9b6`, 2026-12-22 |
| [sql-scripts](results/sql-scripts.json) | Does psql show the same for each script of SQL, with LemmaDB and with PostgreSQL? | 20 scripts | passed at `7056ef7`, 2026-12-22 |
| [sql-random](results/sql-random.json) | Do random statements get PostgreSQL's answers, with crashes and with several sessions at once? | 14,587 answers, 2,329 errors, 858 waits, 90 crashes | passed at `134b9b6`, 2026-12-22 |
| [protocol](results/protocol.json) | Does PostgreSQL pass the tests of LemmaDB's protocol too? | 22 tests | passed at `134b9b6`, 2026-12-22 |

Each outcome is about the commit beside it. `python3 proofs/table.py --check` says which sources have changed
since then. The checks ran on Apple M3, 8 cores, 16 GiB, macOS 27.2.1 arm64 and Apple M4 Max, 14 cores, 36 GiB, macOS 26.5 arm64. A declaration is a definition or a theorem.
The proof checker came from [Rattle](https://github.com/anthropics/rattle) at 3237c1496bb7, and
started with an empty cache, so that it took nothing on trust from an earlier run. It works out numbers,
characters and strings by itself, which no proof covers.
Its authors have tested it well on x86-64 Linux only, and this run used a different machine. On GitHub an
x86-64 Linux machine reads every theorem after each [change to the engine](../.github/workflows/engine.yml).

## Rows

| Claim, and what exactly it means | | Rests on |
|---|---|---|
| **A row that was written as bytes is read back unchanged.**<br>For rows of fewer than 65,536 columns with each text under 4 GiB, and the reader accepts no other bytes than those that the writer makes; it doesn't say that damaged bytes are noticed, which is the work of the log's checksum. | proved-design | Theorems: [decode_encode](../engine/lemma_row/specs/Lemmas/Format.antt#L139), [encode_decode](../engine/lemma_row/specs/Lemmas/Format.antt#L319)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree-parts](results/agree-parts.json) |
| **Values have one total order, and only equal values tie.**<br>For the engine's four kinds of value, which are NULL, boolean, 64-bit integer and text, with NULL last; text goes by its bytes, as with COLLATE "C" in PostgreSQL, and not by the rules of a language. | proved-design | Theorems: [compare_total](../engine/lemma_row/specs/Lemmas/Order.antt#L233), [compare_equal](../engine/lemma_row/specs/Lemmas/Order.antt#L236), [compare_back](../engine/lemma_row/specs/Lemmas/Order.antt#L240), [compare_through](../engine/lemma_row/specs/Lemmas/Order.antt#L243), [compare_less_through](../engine/lemma_row/specs/Lemmas/Order.antt#L246)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree-parts](results/agree-parts.json), [postgres-operators](results/postgres-operators.json) |

## Keys

| Claim, and what exactly it means | | Rests on |
|---|---|---|
| **The bytes of an index key sort as the rows do, for any mix of ascending and descending columns.**<br>For two rows with one value for each column of the key, where a descending column puts NULL first; it doesn't cover an order by the rules of a language. | proved-design | Theorems: [key_order](../engine/lemma_key/specs/Lemmas/Order.antt#L181)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree-parts](results/agree-parts.json) |
| **Two rows have the same index key only if their values are the same, and no key is the beginning of another.**<br>For keys over the same columns in the same directions; it doesn't say that a key is short. | proved-design | Theorems: [key_equal](../engine/lemma_key/specs/Lemmas/Order.antt#L192), [key_no_prefix](../engine/lemma_key/specs/Lemmas/Order.antt#L202)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree-parts](results/agree-parts.json) |

## Visibility

| Claim, and what exactly it means | | Rests on |
|---|---|---|
| **A snapshot sees what had committed when it was taken, and besides that only its own transaction's changes, however much later it is used.**<br>For a snapshot that lists exactly the transactions that had begun and not ended; it speaks of whose changes are seen, and the claims about isolation say which rows that gives. | proved-design | Theorems: [sees_committed](../engine/lemma_mvcc/specs/Lemmas/Seeing.antt#L78), [sees_nothing_else](../engine/lemma_mvcc/specs/Lemmas/Seeing.antt#L92), [never_changes](../engine/lemma_mvcc/specs/Lemmas/Seeing.antt#L60)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree](results/agree.json), [agree-parts](results/agree-parts.json), [postgres](results/postgres.json) |

## Isolation

| Claim, and what exactly it means | | Rests on |
|---|---|---|
| **A REPEATABLE READ transaction reads the same rows each time, whatever other transactions do.**<br>From any state that calls can reach, through any number of commits, deletes and VACUUMs by others, for as long as it changes nothing itself; it doesn't prevent write skew, and neither does PostgreSQL's REPEATABLE READ. | proved-design | Theorems: [repeatable](../engine/lemma_core/specs/Lemmas/Isolation.antt#L195)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree](results/agree.json), [postgres](results/postgres.json) |
| **Every row that a transaction reads was written by itself or by a transaction that has committed.**<br>In any state at all, where written means inserted or given its present values; it doesn't say that these are the latest such values, nor that no row is missing because of a delete that hasn't committed, which the claim about snapshots does. | proved-design | Theorems: [no_dirty_read](../engine/lemma_core/specs/Lemmas/Isolation.antt#L289)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree](results/agree.json), [postgres](results/postgres.json) |
| **No snapshot shows two versions of one row.**<br>In any state that calls can reach, for a new snapshot and for that of every open transaction that hasn't failed; it doesn't say which version is shown. | proved-design | Theorems: [one_version](../engine/lemma_core/specs/Lemmas/Isolation.antt#L639)<br>Tests: [host](results/host.json), [faults](results/faults.json), [postgres](results/postgres.json) |
| **Whatever is written or rolled back, new transactions see no change until some transaction commits.**<br>Through any calls to the engine but COMMIT and CREATE TABLE, which commits by itself there, though not in SQL; it speaks of rows, so ids that a rolled-back INSERT took stay taken, and of a rollback beside somebody else's COMMIT it says nothing. | proved-design | Theorems: [rolled_back](../engine/lemma_core/specs/Lemmas/Isolation.antt#L358)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree](results/agree.json), [postgres](results/postgres.json) |
| **A transaction that begins right after a COMMIT reads what the committing one saw, with all its changes.**<br>In any state that calls can reach, if COMMIT succeeded and its transaction was READ COMMITTED; of REPEATABLE READ it isn't said, since that may not have seen what others had committed. | proved-design | Theorems: [begin_sees](../engine/lemma_core/specs/Lemmas/Isolation.antt#L397), [commit_shows](../engine/lemma_core/specs/Lemmas/Isolation.antt#L462)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree](results/agree.json), [postgres](results/postgres.json) |
| **A READ COMMITTED statement that holds a snapshot reads one state from beginning to end.**<br>Until it lets go it reads what it could read when it took the snapshot, whatever others do, and its transaction's writes are refused meanwhile; that a statement of SQL does hold one is up to the Rust around the engine. | proved-design | Theorems: [held](../engine/lemma_core/specs/Lemmas/Holding.antt#L190), [hold_sees](../engine/lemma_core/specs/Lemmas/Holding.antt#L77), [insert_refused](../engine/lemma_core/specs/Lemmas/Holding.antt#L215), [update_refused](../engine/lemma_core/specs/Lemmas/Holding.antt#L218), [delete_refused](../engine/lemma_core/specs/Lemmas/Holding.antt#L221)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree](results/agree.json) |
| **With several transactions at once, the engine gave PostgreSQL's rows, conflicts and waits.**<br>In random histories under READ COMMITTED and REPEATABLE READ with inserts, updates, deletes, queries, unique indexes and VACUUM; deadlocks can't be compared in this way, and other histories may differ. | tested | Tests: [postgres](results/postgres.json) |
| **On random calls the engine's code gave what its contracts say.**<br>The proof checker computed each answer from the contracts, for whole histories and for the smaller parts; it shows nothing about other calls, and only the Rattle compiler could show that none differs. | tested | Tests: [agree](results/agree.json), [agree-parts](results/agree-parts.json) |
| **The engine gets one call at a time, as the theorems assume.**<br>The Rust around it keeps the engine behind one lock, for a whole statement unless that has to wait; tests with several sessions exercise that lock, and no theorem is about it. | trusted | Tests: [store.rs](../crates/lemmadb/src/store.rs) |

## Locks

| Claim, and what exactly it means | | Rests on |
|---|---|---|
| **No request for a table lock leaves two transactions with locks that conflict.**<br>If there were none before, and whether the request is granted or not, and letting locks go keeps it so; it doesn't say that a request is ever granted. | proved-design | Theorems: [tried_compatible](../engine/lemma_lock/specs/Lemmas/Table.antt#L189), [released_compatible](../engine/lemma_lock/specs/Lemmas/Table.antt#L243)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree-parts](results/agree-parts.json) |
| **The same table locks conflict as in PostgreSQL.**<br>All 64 pairs of the eight modes were tried on a PostgreSQL 18 server; the engine itself asks for only two of the modes, and there is no LOCK TABLE. | tested | Tests: [host](results/host.json), [agree-parts](results/agree-parts.json), [postgres-locks](results/postgres-locks.json) |

## Waiting

| Claim, and what exactly it means | | Rests on |
|---|---|---|
| **A wait is reported as a deadlock exactly when it leads back to the transaction that would wait.**<br>For the waits that the engine knows at that moment, which are those between its own transactions; it can't know that a client is itself waiting for something else. | proved-design | Theorems: [deadlock_exact](../engine/lemma_lock/specs/Lemmas/Deadlock.antt#L274)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree](results/agree.json), [agree-parts](results/agree-parts.json) |
| **In random tests, sessions that got in each other's way waited, went on or failed at the same statements as in PostgreSQL 18.**<br>For two or three sessions that read and change the rows of one small table, under READ COMMITTED and REPEATABLE READ, with deadlocks, for which PostgreSQL looked after 10 milliseconds instead of a second. Each test counts only up to the first point where both can be right and differ, such as two sessions that wait for the same one, or where one of three cases comes up in which LemmaDB is known to do otherwise. The documentation has these among its differences. | tested | Tests: [sql-random](results/sql-random.json), [random_schedules.py](../tests/random_schedules.py) |

## Indexes

| Claim, and what exactly it means | | Rests on |
|---|---|---|
| **An index in pages holds the same entries as one sorted list.**<br>Adding or removing an entry does the same to the pages as to the list, and leaves the pages in order and within their size, which has to be two entries or more, if they were so before; it doesn't say how fast that is. | proved-design | Theorems: [paged_put_is](../engine/lemma_index/specs/Lemmas/Paging.antt#L395), [paged_cut_is](../engine/lemma_index/specs/Lemmas/Paging.antt#L415)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree](results/agree.json), [agree-parts](results/agree-parts.json) |
| **Reading a range of an index gives every entry between its bounds, in order, up to the limit.**<br>For a sorted list, where walking on from the lower bound, which is included, to the upper one, which isn't, gives what looking at every entry would; it is about entries, and not about which rows a transaction sees through them. | proved-design | Theorems: [range_is_walk](../engine/lemma_index/specs/Lemmas/Ranging.antt#L54)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree-parts](results/agree-parts.json) |
| **An index finds exactly the rows with a key that reading the whole table finds.**<br>For the same transaction, in any state that calls can reach. A key with a NULL in it finds no row, as with = in SQL; it doesn't say when the engine uses an index. | proved-design | Theorems: [index_scan_complete](../engine/lemma_core/specs/Lemmas/Scanning.antt#L300), [index_scan_answers](../engine/lemma_core/specs/Lemmas/Scanning.antt#L259), [answers_equal](../engine/lemma_core/specs/Lemmas/Scanning.antt#L309)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree](results/agree.json), [postgres](results/postgres.json) |
| **Every stored version of a row has its entry in each index of its table.**<br>In any state that calls can reach; the same theorem says that row ids rise and are below the next one to be given, and that indexes are sorted, and nothing else about the database. | proved-design | Theorems: [reach_sound](../engine/lemma_core/specs/Lemmas/Scanning/Reaching.antt#L376)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree](results/agree.json) |
| **A new transaction never reads two rows with the same key in a unique index.**<br>Unless the key has a NULL in it, and for a database that only calls have made, restarts from its own log at any byte included; it isn't said of what a transaction reads with an older snapshot and changes of its own. | proved-design | Theorems: [unique_holds](../engine/lemma_core/specs/Lemmas/Unique.antt#L259), [ran_reach](../engine/lemma_core/specs/Lemmas/Unique.antt#L52)<br>Tests: [host](results/host.json), [faults](results/faults.json), [histories](results/histories.json), [postgres](results/postgres.json) |
| **A unique index held in every short history of two transactions, and after recovering each of them.**<br>Every sequence of moves on one small table up to the length in the result, with at most two transactions at a time, one of each isolation level. A move is BEGIN, an insert, update or delete of a few rows with one of two keys, COMMIT, ROLLBACK, CREATE INDEX, VACUUM or a restart, and a sequence ends where a transaction has to wait. Nearly half of them end without an index, and then there is nothing to break; longer histories are only sampled. | tested | Tests: [histories](results/histories.json) |

## Operators

| Claim, and what exactly it means | | Rests on |
|---|---|---|
| **WHERE keeps a row only if its condition is true, so one that is unknown is dropped, under NOT too.**<br>For the engine's own conditions, which are a column compared with a value, IS NULL, AND, OR and NOT; all other expressions of SQL are worked out by the Rust around the engine. | proved-design | Theorems: [where-true](../engine/lemma_exec/specs/Lemmas/Truth.antt#L71), [where-apart](../engine/lemma_exec/specs/Lemmas/Truth.antt#L76), [where-unknown](../engine/lemma_exec/specs/Lemmas/Truth.antt#L81)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree-parts](results/agree-parts.json), [postgres-operators](results/postgres-operators.json) |
| **ORDER BY gives the same rows in order, and rows that tie stay in the order in which they came.**<br>For one column in either direction, with NULLs last if it ascends and first if it descends; it doesn't say how long sorting takes. | proved-design | Theorems: [sort-permutes](../engine/lemma_exec/specs/Lemmas/Stable.antt#L50), [sort-sorted](../engine/lemma_exec/specs/Lemmas/Stable.antt#L93), [sort-stable](../engine/lemma_exec/specs/Lemmas/Stable.antt#L112), [rows-ordered](../engine/lemma_exec/specs/Lemmas/Comparing.antt#L89)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree-parts](results/agree-parts.json), [postgres-operators](results/postgres-operators.json) |
| **ORDER BY with LIMIT k needs to keep only the best k rows so far.**<br>Cutting down to the first k after each batch gives the same rows as sorting all of them, and a row that doesn't come before any of k kept ones can be skipped; that the code does so is its contract, which is tested. | proved-design | Theorems: [top-batch](../engine/lemma_exec/specs/Lemmas/TopK.antt#L93), [top-late](../engine/lemma_exec/specs/Lemmas/TopK.antt#L111)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree-parts](results/agree-parts.json), [postgres-operators](results/postgres-operators.json) |
| **An equality join may look for partners in a sorted copy of the right side without its NULLs.**<br>The result has the same rows in the same order as comparing every pair, for an inner join on one column; that the code finds the partners in that copy is its contract, which is tested. | proved-design | Theorems: [joined-sorted](../engine/lemma_exec/specs/Lemmas/Joining.antt#L60)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree-parts](results/agree-parts.json), [postgres-operators](results/postgres-operators.json) |
| **WHERE, ORDER BY, LIMIT, equality joins, count, sum, min and max gave PostgreSQL's rows on random queries.**<br>On small tables of random booleans, 64-bit integers and text with COLLATE "C"; of a sum that doesn't fit into 64 bits the engine only says so, where PostgreSQL goes on with numeric. | tested | Tests: [postgres-operators](results/postgres-operators.json) |

## Queries

| Claim, and what exactly it means | | Rests on |
|---|---|---|
| **The answer to a query is the same whether it finds a key or a range in an index, stops early or reads the whole table.**<br>For the engine's own query, which is one table, one condition, one column to order by and a limit, in any state that calls can reach and for values that the code's types can hold; joins and groups are put together outside the engine. | proved-design | Theorems: [query_is](../engine/lemma_core/specs/Lemmas/Ordering.antt#L166), [query_answers](../engine/lemma_core/specs/Lemmas/Valuing.antt#L144)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree](results/agree.json), [postgres](results/postgres.json) |
| **On a large table with up to three indexes, a query reads at most 1.3 times the table, and one that stops early at most 6 percent of it.**<br>For the engine's own query of one table, counted in index entries and stored rows, a row once however many versions it has, and without the halving that finds a place in an index. With n rows, also those that VACUUM hasn't removed yet, and i indexes, it reads at most n + 8/3 (i + 2) (n/128 + 64) + 2i (n/32 + 64) of them, and at most 4/3 (i + 2) (n/128 + 64) if it stops early. So large means 150,000 rows here; a count of reads is no time. | proved-design | Theorems: [early_reads](../engine/lemma_core/specs/Lemmas/Reading.antt#L233), [query_reads](../engine/lemma_core/specs/Lemmas/Reading.antt#L243)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree](results/agree.json) |
| **Reading one row by its id gives what reading the whole table shows for it.**<br>For the same transaction, if the ids of the table rise, which they do in any state that calls can reach; ids belong to the engine, and SQL has no name for them. | proved-design | Theorems: [get_is](../engine/lemma_core/specs/Lemmas/Getting.antt#L98), [get_none](../engine/lemma_core/specs/Lemmas/Getting.antt#L94)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree](results/agree.json) |

## Log

| Claim, and what exactly it means | | Rests on |
|---|---|---|
| **A log that somebody wrote by hand can bring back two rows with one unique key.**<br>Its checksums are right, so recovery accepts it, though no run of the engine writes such a log; so whoever can write to the database's folder is trusted. | proved-design | Theorems: [forged_twice](../engine/lemma_core/specs/Lemmas/UniqueForged.antt#L51), [forged_reach](../engine/lemma_core/specs/Lemmas/UniqueForged.antt#L39), [forged_not_ran](../engine/lemma_core/specs/Lemmas/UniqueForged.antt#L60) |
| **What was appended to the log is read back, record by record, in order.**<br>For records of up to 64 MiB, as a list of bytes; it doesn't say that a file or a disk keeps those bytes. | proved-design | Theorems: [round_trip](../engine/lemma_wal/specs/Lemmas/Recovering.antt#L169)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree-parts](results/agree-parts.json) |
| **A log that was cut anywhere gives back every whole record before the cut, and no part of another.**<br>For a log with nothing behind the cut; it doesn't speak of zeros there, or of bytes that are missing or wrong in the middle, which only the checksum can show. | proved-design | Theorems: [torn](../engine/lemma_wal/specs/Lemmas/Recovering.antt#L228)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree-parts](results/agree-parts.json) |
| **Reading the log stops at the first record that isn't right, and tells where the good part ends.**<br>Right means its magic number, length, place in the count and checksum; bytes that have all of these are taken for a record, whoever wrote them. | proved-design | Theorems: [bad_tail](../engine/lemma_wal/specs/Lemmas/Recovering.antt#L159), [wrong_lsn](../engine/lemma_wal/specs/Lemmas/Recovering.antt#L174)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree-parts](results/agree-parts.json) |
| **One changed byte always changes the checksum, so a record with one damaged byte isn't read, unless that byte is in its length.**<br>In its header any damage is seen that leaves the length as it was, if the rest of the record is whole. With a changed length recovery looks at other bytes, and these can match by chance, as can a record in which several bytes have changed. | proved-design | Theorems: [changed_byte](../engine/lemma_wal/specs/Lemmas/Checksum.antt#L245), [damaged_byte](../engine/lemma_wal/specs/Lemmas/Recovering.antt#L426), [changed_header](../engine/lemma_wal/specs/Lemmas/Recovering.antt#L358)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree-parts](results/agree-parts.json) |
| **The changes in a commit's record are read back as they were written.**<br>For changes whose numbers and values the format can hold; it doesn't say that they fit the tables, which recovery looks at before it applies them. | proved-design | Theorems: [ops_round_trip](../engine/lemma_core/specs/Lemmas/Codec.antt#L175)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree](results/agree.json) |

## Recovery

| Claim, and what exactly it means | | Rests on |
|---|---|---|
| **Restarting from the whole log gives back every committed row and no other.**<br>In any state that calls can reach, and the log that recovery keeps is the same. A file also has zeros behind the log, as room for later commits, and they change nothing. The log is a list of bytes here, and that they are on the disk when COMMIT answers is up to the Rust around the engine, the operating system and the disk. | proved-design | Theorems: [durable](../engine/lemma_core/specs/Lemmas/Recovery.antt#L52), [same_log](../engine/lemma_core/specs/Lemmas/Recovery.antt#L56), [zeros_behind](../engine/lemma_core/specs/Lemmas/Recovery.antt#L68)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree](results/agree.json), [postgres](results/postgres.json) |
| **A log that ends inside a commit gives back everything that was committed before it, and nothing of it.**<br>After any first part of the commit's bytes, with nothing behind them, and this needs no checksum. With all of its bytes there, the commit is there too, as a whole. | proved-design | Theorems: [crash](../engine/lemma_core/specs/Lemmas/Recovery.antt#L115)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree](results/agree.json) |
| **Bytes behind the log change nothing, unless they begin with what looks like a whole record.**<br>Zeros never do, and LemmaDB keeps them there as room for later commits. So a crash in the middle of a commit leaves a part of it among zeros, and a power cut can leave its bytes in another order. Then the checksum has to show that this isn't a whole record, and it can fit by chance. | proved-design | Theorems: [behind](../engine/lemma_core/specs/Lemmas/Recovery.antt#L61), [zeros_behind](../engine/lemma_core/specs/Lemmas/Recovery.antt#L68)<br>Tests: [host](results/host.json), [faults](results/faults.json), [store.rs](../crates/lemmadb/src/store.rs) |
| **Wherever the log ends, recovery gives a state that was committed at some time, and never a mixture.**<br>For a log that was cut after any number of bytes, with nothing behind the cut; it keeps every whole record before it, and what came after is gone, committed or not. | proved-design | Theorems: [cut](../engine/lemma_core/specs/Lemmas/Recovery.antt#L169), [cut_keeps](../engine/lemma_core/specs/Lemmas/Recovery.antt#L229)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree](results/agree.json) |
| **Recovering the log that a recovery kept gives the very same database.**<br>For any bytes to begin with, damaged and forged ones too; it doesn't say that the database is one that the engine could have made. | proved-design | Theorems: [recover_again](../engine/lemma_core/specs/Lemmas/Replay.antt#L143)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree](results/agree.json) |
| **After recovery every index has one entry for each row that a new transaction sees, and no others.**<br>For any bytes to begin with. In any state that calls can reach, its log also brings back the same indexes, on the same columns and unique or not as before; it doesn't say that a unique index is unique, which needs a log that the engine wrote. | proved-design | Theorems: [indexes_rebuilt](../engine/lemma_core/specs/Lemmas/RecoveryIndexes.antt#L201), [same_indexes](../engine/lemma_core/specs/Lemmas/UniqueIndexes.antt#L48)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree](results/agree.json), [postgres](results/postgres.json) |
| **After a crash the engine had the same rows as a PostgreSQL server that was stopped without warning.**<br>Twice in each random history, which goes on after the first crash with the same tables and indexes; the engine lost everything but its log, which was in memory, so no disk was involved. | tested | Tests: [postgres](results/postgres.json) |

## Cleaning

| Claim, and what exactly it means | | Rests on |
|---|---|---|
| **What VACUUM may remove is seen by no snapshot, whether in use now or taken later.**<br>For the rule by which it chooses, which is a version whose insert was rolled back or whose delete committed before anything that a snapshot in use may still wait for; a snapshot is in use until its transaction ends. | proved-design | Theorems: [safe_now](../engine/lemma_mvcc/specs/Lemmas/Vacuum.antt#L84), [safe_later](../engine/lemma_mvcc/specs/Lemmas/Vacuum.antt#L93)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree-parts](results/agree-parts.json) |
| **VACUUM changes no answer: open transactions and new ones read the same rows after it as before.**<br>In any state that calls can reach; it doesn't say how much VACUUM removes. | proved-design | Theorems: [vacuum_unseen](../engine/lemma_core/specs/Lemmas/Isolation.antt#L100), [vacuum_commits_nothing](../engine/lemma_core/specs/Lemmas/Isolation.antt#L105)<br>Tests: [host](results/host.json), [faults](results/faults.json), [agree](results/agree.json), [postgres](results/postgres.json) |
| **An open transaction that holds no snapshot keeps no old versions, however long it stays open.**<br>If no open transaction holds one, as REPEATABLE READ does for its whole life and READ COMMITTED for a statement, then VACUUM may remove every version whose delete has committed; it doesn't say when VACUUM runs. | proved-design | Theorems: [idle_keeps_nothing](../engine/lemma_core/specs/Lemmas/Holding.antt#L299), [vacuum_reaches](../engine/lemma_core/specs/Lemmas/Holding.antt#L255)<br>Tests: [host](results/host.json), [faults](results/faults.json) |

## SQL

| Claim, and what exactly it means | | Rests on |
|---|---|---|
| **Values are read, printed and sent as PostgreSQL 18 does it, with the same error messages.**<br>For the texts in the test's table of PostgreSQL's own answers, and for random values that have to come back from their text and their bytes; dates are read in the ISO form only, and text sorts by its bytes. | tested | Tests: [tests.rs](../crates/lemmadb/src/sql/types/tests.rs), [postgres.txt](../crates/lemmadb/src/sql/types/postgres.txt) |
| **SERIALIZABLE is refused, and so are FOR UPDATE, LOCK TABLE and savepoints.**<br>The engine compares what transactions write and not what they read, so REPEATABLE READ allows write skew; a program that can't have that has to let both transactions change the same row. | missing | Tests: [missing.rs](../crates/lemmadb/tests/missing.rs) |
| **There are no foreign keys, views, triggers, functions of your own, schemas besides public, users or permissions, and no ALTER TABLE.**<br>Each of them is refused by its name with SQLSTATE 0A000, and never taken and then left undone; a table keeps the columns that it was made with until it is dropped. | missing | Tests: [missing.rs](../crates/lemmadb/tests/missing.rs) |
| **There are no subqueries, WITH, UNION, window functions, or RIGHT and FULL joins.**<br>Each of them is refused by its name with SQLSTATE 0A000; inner, cross and LEFT joins, GROUP BY, HAVING and DISTINCT work. | missing | Tests: [missing.rs](../crates/lemmadb/tests/missing.rs) |
| **There is no pg_catalog and no information_schema, so tools that read them don't work.**<br>That includes \d in psql, since it asks the server's catalog; the shell of the lemmadb program shows tables by itself. | missing | Tests: [missing.rs](../crates/lemmadb/tests/missing.rs) |
| **There is no numeric, so SELECT 0.1 is refused until it says 0.1::float8.**<br>Beside a double precision, or for a column of that type, 0.1 is read as one. An average of integers is refused too, which PostgreSQL gives as numeric. There is no real, char(n), time, interval, json, array or enum either, and each is refused by its name. | missing | Tests: [missing.rs](../crates/lemmadb/tests/missing.rs) |
| **CREATE TABLE and DROP TABLE are undone with the transaction that did them.**<br>For one session, step by step as in PostgreSQL. CREATE INDEX is refused inside a transaction unless that has made the table too, and DROP INDEX and VACUUM always are. | tested | Tests: [definitions.sql](../tests/sql/definitions.sql), [sql-scripts](results/sql-scripts.json) |
| **A transaction that writes more than 64 MiB, a text of more than that, a query that makes more than ten million rows at once, or a join that would look at more than a billion pairs is refused, and leaves nothing behind.**<br>With PostgreSQL's code for an exceeded limit, and words of our own; a statement below these limits can still take much memory, and keep the other sessions waiting for as long as it runs. | tested | Tests: [missing.rs](../crates/lemmadb/tests/missing.rs), [sql.rs](../crates/lemmadb/tests/sql.rs) |
| **A deeply nested expression is answered or refused soon, and doesn't end the server.**<br>For the kinds of nesting in the tests, where more than 199 levels are refused, or more than 401 of parentheses alone, and so is an expression that would grow too large when parts of it are copied; a long query still keeps the other sessions waiting. | tested | Tests: [deep.rs](../crates/lemmadb/tests/deep.rs), [parse.rs](../crates/lemmadb/tests/parse.rs), [wire.rs](../crates/lemmadb/tests/wire.rs) |
| **In every test, the SQL that LemmaDB has gave PostgreSQL 18's answers, down to the words of its errors.**<br>For the scripts in tests/sql as psql prints them, and for random statements by their rows, types, tags and errors, with LemmaDB killed now and then; PostgreSQL had the locale C. If several rows of a random statement could fail, the error of any of them was right. SQL that no test uses can still answer otherwise, and tests/differences.sql has what does so on purpose. | tested | Tests: [sql-scripts](results/sql-scripts.json), [sql-random](results/sql-random.json), [differences.sql](../tests/differences.sql) |

## Storage

| Claim, and what exactly it means | | Rests on |
|---|---|---|
| **Nobody gets an answer before everything that it rests on has been flushed.**<br>COMMIT waits for the flush of its own bytes, and whoever saw a commit waits for the flush of that one, also when the answer is an error; on a simulated disk that holds flushes back, so it is about what the program asks for, and not about what a disk does with it. | tested | Tests: [store.rs](../crates/lemmadb/src/store.rs), [crashes](results/crashes.json), [crash.rs](../crates/lemmadb/tests/crash.rs) |
| **If the log can't be written, no acknowledged commit is lost, and the database refuses to go on until it is opened again.**<br>On a simulated disk that is full after any number of bytes for one session, and after sixty random ones for four that move money at once, and once in a real folder with a limit on the size of its files; the commits that were being written are there or not, and their sessions are told that this is unknown. | tested | Tests: [store.rs](../crates/lemmadb/src/store.rs), [crash.rs](../crates/lemmadb/tests/crash.rs) |
| **A log with one wrong byte, or without its end, opens with the history up to there.**<br>For every byte of a small log, with each other value, with a cut before it, and with zeros from there on; every commit after that place is lost, which can be most of the rows after a VACUUM, and its bytes are kept in a file of their own for a person to look at. A file that doesn't even start like a log is refused and stays as it is. | tested | Tests: [store.rs](../crates/lemmadb/src/store.rs), [log.rs](../crates/lemmadb/src/log.rs) |
| **A shorter log takes the place of the old one as a whole or not at all, and has the same rows.**<br>On a simulated disk that is full after any number of bytes, where the work goes on with the old log if that is still in place; in a real folder it rests on the file system, which has to rename a file as a whole, also when the program is killed. | tested | Tests: [store.rs](../crates/lemmadb/src/store.rs), [log.rs](../crates/lemmadb/src/log.rs) |
| **Only one program at a time can open the folder of a database.**<br>A second one gets an error and changes nothing; it rests on the operating system's file locks, which some network file systems don't have. | tested | Tests: [log.rs](../crates/lemmadb/src/log.rs) |
| **The operating system and the disk keep what they were told to flush.**<br>LemmaDB asks for every flush and waits for the answer, on a Mac with the call that reaches the drive itself; if that answer comes too early, a power cut can lose commits, and nobody has tested this by cutting the power. | trusted |  |
| **A database can't be larger than memory.**<br>All rows and indexes live in memory, and a start reads the whole log; the log on disk is there to survive a crash, and not to hold more. | missing |  |
| **There is no replication, no tool for backups and no way back to an earlier moment.**<br>A database is one folder on one machine, and what happens to that disk happens to it. | missing |  |
| **A program that was killed had kept every commit that it acknowledged, and each of them whole.**<br>Killed at random moments, alone and with four sessions that move money at once, and then opened again; the operating system keeps what a killed program wrote, so this says nothing about a power cut. | tested | Tests: [crashes](results/crashes.json), [crash.rs](../crates/lemmadb/tests/crash.rs) |
| **Wherever a crash cuts the log, a statement or a transaction has happened as a whole or not at all.**<br>For a dozen of them that create, fill, change, clean up and drop tables and indexes, cut at every byte that they write, and once more while the start after that cleans up; the log was in memory. | tested | Tests: [crashes](results/crashes.json), [crash.rs](../crates/lemmadb/tests/crash.rs) |

## Protocol

| Claim, and what exactly it means | | Rests on |
|---|---|---|
| **There are no passwords and no TLS.**<br>So the server listens only on an address that nobody but this machine can reach, unless it is started with --anyone, and then whoever reaches it can read and change everything. | missing |  |
| **There is no COPY, LISTEN or replication.**<br>Each of them is refused by its name. | missing | Tests: [missing.rs](../crates/lemmadb/tests/missing.rs) |
| **The server speaks version 3 of PostgreSQL's protocol, with simple and with prepared statements.**<br>For what the tests send byte by byte, most of which PostgreSQL 18 has answered in the same way: parameters as text and in binary, rows fetched in parts, pipelines, and what is skipped after an error. It isn't said of every message that a driver could send. | tested | Tests: [wire.rs](../crates/lemmadb/tests/wire.rs), [protocol](results/protocol.json) |
| **A client can stop its statement, or give it a time limit.**<br>For a query that reads and for a change that waits for another transaction, where PostgreSQL 18 gave the same answers. A statement stops between two rows, but reading the rows of one table is a single step, and so are a join by = and a sort. Such a step is finished first, and so is another session's statement that has its turn. Nothing stops a commit. | tested | Tests: [wire.rs](../crates/lemmadb/tests/wire.rs), [protocol](results/protocol.json) |
| **A broken message gets an error or ends the connection that sent it, and the server goes on for the others.**<br>For a conversation cut off after each of its bytes and for thousands with random bytes changed. It isn't said that a client which wants to do harm can't, since one long query or one full memory is felt by everybody. | tested | Tests: [tests.rs](../crates/lemmadb/src/wire/tests.rs), [wire.rs](../crates/lemmadb/tests/wire.rs) |
| **The drivers pgx, node-postgres and tokio-postgres each work in a small program, as with PostgreSQL 18.**<br>The programs make a table, send values of most types and NULL as parameters, use prepared statements and meet an error inside a transaction. A driver can do much more than that, and the rest isn't tested. | tested | Tests: [main.go](../tests/drivers/pgx/main.go), [test.js](../tests/drivers/node-postgres/test.js), [main.rs](../tests/drivers/tokio-postgres/src/main.rs) |

## Known gaps

- A proof covers only the piece that it names. The theorems are about definitions, and that the code follows them is tested, not proved.
- Recovery accepts damage that leaves a record's checksum right. One changed byte never does that, unless it is in the record's length, but several can. Half of a commit has zeros where its other half should be, so after a crash, too, it is the checksum that tells it from a whole one.
- A forged log can hold two rows with one unique key, so whoever can write to the database's folder is trusted.
- REPEATABLE READ allows write skew, as PostgreSQL's does: two transactions can each change what the other has read, and both commit. SERIALIZABLE is refused.
- Everything lives in memory. A database has to fit there, and a restart reads the whole log.
- No proof and no test here is about the disk itself. That it keeps what it was told to flush is trusted.
- The proof checker is a research preview itself, and it is trusted. Its authors say that it has known holes, and that there may be more. For a theorem that matters they advise a second run with a slower kernel, which they say is verified. It runs only on Linux, and nobody has done that here yet.

## Check it all

```sh
engine/tools/setup-checker.sh && python3 proofs/record.py && python3 proofs/table.py
```

The first part gets Rattle's proof checker and builds it, once. `record.py` runs every check above but
`rattle`, and `table.py` writes this page from the results. These checks took 26 minutes in total.
They need Rust, Python and the programs of PostgreSQL 18 in `PG_BIN`.
`record.py --list` says what there is, and `record.py CHECK` runs one. `./check all` asks nearly the same in
less time, and writes nothing here.

`table.py --check` needs only Python. It fails if a claim names a theorem or a result that isn't there, if a
source has changed since it was checked, or if this page says something else than the results.

[statements.json](statements.json) has the exact statement of every theorem that is named here.
