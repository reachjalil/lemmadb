//! Logs that somebody has changed by hand. The checksums are right, but the content isn't what LemmaDB writes. A
//! start refuses such a log or opens it, and then no statement panics or runs without end. `LEMMADB_ROUNDS=20000`
//! before `cargo test` changes more logs at random than the few that it takes for a quick answer.

use lemmadb::log::Memory;
use lemmadb::{Database, Error, Value};
use lemmadb_core::lemma_core::ops::{Op, decode_ops, encode_ops};
use lemmadb_core::lemma_wal::{append_frame, recover};
use std::sync::mpsc::channel;
use std::time::Duration;
use std::{env, thread};

type Commits = Vec<Vec<Op>>;
type Change = Box<dyn Fn(&mut Commits)>;

/// The commits of a small database
fn commits() -> Commits {
    let db = Database::memory();
    let mut me = db.connect();
    for sql in [
        "CREATE TABLE a (id serial PRIMARY KEY, n int CHECK (n < 1000), s text, UNIQUE (n, s))",
        "CREATE TABLE c (x int, y text NOT NULL DEFAULT 'none')",
        "INSERT INTO a (n, s) VALUES (1, 'one'), (2, 'two'), (3, NULL)",
        "INSERT INTO c VALUES (1, 'x'), (2, 'y')",
        "CREATE UNIQUE INDEX c_x ON c (x)",
        "CREATE INDEX a_s ON a (s)",
        "UPDATE a SET n = n + 1 WHERE id = 2",
        "DELETE FROM c WHERE x = 1",
        "BEGIN; CREATE TABLE d (x int UNIQUE); INSERT INTO d VALUES (1); CREATE INDEX d_x ON d (x); COMMIT",
        "DROP TABLE d; CREATE TABLE d (y text PRIMARY KEY)",
        "CREATE SEQUENCE e MAXVALUE 5 CYCLE OWNED BY c.y; SELECT setval('e', 4)",
        "CREATE VIEW f AS SELECT id, s FROM a WHERE n > 1; CREATE VIEW g AS SELECT count(id) FROM f",
    ] {
        me.run(sql).unwrap();
    }
    recover(&db.log_bytes().unwrap()).0.iter().map(|commit| decode_ops(commit).unwrap()).collect()
}

fn log_of(commits: &[Vec<Op>]) -> Vec<u8> {
    let mut log = Vec::new();
    for (ops, number) in commits.iter().zip(1..) {
        assert!(append_frame(&mut log, number, &encode_ops(ops).unwrap()));
    }
    log
}

fn open(commits: &[Vec<Op>]) -> Result<Database, Error> {
    let log = log_of(commits);
    let size = log.len() as u64;
    let db = Database::on(Memory(log))?;
    assert_eq!(db.recovered().good, size, "the engine takes all of it");
    Ok(db)
}

fn text(text: &str) -> Value {
    Value::Text(text.into())
}

/// The row of the catalog for the table or the index with this name, as it is at the end
fn entry<'a>(commits: &'a mut Commits, name: &str) -> &'a mut Vec<Value> {
    let mut rows = commits.iter_mut().flatten().rev().filter_map(|op| match op {
        Op::Put(0, _, row) => Some(row),
        _ => None,
    });
    rows.find(|row| matches!(&row[1], Value::Text(text) if text == name.as_bytes())).unwrap()
}

/// Gives `c` another name, number and definition, and its index one that fits them.
fn define(commits: &mut Commits, name: &str, number: i64, columns: &str, key: &str) {
    let definition = text(&format!("CREATE TABLE {name} ({columns})"));
    *entry(commits, "c") = vec![text("table"), text(name), text(name), Value::Int(number), definition];
    let index = entry(commits, "c_x");
    (index[2], index[4]) = (text(name), text(&format!("CREATE UNIQUE INDEX c_x ON {name} ({key})")));
}

