//! Behavior tests. They run the engine beside a model that is written another way: it copies whole
//! tables for a snapshot and keeps a set of locked rows, and has no versions, pages or bytes.

use lemma_exec::{Pred, eval, sort_by};
use lemma_row::Value;
use lemma_core::ops::{Op, encode_ops};
use lemma_core::rowlock::RowMode::{self, KeyShare, NoKeyUpdate, Share, Update};
use lemma_core::{Db, Outcome, plan};
use std::collections::{BTreeMap, BTreeSet, HashMap};

type Row = Vec<Value>;
type Rows = BTreeMap<u64, Row>;

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 16
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn value(&mut self) -> Value {
        match self.below(9) {
            0 => Value::Null,
            1 => Value::Flag(self.below(2) == 1),
            2..=5 => Value::Int([0, 1, 2, -1, i64::MIN, i64::MAX][self.below(6) as usize]),
            _ => Value::Text([&b""[..], b"a", b"a\0", b"a\0b", b"ab", b"\xff"][self.below(6) as usize].to_vec()),
        }
    }

    fn row(&mut self, columns: usize) -> Row {
        (0..columns).map(|_| self.value()).collect()
    }
}

fn text(value: &Value) -> String {
    match value {
        Value::Null => "null".into(),
        Value::Flag(b) => format!("{b}"),
        Value::Int(i) => format!("{i}"),
        Value::Text(t) => format!("{t:?}"),
    }
}

fn copy(row: &[Value]) -> Row {
    lemma_row::copy_row(row)
}

fn same(a: &[Value], b: &[Value]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| text(a) == text(b))
}

fn copies(rows: &Rows) -> Rows {
    rows.iter().map(|(id, row)| (*id, copy(row))).collect()
}

struct Unique {
    columns: Vec<usize>,
    unique: bool,
}

/// Table 13.3 of PostgreSQL's manual, "Conflicting Row-Level Locks"
fn conflicts(a: RowMode, b: RowMode) -> bool {
    let row = match a {
        KeyShare => "...X",
        Share => "..XX",
        NoKeyUpdate => ".XXX",
        Update => "XXXX",
    };
    row.as_bytes()[MODES.iter().position(|it| *it == b).unwrap()] == b'X'
}

const MODES: [RowMode; 4] = [KeyShare, Share, NoKeyUpdate, Update];

type Place = (usize, u64);

enum Step {
    Wrote(Place, Option<Row>),
    /// With its turn: of several in the way, the oldest lock counts.
    Locked(Place, RowMode, u64),
}

struct Txn {
    repeatable: bool,
    /// READ COMMITTED with a snapshot for its statement, which is then in `seen`.
    held: bool,
    failed: bool,
    /// It has a mark, so what it wrote stays when it fails.
    marked: bool,
    start: usize,
    seen: Vec<Rows>,
    /// What it wrote, with every row that it ever put at an id.
    wrote: BTreeMap<(usize, u64), (Option<Row>, Vec<Row>)>,
    /// Each write and each row lock in order, to start again from the first ones.
    steps: Vec<Step>,
}

impl Txn {
    fn new(repeatable: bool, start: usize, seen: Vec<Rows>) -> Txn {
        Txn { repeatable, held: false, failed: false, marked: false, start, seen, wrote: BTreeMap::new(), steps: Vec::new() }
    }

    fn over(&self) -> bool {
        self.failed && !self.marked
    }

    fn note(&mut self, place: (usize, u64), row: Option<Row>) {
        let entry = self.wrote.entry(place).or_insert((None, Vec::new()));
        entry.1.extend(row.as_ref().map(|row| copy(row)));
        entry.0 = row.as_ref().map(|row| copy(row));
        self.steps.push(Step::Wrote(place, row));
    }

    fn locks(&self) -> impl Iterator<Item = (Place, RowMode, u64)> {
        self.steps.iter().filter_map(|step| if let Step::Locked(place, mode, turn) = step { Some((*place, *mode, *turn)) } else { None })
    }
}

#[derive(Default)]
struct Model {
    widths: Vec<usize>,
    next: Vec<u64>,
    rows: Vec<Rows>,
    indexes: Vec<Vec<Unique>>,
    /// The commit that last changed a row.
    changed: HashMap<(usize, u64), usize>,
    commits: usize,
    running: BTreeMap<u64, Txn>,
    waits: BTreeMap<u64, u64>,
    turn: u64,
}

impl Model {
    /// Notes the lock, or gives who is in the way.
    fn take(&mut self, xid: u64, place: Place, mode: RowMode) -> Option<u64> {
        let others = self.running.iter().filter(|(other, txn)| **other != xid && !txn.over());
        let held = others.flat_map(|(other, txn)| txn.locks().map(|it| (it.2, *other, it.0, it.1)));
        if let Some(it) = held.filter(|it| it.2 == place && conflicts(mode, it.3)).min_by_key(|it| it.0) {
            return Some(it.1);
        }
        self.turn += 1;
        let turn = self.turn;
        let mine = self.running.get_mut(&xid).unwrap();
        if !mine.locks().any(|it| it.0 == place && it.1 == mode) {
            mine.steps.push(Step::Locked(place, mode, turn));
        }
        None
    }

    fn same_keys(&self, table: usize, a: &[Value], b: &[Value]) -> bool {
        let mut columns = self.indexes[table].iter().filter(|it| it.unique).flat_map(|it| &it.columns);
        columns.all(|c| text(&a[*c]) == text(&b[*c]))
    }

    fn lock(&mut self, xid: u64, table: usize, id: u64, mode: RowMode, wait: bool) -> Outcome {
        match self.running.get(&xid) {
            None => return Outcome::NoTransaction,
            Some(txn) if txn.failed => return Outcome::NoTransaction,
            Some(txn) if txn.held || table >= self.widths.len() => return Outcome::BadInput,
            _ => {}
        }
        self.waits.remove(&xid);
        let txn = &self.running[&xid];
        let Some(old) = self.view(txn, table).remove(&id) else { return Outcome::Missing };
        let own = txn.wrote.contains_key(&(table, id));
        // Whoever only wants the key to stay looks at what is committed now.
        let stays = own || self.rows[table].get(&id).is_some_and(|now| self.same_keys(table, &old, now));
        let mut blocker = None;
        if !(mode == KeyShare && stays) {
            if !own && txn.repeatable && self.changed.get(&(table, id)).is_some_and(|at| *at > txn.start) {
                return self.settle(xid, Outcome::Conflict);
            }
            blocker = self.holder(xid, table, id);
        }
        match blocker.or_else(|| self.take(xid, (table, id), mode)) {
            None => Outcome::Done,
            Some(holder) if wait => self.settle(xid, Outcome::Blocked(holder)),
            Some(holder) => Outcome::Blocked(holder),
        }
    }

    fn view(&self, txn: &Txn, table: usize) -> Rows {
        let base = if txn.repeatable || txn.held { txn.seen.get(table) } else { self.rows.get(table) };
        let mut rows = base.map(copies).unwrap_or_default();
        for ((t, id), (now, _)) in &txn.wrote {
            if *t == table {
                match now {
                    Some(row) => drop(rows.insert(*id, copy(row))),
                    None => drop(rows.remove(id)),
                }
            }
        }
        rows
    }

    fn holder(&self, xid: u64, table: usize, id: u64) -> Option<u64> {
        self.running.iter().find(|(x, t)| **x != xid && !t.over() && t.wrote.contains_key(&(table, id))).map(|(x, _)| *x)
    }

    fn unique(&self, xid: u64, table: usize, own: Option<u64>, row: &[Value]) -> Outcome {
        for index in self.indexes[table].iter().filter(|index| index.unique) {
            let key = |row: &[Value]| -> Row { index.columns.iter().map(|c| lemma_row::copy_value(&row[*c])).collect() };
            let wanted = key(row);
            if wanted.iter().any(|v| matches!(v, Value::Null)) {
                continue;
            }
            let mut ids: BTreeSet<u64> = self.rows[table].keys().copied().collect();
            for txn in self.running.values().filter(|txn| !txn.over()) {
                ids.extend(txn.wrote.keys().filter(|(t, _)| *t == table).map(|(_, id)| *id));
            }
            for id in ids.into_iter().filter(|id| Some(*id) != own) {
                let committed = self.rows[table].get(&id).is_some_and(|row| same(&key(row), &wanted));
                let other = self.holder(xid, table, id);
                if let Some(other) = other {
                    let tried = &self.running[&other].wrote[&(table, id)].1;
                    if committed || tried.iter().any(|row| same(&key(row), &wanted)) {
                        return Outcome::Blocked(other);
                    }
                } else if let Some((now, _)) = self.running[&xid].wrote.get(&(table, id)) {
                    if now.as_ref().is_some_and(|row| same(&key(row), &wanted)) {
                        return Outcome::Duplicate;
                    }
                } else if committed {
                    return Outcome::Duplicate;
                }
            }
        }
        Outcome::Done
    }

    fn settle(&mut self, xid: u64, outcome: Outcome) -> Outcome {
        match outcome {
            Outcome::Blocked(holder) => {
                self.waits.insert(xid, holder);
                let mut at = holder;
                let mut steps = 0;
                while let Some(next) = self.waits.get(&at) {
                    at = *next;
                    steps += 1;
                    if at == xid {
                        self.fail(xid);
                        return Outcome::Deadlock;
                    }
                    if steps > 100 {
                        break;
                    }
                }
                outcome
            }
            Outcome::Conflict | Outcome::Duplicate => {
                self.fail(xid);
                outcome
            }
            _ => outcome,
        }
    }

