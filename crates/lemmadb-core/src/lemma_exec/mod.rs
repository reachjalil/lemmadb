// Generated from engine/lemma_exec/src/lib.rt by engine/tools/generate.py. Change it there.

//! The query operators: WHERE, ORDER BY, LIMIT, an equality join and aggregates.
//!
//! Each returns what a plain function on lists in `specs/Lib.antt` says, for every input.

use crate::lemma_row::{Value, compare, copy_row, copy_value};

/// Up to this many rows are sorted by insertion, which allocates once.
const RUN: usize = 16;
/// Up to this many wanted rows are kept in one buffer, where a new row moves those behind it.
const NARROW: usize = 64;
/// Up to this many right rows are scanned for each left row, without a sorted copy.
const FEW: usize = 8;

/// A WHERE clause. An operator is 0 to 5, for `=`, `<>`, `<`, `<=`, `>` and `>=`.

pub enum Pred {
    IsNull(usize),
    Compare(usize, u8, Value),
    And(Box<Pred>, Box<Pred>),
    Or(Box<Pred>, Box<Pred>),
    Not(Box<Pred>),
}

fn is_null(value: &Value) -> bool {
    match value {
        Value::Null => true,
        _ => false,
    }
}

fn same_type(a: &Value, b: &Value) -> bool {
    match a {
        Value::Null => is_null(b),
        Value::Flag(_) => match b {
            Value::Flag(_) => true,
            _ => false,
        },
        Value::Int(_) => match b {
            Value::Int(_) => true,
            _ => false,
        },
        Value::Text(_) => match b {
            Value::Text(_) => true,
            _ => false,
        },
    }
}

fn compared(op: u8, a: &Value, b: &Value) -> u8 {
    if op > 5 || is_null(a) || !same_type(a, b) {
        return 2;
    }
    let way = compare(a, b);
    let holds = if op == 0 {
        way == 1
    } else if op == 1 {
        way != 1
    } else if op == 2 {
        way == 0
    } else if op == 3 {
        way != 2
    } else if op == 4 {
        way == 2
    } else {
        way != 0
    };
    if holds { 1 } else { 0 }
}

/// Whether a row meets a predicate: 0 is false, 1 is true and 2 is unknown.
pub fn eval(pred: &Pred, row: &[Value]) -> u8 {
    match pred {
        Pred::IsNull(column) => {
            if *column < row.len() && !is_null(&row[*column]) {
                0
            } else {
                1
            }
        }
        Pred::Compare(column, op, value) => {
            if *column < row.len() {
                compared(*op, &row[*column], value)
            } else {
                2
            }
        }
        Pred::And(p, q) => {
            let a = eval(p, row);
            if a == 0 {
                return 0;
            }
            let b = eval(q, row);
            if b == 0 {
                0
            } else if a == 1 && b == 1 {
                1
            } else {
                2
            }
        }
        Pred::Or(p, q) => {
            let a = eval(p, row);
            if a == 1 {
                return 1;
            }
            let b = eval(q, row);
            if b == 1 {
                1
            } else if a == 0 && b == 0 {
                0
            } else {
                2
            }
        }
        Pred::Not(p) => {
            let a = eval(p, row);
            if a == 0 {
                1
            } else if a == 1 {
                0
            } else {
                2
            }
        }
    }
}

/// WHERE: the rows of which the predicate is true, in order.
pub fn filter(rows: Vec<Vec<Value>>, pred: &Pred) -> Vec<Vec<Value>> {
    let mut kept = Vec::new();
    for row in rows {
        if eval(pred, &row) == 1 {
            kept.push(row);
        }
    }
    kept
}

/// Whether `a` comes strictly before `b`. A column that a row lacks reads as NULL.
fn before(a: &[Value], b: &[Value], column: usize, desc: bool) -> bool {
    let none = Value::Null;
    let x = if column < a.len() { &a[column] } else { &none };
    let y = if column < b.len() { &b[column] } else { &none };
    let way = compare(x, y);
    if desc { way == 2 } else { way == 0 }
}

/// How many rows of a sorted buffer a later row goes behind.
fn position(sorted: &[Vec<Value>], row: &[Value], column: usize, desc: bool) -> usize {
    let mut low = 0;
    let mut high = sorted.len();
    'search: while low < high {
        let middle = low + (high - low) / 2;
        if before(row, &sorted[middle], column, desc) {
            high = middle;
        } else {
            low = middle + 1;
        }
    }
    low
}

/// Puts a row behind its equals in a sorted buffer.
fn enter(sorted: &mut Vec<Vec<Value>>, row: Vec<Value>, column: usize, desc: bool) {
    let at = position(sorted, &row, column, desc);
    sorted.insert(at, row);
}

