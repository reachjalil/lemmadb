// Calls the smaller crates on random inputs, for engine/tools/agree.py --parts.
//
// Each line is the contract's left side with $1, $2 .. for the inputs, then the inputs, then the answer.
use lemma_exec::{Pred, count_sum, count_sum_lent, eval, filter, join_eq, min_max, min_max_lent, sort_by, top_k, top_lent};
use lemma_index::Index;
use lemma_lock::{Held, conflicts, deadlock, release_all, try_lock};
use lemma_mvcc::{Snapshot, horizon, removable, visible};
use lemma_row::{Value, copy_row, compare, compare_rows, decode_row, encode_row, push_row};

struct Random(u64);

/// Tells the reader of the output that this number is an integer of AnTT, and no natural number.
#[derive(Debug)]
struct Signed(i64);

impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) % n
    }

    fn value(&mut self) -> Value {
        match self.below(12) {
            0 | 1 => Value::Null,
            2 => Value::Flag(self.below(2) == 1),
            3 => Value::Int(if self.below(2) == 0 { i64::MIN } else { i64::MAX }),
            4 => Value::Int(((self.below(1 << 32) << 32) | self.below(1 << 32)) as i64),
            5..=8 => Value::Int(self.below(5) as i64 - 2),
            _ => Value::Text((0..self.below(4)).map(|_| [0, 1, 97, 255][self.below(4) as usize]).collect()),
        }
    }

    fn row(&mut self, width: u64) -> Vec<Value> {
        (0..width).map(|_| self.value()).collect()
    }

    fn rows(&mut self, count: u64) -> Vec<Vec<Value>> {
        (0..self.below(count)).map(|_| { let width = 1 + self.below(2); self.row(width) }).collect()
    }

    fn pred(&mut self, depth: u64) -> Pred {
        let column = self.below(3) as usize;
        match self.below(if depth == 0 { 4 } else { 9 }) {
            0 => Pred::IsNull(column),
            1..=3 => Pred::Compare(column, self.below(7) as u8, self.value()),
            4 | 5 => Pred::And(Box::new(self.pred(depth - 1)), Box::new(self.pred(depth - 1))),
            6 | 7 => Pred::Or(Box::new(self.pred(depth - 1)), Box::new(self.pred(depth - 1))),
            _ => Pred::Not(Box::new(self.pred(depth - 1))),
        }
    }

    fn held(&mut self) -> Held {
        Held { owner: self.below(4), object: self.below(2), mode: self.below(10) as u8 }
    }

    fn snapshot(&mut self) -> Snapshot {
        Snapshot { own: self.below(8), next: self.below(9), running: (0..self.below(4)).map(|_| self.below(8)).collect() }
    }

    fn pair(&mut self) -> (Vec<u8>, u64) {
        ((0..self.below(3)).map(|_| [0, 1, 97, 255][self.below(4) as usize]).collect(), self.below(9))
    }

    /// Changes, drops or adds some bytes, or none.
    fn damage(&mut self, bytes: &mut Vec<u8>) {
        match self.below(4) {
            0 if !bytes.is_empty() => {
                let at = self.below(bytes.len() as u64) as usize;
                bytes[at] ^= 1 << self.below(8);
            }
            1 => bytes.truncate(self.below(bytes.len() as u64 + 1) as usize),
            2 => bytes.push(self.below(256) as u8),
            _ => {}
        }
    }
}

fn copy(rows: &[Vec<Value>]) -> Vec<Vec<Value>> {
    rows.iter().map(|row| copy_row(row)).collect()
}

/// The same rows, each with some id
fn lent(rows: &[Vec<Value>]) -> Vec<(u64, &Vec<Value>)> {
    rows.iter().enumerate().map(|(i, row)| (i as u64, row)).collect()
}

