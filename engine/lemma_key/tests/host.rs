//! Compares keys with a plain writer, and the order of keys with the order of rows.
use lemma_key::encode_key;
use lemma_row::Value;
use std::cmp::Ordering;

#[derive(Clone, Debug, PartialEq)]
enum V {
    Null,
    Flag(bool),
    Int(i64),
    Text(Vec<u8>),
}
use V::{Flag, Int, Null, Text};

fn give(row: &[V]) -> Vec<Value> {
    let value = |v: &V| match v {
        Null => Value::Null,
        Flag(b) => Value::Flag(*b),
        Int(n) => Value::Int(*n),
        Text(t) => Value::Text(t.clone()),
    };
    row.iter().map(value).collect()
}

struct Random(u64);
impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: usize) -> usize {
        ((self.next() >> 11) % n as u64) as usize
    }
    fn byte(&mut self) -> u8 {
        const LIKELY: [u8; 8] = [0, 0, 0, 1, 97, 254, 255, 255];
        if self.below(4) == 0 { self.next() as u8 } else { LIKELY[self.below(8)] }
    }
    fn value(&mut self) -> V {
        match self.below(9) {
            0 => Null,
            1 => Flag(self.below(2) == 1),
            2 => Int(self.next() as i64),
            3 => Int(self.below(5) as i64 - 2),
            4 => Int([i64::MIN, i64::MIN + 1, -256, 255, 1 << 32, i64::MAX - 1, i64::MAX][self.below(7)]),
            _ => Text((0..self.below(6)).map(|_| self.byte()).collect()),
        }
    }
}

// References.

/// The engine's writer: all of a column goes in ascending, and is then flipped in place.
fn reference(row: &[V], desc: &[bool]) -> Option<Vec<u8>> {
    if row.len() != desc.len() {
        return None;
    }
    let mut out = vec![];
    for (v, desc) in row.iter().zip(desc) {
        let start = out.len();
        match v {
            Null => out.push(0xff),
            Flag(b) => out.extend([0x01, *b as u8]),
            Int(n) => {
                out.push(0x02);
                out.extend(((*n as u64) ^ (1 << 63)).to_be_bytes());
            }
            Text(t) => {
                out.push(0x06);
                let escaped = t.split(|b| *b == 0).collect::<Vec<_>>().join(&[0x00, 0xff][..]);
                out.extend(escaped);
                out.extend([0, 0]);
            }
        }
        if *desc {
            out[start..].iter_mut().for_each(|b| *b = !*b);
        }
    }
    Some(out)
}

fn order(a: &V, b: &V) -> Ordering {
    fn key(v: &V) -> (u8, bool, i64, &[u8]) {
        match v {
            Flag(b) => (0, *b, 0, &[]),
            Int(n) => (1, false, *n, &[]),
            Text(t) => (2, false, 0, t),
            Null => (3, false, 0, &[]),
        }
    }
    key(a).cmp(&key(b))
}
/// For two rows of one length
fn order_rows(a: &[V], b: &[V], desc: &[bool]) -> Ordering {
    for i in 0..a.len() {
        let found = if desc[i] { order(&b[i], &a[i]) } else { order(&a[i], &b[i]) };
        if found.is_ne() {
            return found;
        }
    }
    Ordering::Equal
}

fn key(row: &[V], desc: &[bool]) -> Vec<u8> {
    let found = encode_key(&give(row), desc);
    assert_eq!(found, reference(row, desc), "{row:?} {desc:?}");
    found.expect("the lengths are equal")
}
fn check_pair(a: &[V], b: &[V], x: &[u8], y: &[u8], desc: &[bool]) -> Ordering {
    let expected = order_rows(a, b, desc);
    assert_eq!(x.cmp(y), expected, "{a:?} {b:?} {desc:?}");
    assert_eq!(x == y, a == b, "{a:?} {b:?} {desc:?}");
    assert!(x == y || !y.starts_with(x), "{a:?} is a prefix of {b:?} {desc:?}");
    expected
}
/// Compares all pairs of these rows, in each of the directions.
fn check_all(rows: &[Vec<V>], columns: usize) {
    for mask in 0..1u32 << columns {
        let desc: Vec<bool> = (0..columns).map(|i| mask >> i & 1 == 1).collect();
        let keys: Vec<_> = rows.iter().map(|r| key(r, &desc)).collect();
        for (a, x) in rows.iter().zip(&keys) {
            for (b, y) in rows.iter().zip(&keys) {
                check_pair(a, b, x, y, &desc);
            }
        }
    }
}
fn rows_of(values: &[V], columns: usize) -> Vec<Vec<V>> {
    let mut rows = vec![vec![]];
    for _ in 0..columns {
        rows = rows
            .iter()
            .flat_map(|r: &Vec<V>| values.iter().map(|v| [&r[..], std::slice::from_ref(v)].concat()))
            .collect();
    }
    rows
}

