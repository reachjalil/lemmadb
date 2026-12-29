// Generated from engine/lemma_wal/src/lib.rt by engine/tools/generate.py. Change it there.

//! The log's checksum, its frames, and what a restart reads back from it.

/// The Castagnoli polynomial in reflected order, without its top term.
const POLY: u32 = 0x82F6_3B78;

/// A checksum starts from this, and is flipped at the end.
const ONES: u32 = 0xFFFF_FFFF;

/// The magic number, the length, the LSN and the checksum. See `specs/Lib.antt` for the layout.
const HEADER: usize = 20;

/// The largest payload, 64 MiB. A larger length in a log can only be damage.
pub const MAX_PAYLOAD: usize = 67_108_864;

// ---- A batch of commits

pub const WRITE: u8 = 0;
pub const SYNC: u8 = 1;
pub const STORED: u8 = 2;
pub const INVALID: u8 = 3;

/// Which operation comes next after a successful I/O call. Only a write followed by a sync reaches STORED.
pub fn io_step(waiting: u8, finished: u8) -> u8 {
    if waiting == WRITE && finished == WRITE {
        SYNC
    } else if waiting == SYNC && finished == SYNC {
        STORED
    } else {
        INVALID
    }
}

/// The position to publish after the log has confirmed this many bytes, if they cover the captured batch exactly.
pub fn confirmed(durable: u64, end: u64, bytes: u64) -> Option<u64> {
    if durable <= end && end - durable == bytes { Some(end) } else { None }
}

/// Can the caller rely on the log through this position?
pub fn may_reply(durable: u64, needed: u64) -> bool {
    needed <= durable
}

// ---- CRC-32C

/// Divides out the low eight bits, one at a time.
const fn eight_steps(start: u32) -> u32 {
    let mut crc = start;
    let mut left: u32 = 8;
    'bits: while left > 0 {
        crc = if crc % 2 == 1 { (crc / 2) ^ POLY } else { crc / 2 };
        left -= 1;
    }
    crc
}

/// What eight steps make of each value of the low byte.
const fn table() -> [u32; 256] {
    let mut entries = [0; 256];
    let mut i: usize = 0;
    'fill: while i < 256 {
        entries[i] = eight_steps(i as u32);
        i += 1;
    }
    entries
}

/// The compiler computes this once, so its proof sees only the 256 numbers.
static TABLE: [u32; 256] = table();

/// Eight steps for each of `blocks` bytes.
const fn shifted(blocks: u32, start: u32) -> u32 {
    let mut crc = start;
    let mut left = blocks;
    'blocks: while left > 0 {
        crc = eight_steps(crc);
        left -= 1;
    }
    crc
}

/// What a byte leaves when `blocks - 1` more bytes come after it.
const fn table_of(blocks: u32) -> [u32; 256] {
    let mut entries = [0; 256];
    let mut i: usize = 0;
    'fill: while i < 256 {
        entries[i] = shifted(blocks, i as u32);
        i += 1;
    }
    entries
}

static TABLE_2: [u32; 256] = table_of(2);
static TABLE_3: [u32; 256] = table_of(3);
static TABLE_4: [u32; 256] = table_of(4);
static TABLE_5: [u32; 256] = table_of(5);
static TABLE_6: [u32; 256] = table_of(6);
static TABLE_7: [u32; 256] = table_of(7);
static TABLE_8: [u32; 256] = table_of(8);

/// Eight bytes at once: each has a table that knows how many bytes come after it.
#[inline(always)]
fn block(crc: u32, bytes: [u8; 8]) -> u32 {
    let word = u64::from_le_bytes(bytes) ^ crc as u64;
    TABLE_8[(word % 256) as usize]
        ^ TABLE_7[(word / 256 % 256) as usize]
        ^ TABLE_6[(word / 65536 % 256) as usize]
        ^ TABLE_5[(word / 16777216 % 256) as usize]
        ^ TABLE_4[(word / 4294967296 % 256) as usize]
        ^ TABLE_3[(word / 1099511627776 % 256) as usize]
        ^ TABLE_2[(word / 281474976710656 % 256) as usize]
        ^ TABLE[(word / 72057594037927936) as usize]
}

