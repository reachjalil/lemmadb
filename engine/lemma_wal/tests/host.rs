//! Behavior tests for `lemma_wal`, against references that share no code with it.
//!
//! The timings are ignored by default. To see them, build this file as `engine/tools/host.sh` does and
//! run it with `--ignored --nocapture`.
use lemma_wal::{MAX_PAYLOAD, append_frame, crc32c, crc32c_by_bits, recover};
use std::time::Instant;

// ---- References

/// CRC-32C with the highest bit first and the unreflected polynomial. The crate goes the other
/// way round, so the two share neither constant nor direction.
fn reference_crc(bytes: &[u8]) -> u32 {
    let mut register = u32::MAX;
    for &byte in bytes {
        register ^= u32::from(byte.reverse_bits()) << 24;
        for _ in 0..8 {
            let out = register >> 31 == 1;
            register <<= 1;
            if out {
                register ^= 0x1EDC_6F41;
            }
        }
    }
    register.reverse_bits() ^ u32::MAX
}

/// The same as schoolbook division: the message with its first 32 bits flipped and 32 zeros at
/// the end, less a shifted divisor for each leading 1.
fn schoolbook_crc(bytes: &[u8]) -> u32 {
    let mut bits: Vec<bool> = bytes.iter().flat_map(|b| (0..8).map(move |i| b >> i & 1 == 1)).collect();
    let count = bits.len();
    bits.resize(count + 32, false);
    for bit in &mut bits[..32] {
        *bit = !*bit;
    }
    for at in 0..count {
        if bits[at] {
            bits[at] = false;
            for i in 0..32 {
                bits[at + 1 + i] ^= 0x1EDC_6F41_u32 >> (31 - i) & 1 == 1;
            }
        }
    }
    bits[count..].iter().enumerate().fold(0, |sum, (i, &bit)| sum | u32::from(!bit) << i)
}

fn reference_frame(lsn: u64, payload: &[u8]) -> Vec<u8> {
    let mut covered = u32::try_from(payload.len()).unwrap().to_be_bytes().to_vec();
    covered.extend(lsn.to_be_bytes());
    covered.extend(payload);
    let mut frame = b"LMW1".to_vec();
    frame.extend(&covered[..12]);
    frame.extend(reference_crc(&covered).to_be_bytes());
    frame.extend(payload);
    frame
}

fn reference_log(payloads: &[Vec<u8>]) -> Vec<u8> {
    (1..).zip(payloads).flat_map(|(lsn, p)| reference_frame(lsn, p)).collect()
}

/// Reads field by field, where the crate builds a header and compares.
fn reference_recover(log: &[u8]) -> (Vec<Vec<u8>>, usize) {
    let (mut found, mut good) = (Vec::new(), 0);
    let mut rest = log;
    while let Some((head, body)) = rest.split_at_checked(20) {
        let word = |at: usize| u32::from_be_bytes(head[at..at + 4].try_into().unwrap());
        let lsn = u64::from(word(8)) << 32 | u64::from(word(12));
        let size = word(4) as usize;
        if word(0) != 0x4C4D_5731 || lsn != found.len() as u64 + 1 || size > 64 << 20 || size > body.len() {
            break;
        }
        if word(16) != reference_crc(&[&head[4..16], &body[..size]].concat()) {
            break;
        }
        found.push(body[..size].to_vec());
        good += 20 + size;
        rest = &body[size..];
    }
    (found, good)
}

/// The payloads whose frames end at or before `count`.
fn inside(payloads: &[Vec<u8>], count: usize) -> (Vec<Vec<u8>>, usize) {
    let mut end = 0;
    let whole = payloads.iter().take_while(|p| {
        let fits = end + 20 + p.len() <= count;
        if fits { end += 20 + p.len() }
        fits
    });
    let whole = whole.cloned().collect();
    (whole, end)
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ z >> 30).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ z >> 27).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ z >> 31
    }
    fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }
    fn bytes(&mut self, count: usize) -> Vec<u8> {
        (0..count).map(|_| self.next() as u8).collect()
    }
    fn payloads(&mut self, count: usize, largest: usize) -> Vec<Vec<u8>> {
        (0..count).map(|_| { let size = self.below(largest + 1); self.bytes(size) }).collect()
    }
}

