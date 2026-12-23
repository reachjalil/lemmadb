//! The same work for a database inside the program. There is a program for LemmaDB and one for SQLite.
//!
//! | Command | What it does |
//! |---|---|
//! | `new PATH` | Makes a database, stores a row and reads it, and prints the nanoseconds that this took |
//! | `fill PATH FILE` | Runs the statements in a file, one on each line, says so, and stays until it is killed |
//! | `open PATH` | Opens a database, counts the accounts, and prints the nanoseconds that this took |
//! | `work PATH ROWS SECONDS` | Does each kind of work for this long, and prints how long the single pieces took |

use std::path::Path;
use std::sync::Barrier;
use std::time::{Duration, Instant};
use std::{env, fs, io, process, thread};

/// What went wrong, for a person
pub type Problem = Box<dyn std::error::Error + Send + Sync>;

pub const INSERT: &str = "INSERT INTO event (account, note) VALUES ($1, 'a short note')";
pub const READ: &str = "SELECT owner, balance FROM account WHERE id = $1";
pub const ADD: &str = "UPDATE account SET balance = balance + $1 WHERE id = $2";
pub const FIRST_TEN: &str = "SELECT id, owner FROM account ORDER BY owner LIMIT 10";

/// A database in this process.
pub trait Database: Sync {
    fn open(path: &Path) -> Result<Self, Problem>
    where
        Self: Sized;

    /// Calls `body` with a session of its own, whose statements are prepared.
    fn session<T>(&self, body: impl FnOnce(&mut dyn Session) -> T) -> Result<T, Problem>;

    /// Runs statements that nobody measures.
    fn run(&self, sql: &str) -> Result<(), Problem>;

    /// The one number that a query gives
    fn number(&self, sql: &str) -> Result<i64, Problem>;
}

/// The pieces of work. Each is complete when it returns: its rows are read, and its commit is durable.
pub trait Session {
    fn insert(&mut self, account: i64) -> Result<(), Problem>;
    /// Gives the balance.
    fn read(&mut self, id: i64) -> Result<i64, Problem>;
    fn transfer(&mut self, low: i64, high: i64, amount: i64) -> Result<(), Problem>;
    /// Gives the number of rows.
    fn first_ten(&mut self) -> Result<usize, Problem>;
}

pub fn main<D: Database>() -> Result<(), Problem> {
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["new", path] => new::<D>(Path::new(path)),
        ["fill", path, file] => fill::<D>(Path::new(path), Path::new(file)),
        ["open", path] => open::<D>(Path::new(path)),
        ["work", path, rows, seconds] => work::<D>(Path::new(path), rows.parse()?, seconds.parse()?),
        _ => Err("the commands are new, fill, open and work".into()),
    }
}

fn new<D: Database>(path: &Path) -> Result<(), Problem> {
    let start = Instant::now();
    let db = D::open(path)?;
    db.run("CREATE TABLE first (id integer PRIMARY KEY)")?;
    db.run("INSERT INTO first VALUES (1)")?;
    assert_eq!(db.number("SELECT id FROM first")?, 1);
    println!("{}", start.elapsed().as_nanos());
    Ok(())
}

fn fill<D: Database>(path: &Path, file: &Path) -> Result<(), Problem> {
    let db = D::open(path)?;
    for sql in fs::read_to_string(file)?.lines() {
        db.run(sql)?;
    }
    println!("filled");
    io::copy(&mut io::stdin(), &mut io::sink())?;
    Ok(())
}

fn open<D: Database>(path: &Path) -> Result<(), Problem> {
    let start = Instant::now();
    let count = D::open(path)?.number("SELECT count(*) FROM account")?;
    println!("{} {count}", start.elapsed().as_nanos());
    Ok(())
}

fn work<D: Database>(path: &Path, rows: i64, seconds: f64) -> Result<(), Problem> {
    let db = D::open(path)?;
    let total = db.number("SELECT sum(balance) FROM account")?;
    for threads in [1, 16] {
        let before = db.number("SELECT count(*) FROM event")?;
        let done = measure(&db, "insert", threads, seconds, |session, random| session.insert(random.up_to(rows)))?;
        assert_eq!(db.number("SELECT count(*) FROM event")?, before + done as i64, "an insert is missing");
        measure(&db, "read", threads, seconds, |session, random| session.read(random.up_to(rows)).map(drop))?;
        measure(&db, "transfer", threads, seconds, |session, random| {
            let (one, other) = (random.up_to(rows), random.up_to(rows));
            session.transfer(one.min(other), one.max(other), random.up_to(201) - 101)
        })?;
        assert_eq!(db.number("SELECT sum(balance) FROM account")?, total, "money came or went");
        measure(&db, "first-ten", threads, seconds, |session, _| {
            assert_eq!(session.first_ten()?, 10);
            Ok(())
        })?;
    }
    // Nothing is closed, so the files are as they are after a kill.
    process::exit(0)
}

