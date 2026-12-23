//! Compares the index with `BTreeSet<(Vec<u8>, u64)>`, which shares no code with it.
use lemma_index::Index;
use std::collections::BTreeSet;
use std::time::Instant;

const PAGE: usize = 128;

/// SplitMix64, so that each run is the same.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

type Pair = (Vec<u8>, u64);

/// The index and its reference take the same operations.
#[derive(Default)]
struct Both {
    index: Option<Index>,
    model: BTreeSet<Pair>,
    operations: usize,
}

impl Both {
    fn index(&mut self) -> &mut Index {
        self.index.get_or_insert_with(Index::new)
    }

    fn insert(&mut self, key: &[u8], id: u64) {
        let got = self.index().insert(key.to_vec(), id);
        assert_eq!(got, self.model.insert((key.to_vec(), id)), "insert {key:?} {id}");
        self.operations += 1;
    }

    fn remove(&mut self, key: &[u8], id: u64) {
        let got = self.index().remove(key, id);
        assert_eq!(got, self.model.remove(&(key.to_vec(), id)), "remove {key:?} {id}");
        self.operations += 1;
    }

    fn expected(&self, low: &[u8], high: Option<&[u8]>, limit: usize) -> Vec<u64> {
        self.model
            .iter()
            .filter(|(key, _)| key.as_slice() >= low && high.is_none_or(|high| key.as_slice() < high))
            .take(limit)
            .map(|pair| pair.1)
            .collect()
    }

    fn range(&mut self, low: &[u8], high: Option<&[u8]>, limit: usize) {
        // The pairs themselves, from both ends. No key here is over this one.
        let top = high.unwrap_or(&[255; 9]);
        let pairs: Vec<Pair> = self.model.iter().filter(|(key, _)| low <= &key[..] && &key[..] < top).cloned().collect();
        let few = limit.min(pairs.len());
        assert_eq!(self.index().first_in(low, top, limit), pairs[..few], "first {low:?} {top:?} {limit}");
        assert_eq!(self.index().last_in(low, top, limit), pairs[pairs.len() - few..], "last {low:?} {top:?} {limit}");
        let got = self.index().range(low, high, limit);
        assert_eq!(got, self.expected(low, high, limit), "range {low:?} {high:?} {limit}");
        self.operations += 1;
    }

    /// The pages' sizes, the whole list, and the ids of each key.
    fn check(&mut self) {
        let sizes = self.index().pages();
        assert!(sizes.iter().all(|&n| 0 < n && n <= PAGE), "page sizes {sizes:?}");
        assert_eq!(sizes.iter().sum::<usize>(), self.model.len());
        assert_eq!(self.index().len(), self.model.len());
        self.range(b"", None, usize::MAX);
        let keys: BTreeSet<Vec<u8>> = self.model.iter().map(|pair| pair.0.clone()).collect();
        let step = keys.len() / 40 + 1;
        for key in keys.iter().step_by(step) {
            // The least key after `key` is `key` with a 0 at its end.
            let after = [key.as_slice(), &[0]].concat();
            self.range(key, Some(&after), usize::MAX);
        }
    }
}

const FEW: [&[u8]; 14] = [
    b"", b"\0", b"\0\0", b"a", b"a\0", b"ab", b"abc", b"abd", b"b", b"ba", b"\x7f", b"\x80", b"\xff", b"\xff\xff",
];

fn any_key(random: &mut Random, longest: usize) -> Vec<u8> {
    const BYTES: [u8; 6] = [0, 1, b'a', 127, 128, 255];
    let length = random.below(longest + 1);
    (0..length).map(|_| BYTES[random.below(BYTES.len())]).collect()
}

