// Generated from engine/lemma_file/src/lib.rt by engine/tools/generate.py. Change it there.

//! What is written to the file that keeps a database, where, and in which order.
//!
//! Whoever was told that a commit is safe must find it again, also if the program is killed or the power goes. That hangs
//! on a few calls to the system and on their order. This crate decides them, and does none itself: for each step of the
//! program it gives a list of calls, with what to do if one of them fails. `follow` in crates/lemmadb/src/log.rs does
//! them one after another.
//!
//! The contracts say that these lists are the plans in `specs/Steps.antt`, call for call and byte for byte (`calls`).
//! They also say what the disk has once all calls have worked, and what it keeps if one of them doesn't (`disk`). Any
//! number of steps, one after another, with crashes in between, is what the theorems in `specs/Lemmas` are about.

use crate::lemma_wal::{MAX_PAYLOAD, crc32c, recover};

// ---- The form of the file

/// `LemmaDB`, with which the file begins
const NAME: [u8; 7] = [0x4C, 0x65, 0x6D, 0x6D, 0x61, 0x44, 0x42];

/// The digit behind that, a 1. Another one would say that the rest has another form.
pub const FORM: u8 = 0x31;

/// So many bytes stand before the log.
pub const HEAD: usize = 20;

/// What stands behind the last commit. It tells the zeros at the end of a commit from the room.
pub const MARK: u8 = 1;

/// The file's length is a multiple of this. If each commit made the file longer, each flush would have to store the
/// new length too, in another place of the disk, and take about twice as long.
pub const ROOM: u64 = 65_536;

/// The most that one `append` takes: a commit, and the 20 bytes that the engine puts before it. A start writes just as
/// much of the log again.
pub const MOST: usize = 20 + MAX_PAYLOAD;

/// No file is as long as this.
const TOO_LONG: u64 = 1 << 63;

/// `LMW1`. The engine starts each commit with these bytes, so a file from before version 0.1 does too.
const COMMIT: [u8; 4] = [0x4C, 0x4D, 0x57, 0x31];

/// What the first bytes of a file say
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    /// A log from before version 0.1, which has no head
    Old,
    /// A log with a head. So many bytes of it were written in one piece, and fewer can have half of a transaction.
    Headed(u64),
    /// The rest is refused. A newer version may have written this one,
    Newer,
    /// this one has nothing in it,
    NoBytes,
    /// this one begins like a head, and a part of that is missing or wrong,
    Damaged,
    /// this one begins with zeros,
    Zeros,
    /// and this one is no log.
    Other,
}

/// What stands before a log of which the first `whole` bytes are written in one piece
pub fn head(whole: u64) -> Vec<u8> {
    let mut bytes = NAME.to_vec();
    bytes.push(FORM);
    bytes.extend_from_slice(&whole.to_be_bytes());
    let crc = crc32c(&bytes);
    bytes.extend_from_slice(&crc.to_be_bytes());
    bytes
}

fn starts_with(part: &[u8], file: &[u8]) -> bool {
    if part.len() > file.len() {
        return false;
    }
    part == &file[..part.len()]
}

fn all_zero(bytes: &[u8]) -> bool {
    for &byte in bytes {
        if byte != 0 {
            return false;
        }
    }
    true
}

/// The head of a file, if it has a good one, as how many bytes of the log were written in one piece
fn good_head(file: &[u8]) -> Option<u64> {
    if file.len() < HEAD {
        return None;
    }
    let whole = u64::from_be_bytes([file[8], file[9], file[10], file[11], file[12], file[13], file[14], file[15]]);
    if starts_with(&head(whole), file) { Some(whole) } else { None }
}

/// What a file is, of which the first 20 bytes are enough. It can have fewer.
pub fn kind(file: &[u8]) -> Kind {
    // One letter could be the beginning of an old log or of a head, so it isn't taken for either.
    if starts_with(&COMMIT, file) || file.len() > 1 && starts_with(file, &COMMIT) {
        return Kind::Old;
    }
    if let Some(whole) = good_head(file) {
        return Kind::Headed(whole);
    }
    let is_named = starts_with(&NAME, file);
    let form = if file.len() > 7 { file[7] } else { 0 };
    if is_named && (form == 0x30 || form > FORM && form <= 0x39) {
        return Kind::Newer;
    }
    // No crash leaves this, but a copy that failed does. Taken for a new database, it would hide the loss.
    if file.is_empty() {
        return Kind::NoBytes;
    }
    if is_named && form == FORM || starts_with(file, &NAME) {
        return Kind::Damaged;
    }
    if all_zero(&file[..file.len().min(HEAD)]) { Kind::Zeros } else { Kind::Other }
}

/// How many bytes there are without the room, which is all zeros, and then without the mark
fn used(bytes: &[u8]) -> usize {
    let mut end = bytes.len();
    'room: while end > 0 && bytes[end - 1] == 0 {
        end -= 1;
    }
    if end > 0 && bytes[end - 1] == MARK {
        return end - 1;
    }
    end
}