    fn fail(&mut self, xid: u64) {
        let txn = self.running.get_mut(&xid).unwrap();
        txn.failed = true;
        if !txn.marked {
            txn.wrote.clear();
            txn.steps.clear();
        }
        self.waits.remove(&xid);
    }

    fn mark(&mut self, xid: u64) -> Option<u64> {
        let txn = self.running.get_mut(&xid).filter(|txn| !txn.failed)?;
        txn.marked = true;
        Some(txn.steps.len() as u64)
    }

    fn undo_to(&mut self, xid: u64, mark: u64) -> Outcome {
        let Some(txn) = self.running.get_mut(&xid).filter(|txn| !txn.over()) else {
            return Outcome::NoTransaction;
        };
        if !txn.marked || mark > txn.steps.len() as u64 {
            return Outcome::BadInput;
        }
        (txn.failed, txn.held) = (false, false);
        txn.wrote.clear();
        for step in std::mem::take(&mut txn.steps).into_iter().take(mark as usize) {
            match step {
                Step::Wrote(place, row) => txn.note(place, row),
                lock => txn.steps.push(lock),
            }
        }
        self.waits.retain(|waiter, holder| *waiter != xid && *holder != xid);
        Outcome::Done
    }

    /// `id` is `None` for an insert and `row` is `None` for a delete.
    fn write(&mut self, xid: u64, table: usize, id: Option<u64>, row: Option<Row>) -> Outcome {
        match self.running.get(&xid) {
            None => return Outcome::NoTransaction,
            Some(txn) if txn.failed => return Outcome::NoTransaction,
            Some(txn) if txn.held => return Outcome::BadInput,
            _ => {}
        }
        if table >= self.widths.len() {
            return Outcome::BadInput;
        }
        self.waits.remove(&xid);
        if row.as_ref().is_some_and(|row| row.len() != self.widths[table]) {
            return Outcome::BadInput;
        }
        let mut result = Outcome::Done;
        if let Some(id) = id {
            let txn = &self.running[&xid];
            if !self.view(txn, table).contains_key(&id) {
                return Outcome::Missing;
            }
            // A change that already committed decides, even if someone else is changing the row again.
            let own = txn.wrote.contains_key(&(table, id));
            if !own && txn.repeatable && self.changed.get(&(table, id)).is_some_and(|at| *at > txn.start) {
                return self.settle(xid, Outcome::Conflict);
            }
            if let Some(holder) = self.holder(xid, table, id) {
                return self.settle(xid, Outcome::Blocked(holder));
            }
            let old = self.view(&self.running[&xid], table).remove(&id).unwrap();
            let keeps = row.as_ref().is_some_and(|row| self.same_keys(table, &old, row));
            if let Some(holder) = self.take(xid, (table, id), if keeps { NoKeyUpdate } else { Update }) {
                return self.settle(xid, Outcome::Blocked(holder));
            }
        }
        if let Some(row) = &row {
            let verdict = self.unique(xid, table, id, row);
            if verdict != Outcome::Done {
                return self.settle(xid, verdict);
            }
        }
        let id = id.unwrap_or_else(|| {
            self.next[table] += 1;
            result = Outcome::Row(self.next[table]);
            self.next[table]
        });
        self.running.get_mut(&xid).unwrap().note((table, id), row);
        result
    }

    fn hold(&mut self, xid: u64, on: bool) -> Outcome {
        let now = self.rows.iter().map(copies).collect();
        match self.running.get_mut(&xid) {
            None => return Outcome::NoTransaction,
            Some(txn) if txn.failed => return Outcome::NoTransaction,
            Some(txn) if txn.repeatable => {}
            Some(txn) => {
                txn.held = on;
                txn.seen = now;
            }
        }
        Outcome::Done
    }

    fn end(&mut self, xid: u64, keep: bool) -> Outcome {
        let Some(txn) = self.running.remove(&xid) else {
            return Outcome::NoTransaction;
        };
        self.waits.remove(&xid);
        if !keep {
            return Outcome::Done;
        }
        if txn.failed {
            return Outcome::RolledBack;
        }
        self.commits += 1;
        for ((table, id), (now, _)) in txn.wrote {
            self.changed.insert((table, id), self.commits);
            match now {
                Some(row) => drop(self.rows[table].insert(id, row)),
                None => drop(self.rows[table].remove(&id)),
            }
        }
        Outcome::Done
    }
}

fn check_rows(got: Option<Vec<(u64, Row)>>, want: &Rows, what: &str) {
    let got = got.unwrap_or_else(|| panic!("{what}: no rows were given"));
    assert_eq!(got.len(), want.len(), "{what}: row count");
    for ((id, row), (want_id, want_row)) in got.iter().zip(want) {
        assert!(id == want_id && same(row, want_row), "{what}: row {id} for {want_id}");
    }
}

/// `get` for every id there is, and for a few that nobody sees.
fn check_get(db: &Db, xid: u64, table: usize, rows: &Rows) {
    for id in 0..rows.keys().last().map_or(0, |id| *id) + 3 {
        let got = db.get(xid, table, id);
        match (&got, rows.get(&id)) {
            (Some(row), Some(want)) => assert!(same(row, want), "get {id}"),
            (None, None) => {}
            _ => panic!("get {id} gives {}", if got.is_some() { "a row that isn't there" } else { "nothing" }),
        }
    }
}

fn check_index(db: &Db, model: &Model, xid: u64, table: usize, rows: &Rows, rng: &mut Rng) {
    for (i, index) in model.indexes[table].iter().enumerate() {
        let from_row = rows.values().nth(rng.below(rows.len() as u64 + 1) as usize);
        let key: Row = match from_row {
            Some(row) => index.columns.iter().map(|c| lemma_row::copy_value(&row[*c])).collect(),
            None => rng.row(index.columns.len()),
        };
        let hits: Rows = rows
            .iter()
            .filter(|(_, row)| {
                index.columns.iter().zip(&key).all(|(c, want)| !matches!(want, Value::Null) && text(&row[*c]) == text(want))
            })
            .map(|(id, row)| (*id, copy(row)))
            .collect();
        check_rows(db.index_scan(xid, table, i, &key), &hits, "index scan");
    }
}

fn some_condition(rng: &mut Rng, index: Option<&Unique>, columns: usize, depth: u64) -> Pred {
    // Half of the conditions say something of every column of an index, so that the plan can use it. That of the
    // last one is often a range.
    if let Some(index) = index.filter(|_| rng.below(2) == 0) {
        let last = index.columns.len() - 1;
        let pins = index.columns.iter().enumerate().map(|(i, c)| match rng.below(12) {
            0 => Pred::IsNull(*c),
            1..=6 if i == last => Pred::Compare(*c, 1 + rng.below(5) as u8, rng.value()),
            _ => Pred::Compare(*c, 0, rng.value()),
        });
        let all = pins.reduce(|a, b| Pred::And(Box::new(a), Box::new(b))).unwrap();
        return if depth == 0 { all } else { Pred::And(Box::new(some_condition(rng, None, columns, depth - 1)), Box::new(all)) };
    }
    let column = rng.below(columns as u64) as usize;
    match rng.below(if depth == 0 { 3 } else { 6 }) {
        0 => Pred::IsNull(column),
        1 | 2 => Pred::Compare(column, rng.below(6) as u8, rng.value()),
        3 => Pred::Or(Box::new(some_condition(rng, index, columns, 0)), Box::new(some_condition(rng, index, columns, depth - 1))),
        4 => Pred::Not(Box::new(some_condition(rng, index, columns, depth - 1))),
        _ => Pred::And(Box::new(some_condition(rng, index, columns, 0)), Box::new(some_condition(rng, index, columns, depth - 1))),
    }
}

/// A query has to give what filtering and sorting the whole table gives, whatever index it used.
fn check_queries(db: &Db, model: &Model, xid: u64, table: usize, rows: &Rows, rng: &mut Rng, plans: &mut [u64; 3]) {
    let columns = model.widths[table];
    for index in model.indexes[table].iter().map(Some).chain([None]) {
        let pred = some_condition(rng, index, columns, 2);
        let (column, desc, limit) = (rng.below(columns as u64) as usize, rng.below(2) == 0, rng.below(6) as usize);
        let kept: Vec<Row> = rows.iter().filter(|(_, row)| eval(&pred, row) == 1).map(|(_, row)| copy(row)).collect();
        let mut want = sort_by(kept, column, desc);
        want.truncate(limit);
        let got = plan::query(db, xid, table, &pred, column, desc, limit).unwrap();
        assert!(got.len() == want.len() && got.iter().zip(&want).all(|(a, b)| same(a, b)), "query");
        let want: Vec<(&u64, &Row)> = rows.iter().filter(|(_, row)| eval(&pred, row) == 1).collect();
        let got = plan::matching(db, xid, table, &pred).unwrap();
        assert!(got.len() == want.len() && got.iter().zip(want).all(|(a, b)| a.0 == *b.0 && same(&a.1, b.1)), "matching");
        let early = plan::stops_early(db, xid, table, &pred, column, desc, limit);
        plans[if early { 2 } else { usize::from(plan::uses_index(db, table, &pred).is_some()) }] += 1;
    }
}