fn written(payloads: &[Vec<u8>]) -> Vec<u8> {
    let mut log = Vec::new();
    for (lsn, payload) in (1..).zip(payloads) {
        assert!(append_frame(&mut log, lsn, payload));
    }
    log
}

fn sample() -> Vec<Vec<u8>> {
    vec![b"begin".to_vec(), vec![], vec![0; 9], b"LMW1".to_vec(), vec![255; 3], b"commit 7".to_vec()]
}

// ---- The checksum

#[test]
fn published_checksums() {
    let read_command: Vec<u8> = [
        0x01, 0xC0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x14, 0, 0, 0, 0, 0, 0x04, 0, 0, 0, 0, 0x14,
        0, 0, 0, 0x18, 0x28, 0, 0, 0, 0, 0, 0, 0, 0x02, 0, 0, 0, 0, 0, 0, 0,
    ].to_vec();
    let published: [(Vec<u8>, u32); 9] = [
        (b"".to_vec(), 0),
        (b"a".to_vec(), 0xC1D0_4330),
        (b"abc".to_vec(), 0x364B_3FB7),
        (b"123456789".to_vec(), 0xE306_9283),
        // RFC 3720, B.4
        (vec![0; 32], 0x8A91_36AA),
        (vec![0xFF; 32], 0x62A8_AB43),
        ((0..32).collect(), 0x46DD_794E),
        ((0..32).rev().collect(), 0x113F_DB5C),
        (read_command, 0xD996_3A56),
    ];
    for (bytes, expected) in published {
        for (name, crc) in [("table", crc32c(&bytes)), ("bits", crc32c_by_bits(&bytes)),
            ("reference", reference_crc(&bytes)), ("schoolbook", schoolbook_crc_or(&bytes, expected))] {
            assert_eq!(crc, expected, "{name} of {bytes:02x?}");
        }
    }
}

/// Schoolbook division flips the first 32 bits, so it needs four bytes.
fn schoolbook_crc_or(bytes: &[u8], other: u32) -> u32 {
    if bytes.len() < 4 { other } else { schoolbook_crc(bytes) }
}

#[test]
fn checksums_match_two_references() {
    let mut random = Random(1);
    for size in (0..400).chain([1000, 4095, 4096, 4097, 65537]) {
        let bytes = random.bytes(size);
        let expected = reference_crc(&bytes);
        assert_eq!(crc32c(&bytes), expected, "{size} bytes");
        assert_eq!(crc32c_by_bits(&bytes), expected, "{size} bytes, by bits");
        assert_eq!(schoolbook_crc_or(&bytes, expected), expected, "{size} bytes, schoolbook");
    }
    // Each entry of the table is used by one of these.
    for byte in 0..=255 {
        assert_eq!(crc32c(&[byte]), reference_crc(&[byte]));
    }
}

#[test]
fn every_change_to_one_byte_changes_the_checksum() {
    let bytes = Random(2).bytes(40);
    let before = crc32c(&bytes);
    for at in 0..bytes.len() {
        for change in 1..=255 {
            let mut damaged = bytes.clone();
            damaged[at] ^= change;
            assert_ne!(crc32c(&damaged), before, "byte {at} xor {change}");
        }
    }
}

// ---- Frames

#[test]
fn a_frame_has_the_documented_bytes() {
    let mut log = vec![7];
    assert!(append_frame(&mut log, 0x0102_0304_0506_0708, b"hello"));
    let expected = [
        7, b'L', b'M', b'W', b'1', 0, 0, 0, 5, 1, 2, 3, 4, 5, 6, 7, 8, CHECK[0], CHECK[1], CHECK[2], CHECK[3],
        b'h', b'e', b'l', b'l', b'o',
    ];
    assert_eq!(log, expected);
}

