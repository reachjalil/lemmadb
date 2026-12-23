//! Compares the operators with plain references that share no code with them.
use lemma_exec::{Pred, count_sum, count_sum_lent, eval, filter, join_eq, min_max, min_max_lent, sort_by, top_k, top_lent};
use lemma_row::Value;
use std::cmp::Ordering;

/// Our own copy of a value, so that the tests rest on no function of `lemma_row`.
#[derive(Clone, Debug, PartialEq)]
enum V {
    Null,
    Flag(bool),
    Int(i64),
    Text(Vec<u8>),
}
use V::{Flag, Int, Null, Text};
type Row = Vec<V>;

fn value(v: &V) -> Value {
    match v {
        Null => Value::Null,
        Flag(b) => Value::Flag(*b),
        Int(n) => Value::Int(*n),
        Text(t) => Value::Text(t.clone()),
    }
}
fn plain(v: &Value) -> V {
    match v {
        Value::Null => Null,
        Value::Flag(b) => Flag(*b),
        Value::Int(n) => Int(*n),
        Value::Text(t) => Text(t.clone()),
    }
}
fn give(rows: &[Row]) -> Vec<Vec<Value>> {
    rows.iter().map(|row| row.iter().map(value).collect()).collect()
}
fn lend(rows: &[Vec<Value>]) -> Vec<(u64, &Vec<Value>)> {
    rows.iter().enumerate().map(|(i, row)| (i as u64, row)).collect()
}
fn take(rows: Vec<Vec<Value>>) -> Vec<Row> {
    rows.iter().map(|row| row.iter().map(plain).collect()).collect()
}
fn text(s: &str) -> V {
    Text(s.as_bytes().to_vec())
}

struct Random(u64);
impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 11
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

// References.

/// NULL is greater than every value. Types are in the order that `lemma_row` gives them.
fn order(a: &V, b: &V) -> Ordering {
    let rank = |v: &V| match v {
        Flag(_) => 0,
        Int(_) => 1,
        Text(_) => 2,
        Null => 3,
    };
    match (a, b) {
        (Flag(x), Flag(y)) => x.cmp(y),
        (Int(x), Int(y)) => x.cmp(y),
        (Text(x), Text(y)) => x.cmp(y),
        _ => rank(a).cmp(&rank(b)),
    }
}
fn cell(row: &Row, column: usize) -> V {
    row.get(column).cloned().unwrap_or(Null)
}
fn sorted(rows: &[Row], column: usize, desc: bool) -> Vec<Row> {
    let mut all = rows.to_vec();
    all.sort_by(|a, b| {
        let way = order(&cell(a, column), &cell(b, column));
        if desc { way.reverse() } else { way }
    });
    all
}
fn joined(left: &[Row], right: &[Row], lcol: usize, rcol: usize) -> Vec<Row> {
    let mut out = Vec::new();
    for l in left {
        for r in right {
            if cell(l, lcol) != Null && cell(l, lcol) == cell(r, rcol) {
                out.push([l.clone(), r.clone()].concat());
            }
        }
    }
    out
}

/// A predicate, and its truth as `None` for unknown.
#[derive(Clone, Debug)]
enum P {
    IsNull(usize),
    Compare(usize, u8, V),
    And(Box<P>, Box<P>),
    Or(Box<P>, Box<P>),
    Not(Box<P>),
}
fn pred(p: &P) -> Pred {
    match p {
        P::IsNull(c) => Pred::IsNull(*c),
        P::Compare(c, op, v) => Pred::Compare(*c, *op, value(v)),
        P::And(p, q) => Pred::And(Box::new(pred(p)), Box::new(pred(q))),
        P::Or(p, q) => Pred::Or(Box::new(pred(p)), Box::new(pred(q))),
        P::Not(p) => Pred::Not(Box::new(pred(p))),
    }
}
fn truth(p: &P, row: &Row) -> Option<bool> {
    match p {
        P::IsNull(c) => Some(cell(row, *c) == Null),
        P::Compare(c, op, v) => {
            let x = cell(row, *c);
            if x == Null || *v == Null || std::mem::discriminant(&x) != std::mem::discriminant(v) {
                return None;
            }
            let way = order(&x, v);
            Some(match op {
                0 => way.is_eq(),
                1 => way.is_ne(),
                2 => way.is_lt(),
                3 => way.is_le(),
                4 => way.is_gt(),
                5 => way.is_ge(),
                _ => return None,
            })
        }
        P::And(p, q) => match (truth(p, row), truth(q, row)) {
            (Some(false), _) | (_, Some(false)) => Some(false),
            (Some(true), Some(true)) => Some(true),
            _ => None,
        },
        P::Or(p, q) => match (truth(p, row), truth(q, row)) {
            (Some(true), _) | (_, Some(true)) => Some(true),
            (Some(false), Some(false)) => Some(false),
            _ => None,
        },
        P::Not(p) => truth(p, row).map(|t| !t),
    }
}
fn code(t: Option<bool>) -> u8 {
    t.map_or(2, u8::from)
}

