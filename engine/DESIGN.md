# A small PostgreSQL core in Rattle

This is the core of a PostgreSQL-style engine written in native Rattle: row
storage, snapshots, locks, indexes, a log and query operators. Each piece
carries a contract, and the pieces compose into one database that a test
program can drive. SQL text, networking and SQLite stay in Rust.

Read [the status](STATUS.md) for what has been checked, and by what.

## Try it

`tools/shell.sh OUT` compiles the engine with `rustc`, so this works on a Mac too.
Each line is one command, and each answer is one line. `shell/src/main.rt` lists them.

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

## Rules for every crate

- Native `.rt` with `#![targets("x86_64-linux")]` and `#![total]`. No Rust
  dialect, no `unsafe`, no raw pointers, no traits of our own, no closures
  that capture `&mut`.
- `specs/` states what the crate means. Prefer list recursion. `specs/Lemmas/`
  proves facts about those definitions and cites no compiler goal, so
  `tools/lemmas.sh` can check it on any machine that has AnTT.
- `proofs/Invariants.antt` gives loop invariants. `proofs/Lib.antt` sets the
  default tactic and answers what it leaves.
- Every contract covers every input. A public function has no `requires`.
  Return an error value instead.
- Say what a lazy implementation could return and still pass, then close the gap.
- Never use `proved = False`, `unproved`, `axioms`, or a weaker contract to get
  a pass. The unproved shell is the one exception. An open goal is listed in STATUS.md by name.
- Stay below about 600 lines of `.rt` for each crate.

## Shared representation

Rattle types may not be shared freely, so the crates agree on plain ones.

| Meaning | Type |
|---|---|
| Transaction id | `u64`. 0 means none. Real ids start at 1. |
| Row id (stable across versions) | `u64` |
| Text | `Vec<u8>`, compared by bytes (`COLLATE "C"`) |
| One SQL value | `lemma_row::Value` |
| A row | `Vec<lemma_row::Value>` |
| An index key | `Vec<u8>` in the engine's order-key bytes |

## Crates

| Crate | Depends on | What it does | Main claim |
|---|---|---|---|
| `lemma_row` | std | Values, comparison, row bytes | Decoding returns the row and accepts no other bytes. Comparison is a total order with NULLs last. |
| `lemma_key` | lemma_row | Order-preserving composite keys | Comparing key bytes equals comparing rows. Equal rows have equal keys. No key is a prefix of another. |
| `lemma_mvcc` | std | Snapshots, visibility, cleanup | A committed change is seen by later snapshots only, a snapshot never changes, and cleanup removes nothing that any live snapshot can see. |
| `lemma_lock` | std | The eight PostgreSQL table lock modes, row locks, deadlock check | No two owners hold conflicting modes. A deadlock is reported exactly when the wait graph has a cycle through the waiter. |
| `lemma_index` | std | Two-level B+tree of key and row id | Its contents are one sorted list. Insert, delete and range scan match that list. |
| `lemma_wal` | std | CRC-32C, log frames, recovery scan | Recovery returns exactly the complete frames before the first damaged byte. |
| `lemma_exec` | lemma_row | WHERE with three-valued logic, sort, top-k, join, aggregates | Each operator equals its plain list definition. Top-k equals sort then take. |
| `lemma_core` | all | Tables, transactions, index scans, queries, commit, recovery | An index scan returns the same rows as a full scan. A query's answer never depends on the plan. Replaying the log gives the committed rows. |
| `shell` | lemma_core | Reads commands from standard input | Unproved. It exists to compare the engine with PostgreSQL. |

## Interfaces

Signatures are fixed so the crates can be written in parallel. Ask before
changing one.

