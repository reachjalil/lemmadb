//! Behavior tests for `lemma_file`: each list of calls word for word, and what it reads against references that share no
//! code with it.
use lemma_file::{
    Act, Bytes, Call, FORM, HEAD, Kind, MARK, MOST, Plan, Step, append, cut, enter, head, kind, log_in, old_log_in, open,
    replace,
};
use lemma_wal::append_frame;

// ---- Calls as words

fn bytes_of<'a>(bytes: &'a Bytes) -> &'a [u8] {
    match bytes {
        Bytes::Own(bytes) => bytes,
        Bytes::Lent(bytes) => bytes,
    }
}

/// Bytes that can be read are text, a mark is a dot, and more than three zeros are how many there are.
fn shown(bytes: &[u8]) -> String {
    let some = bytes.len() - bytes.iter().rev().take_while(|&&byte| byte == 0).count();
    let (front, zeros) = if bytes.len() - some > 3 { bytes.split_at(some) } else { (bytes, &[][..]) };
    let mut text: String = front
        .iter()
        .map(|&byte| match byte {
            MARK => ".".to_string(),
            b'!'..=b'~' => (byte as char).to_string(),
            _ => format!("<{byte:x}>"),
        })
        .collect();
    if !zeros.is_empty() {
        text += &format!("+{}", zeros.len());
    }
    text
}

fn act(act: &Act) -> String {
    match act {
        Act::Write(at, bytes) => format!("write {at} {}", shown(bytes_of(bytes))),
        Act::SetLen(size) => format!("cut {size}"),
        Act::SyncData => "flush data".to_string(),
        Act::SyncAll => "flush all".to_string(),
    }
}

fn words(call: &Call) -> String {
    match call {
        Call::Log(it) => format!("log: {}", act(it)),
        Call::New(it) => format!("new: {}", act(it)),
        Call::Create(name) => format!("create {name:?}"),
        Call::Remove => "remove".to_string(),
        Call::Rename(name) => format!("rename {name:?}"),
        Call::SyncFolder => "flush folder".to_string(),
        Call::Beside(sign) => format!("{sign:?}"),
    }
}

/// A line for each step: `look` if the program looks before it, the call, and behind `else` what comes if it fails
fn lines(steps: &[Step]) -> Vec<String> {
    let line = |step: &Step| {
        let look = if step.looks { "look, " } else { "" };
        let failed: Vec<String> = step.if_failed.iter().map(words).collect();
        let or = if failed.is_empty() { String::new() } else { format!(" else {}", failed.join(", ")) };
        format!("{look}{}{or}", words(&step.call))
    };
    steps.iter().map(line).collect()
}

#[track_caller]
fn is(plan: Plan, len: u64, room: u64, expected: &[&str]) {
    assert_eq!(lines(&plan.steps), expected);
    assert_eq!((plan.len, plan.room), (len, room));
}

// ---- The form of the file

/// CRC-32C as a division, with the highest bit first. `lemma_wal` goes the other way round.
fn reference_crc(bytes: &[u8]) -> u32 {
    let mut register = u32::MAX;
    for &byte in bytes {
        register ^= u32::from(byte.reverse_bits()) << 24;
        for _ in 0..8 {
            register = register << 1 ^ if register >> 31 == 1 { 0x1EDC_6F41 } else { 0 };
        }
    }
    register.reverse_bits() ^ u32::MAX
}

fn reference_head(form: u8, whole: u64) -> Vec<u8> {
    let mut bytes = [b"LemmaDB", &[form][..], &whole.to_be_bytes()].concat();
    bytes.extend(reference_crc(&bytes).to_be_bytes());
    bytes
}

#[test]
fn heads() {
    for whole in (0..64).map(|bit| 1_u64 << bit).chain([0, 41, u64::MAX]) {
        assert_eq!(head(whole), reference_head(b'1', whole));
        let file = [head(whole), b"LMW1".to_vec()].concat();
        assert_eq!(kind(&file), Kind::Headed(whole));
        assert_eq!(kind(&file[..HEAD]), Kind::Headed(whole));
    }
    assert_eq!((FORM, HEAD, MARK), (b'1', 20, 1));
}