/// Worked out by a separate program, from the bytes 00000005 0102030405060708 "hello".
const CHECK: [u8; 4] = 0x2D4D_57C1_u32.to_be_bytes();

#[test]
fn appending_matches_the_reference_for_any_lsn() {
    let mut random = Random(3);
    for lsn in [0, 1, 255, 256, u64::from(u32::MAX), 1 << 32, 1 << 63, u64::MAX] {
        for size in [0, 1, 255, 256, 257, 70_000] {
            let (before, payload) = (random.bytes(5), random.bytes(size));
            let mut log = before.clone();
            assert!(append_frame(&mut log, lsn, &payload));
            assert_eq!(log, [before, reference_frame(lsn, &payload)].concat(), "LSN {lsn}, {size} bytes");
        }
    }
}

#[test]
fn the_largest_payload_is_written_and_read() {
    let mut payload = vec![0; MAX_PAYLOAD + 1];
    payload[MAX_PAYLOAD - 1] = 9;
    let mut log = written(&[b"first".to_vec()]);
    let before = log.clone();
    assert!(!append_frame(&mut log, 2, &payload));
    assert_eq!(log, before, "a refused payload changed the log");
    // One byte too many, in a frame that is right in every other way.
    let mut covered = [&(MAX_PAYLOAD as u32 + 1).to_be_bytes()[..], &2u64.to_be_bytes()].concat();
    covered.extend(&payload);
    let sum = crc32c(&covered).to_be_bytes();
    log.extend([b"LMW1", &covered[..12], &sum, &payload].concat());
    assert_eq!(recover(&log), (vec![b"first".to_vec()], before.len()));
    drop((covered, log));

    payload.pop();
    let mut log = before;
    assert!(append_frame(&mut log, 2, &payload));
    let (found, good) = recover(&log);
    assert!(found.len() == 2 && found[1] == payload && good == log.len());
}

// ---- Recovery

#[test]
fn every_log_comes_back() {
    let mut random = Random(4);
    let mut logs = vec![vec![], vec![vec![]], vec![vec![]; 50], sample(), random.payloads(3, 100_000)];
    for count in 0..60 {
        logs.push(random.payloads(count, 90));
    }
    logs.push(random.payloads(20_000, 12));
    for payloads in logs {
        let log = written(&payloads);
        assert_eq!(log, reference_log(&payloads));
        assert!(recover(&log) == (payloads, log.len()));
    }
}

#[test]
fn a_log_cut_at_any_byte_keeps_the_whole_frames() {
    let mut random = Random(5);
    let logs = [sample(), vec![vec![]; 6], random.payloads(8, 60), random.payloads(3, 700), vec![b"LMW1".repeat(30); 3]];
    for payloads in logs {
        let log = written(&payloads);
        for count in 0..=log.len() {
            assert_eq!(recover(&log[..count]), inside(&payloads, count), "cut at {count} of {}", log.len());
        }
    }
}

#[test]
fn a_cut_log_filled_with_zeros_or_old_bytes_keeps_the_whole_frames() {
    let payloads = sample();
    let log = written(&payloads);
    let old = written(&Random(6).payloads(9, 30));
    for count in 0..=log.len() {
        for filler in [&vec![0; 100], &vec![255; 100], &old] {
            let torn = [&log[..count], filler].concat();
            let (found, good) = recover(&torn);
            // Zeros can complete a frame that ends in zeros, so the reference decides.
            assert_eq!((found.clone(), good), reference_recover(&torn), "cut at {count}");
            let (whole, least) = inside(&payloads, count);
            assert!(good >= least && found.starts_with(&whole));
        }
    }
}