```rattle
// lemma_row
#[derive(Drop)] pub enum Value { Null, Flag(bool), Int(i64), Text(Vec<u8>) }
pub fn copy_value(v: &Value) -> Value;
pub fn copy_row(row: &[Value]) -> Vec<Value>;
pub fn compare(a: &Value, b: &Value) -> u8;            // 0 less, 1 equal, 2 greater; NULLs last; ranks: Flag 0, Int 1, Text 2, Null 3
pub fn compare_rows(a: &[Value], b: &[Value]) -> u8;   // left to right; a shorter equal prefix is less
pub fn encode_row(row: &[Value]) -> Option<Vec<u8>>;   // None if a length does not fit in u32
pub fn decode_row(bytes: &[u8]) -> Option<Vec<Value>>; // accepts exactly the encoder's image

// lemma_key
pub fn encode_key(row: &[Value], desc: &[bool]) -> Option<Vec<u8>>; // None if the lengths differ

// lemma_mvcc
pub const RUNNING: u8 = 0; pub const COMMITTED: u8 = 1; pub const ABORTED: u8 = 2;
#[derive(Drop)] pub struct Snapshot { pub own: u64, pub next: u64, pub running: Vec<u64> }
pub fn seen(status: &[u8], snap: &Snapshot, xid: u64) -> bool;
pub fn visible(status: &[u8], snap: &Snapshot, xmin: u64, xmax: u64) -> bool;
pub fn horizon(snaps: &[Snapshot], next: u64) -> u64;  // no live snapshot treats an older finished xid as running
pub fn removable(status: &[u8], horizon: u64, xmin: u64, xmax: u64) -> bool;

// lemma_lock
#[derive(Copy, Clone)] pub struct Held { pub owner: u64, pub object: u64, pub mode: u8 }
pub fn conflicts(a: u8, b: u8) -> bool;                // modes 1 to 8, PostgreSQL's order; anything else conflicts with all
pub fn try_lock(table: &mut Vec<Held>, owner: u64, object: u64, mode: u8) -> Option<u64>; // None granted; Some(holder) in the way
pub fn release_all(table: &mut Vec<Held>, owner: u64);
pub fn deadlock(waits: &[(u64, u64)], start: u64) -> bool; // (waiter, holder)

// lemma_index
#[derive(Drop)] pub struct Entry { pub key: Vec<u8>, pub id: u64 }
#[derive(Drop)] pub struct Index { /* private pages */ }
impl Index {
    pub fn new() -> Index;
    pub fn insert(&mut self, key: Vec<u8>, id: u64) -> bool;  // false if the pair is already there
    pub fn remove(&mut self, key: &[u8], id: u64) -> bool;
    pub fn range(&self, low: &[u8], high: Option<&[u8]>, limit: usize) -> Vec<u64>; // low <= key < high, in (key, id) order
    pub fn first(&self, limit: usize) -> Vec<(Vec<u8>, u64)>;
    pub fn len(&self) -> usize;
    pub fn pages(&self) -> Vec<usize>;
}

// lemma_wal
pub const MAX_PAYLOAD: usize = 64 << 20;
pub fn crc32c(bytes: &[u8]) -> u32;                    // by table
pub fn crc32c_by_bits(bytes: &[u8]) -> u32;            // the definition, which the table is proved against
pub fn append_frame(log: &mut Vec<u8>, lsn: u64, payload: &[u8]) -> bool;
pub fn recover(log: &[u8]) -> (Vec<Vec<u8>>, usize);   // payloads for LSN 1, 2, .. and the length of the good prefix

// lemma_exec
#[derive(Drop)] pub enum Pred { IsNull(usize), Compare(usize, u8, Value), And(Box<Pred>, Box<Pred>), Or(Box<Pred>, Box<Pred>), Not(Box<Pred>) }
pub fn eval(pred: &Pred, row: &[Value]) -> u8;         // 0 false, 1 true, 2 unknown
pub fn filter(rows: Vec<Vec<Value>>, pred: &Pred) -> Vec<Vec<Value>>;
pub fn sort_by(rows: Vec<Vec<Value>>, column: usize, desc: bool) -> Vec<Vec<Value>>;        // stable
pub fn top_k(rows: Vec<Vec<Value>>, column: usize, desc: bool, k: usize) -> Vec<Vec<Value>>;
pub fn join_eq(left: &[Vec<Value>], right: &[Vec<Value>], lcol: usize, rcol: usize) -> Vec<Vec<Value>>;
pub fn count_sum(rows: &[Vec<Value>], column: usize) -> (u64, Option<i64>, bool);           // non-null count, sum, overflowed
pub fn min_max(rows: &[Vec<Value>], column: usize) -> (Value, Value);

// lemma_core
#[derive(Drop)] pub struct Db { /* private */ }
pub enum Outcome { Done, Row(u64), Blocked(u64), Deadlock, Conflict, Duplicate, Missing, RolledBack, NoTransaction, BadInput }
impl Db {
    pub fn new() -> Db;
    pub fn create_table(&mut self, columns: usize) -> Option<usize>;
    pub fn create_index(&mut self, table: usize, columns: Vec<usize>, unique: bool) -> Outcome;
    pub fn begin(&mut self, repeatable: bool) -> u64;     // REPEATABLE READ, or READ COMMITTED
    pub fn insert(&mut self, xid: u64, table: usize, row: Vec<Value>) -> Outcome;
    pub fn update(&mut self, xid: u64, table: usize, id: u64, row: Vec<Value>) -> Outcome;
    pub fn delete(&mut self, xid: u64, table: usize, id: u64) -> Outcome;
    pub fn scan(&self, xid: u64, table: usize) -> Option<Vec<(u64, Vec<Value>)>>;       // row id order
    pub fn index_scan(&self, xid: u64, table: usize, index: usize, key: &[Value]) -> Option<Vec<(u64, Vec<Value>)>>; // equality on the index's columns
    pub fn commit(&mut self, xid: u64) -> Outcome;
    pub fn abort(&mut self, xid: u64) -> Outcome;
    pub fn vacuum(&mut self) -> usize;
    pub fn stored(&self) -> usize;                        // versions, seen or not
    pub fn log(&self) -> &[u8];
    pub fn recover(log: &[u8]) -> (Db, usize);            // and the length of the good prefix
}
pub fn plan::query(db: &Db, xid: u64, table: usize, pred: &Pred, column: usize, desc: bool, limit: usize) -> Option<Vec<Vec<Value>>>;
```