/// The log in a file with a head. Only what a crash has left of the last write can stand behind it, or damage.
pub fn log_in(file: &[u8]) -> &[u8] {
    let bytes = &file[file.len().min(HEAD)..];
    &bytes[..used(bytes)]
}

/// The same for a file without one. No mark tells the zeros of its last commit from the room, so they count if they make
/// it whole.
pub fn old_log_in(file: &[u8]) -> &[u8] {
    let good = recover(file).1;
    &file[..good + used(&file[good..])]
}

// ---- What a step is made of

/// Bytes to write, made here or lent by the caller, so that nobody copies a long log

pub enum Bytes<'a> {
    Own(Vec<u8>),
    Lent(&'a [u8]),
}

pub enum Act<'a> {
    /// Writes these bytes to this place.
    Write(u64, Bytes<'a>),
    /// Gives the file this length.
    SetLen(u64),
    /// `File::sync_data`, which needn't store that a file got shorter
    SyncData,
    SyncAll,
}

/// A name of a file besides `log`
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Name {
    /// `log.first`, for the first log of all
    First,
    /// `log.new`, for one that takes the place of the old one
    Draft,
    /// `log.cut-N`, for what a start cuts off
    Copy,
}

/// What a start does to the names that say whether a log is lost
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sign {
    /// Makes `log.first`, if it isn't there. Nothing is written into it yet.
    MakesFirst,
    /// Makes `lock`, if it isn't there, and locks it.
    MakesLock,
    /// Takes `log.first` away, if it is there.
    DropsFirst,
}

/// A call to the system, or two that do one thing

pub enum Call<'a> {
    /// To the file `log`
    Log(Act<'a>),
    /// Makes a file with nothing in it. Only `log.first` is there already, and loses what stands in it.
    Create(Name),
    /// To the file that was made last
    New(Act<'a>),
    /// Takes the name of that one away. If none was made yet, that is a `log.new` from an earlier program.
    Remove,
    /// Gives it the name `log`, instead of this one.
    Rename(Name),
    /// Flushes the folder. Until then, a power cut can bring back the names from before.
    SyncFolder,
    Beside(Sign),
}

pub struct Step<'a> {
    /// Another program can have written to the log meanwhile, one that doesn't see the lock. This call would harm it. So
    /// the program looks right before, and if there is one, that counts as if the call had failed.
    pub looks: bool,
    pub call: Call<'a>,
    /// If the call fails, these come next, whether they work or not. Then it's over.
    pub if_failed: Vec<Call<'a>>,
}

/// What to do now, and what the program has to keep until the next step. That counts only if all calls have worked.

pub struct Plan<'a> {
    pub steps: Vec<Step<'a>>,
    /// How long the log is then, which the disk has
    pub len: u64,
    /// How long its file is
    pub room: u64,
}

/// If this call fails, there is nothing to take back.
fn step<'a>(call: Call<'a>) -> Step<'a> {
    Step { looks: false, call, if_failed: Vec::new() }
}

/// A call for a new file, which goes if it fails
fn or_remove<'a>(call: Call<'a>) -> Step<'a> {
    Step { looks: false, call, if_failed: vec![Call::Remove] }
}

// ---- A start

/// What a start does before it looks for the log. If there is no `lock`, nobody was here before. Then there has to be a
/// `log.first`, and the disk has to have it, before there is a `lock`. Otherwise a power cut could leave the `lock`
/// alone, and that would look as if the log was lost.
pub fn enter<'a>(has_lock: bool) -> Vec<Step<'a>> {
    if has_lock {
        return vec![step(Call::Beside(Sign::MakesLock))];
    }
    vec![step(Call::Beside(Sign::MakesFirst)), step(Call::SyncFolder), step(Call::Beside(Sign::MakesLock))]
}

/// What it does once it knows which files are there. It takes away what an earlier program has left. If there is no log,
/// it makes one, and `log.first` stays if that fails. But if that isn't there either, the log is lost, and there is
/// nothing to do.
pub fn open<'a>(has_log: bool, has_first: bool) -> Option<Vec<Step<'a>>> {
    if has_log {
        // A second program that began at the same moment can have left a `log.first`. It would hide a loss later on.
        return Some(vec![step(Call::Remove), step(Call::Beside(Sign::DropsFirst)), step(Call::SyncFolder)]);
    }
    if !has_first {
        return None;
    }
    let mut first = head(0);
    first.push(MARK);
    Some(vec![
        step(Call::Remove),
        step(Call::Create(Name::First)),
        step(Call::New(Act::Write(0, Bytes::Own(first)))),
        step(Call::New(Act::SyncAll)),
        step(Call::Rename(Name::First)),
        step(Call::SyncFolder),
    ])
}

/// Writes a new log and puts it in the place of the old one.
fn replaced<'a>(log: &'a [u8]) -> Vec<Step<'a>> {
    let end = (HEAD + log.len()) as u64;
    vec![
        step(Call::Create(Name::Draft)),
        or_remove(Call::New(Act::Write(0, Bytes::Own(head(log.len() as u64))))),
        or_remove(Call::New(Act::Write(HEAD as u64, Bytes::Lent(log)))),
        or_remove(Call::New(Act::Write(end, Bytes::Own(vec![MARK])))),
        or_remove(Call::New(Act::SyncAll)),
        Step { looks: true, call: Call::Rename(Name::Draft), if_failed: vec![Call::Remove] },
        step(Call::SyncFolder),
    ]
}

