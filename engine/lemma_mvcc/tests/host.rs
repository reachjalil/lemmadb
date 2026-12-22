//! Compares the code with a clock. The references know when each transaction began and
//! ended, and never look at a snapshot's fields.
use lemma_mvcc::{Snapshot, horizon, removable, seen, visible};
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq)]
enum End { Never, Commit(usize), Abort(usize) }

/// Transaction `i + 1` began at `begins[i]`. Event `t` happened just before time `t + 1`.
#[derive(Clone, Default)]
struct History { begins: Vec<usize>, ends: Vec<End>, now: usize }

/// A snapshot as the clock sees it: who took it, and when.
#[derive(Clone, Copy)]
struct Taken { own: u64, at: usize }

impl History {
    fn end(&self, xid: u64) -> End {
        if xid == 0 { return End::Never }
        self.ends.get((xid - 1) as usize).copied().unwrap_or(End::Never)
    }
    fn ended_by(&self, xid: u64, at: usize) -> bool {
        matches!(self.end(xid), End::Commit(t) | End::Abort(t) if t <= at)
    }
    fn begun(&self, at: usize) -> u64 { self.begins.iter().filter(|&&b| b <= at).count() as u64 }
    /// The status bytes at some time. `short` drops the trailing ones that are still running.
    fn status(&self, at: usize, short: bool) -> Vec<u8> {
        let mut bytes = vec![0];
        for xid in 1..=self.begun(at) {
            bytes.push(match self.end(xid) {
                End::Commit(t) if t <= at => 1,
                End::Abort(t) if t <= at => 2,
                _ => 0,
            });
        }
        while short && bytes.last() == Some(&0) { bytes.pop(); }
        bytes
    }
    fn snapshot(&self, s: Taken, list_own: bool) -> Snapshot {
        let mut running: Vec<u64> = (1..=self.begun(s.at)).rev().filter(|&x| !self.ended_by(x, s.at)).collect();
        if !list_own { running.retain(|&x| x != s.own); }
        Snapshot { own: s.own, next: self.begun(s.at) + 1, running }
    }
    /// Everyone who may take a snapshot at some time: a running transaction, or a plain reader.
    fn takers(&self, at: usize) -> Vec<Taken> {
        let mut all = vec![Taken { own: 0, at }];
        all.extend((1..=self.begun(at)).filter(|&x| !self.ended_by(x, at)).map(|own| Taken { own, at }));
        all
    }
    /// The definition of a snapshot: my own changes, and what had committed by then.
    fn sees(&self, s: Taken, xid: u64) -> bool {
        xid != 0 && (xid == s.own || matches!(self.end(xid), End::Commit(t) if t <= s.at))
    }
    fn shows(&self, s: Taken, xmin: u64, xmax: u64) -> bool { self.sees(s, xmin) && !self.sees(s, xmax) }
    /// Counts up to the first id that some snapshot has to wait for.
    fn oldest(&self, live: &[Taken]) -> u64 {
        let next = self.begun(self.now) + 1;
        (1..=next).find(|&x| x == next || live.iter().any(|&s| !self.ended_by(x, s.at))).unwrap()
    }
}

#[derive(Default)]
struct Counts { histories: u64, reads: u64, cleanups: u64, removed: u64 }

fn check(h: &History, c: &mut Counts) {
    c.histories += 1;
    let ids: Vec<u64> = (0..=h.begun(h.now) + 2).chain([u64::MAX]).collect();
    let status = [h.status(h.now, false), h.status(h.now, true)];
    let mut live = Vec::new();
    for at in 0..=h.now {
        for s in h.takers(at) {
            // A snapshot's transaction is still running while the snapshot is used.
            if s.own != 0 && h.ended_by(s.own, h.now) { continue }
            live.push(s);
            for list_own in [false, true] {
                let snap = h.snapshot(s, list_own);
                for status in &status {
                    for &a in &ids {
                        assert_eq!(seen(status, &snap, a), h.sees(s, a));
                        for &b in &ids {
                            assert_eq!(visible(status, &snap, a, b), h.shows(s, a, b));
                            c.reads += 1;
                        }
                    }
                }
            }
        }
    }
    let next = h.begun(h.now) + 1;
    let mut groups: Vec<Vec<Taken>> = vec![vec![]];
    for (i, &a) in live.iter().enumerate() {
        groups.push(vec![a]);
        for &b in &live[..i] { groups.push(vec![a, b]); }
    }
    for group in &groups {
        let snaps: Vec<Snapshot> = group.iter().enumerate().map(|(i, &s)| h.snapshot(s, i % 2 == 0)).collect();
        let old = horizon(&snaps, next);
        assert_eq!(old, h.oldest(group));
        for &xmin in &ids {
            for &xmax in &ids {
                let gone = removable(&status[0], old, xmin, xmax);
                assert_eq!(gone, removable(&status[1], old, xmin, xmax));
                assert!(!gone || group.iter().all(|&s| !h.shows(s, xmin, xmax)), "a live snapshot lost a row");
                // Exactly PostgreSQL's rule, told by the clock.
                let never = xmin == 0 || matches!(h.end(xmin), End::Abort(_));
                let deleted = matches!(h.end(xmax), End::Commit(_)) && (1..=xmax).all(|x| x < h.oldest(group));
                assert_eq!(gone, never || deleted, "xmin {xmin} xmax {xmax} horizon {old}");
                c.cleanups += 1;
                c.removed += gone as u64;
            }
        }
    }
    // Nothing that any earlier cleanup removed is seen by a snapshot that is taken now.
    for before in 0..=h.now {
        let old = horizon(&[], h.begun(before) + 1);
        let then = h.status(before, false);
        for &xmin in &ids {
            for &xmax in &ids {
                if removable(&then, old, xmin, xmax) {
                    for s in h.takers(h.now) { assert!(!h.shows(s, xmin, xmax), "a later snapshot lost a row"); }
                }
            }
        }
    }
}