/// Two sorted lists into one, with the left row first among equals.
fn merge_rows(left: Vec<Vec<Value>>, right: Vec<Vec<Value>>, column: usize, desc: bool) -> Vec<Vec<Value>> {
    let mut merged = Vec::with_capacity(left.len().saturating_add(right.len()));
    let mut lefts = left.into_iter();
    let mut rights = right.into_iter();
    'both: while lefts.len() > 0 && rights.len() > 0 {
        let is_right = before(&rights.as_slice()[0], &lefts.as_slice()[0], column, desc);
        let next = if is_right { rights.next() } else { lefts.next() };
        if let Some(row) = next {
            merged.push(row);
        }
    }
    for a in lefts {
        merged.push(a);
    }
    for b in rights {
        merged.push(b);
    }
    merged
}

fn sort_run(rows: Vec<Vec<Value>>, column: usize, desc: bool) -> Vec<Vec<Value>> {
    let mut sorted = Vec::with_capacity(rows.len());
    for row in rows {
        enter(&mut sorted, row, column, desc);
    }
    sorted
}

/// ORDER BY one column. Equal rows keep their order. NULLs are last, or first if descending.
pub fn sort_by(rows: Vec<Vec<Value>>, column: usize, desc: bool) -> Vec<Vec<Value>> {
    if rows.len() <= RUN {
        return sort_run(rows, column, desc);
    }
    let mut left = rows;
    let half = left.len() / 2;
    let right = left.split_off(half);
    let first = sort_by(left, column, desc);
    let last = sort_by(right, column, desc);
    merge_rows(first, last, column, desc)
}

/// ORDER BY with a LIMIT. It compares most rows once, with the last row that it holds.
pub fn top_k(rows: Vec<Vec<Value>>, column: usize, desc: bool, k: usize) -> Vec<Vec<Value>> {
    if k == 0 {
        return Vec::new();
    }
    if k >= rows.len() {
        return sort_by(rows, column, desc);
    }
    if k <= NARROW { top_narrow(rows, column, desc, k) } else { top_wide(rows, column, desc, k) }
}

/// Keeps the first `k` rows so far in one sorted buffer.
fn top_narrow(rows: Vec<Vec<Value>>, column: usize, desc: bool, k: usize) -> Vec<Vec<Value>> {
    let mut best: Vec<Vec<Value>> = Vec::new();
    for row in rows {
        if best.len() < k || before(&row, &best[k - 1], column, desc) {
            enter(&mut best, row, column, desc);
            if best.len() > k {
                best.pop();
            }
        }
    }
    best
}

/// Lets `k` rows gather before it sorts them into the first `k`, so no row moves `k` others.
fn top_wide(rows: Vec<Vec<Value>>, column: usize, desc: bool, k: usize) -> Vec<Vec<Value>> {
    let mut best: Vec<Vec<Value>> = Vec::new();
    let mut fresh = Vec::new();
    for row in rows {
        if best.len() < k || before(&row, &best[k - 1], column, desc) {
            fresh.push(row);
            if fresh.len() >= k {
                best = first_of(best, fresh, column, desc, k);
                fresh = Vec::new();
            }
        }
    }
    first_of(best, fresh, column, desc, k)
}

fn first_of(best: Vec<Vec<Value>>, fresh: Vec<Vec<Value>>, column: usize, desc: bool, k: usize) -> Vec<Vec<Value>> {
    let mut all = merge_rows(best, sort_by(fresh, column, desc), column, desc);
    all.truncate(k);
    all
}

fn glue(l: &[Value], r: &[Value]) -> Vec<Value> {
    let mut row = Vec::with_capacity(l.len().saturating_add(r.len()));
    for a in l {
        row.push(copy_value(a));
    }
    for b in r {
        row.push(copy_value(b));
    }
    row
}

/// Compares a row's column with a key.
fn against(row: &[Value], column: usize, key: &Value) -> u8 {
    if column < row.len() { compare(&row[column], key) } else { compare(&Value::Null, key) }
}

/// The nested loop's inner one. It needs no order.
fn scan(l: &[Value], right: &[Vec<Value>], lcol: usize, rcol: usize, out: &mut Vec<Vec<Value>>) {
    if lcol >= l.len() || is_null(&l[lcol]) {
        return;
    }
    for r in right {
        if against(r, rcol, &l[lcol]) == 1 {
            out.push(glue(l, r));
        }
    }
}

/// How many rows of a sorted list come before a key.
fn first_at(right: &[Vec<Value>], column: usize, key: &Value) -> usize {
    let mut low = 0;
    let mut high = right.len();
    'search: while low < high {
        let middle = low + (high - low) / 2;
        if against(&right[middle], column, key) == 0 {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    low
}

/// The same as `scan`, from the first row that isn't less to the first that is greater.
fn probe(l: &[Value], right: &[Vec<Value>], lcol: usize, rcol: usize, out: &mut Vec<Vec<Value>>) {
    if lcol >= l.len() || is_null(&l[lcol]) {
        return;
    }
    let mut i = first_at(right, rcol, &l[lcol]);
    'equal: while i < right.len() {
        let way = against(&right[i], rcol, &l[lcol]);
        if way == 2 {
            return;
        }
        if way == 1 {
            out.push(glue(l, &right[i]));
        }
        i += 1;
    }
}

