// Calls the smaller crates on random inputs, for engine/tools/agree.py --parts.
//
// Each line is the contract's left side with $1, $2 .. for the inputs, then the inputs, then the answer.
use lemma_exec::{Pred, count_sum, eval, filter, join_eq, min_max, sort_by, top_k};
use lemma_row::{Value, copy_row, compare, compare_rows, decode_row, encode_row};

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

fn main() {
    let args: Vec<u64> = std::env::args().skip(1).map(|x| x.parse().unwrap()).collect();
    let mut r = Random(args[0].wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    for _ in 0..args[1] {
        let (column, other, desc) = (r.below(3) as usize, r.below(3) as usize, r.below(2) == 1);
        match r.below(14) {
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
            }
            10 => {
                let (left, right) = (r.rows(8), r.rows(20));
                println!("joined $1 $2 $3 $4\t{column}\t{other}\t{left:?}\t{right:?}\t{:?}", join_eq(&left, &right, column, other));
            }
            11 => {
                let rows = r.rows(12);
                let (count, sum, overflow) = count_sum(&rows, column);
                println!("count_sum $1 $2\t{column}\t{rows:?}\t{:?}", (count, sum.map(Signed), overflow));
            }
            12 => {
                let rows = r.rows(12);
                println!("min_max $1 $2\t{column}\t{rows:?}\t{:?}", min_max(&rows, column));
            }
            _ => {
                let mut log = Vec::new();
                for lsn in 1..1 + r.below(4) {
                    let payload: Vec<u8> = (0..r.below(6)).map(|_| r.below(256) as u8).collect();
                    lemma_wal::append_frame(&mut log, if r.below(9) == 0 { 7 } else { lsn }, &payload);
                }
                r.damage(&mut log);
                println!("wal_recover $1\t{log:?}\t{:?}", lemma_wal::recover(&log));
            }
        }
    }
}