#[test]
fn known_keys() {
    let min = [2, 0, 0, 0, 0, 0, 0, 0, 0];
    assert_eq!(key(&[], &[]), []);
    assert_eq!(key(&[Int(i64::MIN)], &[false]), min);
    assert_eq!(key(&[Int(i64::MAX)], &[true]), [253, 0, 0, 0, 0, 0, 0, 0, 0]);
    assert_eq!(key(&[Int(-1)], &[false]), [2, 127, 255, 255, 255, 255, 255, 255, 255]);
    assert_eq!(key(&[Text(b"a\0b".to_vec()), Null], &[false, true]), [6, 97, 0, 255, 98, 0, 0, 0]);
    assert_eq!(key(&[Text(vec![]), Flag(true)], &[true, false]), [249, 255, 255, 1, 1]);
}

#[test]
fn every_pair_of_single_values_keeps_its_order() {
    let mut all = vec![Null, Flag(false), Flag(true)];
    all.extend([i64::MIN, i64::MIN + 1, -(1 << 32), -257, -256, -255, -2, -1, 0].map(Int));
    all.extend([1, 2, 127, 128, 255, 256, 257, 1 << 32, i64::MAX - 1, i64::MAX].map(Int));
    // Every text of up to 4 bytes over 5 that matter to the escape
    for length in 0..=4u32 {
        for mut n in 0..5usize.pow(length) {
            let mut text = vec![];
            for _ in 0..length {
                text.push([0, 1, 97, 254, 255][n % 5]);
                n /= 5;
            }
            all.push(Text(text));
        }
    }
    check_all(&all.into_iter().map(|v| vec![v]).collect::<Vec<_>>(), 1);
}

#[test]
fn every_pair_of_small_rows_keeps_its_order_in_every_direction() {
    let few = [Null, Flag(false), Flag(true), Int(-1), Int(0), Text(vec![]), Text(vec![0]), Text(vec![0, 0]),
        Text(vec![255]), Text(vec![0, 255]), Text(vec![1])];
    check_all(&rows_of(&few, 2), 2);
    check_all(&rows_of(&[Null, Flag(true), Int(7), Text(vec![]), Text(vec![0]), Text(vec![255])], 3), 3);
}

#[test]
fn random_rows_keep_their_order() {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let mut seen = [0; 3];
    for _ in 0..300_000 {
        let columns = random.below(5);
        let a: Vec<V> = (0..columns).map(|_| random.value()).collect();
        let desc: Vec<bool> = (0..columns).map(|_| random.below(2) == 1).collect();
        let mut b = a.clone();
        if columns > 0 && random.below(8) > 0 {
            // Changes one column a little, so that what is before it is equal.
            let i = random.below(columns);
            let byte = random.byte();
            match &mut b[i] {
                Int(n) => *n = n.wrapping_add(1 << random.below(63)),
                Text(t) if random.below(2) == 0 => t.push(byte),
                Text(t) if !t.is_empty() => {
                    let k = random.below(t.len());
                    t[k] = byte;
                }
                v => *v = random.value(),
            }
            for later in &mut b[i + 1..] {
                *later = random.value();
            }
        }
        let found = check_pair(&a, &b, &key(&a, &desc), &key(&b, &desc), &desc);
        seen[(found as i8 + 1) as usize] += 1;
    }
    assert!(seen.iter().all(|n| *n > 40_000), "{seen:?}");
}

#[test]
fn every_length_that_differs_is_refused() {
    for columns in 0..6 {
        for flags in 0..6 {
            let row = vec![Int(columns as i64); columns];
            let found = encode_key(&give(&row), &vec![true; flags]);
            assert_eq!(found.is_some(), columns == flags);
            assert_eq!(found, reference(&row, &vec![true; flags]));
        }
    }
}

#[test]
fn a_long_text_and_a_wide_row() {
    let long: Vec<u8> = (0..100_000u32).map(|i| (i % 7 * 51) as u8).collect();
    key(&[Text(long.clone()), Text(vec![0; 70_000]), Text(vec![255; 70_000])], &[false, true, false]);
    let wide: Vec<V> = (0..70_000).map(|i| if i % 3 == 0 { Null } else { Int(i) }).collect();
    let desc: Vec<bool> = (0..70_000).map(|i| i % 2 == 0).collect();
    key(&wide, &desc);
}