// Inputs.

fn some_values() -> Vec<V> {
    let ints = [i64::MIN, i64::MIN + 1, -1, 0, 1, 2, i64::MAX].map(Int);
    let texts = ["", "a", "ab", "b", "Z", "é"].map(text);
    [vec![Null, Flag(false), Flag(true), Text(vec![255]), Text(vec![0])], ints.to_vec(), texts.to_vec()].concat()
}
/// Every table of up to `most` rows whose key is one of `keys`. The second column numbers the rows.
fn tables(keys: &[V], most: usize) -> Vec<Vec<Row>> {
    let mut all: Vec<Vec<Row>> = vec![vec![]];
    let mut last = 0;
    for n in 0..most {
        let end = all.len();
        for i in last..end {
            for key in keys {
                let mut table = all[i].clone();
                table.push(vec![key.clone(), Int(n as i64)]);
                all.push(table);
            }
        }
        last = end;
    }
    all
}
fn random_value(r: &mut Random, kind: usize, spread: usize) -> V {
    if r.below(5) == 0 {
        return Null;
    }
    match kind {
        0 => Int(r.below(spread) as i64 - spread as i64 / 2),
        1 => Text((0..r.below(4)).map(|_| b"aAz\xff"[r.below(4)]).collect()),
        2 => Flag(r.below(2) == 0),
        3 => some_values()[r.below(18)].clone(),
        _ => Int(r.next() as i64 ^ (r.next() << 40) as i64),
    }
}
/// Rows of a key, their number and another value. One in twenty is too short to have the key.
fn random_table(r: &mut Random, rows: usize, kind: usize, spread: usize) -> Vec<Row> {
    (0..rows)
        .map(|n| {
            if r.below(20) == 0 {
                return if r.below(2) == 0 { vec![] } else { vec![Int(n as i64)] };
            }
            let other = r.below(5);
            vec![Int(n as i64), random_value(r, kind, spread), random_value(r, other, 3)]
        })
        .collect()
}

#[test]
fn comparisons_follow_sql() {
    let values = some_values();
    for a in &values {
        for b in &values {
            for op in [0, 1, 2, 3, 4, 5, 6, 7, 255] {
                let p = P::Compare(1, op, b.clone());
                for row in [vec![Int(5), a.clone()], vec![Int(5)], vec![]] {
                    let given: Vec<Value> = row.iter().map(value).collect();
                    assert_eq!(eval(&pred(&p), &given), code(truth(&p, &row)), "{p:?} of {row:?}");
                }
            }
        }
    }
}

/// Predicates that are false, true and unknown of the row `[1, NULL]`.
fn atoms() -> [P; 3] {
    [P::Compare(0, 0, Int(2)), P::Compare(0, 0, Int(1)), P::Compare(1, 0, Int(1))]
}
fn and(p: &P, q: &P) -> P {
    P::And(Box::new(p.clone()), Box::new(q.clone()))
}
fn or(p: &P, q: &P) -> P {
    P::Or(Box::new(p.clone()), Box::new(q.clone()))
}
fn not(p: &P) -> P {
    P::Not(Box::new(p.clone()))
}

#[test]
fn the_truth_tables_are_sqls() {
    let row = [Value::Int(1), Value::Null];
    let is = |p: &P| eval(&pred(p), &row);
    let table = |f: fn(&P, &P) -> P| atoms().map(|p| atoms().map(|q| is(&f(&p, &q))));
    assert_eq!(atoms().map(|p| is(&p)), [0, 1, 2]);
    assert_eq!(table(and), [[0, 0, 0], [0, 1, 2], [0, 2, 2]]);
    assert_eq!(table(or), [[0, 1, 2], [1, 1, 1], [2, 1, 2]]);
    assert_eq!(atoms().map(|p| is(&not(&p))), [1, 0, 2]);
    for p in &atoms() {
        for q in &atoms() {
            assert_eq!(is(&not(&and(p, q))), is(&or(&not(p), &not(q))));
            assert_eq!(is(&not(&or(p, q))), is(&and(&not(p), &not(q))));
            for s in &atoms() {
                assert_eq!(is(&and(&and(p, q), s)), is(&and(p, &and(q, s))));
                assert_eq!(is(&or(&or(p, q), s)), is(&or(p, &or(q, s))));
            }
        }
    }
}