fn explore(h: &mut History, most: usize, c: &mut Counts) {
    check(h, c);
    h.now += 1;
    if h.begins.len() < most {
        h.begins.push(h.now);
        h.ends.push(End::Never);
        explore(h, most, c);
        h.begins.pop();
        h.ends.pop();
    }
    for i in 0..h.begins.len() {
        if h.ends[i] == End::Never {
            for end in [End::Commit(h.now), End::Abort(h.now)] {
                h.ends[i] = end;
                explore(h, most, c);
            }
            h.ends[i] = End::Never;
        }
    }
    h.now -= 1;
}

#[test]
fn every_history_of_four_transactions() {
    let mut c = Counts::default();
    explore(&mut History::default(), 4, &mut c);
    println!("{} histories, {} reads, {} cleanup decisions, {} removals", c.histories, c.reads, c.cleanups, c.removed);
    assert!(c.histories == 2_937 && c.removed > 100_000);
}

struct Random(u64);
impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: u64) -> u64 { self.next() % n }
}

#[test]
fn long_random_histories() {
    let mut r = Random(7);
    for _ in 0..300 {
        let mut h = History::default();
        let most = 1 + r.below(120);
        for _ in 0..r.below(260) {
            h.now += 1;
            let open: Vec<usize> = (0..h.ends.len()).filter(|&i| h.ends[i] == End::Never).collect();
            if (h.begins.len() as u64) < most && (open.is_empty() || r.below(2) == 0) {
                h.begins.push(h.now);
                h.ends.push(End::Never);
            } else if !open.is_empty() {
                let i = open[r.below(open.len() as u64) as usize];
                h.ends[i] = if r.below(3) == 0 { End::Abort(h.now) } else { End::Commit(h.now) };
            }
        }
        let status = h.status(h.now, r.below(2) == 0);
        let mut group = Vec::new();
        for _ in 0..r.below(6) {
            let takers = h.takers(r.below(h.now as u64 + 1) as usize);
            let s = takers[r.below(takers.len() as u64) as usize];
            if s.own == 0 || !h.ended_by(s.own, h.now) { group.push(s); }
        }
        let snaps: Vec<Snapshot> = group.iter().map(|&s| h.snapshot(s, r.below(2) == 0)).collect();
        let old = horizon(&snaps, h.begun(h.now) + 1);
        assert_eq!(old, h.oldest(&group));
        for _ in 0..400 {
            let (xmin, xmax) = (r.below(most + 3), r.below(most + 3));
            for (snap, &s) in snaps.iter().zip(&group) {
                assert_eq!(seen(&status, snap, xmin), h.sees(s, xmin));
                assert_eq!(visible(&status, snap, xmin, xmax), h.shows(s, xmin, xmax));
            }
            let never = xmin == 0 || matches!(h.end(xmin), End::Abort(_));
            let deleted = matches!(h.end(xmax), End::Commit(_)) && xmax < old;
            assert_eq!(removable(&status, old, xmin, xmax), never || deleted);
        }
    }
}

/// Inputs that no engine makes: other status bytes, a finished `own`, ids at the ends of `u64`.
#[test]
fn any_input_has_its_answer() {
    let mut r = Random(11);
    let odd = |r: &mut Random| match r.below(12) { 0 => u64::MAX, 1 => u64::MAX - 1, 2 => 1 << 32, _ => r.below(12) };
    for _ in 0..60_000 {
        let status: Vec<u8> = (0..r.below(10)).map(|_| [0, 1, 1, 2, 3, 255][r.below(6) as usize]).collect();
        let with = |byte: u8| -> BTreeSet<u64> { (0..status.len()).filter(|&i| status[i] == byte).map(|i| i as u64).collect() };
        let (committed, aborted) = (with(1), with(2));
        let snaps: Vec<Snapshot> = (0..r.below(4))
            .map(|_| Snapshot { own: odd(&mut r), next: odd(&mut r), running: (0..r.below(5)).map(|_| odd(&mut r)).collect() })
            .collect();
        let next = odd(&mut r);
        let mut waits = vec![next];
        for s in &snaps {
            waits.push(s.next);
            waits.extend(s.running.iter());
            waits.extend(Some(s.own).filter(|&own| own > 0));
        }
        waits.sort();
        assert_eq!(horizon(&snaps, next), waits[0]);
        let (xmin, xmax, old) = (odd(&mut r), odd(&mut r), odd(&mut r));
        for s in &snaps {
            let mut known = committed.clone();
            known.retain(|x| *x < s.next && !s.running.contains(x));
            known.insert(s.own);
            known.remove(&0);
            assert_eq!(seen(&status, s, xmin), known.contains(&xmin));
            assert_eq!(visible(&status, s, xmin, xmax), known.contains(&xmin) && !known.contains(&xmax));
        }
        let dead = xmin == 0 || aborted.contains(&xmin) || committed.range(1..old.max(1)).any(|&x| x == xmax);
        assert_eq!(removable(&status, old, xmin, xmax), dead);
    }
}
