//! What one piece of work costs without a disk and without a network: `cost KIND COUNT` prints the nanoseconds of one piece.

use lemmadb::{Connection, Database, Prepared, Value};
use std::hint::black_box;
use std::time::Instant;

const ROWS: i64 = 20_000;

struct Ready {
    me: Connection,
    all: Vec<Prepared>,
}

impl Ready {
    fn run(&mut self, at: usize, params: &[Value]) {
        black_box(self.me.execute_and_sync(&self.all[at], params).unwrap());
    }

    fn step(&mut self, at: usize, params: &[Value]) {
        black_box(self.me.execute(&self.all[at], params).unwrap());
    }
}

const SQL: [&str; 9] = [
    "SELECT owner, balance FROM account WHERE id = $1",
    "SELECT id, owner FROM account ORDER BY owner LIMIT 10",
    "INSERT INTO event (account, note) VALUES ($1, 'a short note')",
    "BEGIN",
    "UPDATE account SET balance = balance + $1 WHERE id = $2",
    "COMMIT",
    "SELECT a.owner, count(*), sum(b.balance) FROM account a JOIN account b ON b.id = a.id WHERE a.id < 50 GROUP BY a.owner ORDER BY 1",
    "SELECT count(*), sum(balance) FROM account WHERE balance % 7 = 3",
    "SELECT 1",
];

/// Only what happens in here is counted.
#[unsafe(no_mangle)]
#[inline(never)]
extern "C" fn counted(ready: &mut Ready, kind: usize, count: i64) {
    for n in 0..count {
        let id = 1 + (n * 7919) % ROWS;
        match kind {
            0 => ready.run(0, &[Value::Int(id)]),
            1 => ready.run(1, &[]),
            2 => ready.run(2, &[Value::Int(id)]),
            3 => {
                ready.step(3, &[]);
                ready.step(4, &[Value::Int(-5), Value::Int(id)]);
                ready.step(4, &[Value::Int(5), Value::Int(1 + (id * 31) % ROWS)]);
                ready.step(5, &[]);
                ready.me.sync().unwrap();
            }
            4 => {
                ready.step(3, &[]);
                ready.step(0, &[Value::Int(id)]);
                ready.step(5, &[]);
                ready.me.sync().unwrap();
            }
            5 => drop(black_box(ready.me.run("SELECT owner, balance FROM account WHERE id = 77").unwrap())),
            6 => ready.run(6, &[]),
            7 => ready.run(7, &[]),
            8 => ready.run(8, &[]),
            9 => ready.run(4, &[Value::Int(5), Value::Int(id)]),
            _ => {
                ready.step(3, &[]);
                ready.step(5, &[]);
                ready.me.sync().unwrap();
            }
        }
    }
}

const KINDS: [&str; 11] = ["read", "first-ten", "insert", "transfer", "read-in-transaction", "read-as-text", "join-group", "scan", "select-1", "update", "begin-commit"];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let kind = KINDS.iter().position(|kind| *kind == args[0]).expect("a kind");
    let count: i64 = args[1].parse().expect("a count");
    let db = Database::memory();
    let mut me = db.connect();
    me.run("CREATE TABLE account (id int PRIMARY KEY, owner text NOT NULL, balance int NOT NULL)").unwrap();
    me.run("CREATE TABLE event (id serial PRIMARY KEY, account int NOT NULL, note text NOT NULL)").unwrap();
    me.run(&format!("INSERT INTO account SELECT n, 'owner ' || n, 1000 FROM generate_series(1, {ROWS}) n")).unwrap();
    me.run("CREATE INDEX ON account (owner)").unwrap();
    let all = SQL.iter().map(|sql| me.prepare(sql, &[]).unwrap()).collect();
    let mut ready = Ready { me, all };
    counted(&mut ready, kind, 20);
    let start = Instant::now();
    counted(&mut ready, kind, count);
    println!("{}", start.elapsed().as_nanos() as i64 / count.max(1));
}
