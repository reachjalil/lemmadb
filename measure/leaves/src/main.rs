//! What quiet rows would cost: leaves ROWS LEAF_BYTES FILE. It makes the benchmark's accounts, cuts them and their two
//! indexes into leaves, writes these into a file, and reads them back in several ways.
use lemmadb_core::lemma_core::{Db, Outcome};
use lemmadb_core::lemma_index::compare_bytes;
use lemmadb_core::lemma_key::encode_key;
use lemmadb_core::lemma_row::{Value, decode_row, encode_row};
use lemmadb_core::lemma_wal::crc32c;
use std::{fs::File, hint::black_box, io::Write, os::unix::fs::FileExt, time::Instant};

struct Away {
    first: Box<[u8]>,
    first_id: u64,
    at: u64,
    len: u32,
    crc: u32,
    count: u32,
}

/// Items are a key, an id and a value. A leaf: how many, then for each its id and where its key and its value end.
fn leaves(items: &[(Vec<u8>, u64, Vec<u8>)], most: usize, file: &mut Vec<u8>) -> Vec<Away> {
    let mut all = Vec::new();
    let mut from = 0;
    while from < items.len() {
        let (mut to, mut size) = (from, 4);
        while to < items.len() && (to == from || size + 12 + items[to].0.len() + items[to].2.len() <= most) {
            size += 12 + items[to].0.len() + items[to].2.len();
            to += 1;
        }
        let mut leaf = ((to - from) as u32).to_be_bytes().to_vec();
        let mut end = 0u32;
        for (key, id, value) in &items[from..to] {
            end += (key.len() + value.len()) as u32;
            leaf.extend(id.to_be_bytes());
            leaf.extend(end.to_be_bytes());
        }
        for (key, _, value) in &items[from..to] {
            leaf.extend(key);
            leaf.extend(value);
        }
        let (first, first_id) = (items[from].0.clone().into_boxed_slice(), items[from].1);
        all.push(Away {
            first,
            first_id,
            at: file.len() as u64,
            len: leaf.len() as u32,
            crc: crc32c(&leaf),
            count: (to - from) as u32,
        });
        file.extend(leaf);
        from = to;
    }
    all
}
fn count(leaf: &[u8]) -> usize {
    u32::from_be_bytes(leaf[..4].try_into().unwrap()) as usize
}
fn id(leaf: &[u8], i: usize) -> u64 {
    u64::from_be_bytes(leaf[4 + 12 * i..12 + 12 * i].try_into().unwrap())
}
fn end(leaf: &[u8], i: usize) -> usize {
    u32::from_be_bytes(leaf[12 + 12 * i..16 + 12 * i].try_into().unwrap()) as usize
}
fn piece(leaf: &[u8], i: usize) -> &[u8] {
    let base = 4 + 12 * count(leaf);
    &leaf[base + if i == 0 { 0 } else { end(leaf, i - 1) }..base + end(leaf, i)]
}
fn read(file: &File, away: &Away) -> Vec<u8> {
    let mut leaf = vec![0; away.len as usize];
    file.read_exact_at(&mut leaf, away.at).unwrap();
    assert_eq!(crc32c(&leaf), away.crc);
    leaf
}
/// The row with this id
fn row(leaf: &[u8], wanted: u64) -> Vec<Value> {
    let (mut low, mut high) = (0, count(leaf));
    while low < high {
        let mid = (low + high) / 2;
        if id(leaf, mid) < wanted { low = mid + 1 } else { high = mid }
    }
    assert_eq!(id(leaf, low), wanted);
    decode_row(piece(leaf, low)).unwrap()
}
/// The id behind this key
fn found(leaf: &[u8], key: &[u8]) -> u64 {
    let (mut low, mut high) = (0, count(leaf));
    while low < high {
        let mid = (low + high) / 2;
        if compare_bytes(piece(leaf, mid), key) == 0 { low = mid + 1 } else { high = mid }
    }
    assert_eq!(piece(leaf, low), key);
    id(leaf, low)
}
fn timed(what: &str, times: usize, mut work: impl FnMut(usize)) {
    let mut all = Vec::new();
    for round in 0..5 {
        let start = Instant::now();
        for i in 0..times {
            work((i + round * times).wrapping_mul(2_654_435_761))
        }
        all.push(start.elapsed().as_nanos() as f64 / times as f64);
    }
    all.sort_by(f64::total_cmp);
    println!("    {what:52} {:>12.0} ns", all[2]);
}
/// The memory of this program, in MB
fn resident() -> f64 {
    let text = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = text.lines().find_map(|line| line.strip_prefix("VmRSS:")).unwrap_or("0 kB");
    line.trim().trim_end_matches(" kB").trim().parse::<f64>().unwrap() / 1024.0 * 1.048576
}
/// The same accounts in the engine as it is
fn today(rows: usize, account: impl Fn(usize) -> Vec<Value>) {
    let before = resident();
    let mut db = Db::recover(&[]).0;
    let table = db.create_table(3).unwrap();
    assert_eq!(db.create_index(table, vec![0], true), Outcome::Done);
    assert_eq!(db.create_index(table, vec![1], false), Outcome::Done);
    for part in (0..rows).step_by(1000) {
        let xid = db.begin(false);
        for n in part..(part + 1000).min(rows) {
            assert!(matches!(db.insert(xid, table, account(n)), Outcome::Row(_)));
        }
        assert_eq!(db.commit(xid), Outcome::Done);
        drop(db.hand_over());
    }
    println!("{rows} rows in the engine as it is: {:.1} MB of memory", resident() - before);
    let xid = db.begin(true);
    timed("one row by its key", 200_000, |i| {
        black_box(db.index_scan(xid, table, 0, &[Value::Int((i % rows) as i64)]).unwrap());
    });
    timed("all rows", 1, |_| {
        black_box(db.scan(xid, table).unwrap());
    });
}
fn main() {
    let words: Vec<String> = std::env::args().collect();
    let (rows, most): (usize, usize) = (words[1].parse().unwrap(), words[2].parse().unwrap());
    let account = |n: usize| {
        vec![
            Value::Int(n as i64),
            Value::Text(format!("{:08x}", (n as u32).wrapping_mul(2_654_435_761)).into_bytes()),
            Value::Int(1000),
        ]
    };
    if words[2] == "0" {
        return today(rows, account);
    }
    let key = |value: Value| encode_key(&[value], &[false]).unwrap();
    let all: Vec<_> = (0..rows).map(|n| (Vec::new(), n as u64 + 1, encode_row(&account(n)).unwrap())).collect();
    let numbers: Vec<_> = (0..rows).map(|n| (key(Value::Int(n as i64)), n as u64 + 1, Vec::new())).collect();
    let mut names: Vec<_> = (0..rows).map(|n| (key(account(n).swap_remove(1)), n as u64 + 1, Vec::new())).collect();
    names.sort();
    let mut bytes = Vec::new();
    let table = leaves(&all, most, &mut bytes);
    let of_rows = bytes.len();
    let numbers = leaves(&numbers, most, &mut bytes);
    let names = leaves(&names, most, &mut bytes);
    let many = table.len() + numbers.len() + names.len();
    let directory: usize = [&table, &numbers, &names]
        .iter()
        .flat_map(|it| it.iter())
        .map(|it| size_of::<Away>() + (it.first.len() + 8).next_multiple_of(16).max(24))
        .sum();
    println!(
        "{rows} rows in leaves of {most}: file {:.1} MB, of that rows {:.1} MB, {many} leaves, their list in memory {:.2} MB, {:.0} bytes a row",
        bytes.len() as f64 / 1e6,
        of_rows as f64 / 1e6,
        directory as f64 / 1e6,
        bytes.len() as f64 / rows as f64
    );
    let start = Instant::now();
    let path = &words[3];
    let mut out = File::create(path).unwrap();
    out.write_all(&bytes).unwrap();
    out.sync_all().unwrap();
    println!("    written and flushed in {:.0} ms", start.elapsed().as_secs_f64() * 1e3);
    let file = File::open(path).unwrap();
    let in_memory = |away: &Away| &bytes[away.at as usize..away.at as usize + away.len as usize];
    let by_id = |id: u64| &table[table.partition_point(|it| it.first_id <= id) - 1];
    let by_key = |list: &'static str, key: &[u8]| {
        let list = if list == "numbers" { &numbers } else { &names };
        let at = list.partition_point(|it| compare_bytes(&it.first, key) != 2);
        &list[at - 1]
    };
    timed("one row by its key, both leaves in memory", 200_000, |i| {
        let k = key(Value::Int((i % rows) as i64));
        let id = found(in_memory(by_key("numbers", &k)), &k);
        black_box(row(in_memory(by_id(id)), id));
    });
    timed("one row by its key, the row's leaf read", 20_000, |i| {
        let k = key(Value::Int((i % rows) as i64));
        let id = found(in_memory(by_key("numbers", &k)), &k);
        black_box(row(&read(&file, by_id(id)), id));
    });
    timed("one row by its key, both leaves read", 20_000, |i| {
        let k = key(Value::Int((i % rows) as i64));
        let id = found(&read(&file, by_key("numbers", &k)), &k);
        black_box(row(&read(&file, by_id(id)), id));
    });
    timed("all rows, in memory, for each row", 1, |_| {
        for away in &table {
            let leaf = in_memory(away);
            for i in 0..count(leaf) {
                black_box(decode_row(piece(leaf, i)));
            }
        }
    });
    timed("all rows, each leaf read, for each row", 1, |_| {
        for away in &table {
            let leaf = read(&file, away);
            for i in 0..count(&leaf) {
                black_box(decode_row(piece(&leaf, i)));
            }
        }
    });
    timed("all leaves read, no row taken apart", 1, |_| {
        for away in &table {
            black_box(read(&file, away));
        }
    });
    // What a start needs before it can answer
    timed("the list of leaves, checksum of as many bytes", 1, |_| {
        black_box(crc32c(&bytes[..(many * 60).min(bytes.len())]));
    });
    // The system forgets the file, so that the disk has to give it.
    #[cfg(target_os = "linux")]
    {
        let forget = || {
            let _ = std::process::Command::new("sudo").args(["sh", "-c", "echo 3 > /proc/sys/vm/drop_caches"]).status();
        };
        forget();
        let start = Instant::now();
        for i in 0..2000usize {
            let k = i.wrapping_mul(2_654_435_761) % table.len();
            black_box(read(&file, &table[k]));
        }
        println!(
            "    one leaf from the disk itself, in any order {:>21.0} ns",
            start.elapsed().as_nanos() as f64 / 2000.0
        );
    }
    let _ = table.iter().map(|it| it.count).sum::<u32>();
}