fn locks(r: &mut Random) {
    let mut table: Vec<Held> = (0..r.below(6)).map(|_| r.held()).collect();
    let (before, new) = (format!("{table:?}"), r.held());
    match r.below(5) {
        0 => {
            let held = r.held().mode;
            println!("conflicts $1 $2\t{held}\t{}\t{}", new.mode, conflicts(held, new.mode));
        }
        1 => {
            release_all(&mut table, new.owner);
            println!("released $1 $2\t{}\t{before}\t{table:?}", new.owner);
        }
        2 => {
            let waits: Vec<(u64, u64)> = (0..r.below(9)).map(|_| (r.below(6), r.below(6))).collect();
            println!("deadlock $1 $2\t{waits:?}\t{}\t{}", new.owner, deadlock(&waits, new.owner));
        }
        _ => {
            let other = try_lock(&mut table, new.owner, new.object, new.mode);
            println!("try_lock $1 $2\t{new:?}\t{before}\t{:?}", (other, table));
        }
    }
}

fn snapshots(r: &mut Random) {
    let status: Vec<u8> = (0..r.below(9)).map(|_| [0, 1, 1, 2][r.below(4) as usize]).collect();
    let (xmin, xmax) = (r.below(9), if r.below(3) == 0 { 0 } else { r.below(9) });
    match r.below(4) {
        0 => {
            let (all, next): (Vec<Snapshot>, u64) = ((0..r.below(4)).map(|_| r.snapshot()).collect(), r.below(10));
            println!("horizon $1 $2\t{all:?}\t{next}\t{}", horizon(&all, next));
        }
        1 => {
            let old = r.below(10);
            println!("removable $1 $2 $3 $4\t{status:?}\t{old}\t{xmin}\t{xmax}\t{}", removable(&status, old, xmin, xmax));
        }
        _ => {
            let snap = r.snapshot();
            println!("visible $1 $2 $3 $4\t{status:?}\t{snap:?}\t{xmin}\t{xmax}\t{}", visible(&status, &snap, xmin, xmax));
        }
    }
}

/// One in four has enough pairs for several pages.
fn index(r: &mut Random) {
    let mut index = Index::new();
    for _ in 0..if r.below(4) == 0 { 400 } else { r.below(12) } {
        let (key, id) = r.pair();
        index.insert(key, id);
    }
    // No key is as long as this end.
    let (before, mut there) = (format!("{index:?}"), index.first_in(&[], &[255; 9], 1000));
    let (key, id) = if there.is_empty() || r.below(2) == 0 { r.pair() } else { there.swap_remove(r.below(there.len() as u64) as usize) };
    let limit = r.below(20) as usize;
    match r.below(5) {
        0 => {
            let is_new = index.insert(key.clone(), id);
            println!("index_insert $1 $2\t{:?}\t{before}\t{:?}", (key, id), (is_new, index));
        }
        1 => {
            let was_there = index.remove(&key, id);
            println!("index_remove $1 $2\t{:?}\t{before}\t{:?}", (key, id), (was_there, index));
        }
        2 => {
            let high = r.pair().0;
            println!("index_first $1 $2 $3 $4\t{key:?}\t{high:?}\t{limit}\t{before}\t{:?}", index.first_in(&key, &high, limit));
        }
        3 => {
            let high = r.pair().0;
            println!("index_last $1 $2 $3 $4\t{key:?}\t{high:?}\t{limit}\t{before}\t{:?}", index.last_in(&key, &high, limit));
        }
        _ => {
            let high = (r.below(3) > 0).then(|| r.pair().0);
            println!("index_range $1 $2 $3 $4\t{key:?}\t{high:?}\t{limit}\t{before}\t{:?}", index.range(&key, high.as_deref(), limit));
        }
    }
}