/// Everything that is committed, read by a new transaction.
fn check_committed(db: &mut Db, rows: &[Rows], what: &str) {
    let xid = db.begin(true);
    for (table, want) in rows.iter().enumerate() {
        check_rows(db.scan(xid, table), want, what);
    }
    assert_eq!(db.abort(xid), Outcome::Done);
}

struct Counts {
    plans: [u64; 3],
    outcomes: BTreeMap<&'static str, u64>,
    undone: BTreeMap<&'static str, u64>,
    locked: BTreeMap<&'static str, u64>,
}

fn name(outcome: Outcome) -> &'static str {
    match outcome {
        Outcome::Done => "done",
        Outcome::Row(_) => "row",
        Outcome::Blocked(_) => "blocked",
        Outcome::Deadlock => "deadlock",
        Outcome::Conflict => "conflict",
        Outcome::Duplicate => "duplicate",
        Outcome::Missing => "missing",
        Outcome::NoTransaction => "no transaction",
        Outcome::RolledBack => "rolled back",
        Outcome::BadInput => "bad input",
    }
}

fn history(seed: u64, steps: usize, counts: &mut Counts) {
    let mut rng = Rng(seed * 2 + 1);
    let mut db = Db::new();
    let mut model = Model::default();
    let mut xids: Vec<u64> = Vec::new();
    let mut marks: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
    // The committed tables after each frame of the log, for the crash test.
    let mut frames: Vec<(usize, Vec<Rows>)> = vec![(0, Vec::new())];
    let Counts { plans, outcomes, undone, locked } = counts;
    let mut seen = |outcome: Outcome| *outcomes.entry(name(outcome)).or_default() += 1;
    for step in 0..steps {
        let what = format!("seed {seed} step {step}");
        if model.widths.is_empty() || (rng.below(60) == 0 && model.widths.len() < 3) {
            let width = 1 + rng.below(3) as usize;
            assert_eq!(db.create_table(width), Some(model.widths.len()), "{what}");
            model.widths.push(width);
            model.next.push(0);
            model.rows.push(Rows::new());
            model.indexes.push(Vec::new());
            for txn in model.running.values_mut() {
                txn.seen.push(Rows::new());
            }
            frames.push((db.log().len(), model.rows.iter().map(copies).collect()));
        }
        let table = rng.below(model.widths.len() as u64) as usize;
        let xid = if xids.is_empty() { 0 } else { xids[rng.below(xids.len() as u64) as usize] };
        // Every other seed has transactions fight over a few rows, which is how deadlocks come about.
        let hot = seed % 2 == 0;
        let id = 1 + rng.below(if hot { 3 } else { model.next[table].min(6) + 1 });
        let choice = if xids.is_empty() { rng.below(4) } else { rng.below(28) };
        let stopped = model.running.get(&xid).is_some_and(|txn| txn.failed && txn.marked);
        let choice = if stopped && rng.below(2) == 0 { 22 } else { choice };
        let fight = if rng.below(3) == 0 { 25 } else { 7 };
        match if hot && !stopped && xids.len() > 1 && rng.below(2) == 0 { fight } else { choice } {
            0..=2 if xids.len() < 4 => {
                let repeatable = rng.below(2) == 0;
                let xid = db.begin(repeatable);
                let seen = model.rows.iter().map(copies).collect();
                let start = model.commits;
                let txn = Txn::new(repeatable, start, seen);
                assert!(model.running.insert(xid, txn).is_none());
                xids.push(xid);
            }
            0..=6 => {
                let width = if rng.below(50) == 0 { 4 } else { model.widths[table] };
                let row = rng.row(width);
                let want = model.write(xid, table, None, Some(copy(&row)));
                assert_eq!(db.insert(xid, table, row), want, "{what}: insert");
                seen(want);
            }
            7..=10 => {
                let row = rng.row(model.widths[table]);
                let want = model.write(xid, table, Some(id), Some(copy(&row)));
                assert_eq!(db.update(xid, table, id, row), want, "{what}: update");
                seen(want);
            }
            11..=12 => {
                let want = model.write(xid, table, Some(id), None);
                assert_eq!(db.delete(xid, table, id), want, "{what}: delete");
                seen(want);
            }
            13..=15 => {
                let want = model.end(xid, true);
                assert_eq!(db.commit(xid), want, "{what}: commit");
                xids.retain(|x| *x != xid);
                seen(want);
            }
            16 => {
                assert_eq!(db.abort(xid), model.end(xid, false), "{what}: abort");
                xids.retain(|x| *x != xid);
            }
            17 => {
                let before = db.stored();
                assert_eq!(db.vacuum(), before - db.stored(), "seed {seed}, step {step}: vacuum's count");
            }
            18 if model.indexes[table].len() < 2 => {
                let column = rng.below(model.widths[table] as u64) as usize;
                let mut columns = vec![column];
                if rng.below(2) == 0 {
                    columns.push(0);
                }
                let unique = rng.below(2) == 0;
                let writer = model.running.iter().any(|(_, t)| !t.over() && t.wrote.keys().any(|k| k.0 == table));
                let got = db.create_index(table, columns.clone(), unique);
                if let Outcome::Blocked(holder) = got {
                    // A writer may hold the table without having changed a row.
                    assert!(model.running.get(&holder).is_some_and(|t| !t.over()), "{what}: index holder");
                } else {
                    assert!(!writer, "{what}: an index went past a writer");
                    let mut keys = BTreeSet::new();
                    let clash = model.rows[table].values().any(|row| {
                        let key: Vec<String> = columns.iter().map(|c| text(&row[*c])).collect();
                        !key.iter().any(|v| v == "null") && !keys.insert(key)
                    });
                    let want = if unique && clash { Outcome::Duplicate } else { Outcome::Done };
                    assert_eq!(got, want, "{what}: create index");
                    if got == Outcome::Done {
                        model.indexes[table].push(Unique { columns, unique });
                    }
                }
            }
            19 => {
                let on = rng.below(3) > 0;
                let logged = db.log().len();
                assert_eq!(db.hold(xid, on), model.hold(xid, on), "{what}: hold");
                assert_eq!(db.log().len(), logged, "{what}: hold is logged");
            }
            20 | 21 => {
                let want = model.mark(xid);
                assert_eq!(db.mark(xid), want, "{what}: mark");
                marks.entry(xid).or_default().extend(want);
            }
            22..=24 => {
                // Any mark that it made, or one that it never made
                let made = marks.get(&xid).map_or(&[][..], |marks| &marks[..]);
                let at = rng.below(made.len() as u64 + 1) as usize;
                let mark = made.get(at).copied().unwrap_or(rng.below(9));
                let failed = model.running[&xid].failed;
                let want = model.undo_to(xid, mark);
                assert_eq!(db.undo_to(xid, mark), want, "{what}: undo to {mark}");
                if want == Outcome::Done {
                    marks.entry(xid).or_default().retain(|other| *other <= mark);
                    *undone.entry(if failed { "undone after a failure" } else { "undone" }).or_default() += 1;
                }
            }
            25..=27 => {
                let (mode, wait) = (MODES[rng.below(4) as usize], rng.below(4) > 0);
                let before = (db.log().len(), db.stored());
                let want = model.lock(xid, table, id, mode, wait);
                assert_eq!(db.lock(xid, table, id, mode, wait), want, "{what}: lock {id} for {mode:?}");
                assert_eq!((db.log().len(), db.stored()), before, "{what}: a lock writes");
                *locked.entry(name(want)).or_default() += 1;
            }
            _ => {}
        }
        if db.log().len() > frames.last().unwrap().0 {
            frames.push((db.log().len(), model.rows.iter().map(copies).collect()));
        }
        for (xid, txn) in &model.running {
            for table in 0..model.widths.len() {
                if txn.failed {
                    assert!(db.scan(*xid, table).is_none() && db.get(*xid, table, id).is_none(), "{what}: a failed transaction reads");
                } else {
                    let rows = model.view(txn, table);
                    check_rows(db.scan(*xid, table), &rows, &format!("{what}: scan by {xid}"));
                    check_get(&db, *xid, table, &rows);
                    check_index(&db, &model, *xid, table, &rows, &mut rng);
                    check_queries(&db, &model, *xid, table, &rows, &mut rng, plans);
                }
            }
        }
    }
    // A crash at any byte leaves the state after some whole frame.
    for _ in 0..12 {
        let cut = rng.below(db.log().len() as u64 + 1) as usize;
        let (mut back, good) = Db::recover(&db.log()[..cut]);
        let (end, rows) = frames.iter().rev().find(|(end, _)| *end <= cut).unwrap();
        assert_eq!(good, *end, "seed {seed}: cut at {cut}");
        check_committed(&mut back, rows, &format!("seed {seed}: recovery at {cut}"));
    }
    for xid in xids {
        assert_eq!(db.abort(xid), model.end(xid, false));
    }
    // Nobody is left, so every row is free.
    let last = db.begin(false);
    for (table, rows) in model.rows.iter().enumerate() {
        for id in rows.keys() {
            assert_eq!(db.lock(last, table, *id, Update, false), Outcome::Done, "seed {seed}: a lock is left");
        }
    }
    assert_eq!(db.abort(last), Outcome::Done);
    db.vacuum();
    let live: usize = model.rows.iter().map(|rows| rows.len()).sum();
    assert_eq!(db.stored(), live, "seed {seed}: vacuum left dead versions");
    check_committed(&mut db, &model.rows, "after vacuum");
    // The recovered database goes on working, with its indexes and its row ids.
    let (mut back, _) = Db::recover(db.log());
    for txn in [db.begin(false), back.begin(false)] {
        assert!(txn > 0);
    }
    let (a, b) = (db.begin(true), back.begin(true));
    for _ in 0..30 {
        let table = rng.below(model.widths.len() as u64) as usize;
        let row = rng.row(model.widths[table]);
        let (left, right) = (db.insert(a, table, copy(&row)), back.insert(b, table, row));
        match (left, right) {
            (Outcome::Row(x), Outcome::Row(y)) => assert!(y <= x, "seed {seed}: ids only skip"),
            _ => assert_eq!(left, right, "seed {seed}: after recovery"),
        }
        if left == Outcome::Duplicate {
            break;
        }
    }
}

