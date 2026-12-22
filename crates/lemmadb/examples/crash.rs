//! Kills a program in the middle of a commit, and shows what is there afterwards.
//!
//! `cargo run --release --example crash`
//!
//! It starts itself again as a child, which commits rows. In the middle of the sixth commit, the child's
//! log writes half of the bytes to the disk and aborts the program.
//!
//! This is also how a program brings a log of its own. The database hands the bytes of each commit to a
//! [`Log`], and tells nobody that the commit is done before the log says that they are durable.

use lemmadb::Database;
use lemmadb::log::{Folder, Log, Memory};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::{env, fs, io, process};

type Done<T> = Result<T, Box<dyn std::error::Error>>;

/// A log in a folder, which breaks off in the middle of a commit once it is told to
struct Breaks {
    folder: Folder,
    now: Arc<AtomicBool>,
}

impl Log for Breaks {
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        if self.now.load(Relaxed) {
            self.folder.append(&bytes[..bytes.len() / 2])?;
            process::abort();
        }
        self.folder.append(bytes)
    }

    // The folder does the rest as always.
    fn read(&mut self) -> io::Result<Vec<u8>> {
        self.folder.read()
    }
    fn cut(&mut self, good: u64, rest: &[u8]) -> io::Result<()> {
        self.folder.cut(good, rest)
    }
    fn replace(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.folder.replace(bytes)
    }
}

/// Commits rows, and prints each number once the database has said that its row is stored.
fn child(folder: &str) -> Done<()> {
    let now = Arc::new(AtomicBool::new(false));
    let db = Database::on(Breaks { folder: Folder::open(folder)?, now: now.clone() })?;
    let mut me = db.connect();
    me.run("CREATE TABLE visit (id int PRIMARY KEY)")?;
    for id in 1..=6 {
        now.store(id == 6, Relaxed);
        me.run(&format!("INSERT INTO visit VALUES ({id})"))?;
        println!("{id}");
    }
    unreachable!("the log aborts the program in the sixth commit")
}

/// The rows that a database has, or `None` if the table isn't there yet
fn visits(db: &Database) -> Option<Vec<String>> {
    let found = db.connect().run("SELECT id FROM visit ORDER BY id").ok()?;
    (0..found[0].rows.len()).map(|row| found[0].text(row, 0)).collect()
}

fn main() -> Done<()> {
    if let Some(folder) = env::args().nth(1) {
        return child(&folder);
    }
    let folder = env::temp_dir().join(format!("lemmadb-crash-{}", process::id()));
    let crashed = process::Command::new(env::current_exe()?).arg(&folder).output()?;
    let acknowledged: Vec<String> = String::from_utf8(crashed.stdout)?.lines().map(str::to_string).collect();

    // An ordinary start. It reads the log, and cuts off what isn't a whole commit.
    let db = Database::open(&folder)?;
    let (found, rows) = (db.recovered(), visits(&db).ok_or("the table is gone")?);
    println!("A program crashed in the middle of its sixth commit ({}).\n", crashed.status);
    println!("  acknowledged before    rows {}", acknowledged.join(" "));
    println!("  found in the log       {} bytes, with half of a commit at the end", found.good + found.cut);
    println!("  cut off                the last {} bytes", found.cut);
    println!("  there now              rows {}\n", rows.join(" "));
    assert!(found.cut > 0 && rows == acknowledged, "the crash lost a commit, or left half of one");

    // A write can stop at any byte, so this tries them all.
    let log = db.log_bytes()?;
    println!("What comes back if the same log ends earlier, for each length up to {} bytes:\n", log.len());
    println!("  from   0 bytes on      no table yet");
    let mut before = None;
    for length in 0..=log.len() {
        let rows = visits(&Database::on(Memory(log[..length].to_vec()))?);
        assert!(rows >= before && acknowledged.starts_with(rows.as_deref().unwrap_or_default()));
        if let Some(rows) = rows.iter().find(|_| rows != before) {
            let shown =
                if rows.is_empty() { "a table without rows".into() } else { format!("rows {}", rows.join(" ")) };
            println!("  from {length:3} bytes on      {shown}");
        }
        before = rows;
    }
    println!("\nNo length lost a commit that it had, or brought back half of one. All checks passed.");
    fs::remove_dir_all(folder)?;
    Ok(())
}
