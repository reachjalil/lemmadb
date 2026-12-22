//! Programs that are killed, or run out of room, in the middle of their work.
//!
//! A test starts this file's own program again as a child, which runs one of the `child_` functions.
//! `LEMMADB_ROUNDS=1000 cargo test --release --test crash` tries more crashes than usual.
//!
//! What a killed program has written is still there without a flush, since the system has it. Only a
//! power cut would lose it. The tests in `store.rs` have a disk that forgets such bytes.
#![cfg(unix)]

use lemmadb::log::{Folder, Log};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

const FOLDER: &str = "LEMMADB_TEST_FOLDER";

/// An empty folder for one test
fn place(test: &str) -> PathBuf {
    let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(test);
    let _ = fs::remove_dir_all(&folder);
    folder
}

/// This program again, to run one of its functions. It may write files of at most `blocks`, whose size
/// is 512 or 1024 bytes, and gets an error where it would write more.
fn child(function: &str, folder: &Path, blocks: Option<u32>) -> Command {
    let limit = blocks.map_or("unlimited".to_string(), |blocks| blocks.to_string());
    let mut command = Command::new("sh");
    command.args(["-c", "trap '' XFSZ; ulimit -f $0; exec \"$@\"", &limit]);
    command.arg(env::current_exe().unwrap()).args([function, "--exact", "--ignored", "--nocapture"]);
    command.env(FOLDER, folder);
    command
}

/// What a child has written, without the words of the test program around it. On a machine with one
/// processor those are also in front of the first line.
fn lines(output: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(output);
    text.lines().filter_map(|line| line.split_once("> ")).map(|(_, said)| said.to_string()).collect()
}

#[test]
#[ignore = "another test starts it"]
fn child_fills_a_log() {
    let mut log = Folder::open(env::var(FOLDER).unwrap()).unwrap();
    log.append(&[b'-'; 3000]).unwrap();
    log.replace(b"start").unwrap();
    let mut written = 0;
    let error = loop {
        match log.append(&[b'+'; 700]) {
            Ok(()) => written += 1,
            Err(error) => break error,
        }
    };
    println!("> {written}\n> {:?}", error.kind());
}

#[test]
fn a_write_without_room_leaves_nothing_behind() {
    let folder = place("room");
    let output = child("child_fills_a_log", &folder, Some(16)).output().unwrap();
    let [written, error] = &lines(&output.stdout)[..] else { panic!("{output:?}") };
    let written: usize = written.parse().unwrap();
    assert!(written > 5 && error == "FileTooLarge", "{written} {error}");
    // Not a byte of the write that failed, which would take up room and look like data to the next start
    let log = fs::read(folder.join("log")).unwrap();
    assert_eq!(log, [&b"start"[..], &vec![b'+'; 700 * written]].concat());
}