#[test]
fn random_histories_match_the_model() {
    let mut counts = Counts { plans: [0; 3], outcomes: BTreeMap::new(), undone: BTreeMap::new(), locked: BTreeMap::new() };
    for seed in 1..=3000 {
        history(seed, 120, &mut counts);
    }
    println!("{:?} {:?} {:?}", counts.outcomes, counts.undone, counts.locked);
    for kind in ["blocked", "deadlock", "conflict", "missing", "done", "bad input"] {
        assert!(counts.locked.get(kind).copied().unwrap_or(0) > 30, "too few locks that are {kind}");
    }
    assert!(counts.undone.len() == 2 && counts.undone.values().all(|n| *n > 300), "too few of a kind: {:?}", counts.undone);
    assert!(counts.plans.iter().all(|n| *n > 1000), "too few of a plan: {:?}", counts.plans);
    for kind in ["blocked", "deadlock", "conflict", "duplicate", "missing", "rolled back", "row", "done", "bad input"] {
        assert!(counts.outcomes.get(kind).copied().unwrap_or(0) > 100, "too few cases of {kind}");
    }
}

/// Larger tables than the histories have, so that the start of an index isn't always enough.
#[test]
fn an_early_stop_gives_what_sorting_gives() {
    // How often it sorts, how often it stops early in a rising order, and how often in a falling one.
    let (mut rng, mut ways) = (Rng(77), [0; 3]);
    for _ in 0..60 {
        let mut db = Db::new();
        let table = db.create_table(2).unwrap();
        assert_eq!(db.create_index(table, vec![1, 0], false), Outcome::Done);
        assert_eq!(db.create_index(table, vec![0], false), Outcome::Done);
        let (spread, others) = ([4, 60, 5000][rng.below(3) as usize], [3, 100][rng.below(2) as usize]);
        let mut row = |rng: &mut Rng| -> Row {
            let first = if rng.below(9) == 0 { Value::Null } else { Value::Int(rng.below(spread) as i64) };
            vec![first, Value::Int(rng.below(others) as i64)]
        };
        let old = db.begin(true);
        let writer = db.begin(false);
        for _ in 0..300 {
            let fresh = row(&mut rng);
            assert!(matches!(db.insert(writer, table, fresh), Outcome::Row(_)));
        }
        for _ in 0..200 {
            let (id, fresh) = (1 + rng.below(300), row(&mut rng));
            let _ = if rng.below(4) == 0 { db.delete(writer, table, id) } else { db.update(writer, table, id, fresh) };
        }
        let xid = db.begin(true);
        for (reader, commits) in [(writer, true), (xid, false), (old, false)] {
            let rows: Vec<Row> = db.scan(reader, table).unwrap().into_iter().map(|(_, row)| row).collect();
            for _ in 0..16 {
                // A value or a range of the other column, a range of this one, or both.
                let other = match rng.below(3) {
                    0 => Pred::Compare(1, 0, Value::Int(rng.below(others) as i64)),
                    _ => Pred::Compare(1, 2 + rng.below(4) as u8, Value::Int([1, 10, 50, 99][rng.below(4) as usize])),
                };
                let own = Pred::Compare(0, 1 + rng.below(5) as u8, Value::Int(rng.below(spread) as i64));
                let pred = match rng.below(4) {
                    0 | 1 => other,
                    2 => own,
                    _ => Pred::And(Box::new(own), Box::new(other)),
                };
                let most = [6, 24][rng.below(2) as usize];
                let (desc, limit) = (rng.below(2) == 0, rng.below(most) as usize);
                let mut want = sort_by(rows.iter().filter(|row| eval(&pred, row) == 1).map(|row| copy(row)).collect(), 0, desc);
                want.truncate(limit);
                let got = plan::query(&db, reader, table, &pred, 0, desc, limit).unwrap();
                assert!(got.len() == want.len() && got.iter().zip(&want).all(|(a, b)| same(a, b)));
                let early = plan::stops_early(&db, reader, table, &pred, 0, desc, limit);
                ways[if early { 1 + usize::from(desc) } else { 0 }] += 1;
            }
            if commits {
                assert_eq!(db.commit(reader), Outcome::Done);
            }
        }
    }
    println!("{ways:?}");
    assert!(ways.iter().all(|n| *n > 200), "too few of a kind: {ways:?}");
}

fn not_null(column: usize) -> Pred {
    Pred::Not(Box::new(Pred::IsNull(column)))
}

/// A condition on one column, and one that is true of just the rows between the bounds that it gives an index.
fn on_column(rng: &mut Rng, column: usize, values: u64) -> (Pred, Pred) {
    let value = if rng.below(12) == 0 { Value::Null } else { Value::Int(rng.below(values + 2) as i64 - 1) };
    match rng.below(8) {
        0 => (Pred::IsNull(column), Pred::IsNull(column)),
        1 => (not_null(column), not_null(column)),
        // Of `<>` an index knows only that it isn't true of a NULL.
        2 if !matches!(value, Value::Null) => (Pred::Compare(column, 1, value), not_null(column)),
        3 => (Pred::Compare(column, 0, lemma_row::copy_value(&value)), Pred::Compare(column, 0, value)),
        _ => {
            let op = 2 + rng.below(4) as u8;
            (Pred::Compare(column, op, lemma_row::copy_value(&value)), Pred::Compare(column, op, value))
        }
    }
}

/// Whether one value is all that a condition leaves of its column.
fn pins(pred: &Pred) -> bool {
    matches!(pred, Pred::IsNull(_)) || matches!(pred, Pred::Compare(_, 0, value) if !matches!(value, Value::Null))
}

/// Each row has one version here, so an index has one entry for it. The entries that a query reads have to be
/// just the ones that the condition leaves, however it is written.
#[test]
fn an_index_is_read_only_where_the_condition_can_be_true() {
    // How often it takes the first index, the second, and neither.
    let (mut rng, mut kinds) = (Rng(5), [0; 3]);
    for _ in 0..40 {
        let mut db = Db::new();
        let table = db.create_table(4).unwrap();
        let indexes = [vec![0, 1], vec![2]];
        for columns in &indexes {
            assert_eq!(db.create_index(table, columns.clone(), false), Outcome::Done);
        }
        let values = [4, 12, 30, 1000];
        let xid = db.begin(false);
        let mut rows: Vec<Row> = Vec::new();
        for _ in 0..640 {
            let row: Row = values.iter().map(|n| if rng.below(5) == 0 { Value::Null } else { Value::Int(rng.below(*n) as i64) }).collect();
            assert!(matches!(db.insert(xid, table, copy(&row)), Outcome::Row(_)));
            rows.push(row);
        }
        for _ in 0..100 {
            // Up to two conditions on each column. One that has a value pinned has no other.
            let mut parts: Vec<Vec<(Pred, Pred)>> = Vec::new();
            for column in 0..3 {
                let count = rng.below(3);
                let mut own: Vec<_> = (0..count).map(|_| on_column(&mut rng, column, values[column])).collect();
                if let Some(at) = own.iter().position(|(pred, _)| pins(pred)) {
                    own = vec![own.swap_remove(at)];
                }
                parts.push(own);
            }
            // How many rows are between the bounds of each index. A column counts if all before it are pinned.
            let (mut fewer, mut best, mut reads) = (640 / 32 + 64, None, 0);
            for (i, columns) in indexes.iter().enumerate() {
                let free = columns.iter().position(|c| !parts[*c].first().is_some_and(|(pred, _)| pins(pred)));
                let used = &columns[..free.map_or(columns.len(), |at| at + 1)];
                if used.iter().all(|c| parts[*c].is_empty()) {
                    continue;
                }
                let between = |row: &&Row| used.iter().all(|c| parts[*c].iter().all(|(_, it)| eval(it, row) == 1));
                let count = rows.iter().filter(between).count();
                reads += count.min(fewer);
                if count < fewer {
                    (fewer, best) = (count, Some(i));
                }
            }
            reads += if best.is_some() { fewer } else { rows.len() };
            let mut all: Vec<Pred> = parts.into_iter().flatten().map(|(pred, _)| pred).collect();
            all.push(Pred::Compare(3, 5, Value::Int(rng.below(400) as i64)));
            while all.len() > 1 {
                let a = all.swap_remove(rng.below(all.len() as u64) as usize);
                let b = all.swap_remove(rng.below(all.len() as u64) as usize);
                all.push(Pred::And(Box::new(a), Box::new(b)));
            }
            let (pred, desc, limit) = (&all[0], rng.below(2) == 0, rng.below(50) as usize);
            let mut want = sort_by(rows.iter().filter(|row| eval(pred, row) == 1).map(|row| copy(row)).collect(), 3, desc);
            want.truncate(limit);
            let (got, counted) = plan::query_counted(&db, xid, table, pred, 3, desc, limit);
            let got = got.unwrap();
            assert!(got.len() == want.len() && got.iter().zip(&want).all(|(a, b)| same(a, b)));
            assert_eq!((plan::uses_index(&db, table, pred), counted), (best, reads));
            kinds[best.unwrap_or(2)] += 1;
        }
    }
    println!("{kinds:?}");
    assert!(kinds.iter().all(|n| *n > 200), "too few of a kind: {kinds:?}");
}