#[test]
fn every_flipped_bit_stops_recovery_at_its_frame() {
    let payloads = sample();
    let log = written(&payloads);
    for bit in 0..log.len() * 8 {
        let mut damaged = log.clone();
        damaged[bit / 8] ^= 1 << (bit % 8);
        // The frames that end at or before the damaged byte.
        assert_eq!(recover(&damaged), inside(&payloads, bit / 8), "bit {bit}");
    }
}

#[test]
fn a_byte_changed_to_any_value_stops_recovery_at_its_frame() {
    let payloads = vec![b"one".to_vec(), b"second".to_vec(), b"3".to_vec()];
    let log = written(&payloads);
    for at in 0..log.len() {
        for change in 1..=255 {
            let mut damaged = log.clone();
            damaged[at] ^= change;
            assert_eq!(recover(&damaged), inside(&payloads, at), "byte {at} xor {change}");
        }
    }
}

#[test]
fn lsns_must_go_up_by_one_from_one() {
    let orders: [(&[u64], usize); 12] = [
        (&[1, 2, 3, 4], 4),
        (&[1, 2, 2, 3], 2),
        (&[1, 1], 1),
        (&[1, 3, 4], 1),
        (&[1, 3, 2, 4], 1),
        (&[2, 1], 0),
        (&[0, 1, 2], 0),
        (&[2, 3], 0),
        (&[u64::MAX, 1], 0),
        (&[1, 2, 3, 1, 2, 3], 3),
        (&[1, 1 << 32 | 2], 1),
        (&[1, 2, 1 << 56 | 3], 2),
    ];
    for (lsns, good) in orders {
        let mut log = Vec::new();
        for &lsn in lsns {
            assert!(append_frame(&mut log, lsn, format!("record {lsn}").as_bytes()));
        }
        let (found, length) = recover(&log);
        assert_eq!(found.len(), good, "{lsns:?}");
        assert_eq!((found, length), reference_recover(&log));
    }
}

#[test]
fn nothing_is_read_from_garbage() {
    let mut random = Random(7);
    let good = sample();
    let log = written(&good);
    let next = good.len() as u64 + 1;
    let mut tails: Vec<Vec<u8>> = (0..300).map(|size| random.bytes(size)).collect();
    tails.extend([1, 19, 20, 21, 4096, 1 << 20].map(|size| vec![0; size]));
    for size in [0u32, 1, 100, MAX_PAYLOAD as u32, MAX_PAYLOAD as u32 + 1, 1 << 31, u32::MAX - 20, u32::MAX] {
        for more in [0, 1, 100] {
            let mut tail = [&b"LMW1"[..], &size.to_be_bytes(), &next.to_be_bytes()].concat();
            tail.extend(random.bytes(4 + more));
            tails.push(tail);
        }
    }
    let mut other_magic = reference_frame(next, b"right but for its magic number");
    other_magic[3] = b'2';
    tails.push(other_magic);
    for tail in tails {
        assert_eq!(recover(&tail), (vec![], 0));
        assert_eq!(recover(&[&log[..], &tail].concat()), (good.clone(), log.len()), "{:02x?}", &tail[..tail.len().min(24)]);
    }
    // A good tail is read, and what follows it is not.
    let more = [&log[..], &reference_frame(next, b"more"), b"?"].concat();
    assert_eq!(recover(&more).1, more.len() - 1);
}

#[test]
fn damaged_random_logs_match_the_reference_and_can_be_continued() {
    for seed in 0..4000 {
        let mut random = Random(seed);
        let count = random.below(8);
        let payloads = random.payloads(count, 40);
        let mut log = written(&payloads);
        for _ in 0..random.below(4) {
            let (at, size) = (random.below(log.len() + 1), random.below(30));
            let end = (at + size).min(log.len());
            match random.below(5) {
                0 => log.truncate(at),
                1 => drop(log.drain(at..end)),
                2 => { let part = log[at..end].to_vec(); drop(log.splice(at..at, part)) }
                3 => { let part = random.bytes(size); drop(log.splice(at..end, part)) }
                _ => { let lsn = random.below(10) as u64; log.extend(reference_frame(lsn, b"stray")) }
            }
        }
        let (found, good) = recover(&log);
        assert_eq!((found.clone(), good), reference_recover(&log), "seed {seed}");
        assert_eq!(reference_log(&found), log[..good], "seed {seed}: not the bytes that were read");
        // Cut the log there, and go on.
        log.truncate(good);
        assert!(append_frame(&mut log, found.len() as u64 + 1, b"after the crash"));
        let expected = [found, vec![b"after the crash".to_vec()]].concat();
        assert_eq!(recover(&log), (expected, good + 35), "seed {seed}");
    }
}

