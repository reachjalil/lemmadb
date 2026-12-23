//! Compares the locks with PostgreSQL's printed table and a map of who holds what, and the
//! deadlock check with the transitive closure of the wait graph.
use lemma_lock::{Held, conflicts, deadlock, release, release_all, try_lock};
use std::collections::BTreeMap;

/// Table 13.2, "Conflicting Lock Modes", as the manual prints it: a row for each requested
/// mode, a column for each mode that is held. `postgres_locks.sh` compares it with a server.
const MANUAL: [(&str, &str); 8] = [
    ("ACCESS SHARE", ".......X"),
    ("ROW SHARE", "......XX"),
    ("ROW EXCLUSIVE", "....XXXX"),
    ("SHARE UPDATE EXCLUSIVE", "...XXXXX"),
    ("SHARE", "..XX.XXX"),
    ("SHARE ROW EXCLUSIVE", "..XXXXXX"),
    ("EXCLUSIVE", ".XXXXXXX"),
    ("ACCESS EXCLUSIVE", "XXXXXXXX"),
];

fn manual(a: u8, b: u8) -> bool {
    let cell = |a: u8, b: u8| MANUAL.get(a.wrapping_sub(1) as usize)?.1.chars().nth(b.wrapping_sub(1) as usize);
    cell(a, b) != Some('.')
}

#[test]
fn every_pair_of_modes() {
    let mut pairs = 0;
    for a in 0..=255 {
        for b in 0..=255 {
            assert_eq!(conflicts(a, b), manual(a, b), "{a} {b}");
            pairs += ((1..=8).contains(&a) && (1..=8).contains(&b)) as u32;
        }
    }
    assert_eq!(pairs, 64);
}

/// Who holds what, with the turn in which they got it.
#[derive(Clone, Default)]
struct Locks { held: BTreeMap<(u64, u64, u8), u64>, turn: u64 }

impl Locks {
    fn ask(&mut self, owner: u64, object: u64, mode: u8) -> Option<u64> {
        self.turn += 1;
        let first = self.held.iter()
            .filter(|((o, on, m), _)| *o != owner && *on == object && manual(mode, *m))
            .min_by_key(|(_, turn)| **turn);
        if let Some((key, _)) = first { return Some(key.0) }
        let turn = self.turn;
        self.held.entry((owner, object, mode)).or_insert(turn);
        None
    }
    fn free_one(&mut self, owner: u64, object: u64, mode: u8) { self.held.remove(&(owner, object, mode)); }
    fn free(&mut self, owner: u64) { self.held.retain(|key, _| key.0 != owner); }
    fn agrees(&self, table: &[Held]) {
        let mut expected: Vec<_> = self.held.iter().map(|(key, turn)| (*turn, *key)).collect();
        expected.sort();
        assert!(table.iter().map(|h| (h.owner, h.object, h.mode)).eq(expected.iter().map(|e| e.1)));
        for (i, a) in table.iter().enumerate() {
            for b in &table[..i] {
                assert!(a.owner == b.owner || a.object != b.object || !manual(a.mode, b.mode), "two owners conflict");
            }
        }
    }
}

fn requests(depth: usize, table: &Vec<Held>, locks: &Locks, count: &mut u64) {
    if depth == 0 { return }
    for owner in 1..=3 {
        for object in 1..=2 {
            for mode in 1..=8 {
                let (mut table, mut locks) = (table.clone(), locks.clone());
                assert_eq!(try_lock(&mut table, owner, object, mode), locks.ask(owner, object, mode));
                locks.agrees(&table);
                *count += 1;
                requests(depth - 1, &table, &locks, count);
            }
        }
        let (mut table, mut locks) = (table.clone(), locks.clone());
        release_all(&mut table, owner);
        locks.free(owner);
        locks.agrees(&table);
        *count += 1;
        requests(depth - 1, &table, &locks, count);
    }
}

#[test]
fn every_three_requests() {
    let mut count = 0;
    requests(3, &Vec::new(), &Locks::default(), &mut count);
    println!("{count} requests and releases");
    assert_eq!(count, 51 + 51 * 51 + 51 * 51 * 51);
}

