// Generated from engine/lemma_row/src/lib.rt by engine/tools/generate.py. Change it there.

//! SQL values, their order, and the bytes of a row.
//!
//! A row is stored as the engine's binary tuple: a version, the column count, one bit for
//! each column that is null, and then the other columns, each with a tag. `CONTRACT.md` says
//! where this reader is stricter than the engine's.

const VERSION: u8 = 1;
const FLAG: u8 = 1;
const INT: u8 = 4;
const TEXT: u8 = 9;

/// The first column count, and the first text length, that don't fit
const TOO_WIDE: usize = 1 << 16;
const TOO_LONG: usize = match 1usize.checked_shl(32) {
    Some(it) => it,
    None => usize::MAX,
};

pub enum Value {
    Null,
    Flag(bool),
    Int(i64),
    Text(Vec<u8>),
}

pub fn copy_value(v: &Value) -> Value {
    match v {
        Value::Null => Value::Null,
        Value::Flag(b) => Value::Flag(*b),
        Value::Int(x) => Value::Int(*x),
        Value::Text(s) => Value::Text(s.as_slice().to_vec()),
    }
}

pub fn copy_row(row: &[Value]) -> Vec<Value> {
    let mut copy = Vec::with_capacity(row.len());
    for v in row {
        copy.push(copy_value(v));
    }
    copy
}

fn check_bytes(bytes: &[u8]) {
    for b in bytes {
        let _byte: u8 = *b;
    }
}

fn check_value(v: &Value) {
    match v {
        Value::Int(x) => {
            let _number: i64 = *x;
        }
        Value::Text(s) => check_bytes(s.as_slice()),
        _ => {}
    }
}

/// Reads a row once and changes nothing. A proof about stored rows can't see that their types keep an
/// integer to 64 bits and a byte below 256, and this says it. Without that, keys would lose their order.
pub fn check_row(row: &[Value]) {
    for v in row {
        check_value(v);
    }
}

// ---- Order: 0 is less, 1 is equal and 2 is greater

fn compare_numbers(a: usize, b: usize) -> u8 {
    if a < b {
        return 0;
    }
    if b < a { 2 } else { 1 }
}

fn compare_flags(a: bool, b: bool) -> u8 {
    if a == b {
        return 1;
    }
    if b { 0 } else { 2 }
}

fn compare_ints(a: i64, b: i64) -> u8 {
    if a < b {
        return 0;
    }
    if b < a { 2 } else { 1 }
}

fn compare_bytes(a: &[u8], b: &[u8]) -> u8 {
    let mut i = 0;
    'scan: while i < a.len() && i < b.len() {
        if a[i] < b[i] {
            return 0;
        }
        if b[i] < a[i] {
            return 2;
        }
        i += 1;
    }
    compare_numbers(a.len(), b.len())
}

fn rank(v: &Value) -> usize {
    match v {
        Value::Flag(_) => 0,
        Value::Int(_) => 1,
        Value::Text(_) => 2,
        Value::Null => 3,
    }
}

/// Values of two types never meet in one column. Their ranks put NULL last.
pub fn compare(a: &Value, b: &Value) -> u8 {
    match a {
        Value::Flag(x) => match b {
            Value::Flag(y) => compare_flags(*x, *y),
            _ => compare_numbers(rank(a), rank(b)),
        },
        Value::Int(x) => match b {
            Value::Int(y) => compare_ints(*x, *y),
            _ => compare_numbers(rank(a), rank(b)),
        },
        Value::Text(x) => match b {
            Value::Text(y) => compare_bytes(x.as_slice(), y.as_slice()),
            _ => compare_numbers(rank(a), rank(b)),
        },
        Value::Null => compare_numbers(rank(a), rank(b)),
    }
}

/// The first column that differs decides. A row that ends first is less.
pub fn compare_rows(a: &[Value], b: &[Value]) -> u8 {
    let mut i = 0;
    'scan: while i < a.len() && i < b.len() {
        let order = compare(&a[i], &b[i]);
        if order != 1 {
            return order;
        }
        i += 1;
    }
    compare_numbers(a.len(), b.len())
}

// ---- Writing a row

/// `None` if the row has over 65,535 columns, or a text of 4 GiB or more
pub fn encode_row(row: &[Value]) -> Option<Vec<u8>> {
    if row.len() >= TOO_WIDE || !values_fit(row) {
        return None;
    }
    let mut out = Vec::new();
    out.push(VERSION);
    out.push((row.len() % 256) as u8);
    out.push((row.len() / 256) as u8);
    push_mask(&mut out, row);
    push_values(&mut out, row);
    Some(out)
}

/// Appends what `encode_row` gives, without a buffer of its own. It gives `false` if the row doesn't fit the format,
/// and then it has appended nothing.
pub fn push_row(out: &mut Vec<u8>, row: &[Value]) -> bool {
    if row.len() >= TOO_WIDE || !values_fit(row) {
        return false;
    }
    out.push(VERSION);
    out.push((row.len() % 256) as u8);
    out.push((row.len() / 256) as u8);
    push_mask(out, row);
    push_values(out, row);
    true
}