#[test]
fn a_catalog_that_does_not_fit_is_refused() {
    let number = |number| Value::Int(number);
    let changes: Vec<(&str, Change)> = vec![
        ("the names aren't unique", Box::new(|all| all[1] = vec![Op::AddIndex(0, true, vec![1, 2])])),
        ("the first index is on the numbers", Box::new(|all| all[1] = vec![Op::AddIndex(0, true, vec![3])])),
        ("the catalog has one more index", Box::new(|all| all.push(vec![Op::AddIndex(0, true, vec![0])]))),
        ("the counters have one more", Box::new(|all| all.push(vec![Op::AddIndex(1, true, vec![2])]))),
        ("a table that belongs to another", Box::new(|all| entry(all, "c")[1] = text("zz"))),
        ("the name of the catalog", Box::new(|all| define(all, "lemma_schema", 3, "x int, y text", "x"))),
        ("the name of an index", Box::new(|all| define(all, "a_s", 3, "x int, y text", "x"))),
        ("a table without a name", Box::new(|all| entry(all, "c")[1] = Value::Null)),
        ("a name that isn't UTF-8", Box::new(|all| entry(all, "c_x")[1] = Value::Text(vec![0xff]))),
        ("a number for a definition", Box::new(move |all| entry(all, "a_pkey")[4] = number(7))),
        ("no such table", Box::new(move |all| entry(all, "c")[3] = number(99))),
        ("the table of the catalog", Box::new(|all| define(all, "c", 0, "k text, n text, p text, i int, s text", "n"))),
        ("the table of the counters", Box::new(|all| define(all, "c", 1, "t int, c int, n int", "t, c"))),
        ("the table of another", Box::new(|all| define(all, "c", 2, "x int, y int, z text", "x"))),
        (
            "two tables with each other's definition",
            Box::new(|all| {
                let (c, d) =
                    ("CREATE TABLE c (y text CONSTRAINT d_pkey PRIMARY KEY)", "CREATE TABLE d (x int, y text)");
                (entry(all, "c")[2], entry(all, "c")[4]) = (text("d"), text(c));
                (entry(all, "d")[2], entry(all, "d")[4]) = (text("c"), text(d));
                entry(all, "c_x")[4] = text("CREATE UNIQUE INDEX c_x ON d (x)");
            }),
        ),
        ("one column more", Box::new(|all| entry(all, "c")[4] = text("CREATE TABLE c (x int, y text, z int)"))),
        ("another name", Box::new(|all| entry(all, "c")[4] = text("CREATE TABLE d (x int, y text)"))),
        ("no table at all", Box::new(|all| entry(all, "c")[4] = text("SELECT 1"))),
        (
            "a key without an index",
            Box::new(|all| entry(all, "c")[4] = text("CREATE TABLE c (x int PRIMARY KEY, y text)")),
        ),
        ("an index that isn't unique", Box::new(|all| entry(all, "c_x")[4] = text("CREATE INDEX c_x ON c (x)"))),
        ("an index on another column", Box::new(|all| entry(all, "c_x")[4] = text("CREATE UNIQUE INDEX c_x ON c (y)"))),
        ("an index with a gap before it", Box::new(move |all| entry(all, "c_x")[3] = number(1))),
        ("an index of another table", Box::new(|all| entry(all, "c_x")[2] = text("d"))),
        ("an index without a table", Box::new(|all| entry(all, "c_x")[2] = text("nobody"))),
        ("a sequence that counts for a table", Box::new(move |all| entry(all, "e")[3] = number(2))),
        ("a sequence that stands still", Box::new(|all| entry(all, "e")[4] = text("CREATE SEQUENCE e INCREMENT 0"))),
        ("another sequence", Box::new(|all| entry(all, "e")[4] = text("CREATE SEQUENCE f"))),
        ("a view that has a table's rows", Box::new(move |all| entry(all, "f")[3] = number(2))),
        ("another view", Box::new(|all| entry(all, "f")[4] = text("CREATE VIEW h AS SELECT 1 AS a"))),
    ];
    // Another name and other types that fit the same table are no reason.
    let mut fine = commits();
    define(&mut fine, "other", 3, "x bigint, y varchar", "x");
    assert_eq!(open(&fine).unwrap().connect().run("SELECT * FROM other").unwrap()[0].rows.len(), 1);
    for (what, change) in changes {
        let mut all = commits();
        change(&mut all);
        assert_eq!(open(&all).err().expect(what).code, "XX001", "{what}");
    }
}

