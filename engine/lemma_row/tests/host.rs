//! Compares rows with plain references that share no code with them.
use lemma_row::{Value, compare, compare_rows, copy_row, copy_value, decode_row, encode_row, push_row};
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
fn give(row: &[V]) -> Vec<Value> {
    row.iter().map(value).collect()
}
fn take(row: &[Value]) -> Vec<V> {
    row.iter().map(plain).collect()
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
        const LIKELY: [u8; 10] = [0, 0, 1, 4, 9, 97, 127, 128, 254, 255];
        if self.below(3) == 0 { self.next() as u8 } else { LIKELY[self.below(10)] }
    }
    fn value(&mut self) -> V {
        match self.below(9) {
            0 | 1 => Null,
            2 => Flag(self.below(2) == 1),
            3 => Int(self.next() as i64),
            4 => Int(self.below(5) as i64 - 2),
            5 => Int([i64::MIN, i64::MIN + 1, -256, 255, 1 << 32, i64::MAX - 1, i64::MAX][self.below(7)]),
            6 => Text(vec![]),
            _ => {
                let most = if self.below(40) == 0 { 300 } else { 5 };
                Text((0..self.below(most)).map(|_| self.byte()).collect())
            }
        }
    }
    fn row(&mut self, most: usize) -> Vec<V> {
        (0..self.below(most + 1)).map(|_| self.value()).collect()
    }
}

// References.

/// The derived order of tuples and vectors, with NULL last.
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
fn order_rows(a: &[V], b: &[V]) -> Ordering {
    let differs = a.iter().zip(b).map(|(x, y)| order(x, y)).find(|o| o.is_ne());
    differs.unwrap_or(a.len().cmp(&b.len()))
}
fn code(o: Ordering) -> u8 {
    (o as i8 + 1) as u8
}

/// The engine's writer: the header and an empty bitmap first, and then bits set in place.
fn reference_encode(row: &[V]) -> Option<Vec<u8>> {
    let count = u16::try_from(row.len()).ok()?;
    let mut out = vec![1];
    out.extend(count.to_le_bytes());
    out.resize(3 + row.len().div_ceil(8), 0);
    for (i, v) in row.iter().enumerate() {
        match v {
            Null => out[3 + (i >> 3)] |= 1 << (i & 7),
            Flag(b) => out.extend([1, *b as u8]),
            Int(n) => {
                out.push(4);
                out.extend((0..8).map(|k| (n >> (8 * k)) as u8));
            }
            Text(t) => {
                out.push(9);
                let mut left = t.len();
                loop {
                    let digit = (left & 127) as u8;
                    left >>= 7;
                    out.push(if left > 0 { digit | 128 } else { digit });
                    if left == 0 {
                        break;
                    }
                }
                out.extend(t);
            }
        }
    }
    Some(out)
}

/// As lenient as the engine: it ignores padding bits and trailing bytes, and accepts long
/// spellings of a length and any boolean byte.
fn lenient_decode(bytes: &[u8]) -> Option<Vec<V>> {
    if *bytes.first()? != 1 {
        return None;
    }
    let count = u16::from_le_bytes(bytes.get(1..3)?.try_into().ok()?) as usize;
    let mut at = 3 + count.div_ceil(8);
    let bitmap = bytes.get(3..at)?;
    let mut row = vec![];
    for i in 0..count {
        if bitmap[i >> 3] & (1 << (i & 7)) != 0 {
            row.push(Null);
            continue;
        }
        let tag = *bytes.get(at)?;
        at += 1;
        row.push(match tag {
            1 => {
                at += 1;
                Flag(*bytes.get(at - 1)? != 0)
            }
            4 => {
                at += 8;
                Int(i64::from_le_bytes(bytes.get(at - 8..at)?.try_into().ok()?))
            }
            9 => {
                let (mut length, mut shift) = (0u64, 0);
                loop {
                    let byte = *bytes.get(at)?;
                    at += 1;
                    length |= ((byte & 127) as u64) << shift;
                    shift += 7;
                    if byte < 128 {
                        break;
                    }
                    if shift > 56 {
                        return None;
                    }
                }
                let end = at.checked_add(length as usize)?;
                let text = bytes.get(at..end)?.to_vec();
                at = end;
                Text(text)
            }
            _ => return None,
        });
    }
    Some(row)
}

/// The strict reader is the lenient one, less all bytes that the writer would not give.
fn reference_decode(bytes: &[u8]) -> Option<Vec<V>> {
    lenient_decode(bytes).filter(|row| reference_encode(row).as_deref() == Some(bytes))
}