/// Copies of the rows whose column is not NULL.
fn with_value(rows: &[Vec<Value>], column: usize) -> Vec<Vec<Value>> {
    let mut kept = Vec::new();
    for row in rows {
        if column < row.len() && !is_null(&row[column]) {
            kept.push(copy_row(row));
        }
    }
    kept
}

/// Each left row with each right row of the same value, in left order and then right order.
pub fn join_eq(left: &[Vec<Value>], right: &[Vec<Value>], lcol: usize, rcol: usize) -> Vec<Vec<Value>> {
    let mut out = Vec::new();
    if right.len() <= FEW {
        for l in left {
            scan(l, right, lcol, rcol, &mut out);
        }
        return out;
    }
    let sorted = sort_by(with_value(right, rcol), rcol, false);
    for m in left {
        probe(m, &sorted, lcol, rcol, &mut out);
    }
    out
}

/// The count of values, their sum, and whether that is out of an i64's range.
///
/// The sum adds integers only, and exactly. It is `None` if there are none or it overflows.
pub fn count_sum(rows: &[Vec<Value>], column: usize) -> (u64, Option<i64>, bool) {
    let mut count: u64 = 0;
    let mut any = false;
    let mut total: i128 = 0;
    for row in rows {
        if column < row.len() {
            match &row[column] {
                Value::Null => {}
                Value::Int(n) => {
                    count += 1;
                    any = true;
                    total += *n as i128;
                }
                _ => count += 1,
            }
        }
    }
    if total < i64::MIN as i128 || total > i64::MAX as i128 {
        return (count, None, true);
    }
    (count, if any { Some(total as i64) } else { None }, false)
}

/// The least and the greatest value. Both are NULL if there is none.
pub fn min_max(rows: &[Vec<Value>], column: usize) -> (Value, Value) {
    let none = Value::Null;
    let mut low = &none;
    let mut high = &none;
    for row in rows {
        if column < row.len() && !is_null(&row[column]) {
            let value = &row[column];
            if compare(value, low) == 0 {
                low = value;
            }
            if is_null(high) || compare(value, high) == 2 {
                high = value;
            }
        }
    }
    (copy_value(low), copy_value(high))
}

// ---- The same for rows that somebody lends, each with its id. Only the rows of the result are copied.

fn copies_of(rows: &[(u64, &Vec<Value>)]) -> Vec<Vec<Value>> {
    let mut out = Vec::with_capacity(rows.len());
    for pair in rows {
        out.push(copy_row(pair.1));
    }
    out
}

/// `top_k` of lent rows. If `k` is small, it copies a row only when the row is among the first `k` so far.
pub fn top_lent(rows: &[(u64, &Vec<Value>)], column: usize, desc: bool, k: usize) -> Vec<Vec<Value>> {
    if k == 0 {
        return Vec::new();
    }
    if k > NARROW {
        return top_k(copies_of(rows), column, desc, k);
    }
    let mut best: Vec<Vec<Value>> = Vec::new();
    for pair in rows {
        let row = pair.1;
        if best.len() < k || before(row, &best[k - 1], column, desc) {
            enter(&mut best, copy_row(row), column, desc);
            if best.len() > k {
                best.pop();
            }
        }
    }
    best
}

/// `count_sum` of lent rows
pub fn count_sum_lent(rows: &[(u64, &Vec<Value>)], column: usize) -> (u64, Option<i64>, bool) {
    let mut count: u64 = 0;
    let mut any = false;
    let mut total: i128 = 0;
    for pair in rows {
        let row = pair.1;
        if column < row.len() {
            match &row[column] {
                Value::Null => {}
                Value::Int(n) => {
                    count += 1;
                    any = true;
                    total += *n as i128;
                }
                _ => count += 1,
            }
        }
    }
    if total < i64::MIN as i128 || total > i64::MAX as i128 {
        return (count, None, true);
    }
    (count, if any { Some(total as i64) } else { None }, false)
}

/// `min_max` of lent rows
pub fn min_max_lent(rows: &[(u64, &Vec<Value>)], column: usize) -> (Value, Value) {
    let none = Value::Null;
    let mut low = &none;
    let mut high = &none;
    for pair in rows {
        let row = pair.1;
        if column < row.len() && !is_null(&row[column]) {
            let value = &row[column];
            if compare(value, low) == 0 {
                low = value;
            }
            if is_null(high) || compare(value, high) == 2 {
                high = value;
            }
        }
    }
    (copy_value(low), copy_value(high))
}
