// Generated from engine/lemma_key/src/lib.rt by engine/tools/generate.py. Change it there.

//! Index keys whose byte order is the order of the rows.
//!
//! The bytes are those of the engine's `OrderKeyCodec`: a tag for each column, integers with
//! the sign bit flipped and the highest byte first, and text with its zeros escaped and two
//! zeros after it. A descending column has every byte flipped.

use crate::lemma_row::Value;

const FLAG: u8 = 1;
const INT: u8 = 2;
const TEXT: u8 = 6;
const NULL: u8 = 255;

/// What an i64 moves up by, so that the least one becomes 0
const HALF: u64 = 1 << 63;

/// `None` if there isn't one direction for each value
pub fn encode_key(row: &[Value], desc: &[bool]) -> Option<Vec<u8>> {
    if row.len() != desc.len() {
        return None;
    }
    let mut key = Vec::new();
    for i in 0..row.len() {
        push_part(&mut key, &row[i], desc[i]);
    }
    Some(key)
}

fn push_part(key: &mut Vec<u8>, v: &Value, desc: bool) {
    match v {
        Value::Null => push_byte(key, NULL, desc),
        Value::Flag(b) => {
            push_byte(key, FLAG, desc);
            push_byte(key, if *b { 1 } else { 0 }, desc);
        }
        Value::Int(x) => {
            push_byte(key, INT, desc);
            push_bytes(key, &raised(*x).to_be_bytes(), desc);
        }
        Value::Text(s) => {
            push_byte(key, TEXT, desc);
            push_text(key, s.as_slice(), desc);
        }
    }
}

fn push_byte(key: &mut Vec<u8>, byte: u8, desc: bool) {
    key.push(if desc { 255 - byte } else { byte });
}

fn push_bytes(key: &mut Vec<u8>, bytes: &[u8], desc: bool) {
    for &byte in bytes {
        push_byte(key, byte, desc);
    }
}

/// A zero is written as 0, 255. The two zeros at the end are less than that, and less than
/// any other byte, so a text comes before every longer one that starts with it.
fn push_text(key: &mut Vec<u8>, text: &[u8], desc: bool) {
    for &byte in text {
        push_byte(key, byte, desc);
        if byte == 0 {
            push_byte(key, 255, desc);
        }
    }
    push_byte(key, 0, desc);
    push_byte(key, 0, desc);
}

fn raised(x: i64) -> u64 {
    if x < 0 { (x - i64::MIN) as u64 } else { HALF + x as u64 }
}