/// One byte of a head changed, to each other value: nobody takes the rest of the head for good.
#[test]
fn damaged_heads() {
    let good = head(1234);
    for at in 0..HEAD {
        for byte in (0..=255).filter(|&byte| byte != good[at]) {
            let mut file = good.clone();
            file[at] = byte;
            let expected = match (at, byte) {
                (7, b'0' | b'2'..=b'9') => Kind::Newer,
                (0..=7, _) => Kind::Other,
                _ => Kind::Damaged,
            };
            assert_eq!(kind(&file), expected, "byte {at} is {byte}");
        }
    }
}

#[test]
fn kinds() {
    let good = head(7);
    assert_eq!(kind(b""), Kind::NoBytes);
    assert_eq!(kind(b"L"), Kind::Damaged);
    for size in 2..=4 {
        assert_eq!(kind(&b"LMW1"[..size]), Kind::Old);
    }
    assert_eq!(kind(b"LMW1 and more than that"), Kind::Old);
    for size in 2..HEAD {
        assert_eq!(kind(&good[..size]), Kind::Damaged);
    }
    for form in b'2'..=b'9' {
        assert_eq!(kind(&reference_head(form, 7)), Kind::Newer);
        assert_eq!(kind(&reference_head(form, 7)[..8]), Kind::Newer);
    }
    for form in [b'/', b':', b'A', 0, 1] {
        assert_eq!(kind(&reference_head(form, 7)), Kind::Other);
    }
    for size in [1, HEAD, 4096] {
        assert_eq!(kind(&vec![0; size]), Kind::Zeros);
    }
    assert_eq!(kind(&[&[0; HEAD - 1][..], b"L"].concat()), Kind::Other);
    assert_eq!(kind(&[&[0; HEAD][..], b"L"].concat()), Kind::Zeros);
    assert_eq!(kind(b"SQLite format 3"), Kind::Other);
}

/// Every file of up to seven bytes behind the head, of zeros, marks and others
#[test]
fn what_stands_in_the_file() {
    for size in 0..=7 {
        for number in 0..3_usize.pow(size) {
            let behind: Vec<u8> = (0..size).map(|i| (number / 3_usize.pow(i) % 3) as u8).collect();
            let mut log = behind.clone();
            while log.last() == Some(&0) {
                log.pop();
            }
            if log.last() == Some(&MARK) {
                log.pop();
            }
            assert_eq!(log_in(&[head(0), behind].concat()), log);
        }
    }
    assert_eq!(log_in(&head(0)[..11]), b"");
}

/// A commit can end with zeros, and an old file has no mark behind it.
#[test]
fn what_stands_in_an_old_file() {
    let mut log = Vec::new();
    append_frame(&mut log, 1, b"one");
    append_frame(&mut log, 2, &[5, 0, 0, 0]);
    let good = log.len();
    for (rest, stays) in [(vec![], 0), (vec![0; 50], 0), (vec![MARK, 0, 0], 0), (b"LMW1\0\0half\0\0".to_vec(), 10)] {
        let file = [&log[..], &rest].concat();
        assert_eq!(old_log_in(&file), &file[..good + stays]);
    }
    assert_eq!(old_log_in(b"LMW1"), b"LMW1");
    assert_eq!(old_log_in(b""), b"");
}

// ---- What the program does

#[test]
fn a_start() {
    assert_eq!(lines(&enter(true)), ["MakesLock"]);
    assert_eq!(lines(&enter(false)), ["MakesFirst", "flush folder", "MakesLock"]);
    for has_first in [false, true] {
        assert_eq!(lines(&open(true, has_first).unwrap()), ["remove", "DropsFirst", "flush folder"]);
    }
    let first = format!("new: write 0 {}.", shown(&reference_head(b'1', 0)));
    assert_eq!(
        lines(&open(false, true).unwrap()),
        ["remove", "create First", &first, "new: flush all", "rename First", "flush folder"]
    );
    assert!(open(false, false).is_none());
}

#[test]
fn a_start_with_a_head() {
    is(cut(true, 3, 70, b"abc", b"").unwrap(), 3, 70, &["log: write 23 ", "look, log: write 23 .", "log: flush all"]);
    is(cut(true, 1, 0, b"abc", b"").unwrap(), 3, 24, &["log: write 21 bc", "look, log: write 23 .", "log: flush all"]);
    is(
        cut(true, 0, 70, b"abc", b"half").unwrap(),
        3,
        24,
        &[
            "create Copy",
            "new: write 0 half else remove",
            "new: flush all else remove",
            "flush folder",
            "log: write 20 abc",
            "look, log: write 23 .",
            "log: flush data",
            "log: cut 24",
            "log: flush all",
        ],
    );
    assert!(cut(true, 4, 70, b"abc", b"").is_none());
    assert!(cut(true, u64::MAX, 70, b"abc", b"").is_none());
}