/// Goes on with a checksum, by the table.
fn update(start: u32, bytes: &[u8]) -> u32 {
    let mut crc = start;
    let mut rest = bytes;
    'whole: while let Some((bytes, after)) = rest.split_first_chunk::<8>() {
        crc = block(crc, *bytes);
        rest = after;
    }
    for &byte in rest {
        crc = TABLE[((crc ^ byte as u32) % 256) as usize] ^ (crc / 256);
    }
    crc
}

/// CRC-32C of the bytes. It finds accidents, and doesn't stop anyone who means to forge a frame.
pub fn crc32c(bytes: &[u8]) -> u32 {
    !update(ONES, bytes)
}

/// The same without a table. It is the plain version that `crc32c` has to match.
pub fn crc32c_by_bits(bytes: &[u8]) -> u32 {
    let mut crc = ONES;
    for &byte in bytes {
        crc = eight_steps(crc ^ byte as u32);
    }
    !crc
}

// ---- Frames

/// What comes before a payload. Recovery accepts a frame only if its header is this one.
fn header(lsn: u64, payload: &[u8]) -> [u8; HEADER] {
    let [l0, l1, l2, l3] = (payload.len() as u32).to_be_bytes();
    let [n0, n1, n2, n3, n4, n5, n6, n7] = lsn.to_be_bytes();
    let place = [l0, l1, l2, l3, n0, n1, n2, n3, n4, n5, n6, n7];
    let crc = !update(update(ONES, &place), payload);
    let [c0, c1, c2, c3] = crc.to_be_bytes();
    // The first four are "LMW1".
    [0x4C, 0x4D, 0x57, 0x31, l0, l1, l2, l3, n0, n1, n2, n3, n4, n5, n6, n7, c0, c1, c2, c3]
}

/// Adds one frame to the end of the log. The answer is false, and the log stays as it was,
/// if the payload is over `MAX_PAYLOAD`. The caller gives the next LSN: `recover` stops at
/// any other.
pub fn append_frame(log: &mut Vec<u8>, lsn: u64, payload: &[u8]) -> bool {
    if payload.len() > MAX_PAYLOAD {
        return false;
    }
    let start = header(lsn, payload);
    log.extend_from_slice(start.as_slice());
    log.extend_from_slice(payload);
    true
}

// ---- Recovery

/// The size of the payload, if the log starts with a good frame for this LSN.
fn next_frame(lsn: u64, log: &[u8]) -> Option<usize> {
    if log.len() < HEADER {
        return None;
    }
    let size = u32::from_be_bytes([log[4], log[5], log[6], log[7]]) as usize;
    if size > MAX_PAYLOAD {
        return None;
    }
    if size > log.len() - HEADER {
        return None;
    }
    let payload = &log[HEADER..HEADER + size];
    if &log[..HEADER] != header(lsn, payload).as_slice() {
        return None;
    }
    Some(size)
}

/// Reads frames with the LSNs 1, 2, 3 and so on, up to the first byte that isn't part of a
/// whole and valid next frame. Gives the payloads, and how many bytes their frames take.
pub fn recover(log: &[u8]) -> (Vec<Vec<u8>>, usize) {
    let mut found: Vec<Vec<u8>> = Vec::new();
    let mut at: usize = 0;
    let mut lsn: u64 = 1;
    'frames: loop {
        let rest = &log[at..];
        let size = match next_frame(lsn, rest) {
            None => return (found, at),
            Some(size) => size,
        };
        let payload = &rest[HEADER..HEADER + size];
        found.push(payload.to_vec());
        at += HEADER + size;
        lsn += 1;
    }
}
