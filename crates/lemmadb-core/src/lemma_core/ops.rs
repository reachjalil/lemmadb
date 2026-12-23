// Generated from engine/lemma_core/src/ops.rt by engine/tools/generate.py. Change it there.

//! What a committed transaction did, as the bytes of one log frame.
//!
//! An update and an insert are both `Put`, since replay only needs the row that is there afterwards.

use crate::lemma_row::{Value, decode_row, encode_row};

pub enum Op {
    AddTable(usize),
    AddIndex(usize, bool, Vec<usize>),
    Put(usize, u64, Vec<Value>),
    Gone(usize, u64),
    /// Takes the last index of a table away, so the others keep their numbers.
    DropIndex(usize),
}

/// The next `u64` and where it ends.
pub fn word_at(bytes: &[u8], at: usize) -> Option<u64> {
    if at > bytes.len() || bytes.len() - at < 8 {
        return None;
    }
    let mut word = 0;
    let mut k = 8;
    while k > 0 {
        k -= 1;
        word = word * 256 + bytes[at + k] as u64;
    }
    Some(word)
}

pub fn put_word(out: &mut Vec<u8>, word: u64) {
    let mut left = word;
    for k in 0..8usize {
        out.push((left % 256) as u8);
        left = left / 256;
    }
}

/// Appends one operation. It gives `false` if a row is too large, and `out` may then hold a part of it.
pub fn put_op(out: &mut Vec<u8>, op: &Op) -> bool {
    match op {
        Op::AddTable(columns) => {
            out.push(1);
            put_word(out, *columns as u64);
            true
        }
        Op::AddIndex(table, unique, columns) => {
            out.push(2);
            put_word(out, *table as u64);
            out.push(if *unique { 1 } else { 0 });
            put_word(out, columns.len() as u64);
            for i in 0..columns.len() {
                put_word(out, columns[i] as u64);
            }
            true
        }
        Op::Put(table, id, row) => {
            let Some(bytes) = encode_row(row) else {
                return false;
            };
            out.push(3);
            put_word(out, *table as u64);
            put_word(out, *id);
            put_word(out, bytes.len() as u64);
            out.extend_from_slice(&bytes);
            true
        }
        Op::Gone(table, id) => {
            out.push(4);
            put_word(out, *table as u64);
            put_word(out, *id);
            true
        }
        Op::DropIndex(table) => {
            out.push(5);
            put_word(out, *table as u64);
            true
        }
    }
}

pub fn encode_ops(ops: &[Op]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for i in 0..ops.len() {
        if !put_op(&mut out, &ops[i]) {
            return None;
        }
    }
    Some(out)
}

fn columns_at(bytes: &[u8], at: usize, count: usize) -> Option<Vec<usize>> {
    if at > bytes.len() || (bytes.len() - at) / 8 < count {
        return None;
    }
    let mut columns = Vec::new();
    for i in 0..count {
        match word_at(bytes, at + 8 * i) {
            Some(column) => columns.push(column as usize),
            None => return None,
        }
    }
    Some(columns)
}

/// One operation and where it ends. The end is always after `at`.
fn op_at(bytes: &[u8], at: usize) -> Option<(Op, usize)> {
    if at >= bytes.len() {
        return None;
    }
    let first = word_at(bytes, at + 1)?;
    match bytes[at] {
        1 => Some((Op::AddTable(first as usize), at + 9)),
        2 => {
            if bytes.len() - at < 18 || bytes[at + 9] > 1 {
                return None;
            }
            let count = word_at(bytes, at + 10)? as usize;
            let columns = columns_at(bytes, at + 18, count)?;
            Some((Op::AddIndex(first as usize, bytes[at + 9] == 1, columns), at + 18 + 8 * count))
        }
        3 => {
            let id = word_at(bytes, at + 9)?;
            let size = word_at(bytes, at + 17)? as usize;
            let start = at + 25;
            if bytes.len() - start < size {
                return None;
            }
            let row = decode_row(&bytes[start..start + size])?;
            Some((Op::Put(first as usize, id, row), start + size))
        }
        4 => {
            let id = word_at(bytes, at + 9)?;
            Some((Op::Gone(first as usize, id), at + 17))
        }
        5 => Some((Op::DropIndex(first as usize), at + 9)),
        _ => None,
    }
}

/// Accepts exactly what `encode_ops` writes.
pub fn decode_ops(bytes: &[u8]) -> Option<Vec<Op>> {
    let mut ops = Vec::new();
    let mut at = 0;
    'read: while at < bytes.len() {
        match op_at(bytes, at) {
            Some((op, end)) => {
                ops.push(op);
                at = end;
            }
            None => return None,
        }
    }
    Some(ops)
}