/// `inserts` of 100 changes insert. A key is one of `FEW`, or has up to `longest` bytes.
fn churn(both: &mut Both, random: &mut Random, turns: usize, inserts: usize, longest: usize, ids: usize) {
    for turn in 0..turns {
        let key = if longest == 0 { FEW[random.below(FEW.len())].to_vec() } else { any_key(random, longest) };
        let id = random.below(ids) as u64;
        match random.below(100) {
            90.. => {
                let high = if longest == 0 { FEW[random.below(FEW.len())].to_vec() } else { any_key(random, longest) };
                let limit = [0, 1, 2, 7, 127, 128, 129, 300, usize::MAX][random.below(9)];
                both.range(&key, if random.below(4) == 0 { None } else { Some(&high) }, limit);
            }
            n if n < inserts => both.insert(&key, id),
            n if n % 2 == 0 && !both.model.is_empty() => {
                // One that is there, near a random place.
                let near = (key, id);
                let pair = both.model.range(near..).next().or(both.model.first()).unwrap().clone();
                both.remove(&pair.0, pair.1);
            }
            _ => both.remove(&key, id),
        }
        if turn % 512 == 511 {
            both.check();
        }
    }
    both.check();
}

#[test]
fn random_operations_match_the_reference() {
    let mut operations = 0;
    for seed in 0..6 {
        let mut random = Random(seed);
        // Few keys with many ids each, keys that are prefixes of each other, and many short keys.
        for (longest, ids) in [(0, 400), (2, 60), (5, 8), (3, 1 << 20)] {
            let mut both = Both::default();
            churn(&mut both, &mut random, 5000, 75, longest, ids);
            churn(&mut both, &mut random, 3000, 45, longest, ids);
            churn(&mut both, &mut random, 3000, 10, longest, ids);
            churn(&mut both, &mut random, 1000, 60, longest, ids);
            operations += both.operations;
        }
    }
    assert!(operations >= 200_000, "only {operations} operations");
    println!("{operations} random operations");
}

fn number(n: u64) -> Vec<u8> {
    n.to_be_bytes().to_vec()
}

#[test]
fn pages_fill_and_empty_in_every_order() {
    const N: u64 = 3000;
    let orders: [fn(u64) -> u64; 3] = [|n| n, |n| N - 1 - n, |n| n * 1117 % N];
    for insert in orders {
        for remove in orders {
            for keys in [1, 7, N] {
                let mut both = Both::default();
                for n in 0..N {
                    both.insert(&number(insert(n) % keys), insert(n));
                    if n % 700 == 0 {
                        both.check();
                    }
                }
                both.check();
                for n in 0..N {
                    both.remove(&number(remove(n) % keys), remove(n));
                    both.remove(&number(remove(n) % keys), remove(n));
                    if n % 700 == 0 {
                        both.check();
                    }
                }
                assert_eq!(both.index().len(), 0);
                assert_eq!(both.index().pages(), Vec::<usize>::new());
                both.insert(b"again", 1);
                both.check();
            }
        }
    }
}

#[test]
fn ranges_take_every_limit() {
    let mut both = Both::default();
    for n in 0..400u64 {
        both.insert(FEW[n as usize % FEW.len()], n / 3);
    }
    let all = both.model.len();
    assert!(both.index().pages().len() > 2);
    for limit in (0..=all + 2).chain([usize::MAX]) {
        both.range(b"", None, limit);
        both.range(b"a", Some(b"b"), limit);
        both.range(b"\0", Some(b"\xff"), limit);
    }
    for low in FEW {
        both.range(low, None, usize::MAX);
        for high in FEW {
            for limit in [0, 1, 28, 29, usize::MAX] {
                both.range(low, Some(high), limit);
            }
        }
    }
}

#[test]
fn one_page_splits_in_half() {
    let mut index = Index::new();
    assert_eq!(index.pages(), Vec::<usize>::new());
    assert_eq!(index.range(b"", None, 5), Vec::<u64>::new());
    assert!(!index.remove(b"", 0));
    for id in 0..PAGE as u64 {
        assert!(index.insert(b"k".to_vec(), id));
    }
    assert_eq!(index.pages(), [PAGE]);
    // Its place is the last but one, so this isn't a list that only grows at its end.
    assert!(index.remove(b"k", PAGE as u64 - 2));
    assert!(index.insert(b"l".to_vec(), 0));
    assert!(index.insert(b"k".to_vec(), u64::MAX));
    assert_eq!(index.pages(), [PAGE / 2, PAGE / 2 + 1]);
    assert!(!index.insert(b"k".to_vec(), u64::MAX));
    for id in 0..PAGE as u64 / 2 {
        assert!(index.remove(b"k", id));
    }
    assert_eq!(index.pages(), [PAGE / 2 + 1]);
}