/// Nobody looks into a view at a start. If what it reads isn't as it says, only those who ask it are told so.
#[test]
fn a_view_that_does_not_fit_is_an_error_for_its_readers() {
    for (sql, code) in [
        ("CREATE VIEW f AS SELECT id FROM public.f AS f (id)", "42P17"),
        ("CREATE VIEW f AS SELECT id FROM public.g AS g (id)", "42P17"),
        ("CREATE VIEW f AS SELECT id FROM public.nobody AS a (id)", "42P01"),
        ("CREATE VIEW f AS SELECT id FROM public.a AS a (id, n, s, m)", "42P10"),
        ("CREATE VIEW f AS SELECT 'x'::int AS id", "22P02"),
        ("CREATE VIEW f AS SELECT id FROM public.c_x AS a (id)", "42P01"),
    ] {
        let mut all = commits();
        entry(&mut all, "f")[4] = text(sql);
        let db = open(&all).unwrap_or_else(|error| panic!("{sql}: {error}"));
        let mut me = db.connect();
        assert_eq!(me.run("SELECT * FROM f").err().map(|error| error.code), Some(code), "{sql}");
        assert_eq!(me.run("SELECT * FROM g").err().map(|error| error.code), Some(code), "{sql}");
        assert!(me.run("DELETE FROM f").is_err(), "{sql}");
        let listed = me.run("SELECT relname FROM pg_class WHERE relname IN ('f', 'g')");
        assert_eq!(listed.unwrap()[0].rows.len(), 2, "{sql}");
        // Only the query of a view knows the types of its columns.
        let columns = me.run("SELECT attname FROM pg_attribute WHERE attname = 'id'");
        assert_eq!(columns.err().map(|error| error.code), Some(code).filter(|code| *code == "22P02"), "{sql}");
        me.run("INSERT INTO a (n, s) VALUES (4, 'four')").unwrap();
        me.run("DROP VIEW f CASCADE").unwrap();
    }
}

/// The engine can take the last index of a table away. LemmaDB doesn't use that yet, since 0.1.0 can't read it.
#[test]
fn a_log_that_drops_an_index_can_be_opened() {
    let mut all = commits();
    let Value::Int(number) = entry(&mut all, "c")[3] else { panic!("a table has a number") };
    let c = number as usize;
    all.push(vec![Op::AddIndex(c, true, vec![1])]);
    all.push(vec![Op::DropIndex(c), Op::AddIndex(c, false, vec![1]), Op::DropIndex(c)]);
    open(&all).unwrap().connect().run("INSERT INTO c VALUES (3, 'y')").unwrap();
    // The last one that is left has a name in the catalog.
    all.push(vec![Op::DropIndex(c)]);
    assert_eq!(open(&all).err().unwrap().code, "XX001");
}

/// A crash leaves the first commits of a log, however many. None of these logs may look like a wrong one.
#[test]
fn whatever_a_crash_leaves_can_be_opened() {
    let all = commits();
    for count in 0..=all.len() {
        let db = Database::on(Memory(log_of(&all[..count]))).unwrap_or_else(|error| panic!("{count} commits: {error}"));
        let mut me = db.connect();
        for (table, _) in me.tables().unwrap() {
            me.run(&format!("SELECT * FROM {}", table.name)).unwrap();
            me.run(&format!("CREATE INDEX ON {} ({})", table.name, table.columns[0].name)).unwrap();
        }
        Database::on(Memory(db.log_bytes().unwrap())).unwrap();
    }
}

/// A newer version may make other things than tables and indexes. That is no damage, and it can open the database.
#[test]
fn something_of_an_unknown_kind_is_refused_as_newer() {
    for (name, kind) in [("c", "view"), ("c_x", "trigger")] {
        let mut all = commits();
        entry(&mut all, name)[0] = text(kind);
        assert_eq!(open(&all).err().unwrap().code, "0A000");
    }
}

