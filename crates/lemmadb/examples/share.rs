//! Commits that share a trip to the disk.
//!
//! `cargo run --release --example share`
//!
//! The disk here is made up. Each write takes 5 ms, however much is in it, and a commit returns only after
//! its bytes are written. So one session alone gets at most 200 commits a second. Many sessions get far more,
//! since all that commit during one write go into the next one together.

use lemmadb::log::{Log, Memory};
use lemmadb::{Database, Error};
use std::time::{Duration, Instant};
use std::{io, thread};

/// A log in memory that takes its time
struct Slow(Memory);

impl Log for Slow {
    fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        thread::sleep(Duration::from_millis(5));
        self.0.append(bytes)
    }

    // The memory does the rest as always.
    fn read(&mut self) -> io::Result<Vec<u8>> {
        self.0.read()
    }
    fn cut(&mut self, log: &[u8], rest: &[u8]) -> io::Result<()> {
        self.0.cut(log, rest)
    }
    fn replace(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.0.replace(bytes)
    }
}

/// How many commits a second these sessions get together, if each starts the next one as soon as it can
fn commits(sessions: usize) -> Result<f64, Error> {
    let db = Database::on(Slow(Memory::default()))?;
    db.connect().run("CREATE TABLE visit (id serial PRIMARY KEY)")?;
    let start = Instant::now();
    let session = || -> Result<(), Error> {
        let mut me = db.connect();
        while start.elapsed() < Duration::from_secs(3) {
            me.run("INSERT INTO visit DEFAULT VALUES")?;
        }
        Ok(())
    };
    thread::scope(|scope| {
        let all = Vec::from_iter((0..sessions).map(|_| scope.spawn(session)));
        all.into_iter().try_for_each(|it| it.join().expect("a session panicked"))
    })?;
    let seconds = start.elapsed().as_secs_f64();
    let rows = db.connect().run("SELECT count(*) FROM visit")?[0].text(0, 0).unwrap();
    Ok(rows.parse::<f64>().unwrap() / seconds)
}

fn main() -> Result<(), Error> {
    println!("sessions   commits a second");
    for sessions in [1, 8, 64] {
        println!("{sessions:>8}   {:>16.0}", commits(sessions)?);
    }
    Ok(())
}