/// A start writes as much again as one commit can have written, and not what was written in one piece.
#[test]
fn a_start_with_a_long_log() {
    let log = vec![7; MOST + 5];
    for (whole, from) in [(0, 5), (5, 5), (6, 6), (log.len(), log.len())] {
        let plan = cut(true, whole as u64, 0, &log, b"").unwrap();
        let Call::Log(Act::Write(at, bytes)) = &plan.steps[0].call else { panic!("no write") };
        assert_eq!((*at, bytes_of(bytes)), ((HEAD + from) as u64, &log[from..]));
        assert_eq!(plan.steps.len(), 3);
    }
}

fn in_a_new_file(log: &str) -> [String; 7] {
    let end = HEAD + log.len();
    [
        "create Draft".to_string(),
        format!("new: write 0 {} else remove", shown(&reference_head(b'1', log.len() as u64))),
        format!("new: write 20 {log} else remove"),
        format!("new: write {end} . else remove"),
        "new: flush all else remove".to_string(),
        "look, rename Draft else remove".to_string(),
        "flush folder".to_string(),
    ]
}

#[test]
fn a_shorter_log() {
    for log in ["", "abc"] {
        let plan = replace(log.as_bytes());
        assert_eq!(lines(&plan.steps), in_a_new_file(log));
        assert_eq!((plan.len, plan.room), (log.len() as u64, (HEAD + log.len() + 1) as u64));
    }
}

/// The log of an old file goes into a new one, and what is cut off is kept first.
#[test]
fn a_start_without_a_head() {
    let plan = cut(false, 0, 70, b"abc", b"").unwrap();
    assert_eq!(lines(&plan.steps), in_a_new_file("abc"));
    assert_eq!((plan.len, plan.room), (3, 24));
    let plan = cut(false, 0, 70, b"abc", b"half").unwrap();
    assert_eq!(lines(&plan.steps)[0], "create Copy");
    assert_eq!(lines(&plan.steps)[4..], in_a_new_file("abc"));
}

#[test]
fn a_commit() {
    let undone = "else log: write 23 ., log: cut 24";
    let flush = format!("log: flush data {undone}");
    // 20 bytes of head, 3 of log, 2 of the commit, the mark, and zeros up to 65,536
    let write = format!("log: write 23 LM.+65510 {undone}");
    is(append(3, 24, b"LM").unwrap(), 5, 65_536, &[&write, &flush]);
    // There is room up to the last byte,
    let write = format!("log: write 23 LM. {undone}");
    is(append(3, 26, b"LM").unwrap(), 5, 26, &[&write, &flush]);
    is(append(3, 1 << 40, b"LM").unwrap(), 5, 1 << 40, &[&write, &flush]);
    // and here one is missing.
    let write = format!("log: write 23 LM.+65510 {undone}");
    is(append(3, 25, b"LM").unwrap(), 5, 65_536, &[&write, &flush]);
    // The end is a multiple of 65,536.
    let bytes = vec![b'L'; 65_536 - 24];
    let plan = append(3, 24, &bytes).unwrap();
    assert_eq!((plan.len, plan.room), (65_515, 65_536));
    let Call::Log(Act::Write(23, bytes)) = &plan.steps[0].call else { panic!("no write") };
    assert_eq!(bytes_of(bytes).len(), 65_536 - 23);
}

#[test]
fn what_is_no_commit() {
    assert!(append(0, 0, b"").is_none());
    assert!(append(0, 0, b"\0LMW1").is_none());
    assert!(append(1 << 63, 0, b"L").is_none());
    assert_eq!(append((1 << 63) - 1, 0, b"L").unwrap().len, 1 << 63);
    let mut bytes = vec![b'L'; MOST + 1];
    assert!(append(0, 0, &bytes).is_none());
    bytes.pop();
    assert_eq!(append(0, 0, &bytes).unwrap().len, MOST as u64);
}