#[test]
fn keys_that_rise_leave_full_pages() {
    let mut index = Index::new();
    for id in 0..3 * PAGE as u64 + 1 {
        assert!(index.insert(number(id), id));
    }
    assert_eq!(index.pages(), [PAGE, PAGE, PAGE, 1]);
    // In front of a full page there is no such place, and it is cut in the middle.
    assert!(index.insert(Vec::new(), 0));
    assert_eq!(index.pages(), [PAGE / 2, PAGE / 2 + 1, PAGE, PAGE, 1]);
    assert_eq!(index.range(b"", None, usize::MAX), Vec::from_iter([0].into_iter().chain(0..3 * PAGE as u64 + 1)));
}

/// Run it alone with `--ignored --nocapture`. A lookup is the first id at or after a key.
#[test]
#[ignore]
fn timing() {
    println!("{:>9} {:>14} {:>14} {:>14} {:>14}", "entries", "index lookup", "BTreeSet", "index insert", "BTreeSet");
    for size in [1_000u64, 100_000, 1_000_000] {
        let mut random = Random(7);
        let pairs: Vec<Pair> = (0..size).map(|id| (number(random.next()), id)).collect();
        let (mut index, mut model) = (Index::new(), BTreeSet::new());
        let copies = pairs.clone();
        let start = Instant::now();
        for (key, id) in copies {
            index.insert(key, id);
        }
        let index_insert = start.elapsed();
        let copies = pairs.clone();
        let start = Instant::now();
        for pair in copies {
            model.insert(pair);
        }
        let model_insert = start.elapsed();

        let looks = 200_000;
        let wanted: Vec<Pair> = (0..looks).map(|_| (pairs[random.below(pairs.len())].0.clone(), 0)).collect();
        let mut best = [f64::MAX; 2];
        for _ in 0..5 {
            let (mut one, mut other) = (0u64, 0u64);
            let start = Instant::now();
            for (key, _) in &wanted {
                one = one.wrapping_add(index.range(key, None, 1)[0]);
            }
            best[0] = best[0].min(start.elapsed().as_nanos() as f64 / looks as f64);
            let start = Instant::now();
            for pair in &wanted {
                other = other.wrapping_add(model.range(pair..).next().unwrap().1);
            }
            best[1] = best[1].min(start.elapsed().as_nanos() as f64 / looks as f64);
            assert_eq!(one, other);
        }
        let each = |time: std::time::Duration| time.as_nanos() as f64 / size as f64;
        println!(
            "{size:>9} {:>11.0} ns {:>11.0} ns {:>11.0} ns {:>11.0} ns",
            best[0], best[1], each(index_insert), each(model_insert)
        );
    }
}

/// Keys are compared eight bytes at a time. Each length around that, with the difference at each place.
#[test]
fn keys_of_every_length_compare_as_slices_do() {
    let answer = |a: &[u8], b: &[u8]| a.cmp(b) as i8 + 1;
    for n in 0..=26usize {
        let a: Vec<u8> = (0..n).map(|i| (i * 37 + 100) as u8).collect();
        for m in 0..=26 {
            let b: Vec<u8> = (0..m).map(|i| (i * 37 + 100) as u8).collect();
            assert_eq!(lemma_index::compare_bytes(&a, &b) as i8, answer(&a, &b), "{n} and {m}");
            for place in 0..m {
                for change in [1, 127, 128, 255] {
                    let mut b = b.clone();
                    b[place] ^= change;
                    assert_eq!(lemma_index::compare_bytes(&a, &b) as i8, answer(&a, &b), "{n} and {m}, {change} at {place}");
                }
            }
        }
    }
}