/// Numbers that look random and are the same in each run
struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 33) as usize % limit
    }

    fn of<T: Clone>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())].clone()
    }

    fn number(&mut self) -> usize {
        self.of(&[0, 1, 2, 3, 4, 5, 70_000, usize::MAX])
    }

    fn change(&mut self, commits: &mut Commits) {
        let at = self.below(commits.len());
        let (other, number) = (self.below(commits.len()), self.number());
        let place = self.below(commits[at].len().max(1));
        match (self.below(9), commits[at].get_mut(place)) {
            (0, _) => drop(commits.remove(at)),
            (1, _) => commits.swap(at, other),
            (2, _) => commits[at].insert(place, Op::AddTable(number)),
            (3, _) => {
                let columns = (0..self.of(&[0, 1, 2, 40])).map(|column| column % 3).collect();
                commits[at].insert(place, Op::AddIndex(number, self.below(2) == 0, columns));
            }
            (4, _) => commits[at].insert(place, Op::DropIndex(number)),
            (_, Some(op)) => self.change_op(op, number),
            _ => {}
        }
    }

    fn change_op(&mut self, op: &mut Op, number: usize) {
        match op {
            Op::AddTable(columns) => *columns = number,
            Op::AddIndex(table, unique, columns) => match self.below(3) {
                0 => *table = number,
                1 => *unique = !*unique,
                _ => columns.push(number),
            },
            Op::Gone(table, _) | Op::DropIndex(table) => *table = number,
            Op::Put(table, id, row) => match self.below(6) {
                0 => *table = number,
                1 => *id = self.of(&[0, 1, 2, u64::MAX - 1, u64::MAX]),
                _ if row.is_empty() => {}
                _ => {
                    let column = self.below(row.len());
                    row[column] = self.value(number);
                }
            },
        }
    }

    fn value(&mut self, number: usize) -> Value {
        let texts =
            ["", "a", "c", "a_s", "table", "index", "CREATE TABLE a (n int)", "CREATE INDEX a_s ON a (n)", "SELECT"];
        match self.below(6) {
            0 => Value::Null,
            1 => Value::Flag(true),
            2 => Value::Text(vec![0xff, 0]),
            3 => Value::Int(number as i64),
            _ => text(self.of(&texts)),
        }
    }
}

const USES: [&str; 18] = [
    "SELECT * FROM a ORDER BY s, id",
    "SELECT * FROM g, f",
    "CREATE OR REPLACE VIEW f AS SELECT id, s, n FROM a",
    "SELECT * FROM c WHERE x = 2",
    "SELECT * FROM lemma_schema",
    "SELECT * FROM a JOIN c ON c.x = a.n",
    "INSERT INTO a (n, s) VALUES (5, 'five')",
    "INSERT INTO a (n, s) VALUES (5, 'five') ON CONFLICT (n, s) DO UPDATE SET n = 6",
    "INSERT INTO c VALUES (2, 'x') ON CONFLICT DO NOTHING",
    "UPDATE a SET n = n + 1, s = 'new'",
    "CREATE INDEX a_new ON a (n)",
    "CREATE UNIQUE INDEX c_new ON c (y)",
    "DELETE FROM a WHERE id = 1",
    "DROP INDEX a_s",
    "VACUUM",
    "DROP TABLE a CASCADE",
    "CREATE TABLE a (n int UNIQUE)",
    "INSERT INTO a VALUES (1)",
];

#[test]
fn no_change_of_a_log_makes_a_panic_or_an_endless_loop() {
    let rounds = env::var("LEMMADB_ROUNDS").map_or(1000, |rounds| rounds.parse().expect("LEMMADB_ROUNDS is a number"));
    let (mut opened, mut refused) = (0, 0);
    for seed in 0..rounds {
        let (done, answer) = channel();
        thread::spawn(move || {
            let (mut random, mut all) = (Random(seed), commits());
            for _ in 0..=random.below(2) {
                random.change(&mut all);
            }
            let db = Database::on(Memory(log_of(&all)));
            if let Ok(db) = &db {
                let mut me = db.connect();
                USES.iter().for_each(|sql| drop(me.run(sql)));
            }
            done.send(db.is_ok()).unwrap();
        });
        match answer.recv_timeout(Duration::from_secs(20)) {
            Ok(true) => opened += 1,
            Ok(false) => refused += 1,
            Err(error) => panic!("log {seed}: {error}"),
        }
    }
    assert!(opened > rounds / 10 && refused > rounds / 10, "{opened} opened and {refused} refused");
}