fn random_pred(r: &mut Random, depth: usize) -> P {
    if depth == 0 || r.below(4) == 0 {
        let column = r.below(4);
        return if r.below(5) == 0 {
            P::IsNull(column)
        } else {
            let kind = r.below(5);
            P::Compare(column, r.below(7) as u8, random_value(r, kind, 4))
        };
    }
    let p = random_pred(r, depth - 1);
    match r.below(3) {
        0 => and(&p, &random_pred(r, depth - 1)),
        1 => or(&p, &random_pred(r, depth - 1)),
        _ => not(&p),
    }
}

#[test]
fn where_keeps_the_true_rows() {
    let mut r = Random(11);
    let (mut kept, mut neither) = (0, 0);
    for round in 0..3000 {
        let p = random_pred(&mut r, round % 5);
        let rows = random_table(&mut r, round % 40, round % 5, 4);
        let ours = take(filter(give(&rows), &pred(&p)));
        let want: Vec<Row> = rows.iter().filter(|row| truth(&p, row) == Some(true)).cloned().collect();
        assert_eq!(ours, want, "{p:?}");
        let others = take(filter(give(&rows), &pred(&not(&p))));
        let unknown = rows.iter().filter(|row| truth(&p, row).is_none()).count();
        assert_eq!(ours.len() + others.len() + unknown, rows.len(), "a row in both, or lost");
        kept += ours.len();
        neither += unknown;
    }
    assert!(kept > 1000 && neither > 1000, "the inputs are too plain: {kept} {neither}");
}

#[test]
fn sort_and_top_k_on_every_small_table() {
    let keys = [Null, Int(1), Int(2), text("a")];
    for table in tables(&keys, 6) {
        for desc in [false, true] {
            let want = sorted(&table, 0, desc);
            assert_eq!(take(sort_by(give(&table), 0, desc)), want);
            for k in 0..=table.len() + 1 {
                assert_eq!(take(top_k(give(&table), 0, desc, k)), want[..k.min(want.len())], "{k} of {table:?}");
                assert_eq!(take(top_lent(&lend(&give(&table)), 0, desc, k)), want[..k.min(want.len())], "{k} lent of {table:?}");
            }
            // No row has this column, so every key is NULL and nothing may move.
            assert_eq!(take(sort_by(give(&table), 9, desc)), table);
        }
    }
}

#[test]
fn sort_and_top_k_on_larger_tables() {
    let mut r = Random(23);
    let sizes = [15, 16, 17, 18, 31, 33, 63, 64, 65, 66, 200, 600, 1500];
    for round in 0..260 {
        let size = sizes[round % sizes.len()];
        let spread = [2, 10, 1000][round % 3];
        let mut table = random_table(&mut r, size, round % 5, spread);
        match round % 7 {
            0 => table = sorted(&table, 1, false),
            1 => table = sorted(&table, 1, true),
            _ => {}
        }
        for desc in [false, true] {
            let want = sorted(&table, 1, desc);
            assert_eq!(take(sort_by(give(&table), 1, desc)), want);
            for k in [0, 1, 2, 10, size / 2, 63, 64, 65, 150, size - 1, size, size + 1, usize::MAX] {
                assert_eq!(take(top_k(give(&table), 1, desc, k)), want[..k.min(size)], "{k} of {size}");
                assert_eq!(take(top_lent(&lend(&give(&table)), 1, desc, k)), want[..k.min(size)], "{k} lent of {size}");
            }
        }
    }
}

#[test]
fn join_is_the_nested_loop_on_every_small_table() {
    let all = tables(&[Null, Int(1), Int(2)], 4);
    for left in &all {
        for right in &all {
            let ours = take(join_eq(&give(left), &give(right), 0, 0));
            assert_eq!(ours, joined(left, right, 0, 0), "{left:?} with {right:?}");
        }
    }
}

#[test]
fn join_is_the_nested_loop_on_larger_tables() {
    let mut r = Random(37);
    let mut found = 0;
    for round in 0..600 {
        let kind = round % 5;
        let (rows, others) = (r.below(60), [7, 8, 9, 10, 50, 200][round % 6]);
        let left = random_table(&mut r, rows, kind, 12);
        let right = random_table(&mut r, others, kind, 12);
        for (lcol, rcol) in [(1, 1), (1, 2), (0, 1), (2, 2), (5, 1), (1, 5)] {
            let ours = take(join_eq(&give(&left), &give(&right), lcol, rcol));
            let want = joined(&left, &right, lcol, rcol);
            assert_eq!(ours, want, "{lcol} with {rcol}");
            found += want.len();
        }
    }
    assert!(found > 10_000, "the inputs hardly join: {found}");
}