fn values_fit(row: &[Value]) -> bool {
    for v in row {
        if let Value::Text(s) = v {
            if s.len() >= TOO_LONG {
                return false;
            }
        }
    }
    true
}

/// One bit for each column, the first column in the lowest bit of the first byte
fn push_mask(out: &mut Vec<u8>, row: &[Value]) {
    let mut rest = row;
    'chunks: while rest.len() > 0 {
        let count = if rest.len() < 8 { rest.len() } else { 8 };
        let (front, back) = rest.split_at(count);
        out.push(mask_byte(front));
        rest = back;
    }
}

fn mask_byte(columns: &[Value]) -> u8 {
    let mut mask = 0;
    let mut i = columns.len();
    'bits: while i > 0 {
        i -= 1;
        mask = 2 * mask + null_bit(&columns[i]);
    }
    mask
}

fn null_bit(v: &Value) -> u8 {
    match v {
        Value::Null => 1,
        _ => 0,
    }
}

fn push_values(out: &mut Vec<u8>, row: &[Value]) {
    for v in row {
        push_value(out, v);
    }
}

fn push_value(out: &mut Vec<u8>, v: &Value) {
    match v {
        Value::Null => {}
        Value::Flag(b) => {
            out.push(FLAG);
            out.push(if *b { 1 } else { 0 });
        }
        Value::Int(x) => {
            out.push(INT);
            out.extend_from_slice(&x.to_le_bytes());
        }
        Value::Text(s) => {
            out.push(TEXT);
            push_length(out, s.len(), 4);
            out.extend_from_slice(s.as_slice());
        }
    }
}

/// Base 128, the lowest digit first. At most `more` digits follow the first.
fn push_length(out: &mut Vec<u8>, count: usize, more: u8) {
    if more == 0 || count < 128 {
        out.push(count as u8);
        return;
    }
    out.push((count % 128) as u8 + 128);
    push_length(out, count / 128, more - 1);
}

// ---- Reading a row
//
// Each reader takes from the front of its input. After `None`, what it left has no meaning.

/// It accepts only the bytes that `encode_row` writes.
pub fn decode_row(bytes: &[u8]) -> Option<Vec<Value>> {
    let [version, low, high, rest @ ..] = bytes else { return None };
    if *version != VERSION {
        return None;
    }
    let columns = *low as usize + 256 * (*high as usize);
    let size = (columns + 7) / 8;
    if size > rest.len() {
        return None;
    }
    let (mask, values) = rest.split_at(size);
    take_values(columns, mask, values)
}

fn take_values(columns: usize, mask: &[u8], bytes: &[u8]) -> Option<Vec<Value>> {
    let mut row = Vec::with_capacity(columns);
    let mut input = bytes;
    for i in 0..columns {
        if is_null(mask, i) {
            row.push(Value::Null);
        } else {
            let v = take_value(&mut input)?;
            row.push(v);
        }
    }
    if input.len() > 0 || !is_clear_from(mask, columns) {
        return None;
    }
    Some(row)
}

fn is_null(mask: &[u8], column: usize) -> bool {
    (mask[column / 8] >> (column % 8)) % 2 == 1
}

/// Whether no bit is set at `columns` or after it
fn is_clear_from(mask: &[u8], columns: usize) -> bool {
    columns % 8 == 0 || mask[columns / 8] >> (columns % 8) == 0
}

fn take_value(input: &mut &[u8]) -> Option<Value> {
    let [tag, rest @ ..] = *input else { return None };
    *input = rest;
    if *tag == FLAG {
        return take_flag(input);
    }
    if *tag == INT {
        return take_int(input);
    }
    if *tag == TEXT { take_text(input) } else { None }
}

fn take_flag(input: &mut &[u8]) -> Option<Value> {
    let [byte, rest @ ..] = *input else { return None };
    if *byte > 1 {
        return None;
    }
    *input = rest;
    Some(Value::Flag(*byte == 1))
}

fn take_int(input: &mut &[u8]) -> Option<Value> {
    let [a, b, c, d, e, f, g, h, rest @ ..] = *input else { return None };
    *input = rest;
    Some(Value::Int(i64::from_le_bytes([*a, *b, *c, *d, *e, *f, *g, *h])))
}

fn take_text(input: &mut &[u8]) -> Option<Value> {
    let count = take_length(input, 4)?;
    let bytes = *input;
    if count > bytes.len() {
        return None;
    }
    let (text, rest) = bytes.split_at(count);
    *input = rest;
    Some(Value::Text(text.to_vec()))
}

/// It refuses a last digit of 0, since a shorter spelling exists.
fn take_length(input: &mut &[u8], more: u8) -> Option<usize> {
    let [byte, rest @ ..] = *input else { return None };
    let low = *byte as usize;
    *input = rest;
    if low < (if more == 0 { 16 } else { 128 }) {
        return Some(low);
    }
    if more == 0 {
        return None;
    }
    let high = take_length(input, more - 1)?;
    if high == 0 { None } else { Some(low - 128 + 128 * high) }
}