/// Lets each thread do one piece of work after the other, prints how long they took, and gives how many were done.
fn measure<D: Database>(
    db: &D,
    name: &str,
    threads: u64,
    seconds: f64,
    piece: impl Fn(&mut dyn Session, &mut Random) -> Result<(), Problem> + Sync,
) -> Result<u64, Problem> {
    let ready = Barrier::new(threads as usize);
    let one = &|number: u64| {
        db.session(|session| {
            let mut random = Random::new(number);
            let mut times = Times::default();
            ready.wait();
            let start = Instant::now();
            // The end of one piece is the start of the next, so that nothing is left out.
            while times.whole.as_secs_f64() < seconds {
                if let Err(problem) = piece(session, &mut random) {
                    times.failures += 1;
                    times.problem.get_or_insert(problem.to_string());
                }
                times.add(start.elapsed());
            }
            // A thread can end late, after it has waited for the others. So each one has its own speed.
            times.per_second = times.done() as f64 / times.whole.as_secs_f64();
            times
        })
    };
    let all = thread::scope(|scope| {
        let running: Vec<_> = (0..threads).map(|number| scope.spawn(move || one(number))).collect();
        running.into_iter().map(|thread| thread.join().expect("a thread stopped")).collect::<Result<Vec<Times>, _>>()
    })?;
    let total = all.into_iter().fold(Times::default(), Times::merge);
    println!("{}", total.json(name, threads));
    Ok(total.done())
}

/// How often each length of time came up. Up to 128 ns each nanosecond counts for itself, and above that a
/// step is at most 1/64 of the time, so that the file of the results stays small.
struct Times {
    counts: Vec<u64>,
    whole: Duration,
    per_second: f64,
    failures: u64,
    problem: Option<String>,
}

impl Default for Times {
    fn default() -> Times {
        Times { counts: vec![0; 128 * 58], whole: Duration::ZERO, per_second: 0.0, failures: 0, problem: None }
    }
}

impl Times {
    /// Adds the piece that ended this long after the start.
    fn add(&mut self, end: Duration) {
        let time = (end - self.whole).as_nanos() as u64;
        let shift = 57 - time.leading_zeros().min(57);
        self.counts[128 * shift as usize + (time >> shift) as usize] += 1;
        self.whole = end;
    }

    /// The shortest time that `add` counts in this place
    fn shortest(place: usize) -> u64 {
        ((place % 128) as u64) << (place / 128)
    }

    fn done(&self) -> u64 {
        self.counts.iter().sum::<u64>() - self.failures
    }

    /// What two threads did at the same time
    fn merge(mut self, other: Times) -> Times {
        self.counts.iter_mut().zip(other.counts).for_each(|(sum, count)| *sum += count);
        self.per_second += other.per_second;
        self.failures += other.failures;
        self.problem = self.problem.or(other.problem);
        self
    }

    fn json(&self, name: &str, threads: u64) -> String {
        let used = self.counts.iter().enumerate().filter(|(_, count)| **count > 0);
        let times: Vec<String> = used.map(|(place, count)| format!("[{}, {count}]", Times::shortest(place))).collect();
        format!(
            "{{\"work\": \"{name}\", \"clients\": {threads}, \"per_second\": {:.3}, \"failures\": {}, \"problem\": {:?}, \
             \"unit\": \"ns\", \"times\": [{}]}}",
            self.per_second,
            self.failures,
            self.problem.as_deref().unwrap_or_default(),
            times.join(", ")
        )
    }
}

/// Numbers that look random and are the same in every run (xorshift).
struct Random(u64);

impl Random {
    /// Each thread has other numbers.
    fn new(thread: u64) -> Random {
        Random((thread + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15))
    }

    /// From 1 up to this
    fn up_to(&mut self, most: i64) -> i64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % most as u64) as i64 + 1
    }
}