struct Random(u64);
impl Random {
    fn below(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % n
    }
}

#[test]
fn long_random_sessions() {
    let mut r = Random(3);
    let ids = [0, 1, 2, 3, 4, 1 << 32, u64::MAX];
    let (mut blocked, mut freed) = (0, 0);
    for _ in 0..400 {
        let (mut table, mut locks) = (Vec::new(), Locks::default());
        for _ in 0..200 {
            let owner = ids[r.below(7) as usize];
            if r.below(12) == 0 {
                release_all(&mut table, owner);
                locks.free(owner);
            } else if r.below(12) == 0 {
                let (object, mode) = (ids[r.below(7) as usize], 1 + r.below(8) as u8);
                release(&mut table, owner, object, mode);
                freed += locks.held.contains_key(&(owner, object, mode)) as u64;
                locks.free_one(owner, object, mode);
            } else {
                let object = ids[r.below(7) as usize];
                let mode = [0, 1, 1, 1, 2, 2, 3, 3, 4, 5, 6, 7, 8, 9, 255][r.below(15) as usize];
                let answer = try_lock(&mut table, owner, object, mode);
                assert_eq!(answer, locks.ask(owner, object, mode));
                blocked += answer.is_some() as u64;
            }
            locks.agrees(&table);
        }
    }
    assert!(blocked > 10_000 && freed > 100, "{blocked} {freed}");
}

/// Warshall's closure: `to[a]` has a bit for each node that `a` reaches in one or more steps.
fn closure(nodes: usize, waits: &[(u64, u64)]) -> Vec<u128> {
    let mut to = vec![0u128; nodes];
    for &(a, b) in waits { to[a as usize] |= 1 << b; }
    for k in 0..nodes {
        for a in 0..nodes {
            if to[a] >> k & 1 == 1 { to[a] |= to[k]; }
        }
    }
    to
}

fn compare(nodes: usize, waits: &[(u64, u64)]) -> u64 {
    let to = closure(nodes, waits);
    let mut found = 0;
    for start in 0..nodes {
        let cycle = to[start] >> start & 1 == 1;
        assert_eq!(deadlock(waits, start as u64), cycle, "{start} in {waits:?}");
        found += cycle as u64;
    }
    assert!(!deadlock(waits, u64::MAX), "nobody waits for this one");
    found
}

#[test]
fn every_wait_graph_of_four() {
    let mut r = Random(5);
    let (mut graphs, mut cycles) = (0u64, 0u64);
    for bits in 0u32..1 << 16 {
        let mut waits: Vec<(u64, u64)> = (0..16).filter(|i| bits >> i & 1 == 1).map(|i| (i / 4, i % 4)).collect();
        cycles += compare(4, &waits);
        waits.reverse();
        compare(4, &waits);
        for i in (1..waits.len()).rev() { waits.swap(i, r.below(i as u64 + 1) as usize); }
        if let Some(&again) = waits.first() { waits.push(again); }
        compare(4, &waits);
        graphs += 1;
    }
    println!("{graphs} graphs, {cycles} deadlocks");
    assert!(graphs == 65_536 && cycles > 100_000);
}

#[test]
fn larger_wait_graphs() {
    let mut r = Random(9);
    let mut cycles = 0;
    for _ in 0..3_000 {
        let nodes = 2 + r.below(60);
        let waits: Vec<(u64, u64)> = (0..r.below(nodes * 2)).map(|_| (r.below(nodes), r.below(nodes))).collect();
        cycles += compare(nodes as usize, &waits);
    }
    assert!(cycles > 1_000, "{cycles}");
    // The slowest order: each pass follows one more wait.
    for n in [1, 2, 3, 50, 120] {
        let mut ring: Vec<(u64, u64)> = (0..n).map(|i| (i, (i + 1) % n)).rev().collect();
        assert_eq!(compare(n as usize, &ring), n);
        ring.retain(|wait| wait.0 != n / 2);
        assert_eq!(compare(n as usize, &ring), 0);
    }
}