/// How much a query reads that wants the first rows of an order. A try takes 8 entries more than LIMIT, as many
/// at most from each index that the condition narrows, and then looks at the rows.
/// Both indexes have the order. The one on two columns is better where the condition fixes the first, whichever was
/// made first.
#[test]
fn an_early_stop_reads_little_and_gives_up_soon() {
    early_stops([vec![1, 0], vec![0]]);
    early_stops([vec![0], vec![1, 0]]);
}

fn early_stops(indexes: [Vec<usize>; 2]) {
    let mut db = Db::new();
    let table = db.create_table(3).unwrap();
    for columns in indexes {
        assert_eq!(db.create_index(table, columns, false), Outcome::Done);
    }
    let xid = db.begin(false);
    for i in 0..12_800 {
        let row = vec![Value::Int(i), Value::Int(i % 4), Value::Int(i % 100)];
        assert!(matches!(db.insert(xid, table, row), Outcome::Row(_)));
    }
    let on = |column, op, value| Pred::Compare(column, op, Value::Int(value));
    let and = |a, b| Pred::And(Box::new(a), Box::new(b));
    for (what, pred, desc, limit, early, reads) in [
        ("the first of all", on(2, 5, 0), false, 20, true, 28 * 2),
        // The first of its entries could have others before it with the same key, so it isn't looked at.
        ("the last of all", on(2, 5, 0), true, 20, true, 28 * 2 - 1),
        ("the first after one", on(0, 4, 6000), false, 20, true, 28 * 3),
        ("the last before one", on(0, 2, 6000), true, 20, true, 28 * 3 - 1),
        ("the first of one kind", on(1, 0, 3), false, 20, true, 28 * 3),
        ("the last of one kind", on(1, 0, 3), true, 20, true, 28 * 3 - 1),
        ("the first of one kind after one", and(on(1, 0, 3), on(0, 5, 6000)), false, 20, true, 28 * 4),
        ("a second try", on(2, 5, 50), false, 20, true, (28 + 112) * 2),
        ("a third try", and(on(2, 4, 97), on(0, 5, 0)), false, 1, true, (9 + 36 + 144) * 3),
        // So few are left that their ids are enough.
        ("few rows", and(on(0, 5, 6000), on(0, 2, 6010)), false, 20, false, 10 + 10),
        // 12800 / 128 + 64 is 164, so a try of 448 is too much.
        ("no row", on(2, 5, 100), false, 20, false, (28 + 112) * 2 + 12_800),
        ("no row from the end", on(2, 5, 100), true, 20, false, (28 + 112) * 2 - 2 + 12_800),
        ("a limit that isn't worth a try", on(2, 5, 0), false, 156, false, 12_800),
    ] {
        let rows = db.scan(xid, table).unwrap().into_iter().map(|(_, row)| row);
        let mut want = sort_by(rows.filter(|row| eval(&pred, row) == 1).collect(), 0, desc);
        want.truncate(limit);
        let (got, counted) = plan::query_counted(&db, xid, table, &pred, 0, desc, limit);
        let got = got.unwrap();
        assert!(got.len() == want.len() && got.iter().zip(&want).all(|(a, b)| same(a, b)), "{what}");
        assert_eq!((plan::stops_early(&db, xid, table, &pred, 0, desc, limit), counted), (early, reads), "{what}");
    }
}

fn int(value: i64) -> Row {
    vec![Value::Int(value)]
}

#[test]
fn lost_updates_are_refused() {
    let mut db = Db::new();
    db.create_table(1).unwrap();
    let setup = db.begin(true);
    assert_eq!(db.insert(setup, 0, int(100)), Outcome::Row(1));
    assert_eq!(db.commit(setup), Outcome::Done);
    let (a, b) = (db.begin(true), db.begin(true));
    assert_eq!(db.update(a, 0, 1, int(110)), Outcome::Done);
    assert_eq!(db.update(b, 0, 1, int(120)), Outcome::Blocked(a));
    assert_eq!(db.commit(a), Outcome::Done);
    assert_eq!(db.update(b, 0, 1, int(120)), Outcome::Conflict);
    assert_eq!(db.commit(b), Outcome::RolledBack);
}

#[test]
fn two_rows_in_opposite_order_deadlock() {
    let mut db = Db::new();
    db.create_table(1).unwrap();
    let setup = db.begin(false);
    db.insert(setup, 0, int(1));
    db.insert(setup, 0, int(2));
    db.commit(setup);
    let (a, b) = (db.begin(false), db.begin(false));
    assert_eq!(db.update(a, 0, 1, int(10)), Outcome::Done);
    assert_eq!(db.update(b, 0, 2, int(20)), Outcome::Done);
    assert_eq!(db.update(a, 0, 2, int(11)), Outcome::Blocked(b));
    assert_eq!(db.update(b, 0, 1, int(21)), Outcome::Deadlock);
    assert_eq!(db.update(a, 0, 2, int(11)), Outcome::Done);
    assert_eq!(db.commit(a), Outcome::Done);
}

#[test]
fn write_skew_is_allowed_as_in_repeatable_read() {
    let mut db = Db::new();
    db.create_table(1).unwrap();
    let setup = db.begin(true);
    db.insert(setup, 0, int(1));
    db.insert(setup, 0, int(1));
    db.commit(setup);
    let (a, b) = (db.begin(true), db.begin(true));
    assert_eq!(db.update(a, 0, 1, int(0)), Outcome::Done);
    assert_eq!(db.update(b, 0, 2, int(0)), Outcome::Done);
    assert_eq!((db.commit(a), db.commit(b)), (Outcome::Done, Outcome::Done));
}

/// The number in the only row of table 0
fn only(db: &Db, xid: u64) -> i64 {
    match &db.scan(xid, 0).unwrap()[..] {
        [(1, row)] => match row[..] {
            [Value::Int(n)] => n,
            _ => panic!("another row"),
        },
        rows => panic!("{} rows", rows.len()),
    }
}

/// Changes the only row in transactions of their own.
fn change(db: &mut Db, values: std::ops::Range<i64>) {
    for value in values {
        let xid = db.begin(false);
        assert_eq!(db.update(xid, 0, 1, int(value)), Outcome::Done);
        assert_eq!(db.commit(xid), Outcome::Done);
    }
}

fn one_row() -> Db {
    let mut db = Db::new();
    db.create_table(1).unwrap();
    let setup = db.begin(false);
    assert_eq!(db.insert(setup, 0, int(0)), Outcome::Row(1));
    assert_eq!(db.commit(setup), Outcome::Done);
    db
}

#[test]
fn a_held_snapshot_stays_until_it_is_let_go() {
    let mut db = one_row();
    let xid = db.begin(false);
    assert_eq!(db.hold(xid + 1, true), Outcome::NoTransaction);
    change(&mut db, 1..2);
    assert_eq!(db.hold(xid, true), Outcome::Done);
    change(&mut db, 2..4);
    assert_eq!(only(&db, xid), 1);
    // A write while holding is refused, and the transaction goes on.
    let writes = [db.insert(xid, 0, int(9)), db.update(xid, 0, 1, int(9)), db.delete(xid, 0, 1)];
    assert_eq!(writes, [Outcome::BadInput; 3]);
    assert_eq!(db.hold(xid, true), Outcome::Done);
    assert_eq!(only(&db, xid), 3);
    assert_eq!(db.hold(xid, false), Outcome::Done);
    change(&mut db, 4..5);
    assert_eq!(only(&db, xid), 4);
    // Its own change is there while it holds.
    assert_eq!(db.update(xid, 0, 1, int(50)), Outcome::Done);
    assert_eq!(db.hold(xid, true), Outcome::Done);
    assert_eq!(only(&db, xid), 50);
    assert_eq!(db.commit(xid), Outcome::Done);
    let (old, _) = (db.begin(true), change(&mut db, 51..52));
    assert_eq!((db.hold(old, true), db.hold(old, false)), (Outcome::Done, Outcome::Done));
    assert_eq!(only(&db, old), 50);
}

