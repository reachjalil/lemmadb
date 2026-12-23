// Generated from engine/lemma_core/src/quiet.rt by engine/tools/generate.py. Change it there.

//! Reading rows that nobody has used for long. They are in files, in pieces that are called leaves, and the engine
//! only knows where. It opens no file: if a call needs a leaf, it says which, and the caller asks again with its bytes.
//!
//! Every contract here holds for all files that have the rows which the list of leaves says.

use super::Db;
use super::heap::find;
use super::ops::{Op, decode_ops};
use crate::lemma_mvcc::visible;
use crate::lemma_row::Value;

/// The transaction that has made every quiet row, as it has every row after a start. Its number stands for all before.
const EARLIER: u64 = 1;

/// Where the bytes of a leaf are, and the lowest id that a row in it can have

pub struct Leaf {
    pub first: u64,
    pub file: u64,
    pub place: u64,
    pub size: u64,
}

pub enum Got {
    Answer(Option<Vec<Value>>),
    /// A leaf, by its place in the list of now. Ask again with its bytes.
    Need(usize),
}

/// The last leaf that begins at this id or before it. If the row is in a leaf, it is in this one.
fn leaf_of(leaves: &[Leaf], id: u64) -> Option<usize> {
    let mut at = None;
    for i in 0..leaves.len() {
        if id < leaves[i].first {
            return at;
        }
        at = Some(i);
    }
    at
}

/// The row with this id in the bytes of a leaf
fn row_in(bytes: &[u8], id: u64) -> Option<Vec<Value>> {
    let ops = decode_ops(bytes)?;
    'ops: for op in ops {
        if let Op::Put(_table, other, row) = op {
            if other == id {
                return Some(row);
            }
        }
    }
    None
}

/// What `Db::get` would say if the table's quiet rows were in memory too. `leaves` has where they are, and `brought` the
/// bytes of one leaf behind its file and its place there. The list can have changed since the question for that leaf.
pub fn get(db: &Db, leaves: &[Leaf], xid: u64, table: usize, id: u64, brought: Option<(u64, u64, &[u8])>) -> Got {
    let Some(at) = db.reader(xid, table) else {
        return Got::Answer(None);
    };
    if find(&db.tables[table].records, id).is_some() {
        return Got::Answer(db.get(xid, table, id));
    }
    let Some(place) = leaf_of(leaves, id) else {
        return Got::Answer(None);
    };
    let leaf = &leaves[place];
    if let Some((file, start, bytes)) = brought {
        if file == leaf.file && start == leaf.place {
            if visible(&db.status, &db.snapshot_of(at), EARLIER, 0) {
                return Got::Answer(row_in(bytes, id));
            }
            return Got::Answer(None);
        }
    }
    Got::Need(place)
}