fn check_aggregates(rows: &[Row], column: usize) {
    let values: Vec<V> = rows.iter().map(|row| cell(row, column)).filter(|v| *v != Null).collect();
    let ints: Vec<i128> = values.iter().filter_map(|v| if let Int(n) = v { Some(i128::from(*n)) } else { None }).collect();
    let total: i128 = ints.iter().sum();
    let sum = i64::try_from(total);
    let want = (values.len() as u64, sum.ok().filter(|_| !ints.is_empty()), sum.is_err());
    assert_eq!(count_sum(&give(rows), column), want, "{rows:?}");
    assert_eq!(count_sum_lent(&lend(&give(rows)), column), want, "{rows:?}, lent");
    let least = values.iter().min_by(|a, b| order(a, b)).cloned().unwrap_or(Null);
    let most = values.iter().max_by(|a, b| order(a, b)).cloned().unwrap_or(Null);
    let (low, high) = min_max(&give(rows), column);
    assert_eq!((plain(&low), plain(&high)), (least.clone(), most.clone()), "{rows:?}");
    let (low, high) = min_max_lent(&lend(&give(rows)), column);
    assert_eq!((plain(&low), plain(&high)), (least, most), "{rows:?}, lent");
}

#[test]
fn aggregates_on_every_small_table() {
    let keys = [Null, Int(i64::MAX), Int(i64::MIN), Int(1), Int(-1), text("a"), Flag(true)];
    for table in tables(&keys, 5) {
        check_aggregates(&table, 0);
    }
    check_aggregates(&[vec![Int(i64::MAX)], vec![Int(1)], vec![Int(-1)]], 0);
    assert_eq!(count_sum(&give(&[vec![Int(i64::MAX)], vec![Int(1)]]), 0), (2, None, true));
    assert_eq!(count_sum(&give(&[vec![Int(i64::MAX)], vec![Int(1)], vec![Int(-1)]]), 0), (3, Some(i64::MAX), false));
}

#[test]
fn aggregates_on_larger_tables() {
    let mut r = Random(41);
    let mut over = 0;
    for round in 0..1500 {
        let rows = r.below(80);
        let table = random_table(&mut r, rows, round % 5, 50);
        for column in 0..4 {
            check_aggregates(&table, column);
            over += usize::from(count_sum(&give(&table), column).2);
        }
    }
    assert!(over > 50, "hardly any sum overflowed: {over}");
}

/// Prints how long the first 10 of a million rows take, next to a full sort.
///
/// `LEMMA_ENGINE_DIR=. host --ignored --nocapture --test-threads=1`
#[test]
#[ignore]
fn timing() {
    let many = 1_000_000;
    let mut r = Random(53);
    let score = |r: &mut Random| Value::Int((r.next() >> 20) as i64);
    let orders: [(&str, Box<dyn Fn(&mut Random, i64) -> Value>); 4] = [
        ("random integers", Box::new(move |r, _| score(r))),
        ("ascending, so every row enters", Box::new(|_, n| Value::Int(n))),
        ("20% NULL", Box::new(move |r, _| if r.below(5) == 0 { Value::Null } else { score(r) })),
        ("text of 12 bytes", Box::new(|r, _| Value::Text(format!("{:012}", r.next() % 1_000_000_007).into_bytes()))),
    ];
    for (name, key) in orders {
        let make = |r: &mut Random| -> Vec<Vec<Value>> { (0..many).map(|n| vec![Value::Int(n), key(r, n)]).collect() };
        println!("{name}");
        let seed = r.next() | 1;
        let mut expected: Option<Vec<i64>> = None;
        let ids = |rows: &[Vec<Value>]| -> Vec<i64> {
            rows.iter().map(|row| if let Value::Int(n) = row[0] { n } else { -1 }).collect()
        };
        let mut run = |what: &str, first: usize, act: &dyn Fn(Vec<Vec<Value>>) -> Vec<Vec<Value>>| {
            let mut times = Vec::new();
            for _ in 0..3 {
                let rows = make(&mut Random(seed));
                let start = std::time::Instant::now();
                let out = act(rows);
                times.push(start.elapsed().as_secs_f64() * 1000.0);
                let got = ids(&out[..first.min(out.len())]);
                match &expected {
                    None => expected = Some(got),
                    Some(want) => assert_eq!(got, want[..got.len()], "{what}"),
                }
            }
            times.sort_by(f64::total_cmp);
            println!("  {what:34} {:8.1} ms (median of 3)", times[1]);
        };
        run("sort_by, then the first 10", 100_000, &|rows| sort_by(rows, 1, true));
        run("std's stable sort", 100_000, &|mut rows| {
            rows.sort_by(|a, b| lemma_row::compare(&b[1], &a[1]).cmp(&1));
            rows
        });
        run("top_k 10", 10, &|rows| top_k(rows, 1, true, 10));
        run("top_k 64, in one buffer", 64, &|rows| top_k(rows, 1, true, 64));
        run("top_k 65, in batches", 65, &|rows| top_k(rows, 1, true, 65));
        run("top_k 100000", 100_000, &|rows| top_k(rows, 1, true, 100_000));
    }
}