#[test]
fn vacuum_keeps_what_a_held_snapshot_sees_and_no_more() {
    let mut db = one_row();
    // An idle transaction holds nothing back, though it is older than every change ..
    let idle = db.begin(false);
    change(&mut db, 1..11);
    assert_eq!((db.vacuum(), db.stored()), (10, 1));
    // .. and not through the snapshot of another one either, which has it as running.
    change(&mut db, 11..21);
    let reader = db.begin(false);
    assert_eq!(db.hold(reader, true), Outcome::Done);
    assert_eq!((db.vacuum(), db.stored()), (10, 1));
    let old = db.begin(true);
    change(&mut db, 21..23);
    assert_eq!((db.vacuum(), db.stored()), (0, 3));
    assert_eq!((only(&db, reader), only(&db, old), only(&db, idle)), (20, 20, 22));
    assert_eq!(db.commit(old), Outcome::Done);
    assert_eq!((db.vacuum(), only(&db, reader)), (0, 20));
    assert_eq!(db.hold(reader, false), Outcome::Done);
    assert_eq!((db.vacuum(), only(&db, reader)), (2, 22));
    // A change that was under way when the snapshot was taken, and has committed since.
    let writer = db.begin(false);
    assert_eq!(db.update(writer, 0, 1, int(23)), Outcome::Done);
    let later = db.begin(false);
    assert_eq!(db.hold(later, true), Outcome::Done);
    assert_eq!(db.commit(writer), Outcome::Done);
    assert_eq!((db.vacuum(), only(&db, later), only(&db, idle)), (0, 22, 23));
    assert_eq!(db.abort(later), Outcome::Done);
    assert_eq!((db.vacuum(), db.stored()), (1, 1));
}

/// Two committed rows with the numbers 1 and 2, and a unique index
fn two_rows() -> Db {
    let mut db = Db::new();
    db.create_table(1).unwrap();
    assert_eq!(db.create_index(0, vec![0], true), Outcome::Done);
    let setup = db.begin(false);
    assert_eq!((db.insert(setup, 0, int(1)), db.insert(setup, 0, int(2))), (Outcome::Row(1), Outcome::Row(2)));
    assert_eq!(db.commit(setup), Outcome::Done);
    db
}

/// All rows of table 0, as `id:number`
fn all(db: &Db, xid: u64) -> String {
    let rows = db.scan(xid, 0).unwrap();
    rows.iter().map(|(id, row)| format!("{id}:{}", text(&row[0]))).collect::<Vec<_>>().join(" ")
}

#[test]
fn undo_goes_back_to_each_mark() {
    let mut db = two_rows();
    let xid = db.begin(true);
    assert_eq!(db.undo_to(xid, 0), Outcome::BadInput);
    assert_eq!(db.update(xid, 0, 1, int(10)), Outcome::Done);
    let first = db.mark(xid).unwrap();
    assert_eq!(db.update(xid, 0, 1, int(11)), Outcome::Done);
    assert_eq!(db.delete(xid, 0, 2), Outcome::Done);
    assert_eq!(db.insert(xid, 0, int(2)), Outcome::Row(3));
    let (second, stored) = (db.mark(xid).unwrap(), db.stored());
    assert_eq!(db.update(xid, 0, 3, int(12)), Outcome::Done);
    assert_eq!(db.delete(xid, 0, 1), Outcome::Done);
    assert_eq!(db.insert(xid, 0, int(11)), Outcome::Row(4));
    assert_eq!(all(&db, xid), "3:12 4:11");
    for _ in 0..2 {
        assert_eq!(db.undo_to(xid, second), Outcome::Done);
        assert_eq!((all(&db, xid), db.stored()), ("1:11 3:2".into(), stored));
        assert_eq!(db.delete(xid, 0, 3), Outcome::Done);
    }
    // The key 2 goes from row 3 back to row 2.
    assert_eq!(db.undo_to(xid, first), Outcome::Done);
    assert_eq!(all(&db, xid), "1:10 2:2");
    assert_eq!(db.undo_to(xid, second), Outcome::BadInput);
    let other = db.begin(false);
    assert_eq!(db.insert(other, 0, int(11)), Outcome::Row(5));
    assert_eq!(db.insert(other, 0, int(2)), Outcome::Duplicate);
    assert_eq!(db.commit(xid), Outcome::Done);
    assert_eq!((db.mark(xid), db.undo_to(xid, first)), (None, Outcome::NoTransaction));
    let mut back = Db::recover(db.log()).0;
    let (now, then) = (db.begin(false), back.begin(false));
    assert_eq!((all(&db, now), all(&back, then)), ("1:10 2:2".into(), "1:10 2:2".into()));
    db.vacuum();
    assert_eq!(db.stored(), 2);
}

#[test]
fn a_deadlock_after_a_mark_can_be_tried_again() {
    let mut db = two_rows();
    let (a, b) = (db.begin(false), db.begin(false));
    assert_eq!(db.insert(b, 0, int(7)), Outcome::Row(3));
    let mark = db.mark(b).unwrap();
    assert_eq!(db.update(a, 0, 1, int(10)), Outcome::Done);
    assert_eq!(db.update(b, 0, 2, int(20)), Outcome::Done);
    assert_eq!(db.update(a, 0, 2, int(11)), Outcome::Blocked(b));
    assert_eq!(db.update(b, 0, 1, int(21)), Outcome::Deadlock);
    // It is stopped, and its rows are not free yet.
    assert!(db.scan(b, 0).is_none() && db.mark(b).is_none());
    assert_eq!((db.insert(b, 0, int(8)), db.hold(b, true)), (Outcome::NoTransaction, Outcome::NoTransaction));
    assert_eq!(db.update(a, 0, 2, int(11)), Outcome::Blocked(b));
    assert_eq!(db.undo_to(b, mark), Outcome::Done);
    // The wait of `a` was for what is gone, so this is a wait and no deadlock.
    assert_eq!(db.update(b, 0, 1, int(21)), Outcome::Blocked(a));
    assert_eq!(db.update(a, 0, 2, int(11)), Outcome::Done);
    assert_eq!(db.commit(a), Outcome::Done);
    assert_eq!(db.update(b, 0, 1, int(21)), Outcome::Done);
    assert_eq!(all(&db, b), "1:21 2:11 3:7");
    assert_eq!(db.commit(b), Outcome::Done);
}

#[test]
fn a_stopped_transaction_is_still_running_for_others() {
    let mut db = two_rows();
    let xid = db.begin(true);
    let mark = db.mark(xid).unwrap();
    assert_eq!(db.update(xid, 0, 1, int(2)), Outcome::Duplicate);
    // A snapshot from now must not see what it commits later, and vacuum must keep what it sees.
    let reader = db.begin(true);
    let writer = db.begin(false);
    assert_eq!(db.update(writer, 0, 2, int(3)), Outcome::Done);
    assert_eq!(db.commit(writer), Outcome::Done);
    db.vacuum();
    assert_eq!(db.undo_to(xid, mark), Outcome::Done);
    assert_eq!(all(&db, xid), "1:1 2:2");
    assert_eq!(db.update(xid, 0, 1, int(9)), Outcome::Done);
    assert_eq!(db.commit(xid), Outcome::Done);
    assert_eq!(all(&db, reader), "1:1 2:2");
    // Without `undo_to` it can only end, and then nothing of it is left.
    for commits in [true, false] {
        let xid = db.begin(false);
        assert_eq!(db.insert(xid, 0, int(5)), Outcome::Row(if commits { 3 } else { 4 }));
        db.mark(xid).unwrap();
        assert_eq!(db.insert(xid, 0, int(5)), Outcome::Duplicate);
        let logged = db.log().len();
        let end = if commits { db.commit(xid) } else { db.abort(xid) };
        assert_eq!((end, db.log().len()), (if commits { Outcome::RolledBack } else { Outcome::Done }, logged));
        let after = db.begin(false);
        assert_eq!(all(&db, after), "1:9 2:3");
        assert_eq!(db.update(after, 0, 1, int(5)), Outcome::Done);
        assert_eq!(db.abort(after), Outcome::Done);
    }
}

#[test]
fn undo_lets_a_held_snapshot_go() {
    let mut db = one_row();
    let xid = db.begin(false);
    let mark = db.mark(xid).unwrap();
    assert_eq!(db.hold(xid, true), Outcome::Done);
    change(&mut db, 1..2);
    assert_eq!(only(&db, xid), 0);
    assert_eq!(db.undo_to(xid, mark), Outcome::Done);
    assert_eq!(only(&db, xid), 1);
    assert_eq!(db.update(xid, 0, 1, int(2)), Outcome::Done);
}

/// One move of two transactions, the first REPEATABLE READ and the second READ COMMITTED.
/// Two rows (1, 10) and (2, 20). The first column has a unique index.
fn parents() -> Db {
    let mut db = Db::new();
    db.create_table(2);
    assert_eq!(db.create_index(0, vec![0], true), Outcome::Done);
    let first = db.begin(false);
    for i in 1..=2 {
        assert_eq!(db.insert(first, 0, vec![Value::Int(i), Value::Int(10 * i)]), Outcome::Row(i as u64));
    }
    assert_eq!(db.commit(first), Outcome::Done);
    db
}

fn pair(key: i64, value: i64) -> Row {
    vec![Value::Int(key), Value::Int(value)]
}