fn main() {
    let args: Vec<u64> = std::env::args().skip(1).map(|x| x.parse().unwrap()).collect();
    let mut r = Random(args[0].wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    for _ in 0..args[1] {
        let (column, other, desc) = (r.below(3) as usize, r.below(3) as usize, r.below(2) == 1);
        match r.below(24) {
            0 => {
                let (a, b) = (r.value(), r.value());
                println!("compare $1 $2\t{a:?}\t{b:?}\t{:?}", compare(&a, &b));
            }
            1 => {
                let (n, m) = (r.below(4), r.below(4));
                let (a, b) = (r.row(n), r.row(m));
                println!("compare_rows $1 $2\t{a:?}\t{b:?}\t{:?}", compare_rows(&a, &b));
            }
            2 => {
                let n = r.below(12);
                let row = r.row(n);
                println!("encode_row $1\t{row:?}\t{:?}", encode_row(&row));
                let mut out = vec![7; r.below(3) as usize];
                let (before, fits) = (format!("{out:?}"), push_row(&mut out, &row));
                println!("push_row $1 $2\t{before}\t{row:?}\t{:?}", (fits, out));
            }
            3 | 4 => {
                let n = r.below(10);
                let mut bytes = encode_row(&r.row(n)).unwrap();
                r.damage(&mut bytes);
                println!("decode_row $1\t{bytes:?}\t{:?}", decode_row(&bytes));
            }
            5 => {
                let n = r.below(4);
                let row = r.row(n);
                let desc: Vec<bool> = (0..n + u64::from(r.below(9) == 0)).map(|_| r.below(2) == 1).collect();
                println!("encode_key $1 $2\t{row:?}\t{desc:?}\t{:?}", lemma_key::encode_key(&row, &desc));
            }
            6 => {
                let (pred, n) = (r.pred(3), 1 + r.below(3));
                let row = r.row(n);
                println!("truth $1 $2\t{pred:?}\t{row:?}\t{:?}", eval(&pred, &row));
            }
            7 => {
                let (pred, rows) = (r.pred(2), r.rows(9));
                println!("where_true $1 $2\t{pred:?}\t{rows:?}\t{:?}", filter(copy(&rows), &pred));
            }
            8 => {
                let rows = r.rows(24);
                println!("sort (ahead $1 $2) $3\t{column}\t{desc}\t{rows:?}\t{:?}", sort_by(copy(&rows), column, desc));
            }
            9 => {
                let (rows, k) = (r.rows(24), r.below(12) as usize);
                println!("take $4 (sort (ahead $1 $2) $3)\t{column}\t{desc}\t{rows:?}\t{k}\t{:?}", top_k(copy(&rows), column, desc, k));
                println!("top_lent $1 $2 $3 $4\t{column}\t{desc}\t{rows:?}\t{k}\t{:?}", top_lent(&lent(&rows), column, desc, k));
            }
            10 => {
                let (left, right) = (r.rows(8), r.rows(20));
                println!("joined $1 $2 $3 $4\t{column}\t{other}\t{left:?}\t{right:?}\t{:?}", join_eq(&left, &right, column, other));
            }
            11 => {
                let rows = r.rows(12);
                let (count, sum, overflow) = count_sum(&rows, column);
                println!("count_sum $1 $2\t{column}\t{rows:?}\t{:?}", (count, sum.map(Signed), overflow));
                let (count, sum, overflow) = count_sum_lent(&lent(&rows), column);
                println!("count_sum_lent $1 $2\t{column}\t{rows:?}\t{:?}", (count, sum.map(Signed), overflow));
            }
            12 => {
                let rows = r.rows(12);
                println!("min_max $1 $2\t{column}\t{rows:?}\t{:?}", min_max(&rows, column));
                println!("min_max_lent $1 $2\t{column}\t{rows:?}\t{:?}", min_max_lent(&lent(&rows), column));
            }
            13 => {
                let mut log = Vec::new();
                for lsn in 1..1 + r.below(4) {
                    let payload: Vec<u8> = (0..r.below(6)).map(|_| r.below(256) as u8).collect();
                    lemma_wal::append_frame(&mut log, if r.below(9) == 0 { 7 } else { lsn }, &payload);
                }
                r.damage(&mut log);
                println!("wal_recover $1\t{log:?}\t{:?}", lemma_wal::recover(&log));
            }
            14..=17 => locks(&mut r),
            18..=20 => snapshots(&mut r),
            _ => index(&mut r),
        }
    }
}