## How a query runs

The contract of `query` says scan, filter, sort and take, and nothing of indexes. The code is
free to be faster, as long as nobody can tell from the answer:

1. **Equality:** if the condition pins every column of an index (`a = 1 AND b = 2`),
   only the rows with that key are read. The whole condition is checked again on them.
2. **Early stop:** for `ORDER BY a LIMIT k`, the index on `a` has the order already.
   The first `4k + 64` entries are read, and if they hold `k` rows, that's the answer.
   If they don't, the table is read after all. So the plan can't lose much on a
   condition that few rows meet, where PostgreSQL's own early stop can go through
   a whole index.
3. **Top-k:** otherwise one pass keeps the best `k` rows in place of sorting all.

## How a claim is checked

1. **AnTT on a Mac or Linux:** `tools/lemmas.sh` checks `specs/` and its lemmas.
   This proves the mathematics, and says nothing about the code.
2. **Rust, for behavior:** `tools/strip.py` removes the contracts and compiles
   the same statements with `rustc`, with overflow and bounds checks on. The host
   tests (`tools/host.sh`) compare it with plain references, `lemma_core/tests/postgres.py`
   and `lemma_exec/tests/postgres_ops.py` with PostgreSQL 18, and `tools/faults.py` plants
   faults that the tests have to catch. This proves nothing.
3. **Code against contracts:** `tools/agree.py` turns random calls of the code into
   statements that AnTT checks by computing the contract. So a contract that says
   something else than the code shows up before any proof is tried. These are
   examples, and a rare case can slip through.
4. **The Rattle compiler on x86-64 Linux:** `check-linux.sh` runs `tools/verify.py`,
   which compiles each crate, compares the compiled engine with the same statements
   from `rustc`, tries the proofs, records every open goal and plants the faults
   again. Only this step can say that a crate is proved.

`shell` says `proved = False` on purpose, so that Rattle's code can run and be
compared while goals are still open. It is the only place that may.