fn check_decode(bytes: &[u8]) -> bool {
    let found = decode_row(bytes).map(|row| take(&row));
    assert_eq!(found, reference_decode(bytes), "decode {bytes:?}");
    found.is_some()
}
fn check_row(row: &[V]) -> Vec<u8> {
    let given = give(row);
    let bytes = encode_row(&given).expect("it fits");
    assert_eq!(Some(&bytes), reference_encode(row).as_ref(), "encode {row:?}");
    let mut out = vec![7, 8];
    assert!(push_row(&mut out, &given), "push {row:?}");
    assert_eq!((&out[..2], &out[2..]), (&[7, 8][..], &bytes[..]), "push {row:?}");
    assert_eq!(decode_row(&bytes).map(|r| take(&r)).as_deref(), Some(row), "round trip");
    assert_eq!(take(&copy_row(&given)), row, "copy");
    assert_eq!(take(&given), row, "the row that was read has changed");
    bytes
}

fn pool() -> Vec<V> {
    let mut all = vec![Null, Flag(false), Flag(true)];
    all.extend([i64::MIN, i64::MIN + 1, -(1 << 32), -256, -255, -2, -1, 0].map(Int));
    all.extend([1, 2, 127, 128, 255, 256, 1 << 32, i64::MAX - 1, i64::MAX].map(Int));
    let texts: [&[u8]; 14] = [
        b"", b"\0", b"\0\0", b"\0\xff", b"\0a", b"a", b"a\0", b"a\0b", b"ab", b"b", b"\x7f", b"\x80",
        b"\xff", b"\xff\xff",
    ];
    all.extend(texts.map(|t| Text(t.to_vec())));
    all
}
/// All rows of up to `most` columns with these values
fn rows_of(values: &[V], most: usize) -> Vec<Vec<V>> {
    let mut all = vec![vec![]];
    let mut from = 0;
    for _ in 0..most {
        let end = all.len();
        for i in from..end {
            for v in values {
                let mut longer = all[i].clone();
                longer.push(v.clone());
                all.push(longer);
            }
        }
        from = end;
    }
    all
}

#[test]
fn every_pair_of_values_compares_as_the_reference() {
    let all = pool();
    for a in &all {
        assert_eq!(plain(&copy_value(&value(a))), *a);
        for b in &all {
            assert_eq!(compare(&value(a), &value(b)), code(order(a, b)), "{a:?} {b:?}");
        }
    }
}

#[test]
fn every_pair_of_small_rows_compares_as_the_reference() {
    let few = [Null, Flag(true), Int(-1), Int(3), Text(vec![]), Text(vec![0]), Text(vec![255])];
    let rows = rows_of(&few, 3);
    let given: Vec<_> = rows.iter().map(|r| give(r)).collect();
    for (a, x) in rows.iter().zip(&given) {
        for (b, y) in rows.iter().zip(&given) {
            assert_eq!(compare_rows(x, y), code(order_rows(a, b)), "{a:?} {b:?}");
        }
    }
}

#[test]
fn random_rows_compare_as_the_reference() {
    let mut random = Random(0x9e37_79b9_7f4a_7c15);
    let mut seen = [0; 3];
    for _ in 0..200_000 {
        let a = random.row(6);
        // Mostly a near copy, so that the difference is late.
        let mut b = if random.below(4) == 0 { random.row(6) } else { a.clone() };
        if !b.is_empty() && random.below(3) > 0 {
            let i = random.below(b.len());
            match &mut b[i] {
                Text(t) if !t.is_empty() => {
                    let k = random.below(t.len());
                    t[k] = random.byte();
                }
                Int(n) => *n = n.wrapping_add(random.below(3) as i64 - 1),
                v => *v = random.value(),
            }
        } else if random.below(3) == 0 {
            b.pop();
        }
        let found = compare_rows(&give(&a), &give(&b));
        assert_eq!(found, code(order_rows(&a, &b)), "{a:?} {b:?}");
        seen[found as usize] += 1;
    }
    assert!(seen.iter().all(|n| *n > 20_000), "{seen:?}");
}

#[test]
fn every_small_row_is_written_as_the_engine_does() {
    for v in pool() {
        check_row(&[v]);
    }
    for row in rows_of(&[Null, Flag(false), Flag(true), Int(-2), Text(vec![]), Text(vec![0, 255])], 5) {
        check_row(&row);
    }
    assert_eq!(check_row(&[]), [1, 0, 0]);
    assert_eq!(
        check_row(&[Int(-2), Null, Text(b"a\0".to_vec()), Flag(true)]),
        [1, 4, 0, 2, 4, 254, 255, 255, 255, 255, 255, 255, 255, 9, 2, 97, 0, 1, 1]
    );
}

#[test]
fn every_mask_of_up_to_seventeen_columns_comes_back() {
    for columns in 0..=17usize {
        let step = if columns > 12 { 7 } else { 1 };
        for mask in (0..1u32 << columns).step_by(step) {
            let row: Vec<V> =
                (0..columns).map(|i| if mask >> i & 1 == 1 { Null } else { Flag(i % 3 == 0) }).collect();
            check_row(&row);
        }
    }
}