/// Writes the end of the log once more, as many bytes as one `append` can have written, and a mark behind it.
///
/// After a flush that failed, the system can go on showing bytes that the disk never got, and say nothing at the next
/// flush. If the program was killed right then, nobody has taken them away. So a start doesn't believe that what it has
/// read there is stored, or will be with the next flush.
fn written_again<'a>(whole: usize, log: &'a [u8], rest: &[u8]) -> Vec<Step<'a>> {
    // The bytes that were written in one piece took their place only after their flush.
    let from = log.len().saturating_sub(MOST).max(whole);
    let end = (HEAD + log.len()) as u64;
    let mut steps = vec![
        step(Call::Log(Act::Write((HEAD + from) as u64, Bytes::Lent(&log[from..])))),
        // Up to here the log is as it was. The last commit can be on the disk without its mark, so there is one in any
        // case.
        Step { looks: true, call: Call::Log(Act::Write(end, Bytes::Own(vec![MARK]))), if_failed: Vec::new() },
    ];
    if !rest.is_empty() {
        // If only the new length got to the disk, zeros at the end of the last commit would look like room.
        steps.push(step(Call::Log(Act::SyncData)));
        steps.push(step(Call::Log(Act::SetLen(end + 1))));
    }
    steps.push(step(Call::Log(Act::SyncAll)));
    steps
}

/// Keeps what is cut off in a file of its own, if there is anything.
fn saved<'a>(rest: &'a [u8]) -> Vec<Step<'a>> {
    if rest.is_empty() {
        return Vec::new();
    }
    vec![
        step(Call::Create(Name::Copy)),
        or_remove(Call::New(Act::Write(0, Bytes::Lent(rest)))),
        or_remove(Call::New(Act::SyncAll)),
        step(Call::SyncFolder),
    ]
}

/// The last part of a start. The engine has said that `log` is good, and `rest` stands behind it in a file of `room`
/// bytes. `whole` is what the head says, or 0 if there is none. If less than that is good, there is nothing to do.
pub fn cut<'a>(has_head: bool, whole: u64, room: u64, log: &'a [u8], rest: &'a [u8]) -> Option<Plan<'a>> {
    let len = log.len() as u64;
    if len < whole {
        return None;
    }
    let mut steps = saved(rest);
    let end = HEAD as u64 + len + 1;
    if has_head {
        steps.append(&mut written_again(whole as usize, log, rest));
        return Some(Plan { steps, len, room: if rest.is_empty() { room.max(end) } else { end } });
    }
    // Nobody can tell whether an old log was written in one piece. In its new file it is.
    steps.append(&mut replaced(log));
    Some(Plan { steps, len, room: end })
}

// ---- Commits

/// What to do if a commit doesn't get to the disk. Nobody was told of these bytes, so they go. A new start would have to
/// keep them, and on a full disk it couldn't. This can fail too, and then nothing is lost: the byte behind the last
/// commit stays in any case, as the mark or as the first of the new bytes.
fn taken_back<'a>(call: Call<'a>, start: u64) -> Step<'a> {
    Step {
        looks: false,
        call,
        if_failed: vec![Call::Log(Act::Write(start, Bytes::Own(vec![MARK]))), Call::Log(Act::SetLen(start + 1))],
    }
}

/// Puts commits behind a log of `len` bytes, in a file of `room` bytes. It takes no more than `MOST`, and nothing that
/// begins with a zero, which a start would take for room.
pub fn append<'a>(len: u64, room: u64, bytes: &[u8]) -> Option<Plan<'a>> {
    if bytes.is_empty() || bytes[0] == 0 || bytes.len() > MOST || len >= TOO_LONG {
        return None;
    }
    let start = HEAD as u64 + len;
    let end = start + bytes.len() as u64 + 1;
    // Real zeros, since the file system would note for a hole too when it gets its first bytes.
    let zeros = if end > room { (end + (ROOM - 1)) / ROOM * ROOM - end } else { 0 };
    // One buffer and one write for all of it. A mark that came after the flush could be missing.
    let size = bytes.len() + 1 + zeros as usize;
    let mut all = Vec::with_capacity(size);
    all.extend_from_slice(bytes);
    all.push(MARK);
    all.resize(size, 0);
    let write = taken_back(Call::Log(Act::Write(start, Bytes::Own(all))), start);
    let flush = taken_back(Call::Log(Act::SyncData), start);
    Some(Plan { steps: vec![write, flush], len: len + bytes.len() as u64, room: room.max(end + zeros) })
}

/// Puts a shorter log in the place of this one. A crash at any moment leaves one or the other.
pub fn replace<'a>(log: &'a [u8]) -> Plan<'a> {
    let len = log.len() as u64;
    Plan { steps: replaced(log), len, room: HEAD as u64 + len + 1 }
}