#[test]
fn row_locks_conflict_as_the_manual_says() {
    for held in MODES {
        for wanted in MODES {
            let mut db = parents();
            let (a, b) = (db.begin(false), db.begin(false));
            assert_eq!(db.lock(a, 0, 1, held, true), Outcome::Done);
            let want = if conflicts(held, wanted) { Outcome::Blocked(a) } else { Outcome::Done };
            assert_eq!(db.lock(b, 0, 1, wanted, true), want, "{wanted:?} while {held:?} is held");
            assert_eq!(db.lock(b, 0, 2, wanted, true), Outcome::Done, "another row");
            assert_eq!(db.commit(a), Outcome::Done);
            assert_eq!(db.lock(b, 0, 1, wanted, true), Outcome::Done, "after the holder's end");
        }
    }
}

#[test]
fn a_mere_lock_leaves_nothing_behind() {
    let mut db = parents();
    let (log, stored) = (db.log().len(), db.stored());
    let (old, locker) = (db.begin(true), db.begin(false));
    assert_eq!(db.lock(locker, 0, 1, Update, true), Outcome::Done);
    // Reading, and a row with the same key as the locked one, don't look at locks.
    assert_eq!(all(&db, old), "1:1 2:2");
    let other = db.begin(false);
    assert_eq!(db.insert(other, 0, pair(1, 0)), Outcome::Duplicate);
    assert_eq!(db.create_index(0, vec![1], false), Outcome::Done);
    assert_eq!(db.update(old, 0, 1, pair(1, 11)), Outcome::Blocked(locker));
    let indexed = db.log().len();
    assert!(indexed > log, "the index is logged");
    assert_eq!(db.commit(locker), Outcome::Done);
    assert_eq!((db.log().len(), db.stored()), (indexed, stored));
    // The snapshot is older than the lock, and still the row can be changed.
    assert_eq!(db.update(old, 0, 1, pair(1, 11)), Outcome::Done);
    assert_eq!(db.commit(old), Outcome::Done);
}

#[test]
fn a_child_does_not_mind_a_change_beside_the_key() {
    let mut db = parents();
    let (parent, child, early) = (db.begin(false), db.begin(false), db.begin(true));
    assert_eq!(db.update(parent, 0, 1, pair(1, 11)), Outcome::Done);
    assert_eq!(db.lock(child, 0, 1, KeyShare, true), Outcome::Done);
    assert_eq!(db.lock(child, 0, 1, Share, false), Outcome::Blocked(parent));
    // Now the key has to stay.
    assert_eq!(db.update(parent, 0, 1, pair(1, 12)), Outcome::Done);
    assert_eq!(db.update(parent, 0, 1, pair(3, 12)), Outcome::Blocked(child));
    assert_eq!(db.delete(parent, 0, 1), Outcome::Blocked(child));
    assert_eq!(db.commit(parent), Outcome::Done);
    // It has changed since this snapshot, but its key hasn't.
    assert_eq!(db.lock(early, 0, 1, KeyShare, true), Outcome::Done);
    assert_eq!(db.commit(child), Outcome::Done);
    assert_eq!(db.lock(early, 0, 1, NoKeyUpdate, true), Outcome::Conflict);
}

#[test]
fn the_key_of_every_unique_index_counts() {
    let mut db = parents();
    assert_eq!(db.create_index(0, vec![1], true), Outcome::Done);
    let (child, parent) = (db.begin(false), db.begin(false));
    assert_eq!(db.lock(child, 0, 1, KeyShare, true), Outcome::Done);
    assert_eq!(db.update(parent, 0, 1, pair(1, 10)), Outcome::Done);
    assert_eq!(db.update(parent, 0, 1, pair(1, 11)), Outcome::Blocked(child));
}

#[test]
fn a_child_loses_a_parent_whose_key_has_gone() {
    for deletes in [false, true] {
        let mut db = parents();
        let (parent, child, early) = (db.begin(false), db.begin(false), db.begin(true));
        let gone = if deletes { db.delete(parent, 0, 1) } else { db.update(parent, 0, 1, pair(3, 10)) };
        assert_eq!(gone, Outcome::Done);
        assert_eq!(db.lock(child, 0, 1, KeyShare, true), Outcome::Blocked(parent));
        assert_eq!(db.commit(parent), Outcome::Done);
        let now = if deletes { Outcome::Missing } else { Outcome::Done };
        assert_eq!(db.lock(child, 0, 1, KeyShare, true), now, "it reads again and sees the new key");
        assert_eq!(db.lock(early, 0, 1, KeyShare, true), Outcome::Conflict);
    }
}

#[test]
fn undo_frees_the_rows_locked_since_the_mark() {
    let mut db = parents();
    let (a, b) = (db.begin(false), db.begin(false));
    assert_eq!(db.lock(a, 0, 1, Share, true), Outcome::Done);
    let mark = db.mark(a).unwrap();
    assert_eq!(db.lock(a, 0, 1, Share, true), Outcome::Done, "it has this one already");
    assert_eq!(db.mark(a), Some(mark), "so nothing is new");
    assert_eq!(db.lock(a, 0, 1, Update, true), Outcome::Done);
    assert_eq!(db.lock(a, 0, 2, Update, true), Outcome::Done);
    assert_eq!(db.lock(b, 0, 1, Share, false), Outcome::Blocked(a));
    assert_eq!(db.undo_to(a, mark), Outcome::Done);
    // The older lock on row 1 is still there.
    assert_eq!(db.lock(b, 0, 1, Share, false), Outcome::Done);
    assert_eq!(db.lock(b, 0, 1, Update, false), Outcome::Blocked(a));
    assert_eq!(db.lock(b, 0, 2, Update, false), Outcome::Done);
}