#[test]
fn random_rows_come_back_and_damage_is_judged_as_the_reference_does() {
    let mut random = Random(0x0123_4567_89ab_cdef);
    let (mut accepted, mut refused) = (0, 0);
    for turn in 0..120_000 {
        let row = random.row(if turn % 50 == 0 { 40 } else { 7 });
        let bytes = check_row(&row);
        let mut damaged = bytes.clone();
        match random.below(4) {
            0 => damaged.truncate(random.below(bytes.len())),
            1 => damaged.push(random.byte()),
            2 => {
                let i = random.below(bytes.len());
                damaged[i] ^= 1 << random.below(8);
            }
            _ => {
                let i = random.below(bytes.len());
                damaged[i] = random.byte();
            }
        }
        if check_decode(&damaged) { accepted += 1 } else { refused += 1 }
    }
    assert!(accepted > 5_000 && refused > 50_000, "{accepted} {refused}");
}

#[test]
fn every_truncation_and_every_trailing_byte_is_refused() {
    let row = [Int(i64::MIN), Null, Text(vec![7; 130]), Flag(true), Text(vec![]), Int(i64::MAX)];
    let bytes = check_row(&row);
    for end in 0..bytes.len() {
        assert!(!check_decode(&bytes[..end]));
    }
    for extra in 0..=255 {
        let mut longer = bytes.clone();
        longer.push(extra);
        assert!(!check_decode(&longer));
    }
    for i in 0..bytes.len() {
        for byte in 0..=255 {
            let mut changed = bytes.clone();
            changed[i] = byte;
            check_decode(&changed);
        }
    }
}

#[test]
fn every_short_input_is_judged_as_the_reference_does() {
    const LIKELY: [u8; 9] = [0, 1, 2, 3, 4, 9, 128, 129, 255];
    let mut accepted = 0;
    for columns in 0..=3 {
        for length in 0..=6u32 {
            for n in 0..9usize.pow(length) {
                let mut bytes = vec![1, columns, 0];
                let mut left = n;
                for _ in 0..length {
                    bytes.push(LIKELY[left % 9]);
                    left /= 9;
                }
                accepted += check_decode(&bytes) as u32;
            }
        }
    }
    assert!(accepted > 50, "{accepted}");
    for a in 0..=255 {
        for b in 0..=255 {
            check_decode(&[a, b]);
            check_decode(&[a, b, 0]);
            check_decode(&[1, a, 0, b]);
            check_decode(&[1, 9, 0, a, b]);
            check_decode(&[1, 0, a, b]);
            check_decode(&[1, 1, 0, 0, a, b]);
            check_decode(&[1, 1, 0, 0, 9, a, b]);
            check_decode(&[1, 1, 0, 0, 9, a, b, 5]);
        }
    }
}

#[test]
fn a_length_has_one_spelling() {
    for length in [0, 1, 126, 127, 128, 129, 255, 256, 16_383, 16_384, 16_385, 2_097_151, 2_097_152] {
        let bytes = check_row(&[Text(vec![0xff; length]), Null]);
        let digits = bytes.len() - length - 5;
        assert_eq!(digits, [128, 16_384, 2_097_152].iter().filter(|n| length >= **n).count() + 1);
        // The same length with one more digit, which is 0
        let mut longer = bytes.clone();
        longer[4 + digits] |= 128;
        longer.insert(5 + digits, 0);
        assert!(lenient_decode(&longer).is_some());
        assert!(!check_decode(&longer));
    }
    let long = |digits: &[u8]| [&[1, 1, 0, 0, 9], digits, &[7; 200]].concat();
    for digits in [&[255, 255, 255, 255, 15][..], &[255, 255, 255, 255, 16], &[128; 5], &[255; 5], &[255; 9]] {
        assert!(!check_decode(&long(digits)));
    }
    // 2^32 is 0 in a u32, and would be the empty text.
    assert!(decode_row(&[1, 1, 0, 0, 9, 128, 128, 128, 128, 16]).is_none());
}

#[test]
fn the_column_count_stops_at_sixteen_bits() {
    let nulls = |n: usize| (0..n).map(|_| Value::Null).collect::<Vec<_>>();
    for n in [255, 256, 257, 65_535] {
        let mut row = vec![Null; n];
        row[n - 1] = Int(5);
        row[n / 2] = Flag(true);
        check_row(&row);
    }
    assert!(encode_row(&nulls(65_535)).is_some());
    assert!(encode_row(&nulls(65_536)).is_none());
    assert!(encode_row(&nulls(65_537)).is_none());
    let mut out = vec![7];
    assert!(push_row(&mut out, &nulls(65_535)) && out.len() == 1 + 3 + 8_192);
    out.truncate(1);
    assert!(!push_row(&mut out, &nulls(65_536)) && !push_row(&mut out, &nulls(65_537)));
    assert_eq!(out, [7], "a row that doesn't fit leaves something");
}