// ---- Timings

#[test]
#[ignore]
fn timings() {
    let bytes = Random(8).bytes(64 << 20);
    for (name, crc, count) in [("table", crc32c as fn(&[u8]) -> u32, 64 << 20), ("by bits", crc32c_by_bits, 8 << 20)] {
        let start = Instant::now();
        std::hint::black_box(crc(&bytes[..count]));
        println!("CRC-32C {name}: {:.0} MB/s over {} MiB", count as f64 / 1e6 / start.elapsed().as_secs_f64(), count >> 20);
    }
    for size in [0, 100, 8192] {
        let count = if size == 8192 { 8_000 } else { 400_000 };
        let payloads: Vec<Vec<u8>> = (0..count).map(|i| bytes[i..i + size].to_vec()).collect();
        let start = Instant::now();
        let log = written(&payloads);
        let writing = start.elapsed().as_secs_f64();
        let start = Instant::now();
        let (found, good) = recover(&log);
        let reading = start.elapsed().as_secs_f64();
        assert!(found.len() == count && good == log.len());
        println!("{size}-byte payloads: append {:.2} M frames/s, recover {:.2} M frames/s, {:.0} MB/s",
            count as f64 / 1e6 / writing, count as f64 / 1e6 / reading, log.len() as f64 / 1e6 / reading);
    }
}

// ---- Eight bytes at once

#[test]
fn every_length_and_start_of_blocks() {
    let bytes: Vec<u8> = (0..200u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    for start in 0..9 {
        for end in start..=bytes.len() {
            assert_eq!(crc32c(&bytes[start..end]), reference_crc(&bytes[start..end]), "{start}..{end}");
        }
    }
}

/// A division by one too many is wrong only if the bits above are more than those below. Random blocks don't show it.
#[test]
fn blocks_with_zeros_below_a_byte() {
    for place in 0..8 {
        for byte in 1..=255u8 {
            // The checksum starts with 32 ones, so four 255s leave zeros.
            let mut bytes = [255, 255, 255, 255, 0, 0, 0, 0];
            bytes[place] ^= byte;
            assert_eq!(crc32c(&bytes), reference_crc(&bytes), "{byte} at {place}");
        }
    }
}

#[test]
fn only_a_write_then_a_sync_completes_the_batch() {
    use lemma_wal::{INVALID, STORED, SYNC, WRITE, io_step};

    for waiting in 0..=u8::MAX {
        for finished in 0..=u8::MAX {
            let next = match (waiting, finished) {
                (WRITE, WRITE) => SYNC,
                (SYNC, SYNC) => STORED,
                _ => INVALID,
            };
            assert_eq!(io_step(waiting, finished), next);
        }
    }
}

#[test]
fn replies_stop_at_the_last_byte_of_the_batch() {
    use lemma_wal::{confirmed, may_reply};

    let positions = [0, 1, 2, 3, 1 << 32, u64::MAX - 1, u64::MAX];
    for durable in positions {
        for end in positions {
            for bytes in positions {
                let fits = durable.checked_add(bytes) == Some(end);
                assert_eq!(confirmed(durable, end, bytes), fits.then_some(end));
            }
            assert_eq!(may_reply(durable, end), durable.checked_sub(end).is_some());
        }
    }
}