#[test]
fn an_answer_without_a_wait_makes_no_deadlock() {
    for wait in [false, true] {
        let mut db = parents();
        let (a, b) = (db.begin(false), db.begin(false));
        assert_eq!(db.lock(a, 0, 1, Update, true), Outcome::Done);
        assert_eq!(db.lock(b, 0, 2, Update, true), Outcome::Done);
        assert_eq!(db.lock(a, 0, 2, Update, wait), Outcome::Blocked(b));
        let last = if wait { Outcome::Deadlock } else { Outcome::Blocked(a) };
        assert_eq!(db.lock(b, 0, 1, Update, true), last);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Move {
    Begin(usize),
    Insert(usize, i64),
    Update(usize, u64, i64),
    Delete(usize, u64),
    Mark(usize),
    Undo(usize),
    Commit(usize),
    Abort(usize),
    Index,
    Vacuum,
    Restart,
}

/// Plays the moves on a table with one row of key 1. Says whether the last one could change anything.
fn play(indexed: bool, moves: &[Move]) -> (Db, bool) {
    let mut db = Db::new();
    db.create_table(1);
    let first = db.begin(true);
    db.insert(first, 0, int(1));
    db.commit(first);
    let mut is_indexed = indexed && db.create_index(0, vec![0], true) == Outcome::Done;
    let mut xids: [Option<u64>; 2] = [None; 2];
    let mut marks: [Option<u64>; 2] = [None; 2];
    let mut changed = true;
    for step in moves {
        let mut on = |slot: usize, db: &mut Db| *xids[slot].get_or_insert_with(|| db.begin(slot == 0));
        let outcome = match *step {
            Move::Begin(t) => {
                changed = xids[t].is_none();
                xids[t].get_or_insert_with(|| db.begin(t == 0));
                continue;
            }
            Move::Insert(t, key) => { let xid = on(t, &mut db); db.insert(xid, 0, int(key)) }
            Move::Update(t, id, key) => { let xid = on(t, &mut db); db.update(xid, 0, id, int(key)) }
            Move::Delete(t, id) => { let xid = on(t, &mut db); db.delete(xid, 0, id) }
            Move::Mark(t) => {
                let xid = on(t, &mut db);
                marks[t] = db.mark(xid);
                if marks[t].is_some() { Outcome::Done } else { Outcome::Missing }
            }
            Move::Undo(t) => match (xids[t], marks[t]) {
                (Some(xid), Some(mark)) => db.undo_to(xid, mark),
                _ => Outcome::Missing,
            },
            Move::Commit(t) | Move::Abort(t) => match xids[t].take() {
                Some(xid) if matches!(step, Move::Commit(_)) => db.commit(xid),
                Some(xid) => db.abort(xid),
                None => Outcome::Missing,
            },
            Move::Index if is_indexed => Outcome::Missing,
            Move::Index => {
                let outcome = db.create_index(0, vec![0], true);
                is_indexed = outcome == Outcome::Done;
                outcome
            }
            Move::Vacuum => { db.vacuum(); Outcome::Done }
            Move::Restart => {
                db = Db::recover(db.log()).0;
                xids = [None; 2];
                Outcome::Done
            }
        };
        changed = !matches!(outcome, Outcome::Blocked(_) | Outcome::Missing);
    }
    if is_indexed {
        let committed = |db: &mut Db| -> Vec<String> {
            let xid = db.begin(true);
            let keys = db.scan(xid, 0).unwrap().iter().map(|(_, row)| text(&row[0])).collect();
            db.abort(xid);
            keys
        };
        let live = committed(&mut db);
        let mut back = Db::recover(db.log()).0;
        assert_eq!(live, committed(&mut back), "recovery after {moves:?}");
        assert_eq!(live.iter().collect::<BTreeSet<_>>().len(), live.len(), "one key twice after {moves:?}");
        let xid = back.begin(true);
        for key in [1, 2] {
            let taken = live.contains(&format!("{key}"));
            let outcome = back.insert(xid, 0, int(key));
            assert_eq!(taken, outcome == Outcome::Duplicate, "key {key} in the recovered index after {moves:?}");
            if taken {
                break;
            }
        }
    }
    (db, changed)
}

fn explore(indexed: bool, moves: &mut Vec<Move>, depth: usize) -> u64 {
    // A move that changed nothing leads only where the shorter history leads.
    if !play(indexed, moves).1 || moves.len() == depth {
        return 1;
    }
    1 + every_move().map(|step| {
        moves.push(step);
        let count = explore(indexed, moves, depth);
        moves.pop();
        count
    }).sum::<u64>()
}

fn every_move() -> impl Iterator<Item = Move> {
    (0..2).flat_map(|t| {
        [Move::Begin(t), Move::Insert(t, 1), Move::Insert(t, 2), Move::Update(t, 1, 1), Move::Update(t, 1, 2),
         Move::Update(t, 2, 1), Move::Delete(t, 1), Move::Delete(t, 2), Move::Mark(t), Move::Undo(t), Move::Commit(t),
         Move::Abort(t)]
    }).chain([Move::Index, Move::Vacuum, Move::Restart])
}

fn every_history(depth: usize) {
    let counts: Vec<u64> = std::thread::scope(|scope| {
        let threads: Vec<_> = [true, false].into_iter().flat_map(|indexed| {
            every_move().map(move |step| scope.spawn(move || explore(indexed, &mut vec![step], depth)))
                .collect::<Vec<_>>()
        }).collect();
        threads.into_iter().map(|thread| thread.join().unwrap()).collect()
    });
    println!("{} histories of up to {depth} moves keep the index unique", counts.iter().sum::<u64>());
}

/// Every history, and not a sample of them, up to a length.
#[test]
fn a_unique_index_holds_in_every_short_history() {
    every_history(4);
}

#[test]
#[ignore]
fn a_unique_index_holds_in_every_longer_history() {
    every_history(std::env::var("LEMMA_MOVES").map_or(6, |n| n.parse().unwrap()));
}

/// One database keeps its log, and its twin hands it over now and then.
#[test]
fn a_log_in_pieces_is_the_same_log() {
    let mut rng = Rng(11);
    for _ in 0..200 {
        let (mut whole, mut twin, mut pieces) = (one_row(), one_row(), Vec::new());
        for step in 0..30 {
            let (rows, keeps) = (rng.below(4) as i64, rng.below(4) > 0);
            for db in [&mut whole, &mut twin] {
                let xid = db.begin(false);
                for n in 0..rows {
                    assert!(matches!(db.insert(xid, 0, int(100 * step + n)), Outcome::Row(_)));
                }
                assert_eq!(if keeps { db.commit(xid) } else { db.abort(xid) }, Outcome::Done);
            }
            if rng.below(3) == 0 {
                pieces.extend(twin.hand_over());
                assert!(twin.log().is_empty());
            }
            assert_eq!([&pieces, twin.log()].concat(), whole.log());
        }
        assert_eq!(Db::recover(&[&pieces, twin.log()].concat()).1, whole.log().len());
    }
}

#[test]
fn recovery_stops_at_a_damaged_byte() {
    let mut db = Db::new();
    db.create_table(1).unwrap();
    let mut ends = vec![0, db.log().len()];
    for i in 0..5 {
        let xid = db.begin(true);
        db.insert(xid, 0, int(i));
        db.commit(xid);
        ends.push(db.log().len());
    }
    for at in 0..db.log().len() {
        for bit in 0..8 {
            let mut bytes = db.log().to_vec();
            bytes[at] ^= 1 << bit;
            let (_, good) = Db::recover(&bytes);
            assert_eq!(good, *ends.iter().rev().find(|end| **end <= at).unwrap(), "bit {bit} of byte {at}");
        }
    }
}

/// Logs that the engine can read, though it wouldn't write most of them. Ids come late and twice, absent rows are
/// deleted, and an index comes before, between and after the rows.
#[test]
fn recovery_takes_rows_in_any_order() {
    let mut late = 0;
    for seed in 1..=400 {
        let mut rng = Rng(seed * 0x9E37_79B9);
        let mut tables: Vec<(Rows, u64, Vec<bool>)> = Vec::new();
        let (mut log, mut frames, mut serial) = (Vec::new(), 0, 0);
        for step in 0..40 {
            let mut ops = Vec::new();
            for _ in 0..1 + rng.below(5) {
                if tables.is_empty() || step % 17 == 0 {
                    tables.push((Rows::new(), 0, Vec::new()));
                    ops = vec![Op::AddTable(2)];
                    break;
                }
                let at = rng.below(tables.len() as u64) as usize;
                let (rows, last, indexes) = &mut tables[at];
                let id = 1 + rng.below(12);
                match rng.below(12) {
                    0 if indexes.len() < 3 => {
                        let unique = rng.below(2) == 1;
                        indexes.push(unique);
                        ops.push(Op::AddIndex(at, unique, vec![unique as usize]));
                    }
                    0..=7 => {
                        serial += 1;
                        let row = || vec![Value::Int(serial % 4), Value::Int(serial)];
                        late += (id < *last) as u64;
                        *last = id.max(*last);
                        rows.insert(id, row());
                        ops.push(Op::Put(at, id, row()));
                    }
                    _ => {
                        rows.remove(&id);
                        ops.push(Op::Gone(at, id));
                    }
                }
            }
            frames += 1;
            assert!(lemma_wal::append_frame(&mut log, frames, &encode_ops(&ops).unwrap()));
        }
        let (mut db, good) = Db::recover(&log);
        assert_eq!(good, log.len(), "seed {seed}");
        let xid = db.begin(true);
        for (at, (rows, last, indexes)) in tables.iter().enumerate() {
            let what = format!("seed {seed}, table {at}");
            check_rows(db.scan(xid, at), rows, &what);
            check_get(&db, xid, at, rows);
            for (index, unique) in indexes.iter().enumerate() {
                let keys = if *unique { 0..serial + 1 } else { 0..4 };
                for key in keys {
                    let hits = rows.iter().filter(|(_, row)| text(&row[*unique as usize]) == format!("{key}"));
                    let hits = hits.map(|(id, row)| (*id, copy(row))).collect();
                    check_rows(db.index_scan(xid, at, index, &int(key)), &hits, &format!("{what}, index {index}, key {key}"));
                }
            }
            // No id is used again, not even that of a row that is gone. And a unique index is still one.
            assert_eq!(db.insert(xid, at, vec![Value::Null, Value::Null]), Outcome::Row(last + 1), "{what}");
        }
        for (at, (rows, _, indexes)) in tables.iter().enumerate() {
            let (Some(row), true) = (rows.values().next(), indexes.contains(&true)) else { continue };
            assert_eq!(db.insert(xid, at, copy(row)), Outcome::Duplicate, "seed {seed}, table {at}");
            break;
        }
    }
    assert!(late > 1000, "too few late ids: {late}");
}

/// Reads and writes for each second. Run with `--ignored`.
#[test]
#[ignore]
fn timing() {
    let mut db = Db::new();
    db.create_table(2).unwrap();
    assert_eq!(db.create_index(0, vec![0], true), Outcome::Done);
    let rows = 200_000u64;
    let start = std::time::Instant::now();
    for i in 0..rows {
        let xid = db.begin(false);
        let row = vec![Value::Int((i * 7919 % rows) as i64), Value::Text(b"some text in a row".to_vec())];
        assert_eq!(db.insert(xid, 0, row), Outcome::Row(i + 1));
        assert_eq!(db.commit(xid), Outcome::Done);
    }
    println!("insert and commit: {:.0} ns each", start.elapsed().as_nanos() as f64 / rows as f64);
    let xid = db.begin(true);
    let start = std::time::Instant::now();
    for i in 0..rows {
        assert_eq!(db.index_scan(xid, 0, 0, &int((i * 104_729 % rows) as i64)).unwrap().len(), 1);
    }
    println!("index lookup:      {:.0} ns each", start.elapsed().as_nanos() as f64 / rows as f64);
    assert_eq!(db.commit(xid), Outcome::Done);
    for (what, writes) in [("lock", false), ("update", true)] {
        let xid = db.begin(false);
        let start = std::time::Instant::now();
        for i in 0..rows {
            let id = 1 + i * 104_729 % rows;
            let done = if writes {
                let key = Value::Int(((id - 1) * 7919 % rows) as i64);
                db.update(xid, 0, id, vec![key, Value::Text(b"some other text in a row".to_vec())])
            } else {
                db.lock(xid, 0, id, KeyShare, true)
            };
            assert_eq!(done, Outcome::Done);
        }
        println!("{what} in one go:  {:.0} ns each", start.elapsed().as_nanos() as f64 / rows as f64);
        let start = std::time::Instant::now();
        assert_eq!(db.commit(xid), Outcome::Done);
        println!("  its commit:      {:.0} ns each", start.elapsed().as_nanos() as f64 / rows as f64);
    }
    let start = std::time::Instant::now();
    let (_, good) = Db::recover(db.log());
    assert_eq!(good, db.log().len());
    println!("recovery:          {:.0} ns for each commit", start.elapsed().as_nanos() as f64 / rows as f64);
}
