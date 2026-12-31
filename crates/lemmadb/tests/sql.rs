//! What statements do, and what sessions see of each other.
//!
//! Each test has a database of its own. At the end of each, the log is read again, as after a crash, and
//! then written anew by VACUUM. Both have to give the same rows.

use lemmadb::log::Memory;
use lemmadb::{Answer, CancelToken, Connection, Database, Error, Status, Type, Value};
use lemmadb_core::lemma_core::{Db, Outcome};
use std::ops::Deref;
use std::sync::mpsc::channel;
use std::thread;
use std::time::{Duration, Instant};

struct Fresh(Database);

/// An empty database
fn fresh() -> Fresh {
    Fresh(Database::memory())
}

impl Deref for Fresh {
    type Target = Database;

    fn deref(&self) -> &Database {
        &self.0
    }
}

impl Drop for Fresh {
    fn drop(&mut self) {
        if !thread::panicking() {
            let before = content(&self.0);
            assert_eq!(content(&reopened(&self.0)), before, "after a crash");
            run(&mut self.connect(), "VACUUM");
            assert_eq!(content(&self.0), before, "after VACUUM");
            assert_eq!(content(&reopened(&self.0)), before, "after VACUUM and a crash");
        }
    }
}

/// Another database from the log of this one
fn reopened(db: &Database) -> Database {
    Database::on(Memory(db.log_bytes().unwrap())).unwrap()
}

/// The definition of each table and index, all rows, and the numbers in PostgreSQL's catalog
fn content(db: &Database) -> Vec<String> {
    let mut me = db.connect();
    let numbers = "SELECT oid, relname FROM pg_class UNION ALL SELECT oid, conname FROM pg_constraint \
                   UNION ALL SELECT oid, adbin FROM pg_attrdef ORDER BY 1, 2";
    let mut all = vec![rows(&mut me, numbers)];
    for (table, indexes) in me.tables().unwrap() {
        all.push(table.to_string());
        all.extend(indexes.iter().map(|index| index.to_string()));
        all.push(rows(&mut me, &format!("SELECT * FROM {}", table.name)));
    }
    all
}

/// The tag of the last statement in the text
#[track_caller]
fn run(me: &mut Connection, sql: &str) -> String {
    let answers = me.run(sql).unwrap_or_else(|error| panic!("{sql} gives {}", shown(&error)));
    answers.last().map_or(String::new(), |answer| answer.tag.clone())
}

/// The rows of the last statement in the text, as `psql --tuples-only --no-align` prints them
#[track_caller]
fn rows(me: &mut Connection, sql: &str) -> String {
    let answers = me.run(sql).unwrap_or_else(|error| panic!("{sql} gives {}", shown(&error)));
    table(answers.last().expect("a statement"))
}

fn table(answer: &Answer) -> String {
    let columns = answer.columns.as_ref().map_or(0, Vec::len);
    let row = |row| (0..columns).map(|at| answer.text(row, at).unwrap_or_default()).collect::<Vec<_>>().join("|");
    (0..answer.rows.len()).map(row).collect::<Vec<_>>().join("\n")
}

/// The error that the text gives: its code, its message and its detail
#[track_caller]
fn error(me: &mut Connection, sql: &str) -> String {
    match me.run(sql) {
        Err(error) => shown(&error),
        Ok(answers) => panic!("{sql} gives {}", answers.last().map_or("nothing", |answer| &answer.tag)),
    }
}

fn shown(error: &Error) -> String {
    let detail = error.detail.as_ref().map_or(String::new(), |detail| format!(" {detail}"));
    format!("{} {}{detail}", error.code, error.message)
}

/// Runs a statement that has to wait for what `then` ends. A machine that is too slow could hide that it didn't wait.
/// Where `then` counts on it waiting by now, as for a circle, it has had 30 ms to get there.
#[track_caller]
fn waits(me: &mut Connection, sql: &str, then: impl FnOnce()) -> Result<String, String> {
    let stop = me.cancel_token();
    work_waits(stop, || me.run(sql).map(|answers| answers.last().unwrap().tag.clone()), then)
}

/// If a test fails, whoever still waits has to end too. Otherwise the test never would.
struct StopAtPanic(CancelToken);

impl Drop for StopAtPanic {
    fn drop(&mut self) {
        if thread::panicking() {
            self.0.cancel();
        }
    }
}

/// The same for anything else that a session does, which has this token
#[track_caller]
fn work_waits(
    stop: CancelToken,
    work: impl FnOnce() -> Result<String, Error> + Send,
    then: impl FnOnce(),
) -> Result<String, String> {
    let ((begun, start), (done, answer)) = (channel(), channel());
    thread::scope(|scope| {
        let _stop = StopAtPanic(stop);
        scope.spawn(move || {
            begun.send(()).unwrap();
            done.send(work().map_err(|error| shown(&error))).unwrap();
        });
        start.recv().unwrap();
        assert_eq!(answer.recv_timeout(Duration::from_millis(30)).ok(), None, "this should wait");
        then();
        answer.recv_timeout(Duration::from_secs(10)).expect("nobody is in the way any more")
    })
}

// ---- Tables and indexes

#[test]
fn a_table_comes_and_goes() {
    let db = fresh();
    let mut me = db.connect();
    assert_eq!(run(&mut me, "CREATE TABLE t (id int PRIMARY KEY, name text)"), "CREATE TABLE");
    assert_eq!(error(&mut me, "CREATE TABLE t (id int)"), "42P07 relation \"t\" already exists");
    let answers = me.run("CREATE TABLE IF NOT EXISTS t (id int)").unwrap();
    assert_eq!(answers[0].notices[0].message, "relation \"t\" already exists, skipping");
    assert_eq!(run(&mut me, "DROP TABLE t"), "DROP TABLE");
    assert_eq!(error(&mut me, "SELECT * FROM t"), "42P01 relation \"t\" does not exist");
    assert_eq!(error(&mut me, "DROP TABLE t"), "42P01 table \"t\" does not exist");
    assert_eq!(me.run("DROP TABLE IF EXISTS t").unwrap()[0].notices.len(), 1);
    assert_eq!(run(&mut me, "CREATE TABLE t (other int); INSERT INTO t VALUES (1)"), "INSERT 0 1");
}

/// Many programs make their tables and indexes each time they start, in one text or in a transaction.
#[test]
fn a_program_can_make_its_tables_at_each_start() {
    let start = "CREATE TABLE IF NOT EXISTS t (a int, b text); CREATE INDEX IF NOT EXISTS i ON t (a); \
        CREATE UNIQUE INDEX IF NOT EXISTS u ON t (b); DROP INDEX IF EXISTS old";
    let mut db = reopened(&fresh());
    for turn in 1..4 {
        let mut me = db.connect();
        let around = format!("INSERT INTO t VALUES ({turn}, 'before {turn}')");
        let texts = [
            start.to_string(),
            format!("BEGIN; {start}; COMMIT"),
            format!("BEGIN; {around}; {start}; INSERT INTO t VALUES ({turn}, 'behind {turn}'); COMMIT"),
        ];
        for text in texts {
            let notices: Vec<Error> = me.run(&text).unwrap().into_iter().flat_map(|answer| answer.notices).collect();
            let told: Vec<&str> = notices.iter().map(|notice| &notice.message[..]).collect();
            let made = ["\"t\"", "\"i\"", "\"u\""].map(|name| format!("relation {name} already exists, skipping"));
            if turn > 1 {
                assert_eq!(told[..3], made);
            }
            assert_eq!(told.last(), Some(&"index \"old\" does not exist, skipping"));
        }
        assert_eq!(rows(&mut me, "SELECT count(*), count(DISTINCT b) FROM t"), format!("{0}|{0}", 2 * turn));
        assert_eq!(rows(&mut me, &format!("SELECT b FROM t WHERE a = {turn} ORDER BY b")).lines().count(), 2);
        drop(me);
        db = reopened(&db);
    }
}

#[test]
fn a_key_gets_a_number_if_an_index_has_its_name() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE a_b (c int UNIQUE); CREATE TABLE a (b_c int UNIQUE); INSERT INTO a VALUES (1)");
    assert_eq!(
        error(&mut me, "INSERT INTO a VALUES (1)"),
        "23505 duplicate key value violates unique constraint \"a_b_c_key1\" Key (b_c)=(1) already exists."
    );
    // A name in the text stays as it is.
    assert_eq!(
        error(&mut me, "CREATE TABLE d (e int, CONSTRAINT a_b_c_key UNIQUE (e))"),
        "42P07 relation \"a_b_c_key\" already exists"
    );
}

#[test]
fn the_catalog_is_a_table_with_the_text_of_each_statement() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "create table t (id INT primary key, name VARCHAR(5) default 'x')");
    run(&mut me, "create index on t (name)");
    assert_eq!(
        rows(&mut me, "SELECT kind, name, parent, sql FROM lemma_schema"),
        "table|t|t|CREATE TABLE t (id integer NOT NULL, name character varying(5) DEFAULT 'x', \
         CONSTRAINT t_pkey PRIMARY KEY (id))\n\
         index|t_pkey|t|\n\
         index|t_name_idx|t|CREATE INDEX t_name_idx ON t (name)"
    );
    let refused = "42501 permission denied: \"lemma_schema\" is a system catalog";
    assert_eq!(error(&mut me, "DELETE FROM lemma_schema"), refused);
    assert_eq!(error(&mut me, "DROP TABLE lemma_schema"), refused);
}

#[test]
fn a_number_in_the_catalog_follows_from_the_name() {
    let db = fresh();
    let mut me = db.connect();
    let make = "CREATE TABLE city (id int PRIMARY KEY, name text)";
    let mut numbers = |sql: &str| {
        run(&mut me, sql);
        rows(&mut me, "SELECT relname, oid FROM pg_class WHERE relnamespace = 'public'::regnamespace ORDER BY 1")
    };
    // Programs can have kept these, so a later version has to give the same.
    let first = "city|230998338\ncity_pkey|833231901";
    assert_eq!(numbers(make), first);
    // This writes all rows into another table of the engine.
    assert_eq!(numbers("ALTER TABLE city ADD COLUMN people int NOT NULL DEFAULT 0"), first);
    assert_eq!(numbers(&format!("DROP TABLE city; {make}")), first);
    assert!(!numbers("ALTER TABLE city RENAME TO town").contains("230998338"));
    assert_eq!(numbers("ALTER TABLE town RENAME TO city"), first);
}

#[test]
fn the_catalog_shows_what_its_transaction_sees() {
    let db = fresh();
    let (mut me, mut other) = (db.connect(), db.connect());
    let (count, name) = ("SELECT count(*) FROM pg_attribute WHERE attrelid >= 16384", "SELECT to_regclass('new')");
    let seen = |who: &mut Connection| (rows(who, count), rows(who, name));
    let (none, one) = (("0".to_string(), String::new()), ("2".to_string(), "new".to_string()));
    run(&mut other, "BEGIN ISOLATION LEVEL REPEATABLE READ");
    assert_eq!(seen(&mut other), none);
    run(&mut me, "BEGIN; CREATE TABLE new (a int, b text)");
    assert_eq!((seen(&mut me), seen(&mut other), seen(&mut db.connect())), (one.clone(), none.clone(), none.clone()));
    run(&mut me, "COMMIT");
    assert_eq!((seen(&mut me), seen(&mut other), seen(&mut db.connect())), (one.clone(), none.clone(), one.clone()));
    run(&mut other, "COMMIT");
    assert_eq!(seen(&mut other), one);
    run(&mut me, "BEGIN; DROP TABLE new");
    assert_eq!((seen(&mut me), seen(&mut other)), (none, one.clone()));
    run(&mut me, "ROLLBACK");
    assert_eq!(seen(&mut me), one);
}

#[test]
fn definitions_roll_back_like_rows() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE old (a int); INSERT INTO old VALUES (7)");
    run(&mut me, "BEGIN; CREATE TABLE new (a int UNIQUE); INSERT INTO new VALUES (1); DROP TABLE old");
    assert_eq!(error(&mut db.connect(), "SELECT * FROM new"), "42P01 relation \"new\" does not exist");
    let mut other = db.connect();
    let done = work_waits(
        other.cancel_token(),
        || other.run("SELECT * FROM old").map(|answers| table(&answers[0])),
        || drop(run(&mut me, "ROLLBACK")),
    );
    assert_eq!(done, Ok("7".to_string()));
    assert_eq!(error(&mut me, "SELECT * FROM new"), "42P01 relation \"new\" does not exist");
    assert_eq!(rows(&mut me, "SELECT * FROM old"), "7");
}

#[test]
fn an_index_is_built_from_the_rows_that_are_there() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE t (a int, b int); INSERT INTO t VALUES (1, 1), (1, 2), (NULL, 3), (NULL, 4)");
    assert_eq!(
        error(&mut me, "CREATE UNIQUE INDEX i ON t (a)"),
        "23505 could not create unique index \"i\" Key (a)=(1) is duplicated."
    );
    run(&mut me, "DELETE FROM t WHERE b = 2; INSERT INTO t VALUES (2, 5)");
    // NULLs are never the same, so there can be many of them.
    assert_eq!(run(&mut me, "CREATE UNIQUE INDEX i ON t (a)"), "CREATE INDEX");
    assert_eq!(
        error(&mut me, "INSERT INTO t VALUES (2, 6)"),
        "23505 duplicate key value violates unique constraint \"i\" Key (a)=(2) already exists."
    );
    assert_eq!(run(&mut me, "DROP INDEX i"), "DROP INDEX");
    assert_eq!(run(&mut me, "INSERT INTO t VALUES (2, 6)"), "INSERT 0 1");
    assert_eq!(error(&mut me, "DROP INDEX i"), "42704 index \"i\" does not exist");
}

#[test]
fn included_values_do_not_distinguish_unique_keys_after_a_wait_or_restart() {
    let db = fresh();
    let (mut a, mut b) = (db.connect(), db.connect());
    run(&mut a, "CREATE TABLE goods (id int, cost numeric)");
    run(&mut a, "CREATE UNIQUE INDEX one_id ON goods (id) INCLUDE (cost)");
    run(&mut a, "BEGIN; INSERT INTO goods VALUES (1,NULL)");
    let upsert = "INSERT INTO goods VALUES (1,2.50) ON CONFLICT(id) DO UPDATE SET cost=excluded.cost";
    assert_eq!(waits(&mut b, upsert, || drop(run(&mut a, "COMMIT"))), Ok("INSERT 0 1".into()));
    run(&mut a, "VACUUM");
    let again = reopened(&db);
    let mut c = again.connect();
    assert_eq!(rows(&mut c, "SELECT * FROM goods WHERE id=1"), "1|2.50");
    let tables = c.tables().unwrap();
    assert_eq!(tables[0].1[0].to_string(), "CREATE UNIQUE INDEX one_id ON goods (id) INCLUDE (cost)");
    assert!(error(&mut c, "ALTER TABLE goods ADD UNIQUE USING INDEX one_id").starts_with("0A000 "));
    assert!(error(&mut c, "INSERT INTO goods VALUES (1,3.00)").starts_with("23505 "));
    run(&mut c, "DROP INDEX one_id; INSERT INTO goods VALUES (1,3.00)");
    assert_eq!(rows(&mut c, "SELECT cost FROM goods ORDER BY cost"), "2.50\n3.00");
}

/// The engine makes an index at once and for everybody. So in a block the rows go into a new table, which nobody else
/// can see before the end.
#[test]
fn a_block_can_make_an_index() {
    let db = fresh();
    let (mut me, mut other) = (db.connect(), db.connect());
    run(&mut me, "CREATE TABLE old (id bigserial, a int); INSERT INTO old (a) VALUES (1), (1)");
    let unique = "CREATE UNIQUE INDEX ON old (a)";
    let twice = "23505 could not create unique index \"old_a_idx\" Key (a)=(1) is duplicated.";
    assert_eq!(error(&mut me, &format!("BEGIN; {unique}")), twice);
    run(&mut me, &format!("ROLLBACK; BEGIN; UPDATE old SET a = id; {unique}; INSERT INTO old (a) VALUES (3)"));
    assert!(error(&mut me, "INSERT INTO old (a) VALUES (3)").starts_with("23505"));
    // Without the index two rows can still be the same.
    run(&mut me, "ROLLBACK; INSERT INTO old (a) VALUES (1)");
    assert_eq!(rows(&mut other, "SELECT * FROM old ORDER BY id"), "1|1\n2|1\n5|1");
    run(&mut me, "BEGIN; CREATE TABLE new (id bigserial, a int); INSERT INTO new (a) VALUES (5), (6)");
    run(&mut me, "CREATE UNIQUE INDEX ON new (a); INSERT INTO new (a) VALUES (7)");
    assert_eq!(rows(&mut me, "SELECT * FROM new WHERE a > 5"), "2|6\n3|7");
    run(&mut me, "COMMIT");
    assert_eq!(rows(&mut me, "INSERT INTO new (a) VALUES (8) RETURNING id"), "4");
    assert!(error(&mut me, "INSERT INTO new (a) VALUES (6)").starts_with("23505"));
    // Nor can anybody else see that an index is gone.
    run(&mut me, "BEGIN; DROP INDEX new_a_idx; INSERT INTO new (a) VALUES (6)");
    let done = work_waits(
        other.cancel_token(),
        || other.run("SELECT count(*) FROM new WHERE a = 6").map(|answers| table(&answers[0])),
        || drop(run(&mut me, "ROLLBACK")),
    );
    assert_eq!(done, Ok("1".to_string()));
    assert!(rows(&mut other, "EXPLAIN SELECT * FROM new WHERE a = 6").starts_with("Index Scan using new_a_idx"));
    assert!(error(&mut me, "INSERT INTO new (a) VALUES (6)").starts_with("23505"));
    run(&mut me, "BEGIN; DROP INDEX new_a_idx; INSERT INTO new (a) VALUES (6); COMMIT");
    assert_eq!(rows(&mut other, "SELECT count(*) FROM new WHERE a = 6"), "2");
}

// ---- ALTER TABLE

/// What changes no value leaves the rows where they are, and so it works for a table of any size.
#[test]
fn rows_move_only_if_the_columns_change() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE t (id serial, a int, b varchar(5)); INSERT INTO t (a, b) VALUES (1, 'x'), (2, 'y')");
    let mut before = String::new();
    for (sql, moves) in [
        ("SELECT 1", true),
        ("ALTER TABLE t ADD CONSTRAINT much CHECK (a > 0), ALTER a SET NOT NULL, ALTER b SET DEFAULT 'z'", false),
        ("ALTER TABLE t ADD PRIMARY KEY (id)", false),
        ("CREATE UNIQUE INDEX i ON t (a)", false),
        ("ALTER TABLE t ADD CONSTRAINT one UNIQUE USING INDEX i", false),
        ("ALTER TABLE t ALTER a TYPE bigint, ALTER a DROP NOT NULL, DROP CONSTRAINT much", false),
        ("ALTER TABLE t RENAME a TO c", false),
        ("ALTER TABLE t RENAME CONSTRAINT one TO two", false),
        ("ALTER INDEX two RENAME TO three", false),
        ("ALTER TABLE t RENAME TO u", false),
        ("ALTER TABLE u DROP CONSTRAINT three", true),
        ("ALTER TABLE u ADD d int", true),
        ("ALTER TABLE u ALTER c TYPE text", true),
        ("ALTER TABLE u DROP d", true),
        ("BEGIN; ALTER TABLE u ADD UNIQUE (c); COMMIT", true),
    ] {
        run(&mut me, sql);
        let number = rows(&mut me, "SELECT number FROM lemma_schema WHERE kind = 'table'");
        assert_eq!(number != before, moves, "{sql}");
        before = number;
    }
    assert_eq!(rows(&mut me, "INSERT INTO u (c) VALUES (3); SELECT * FROM u ORDER BY id"), "1|1|x\n2|2|y\n3|3|z");
}

/// Everything about a table changes with its transaction, and others go on with the old one until then.
#[test]
fn an_altered_table_is_there_with_the_commit() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    let mut snapshot = db.connect();
    let all = "SELECT * FROM account ORDER BY id";
    for (sql, end, wanted) in [
        ("ALTER TABLE account ADD COLUMN owner text DEFAULT 'me'", "ROLLBACK", "1|100\n2|100"),
        ("ALTER TABLE account ADD CHECK (balance < 101)", "ROLLBACK", "1|100\n2|100"),
        ("ALTER TABLE account ADD COLUMN owner text DEFAULT 'me'", "COMMIT", "1|100|me\n2|100|me"),
        ("ALTER TABLE account RENAME owner TO holder", "COMMIT", "1|100|me\n2|100|me"),
        ("ALTER TABLE account DROP COLUMN holder, ADD CHECK (balance < 101)", "COMMIT", "1|100\n2|100"),
        ("TRUNCATE account", "ROLLBACK", "1|100\n2|100"),
        ("TRUNCATE account", "COMMIT", ""),
    ] {
        let before = rows(&mut other, all);
        run(&mut snapshot, "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT 1");
        run(&mut me, &format!("BEGIN; {sql}"));
        let mut writer = db.connect();
        let write = "UPDATE account SET balance = balance + 0; SELECT 1";
        let read = work_waits(
            other.cancel_token(),
            || other.run(all).map(|answers| table(&answers[0])),
            || {
                assert_eq!(waits(&mut writer, write, || drop(run(&mut me, end))), Ok("SELECT 1".to_string()), "{sql}");
            },
        );
        assert_eq!(read, Ok(wanted.to_string()), "{sql}");
        assert_eq!(rows(&mut other, all), wanted, "{sql}");
        assert_eq!(rows(&mut snapshot, all), before, "{sql}");
        run(&mut snapshot, "COMMIT");
    }
    let too_much = "23514 new row for relation \"account\" violates check constraint \"account_balance_check\" \
                    Failing row contains (1, 101).";
    assert_eq!(error(&mut other, "INSERT INTO account VALUES (1, 101)"), too_much);
}

#[test]
fn a_table_is_altered_after_those_who_write() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    let mut third = db.connect();
    run(&mut me, "BEGIN; UPDATE account SET balance = 5 WHERE id = 1");
    assert_eq!(rows(&mut third, BALANCES), "100\n100");
    let done = waits(&mut other, "ALTER TABLE account ADD CHECK (balance > 9)", || {
        let read = work_waits(
            third.cancel_token(),
            || third.run(BALANCES).map(|answers| table(&answers[0])),
            || drop(run(&mut me, "COMMIT")),
        );
        assert_eq!(read, Ok("5\n100".to_string()));
    });
    let broken = "23514 check constraint \"account_balance_check\" of relation \"account\" is violated by some row";
    assert_eq!(done, Err(broken.to_string()));
    // Of two who have both written to the table one is turned away.
    for writer in [&mut me, &mut other] {
        run(writer, "BEGIN; INSERT INTO account SELECT max(id) + 1, 1 FROM account WHERE balance = 100");
        if writer.status() == Status::Open {
            run(writer, "ROLLBACK");
        }
    }
    run(&mut me, "BEGIN; UPDATE account SET balance = 6 WHERE id = 1");
    run(&mut other, "BEGIN; UPDATE account SET balance = 7 WHERE id = 2");
    let add = "ALTER TABLE account ADD COLUMN n int";
    let done = waits(&mut other, add, || assert_eq!(error(&mut me, add), "40P01 deadlock detected"));
    assert_eq!(done, Ok("ALTER TABLE".to_string()));
    run(&mut other, "COMMIT");
    assert_eq!(rows(&mut third, "SELECT * FROM account ORDER BY id"), "1|5|\n2|7|");
}

/// A new table would be made of what the snapshot has, and lose what came since.
#[test]
fn a_snapshot_cannot_alter_a_table_that_has_changed() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    let refused = "0A000 another definition for a table that has changed since this REPEATABLE READ transaction began \
                   is not supported by LemmaDB yet";
    let late = "40001 could not serialize access due to concurrent update";
    for (since, sql, wanted) in [
        ("INSERT INTO account VALUES (3, 1)", "ALTER TABLE account ADD n int", refused),
        ("DELETE FROM account WHERE id = 3", "ALTER TABLE account ADD CHECK (balance > 1)", refused),
        ("UPDATE account SET balance = 9 WHERE id = 1", "CREATE INDEX ON account (balance)", refused),
        ("ALTER TABLE account ADD n int", "INSERT INTO account VALUES (4, 1)", late),
        ("ALTER TABLE account DROP n", "ALTER TABLE account ADD m int", late),
        ("BEGIN; TRUNCATE account; INSERT INTO account VALUES (1, 1); COMMIT", "DELETE FROM account", late),
        ("ALTER TABLE account RENAME balance TO money", "ALTER TABLE account RENAME money TO balance", refused),
        // Its own changes count too.
        ("SELECT 1", "UPDATE account SET money = 3 WHERE id = 1; ALTER TABLE account ADD n int", refused),
    ] {
        run(&mut me, "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT 1");
        run(&mut other, since);
        assert_eq!(error(&mut me, sql), wanted, "{sql} after {since}");
        run(&mut me, "ROLLBACK");
    }
    // What others did before it is fine, and then the table is its own.
    run(&mut me, "BEGIN ISOLATION LEVEL REPEATABLE READ; ALTER TABLE account ADD n int DEFAULT 1");
    run(&mut me, "UPDATE account SET n = 2 WHERE id = 1; ALTER TABLE account DROP money, ADD k int DEFAULT 5; COMMIT");
    assert_eq!(rows(&mut other, "SELECT * FROM account ORDER BY id"), "1|2|5");
    // Where no row stays, none can get lost.
    run(&mut me, "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT 1");
    run(&mut other, "INSERT INTO account VALUES (3, 1)");
    run(&mut me, "TRUNCATE account; INSERT INTO account VALUES (4, 1); COMMIT");
    assert_eq!(rows(&mut other, "SELECT * FROM account"), "4|1|5");
}

/// The first change of a sequence behind a column gives it another counter. A snapshot from before that still shows the
/// old one, and a number from there would be one that others get too.
#[test]
fn no_snapshot_counts_with_an_old_counter() {
    let changes = [
        "ALTER SEQUENCE t_id_seq INCREMENT BY 1",
        "CREATE TABLE u (a int DEFAULT nextval('t_id_seq'))",
        "ALTER SEQUENCE t_id_seq INCREMENT BY 1; ALTER TABLE t RENAME n TO m",
        "ALTER SEQUENCE t_id_seq INCREMENT BY 1; ALTER TABLE t RENAME TO u",
    ];
    for since in changes {
        for sql in ["SELECT nextval('t_id_seq')", "SELECT setval('t_id_seq', 9)", "INSERT INTO t DEFAULT VALUES"] {
            if sql.starts_with("INSERT") && since.ends_with("RENAME TO u") {
                continue;
            }
            for kind in ["serial", "int GENERATED BY DEFAULT AS IDENTITY"] {
                let db = fresh();
                let (mut me, mut other) = (db.connect(), db.connect());
                run(&mut me, &format!("CREATE TABLE t (id {kind}, n int); INSERT INTO t (n) VALUES (0)"));
                run(&mut me, "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT 1");
                run(&mut other, since);
                let late = "40001 could not serialize access due to concurrent update";
                assert_eq!(error(&mut me, sql), late, "{sql} with {kind} after {since}");
                assert_eq!(rows(&mut other, "SELECT nextval('t_id_seq')"), "2", "{sql} with {kind} after {since}");
            }
        }
    }
}

/// A ROLLBACK goes back to the old table, but doesn't give back the numbers that the new one has used.
#[test]
fn no_number_comes_twice_after_alter_table() {
    let db = fresh();
    let (mut me, mut other) = (db.connect(), db.connect());
    run(&mut me, "CREATE TABLE t (id serial PRIMARY KEY, n int); INSERT INTO t (n) VALUES (0), (0)");
    let next = "INSERT INTO t (n) VALUES (0) RETURNING id";
    for (sql, end, first, then) in [
        ("ALTER TABLE t ADD a int", "ROLLBACK", 3, 4),
        ("ALTER TABLE t ADD a int; ALTER TABLE t DROP n, ADD n int", "ROLLBACK", 5, 6),
        ("ALTER TABLE t ADD a int; ALTER TABLE t DROP n, ADD n int", "COMMIT", 7, 8),
        // The new column has given 1 to 6 to the rows, and has numbers of its own.
        ("ALTER TABLE t DROP id, ADD id serial PRIMARY KEY", "ROLLBACK", 7, 9),
        ("ALTER TABLE t ADD more serial", "COMMIT", 10, 11),
        ("ALTER TABLE t RENAME id TO nr; ALTER TABLE t RENAME nr TO id", "COMMIT", 12, 13),
    ] {
        run(&mut me, &format!("BEGIN; {sql}"));
        assert_eq!(rows(&mut me, next), first.to_string(), "{sql}");
        run(&mut me, end);
        assert_eq!(rows(&mut other, next), then.to_string(), "{sql}; {end}");
        assert_eq!(rows(&mut reopened(&db).connect(), next), (then + 1).to_string(), "a start after {sql}; {end}");
    }
}

/// A prepared statement goes on if its answer still has the same columns, as with PostgreSQL.
#[test]
fn a_prepared_statement_lives_through_alter_table() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE t (a int, b text); INSERT INTO t VALUES (1, 'x')");
    let texts = ["SELECT * FROM t", "SELECT a FROM t", "INSERT INTO t VALUES ($1)", "DELETE FROM t RETURNING b"];
    let prepared = texts.map(|text| me.prepare(text, &[]).unwrap());
    let changed = "0A000 cached plan must not change result type";
    for (sql, wanted) in [
        ("SELECT 1", ["1|x", "1", "", "x"]),
        ("ALTER TABLE t ADD COLUMN c int DEFAULT 7", [changed, "1", "", "x"]),
        ("ALTER TABLE t DROP COLUMN c", ["1|x", "1", "", "x"]),
        ("ALTER TABLE t RENAME COLUMN b TO d", [changed, "1", "", "42703 column \"b\" does not exist"]),
        ("ALTER TABLE t RENAME COLUMN d TO b", ["1|x", "1", "", "x"]),
        ("ALTER TABLE t ALTER COLUMN a TYPE bigint", [changed, changed, "", "x"]),
        ("ALTER TABLE t RENAME TO u", ["42P01 relation \"t\" does not exist"; 4]),
    ] {
        run(&mut me, sql);
        for (at, (prepared, wanted)) in prepared.iter().zip(wanted).enumerate() {
            run(&mut me, "BEGIN");
            let values = [Value::Int(5)];
            let answer = me.execute(prepared, &values[..prepared.params.len()]);
            assert_eq!(answer.map_or_else(|error| shown(&error), |answer| table(&answer)), wanted, "{at} after {sql}");
            run(&mut me, "ROLLBACK");
        }
    }
}

/// The old table of the engine has no name any more. It is gone with the next shorter log, which is then as short as if
/// the table had always been like this.
#[test]
fn nothing_is_left_of_a_table_from_before() {
    let db = fresh();
    let mut me = db.connect();
    run(
        &mut me,
        "CREATE TABLE t (id int PRIMARY KEY, a text); INSERT INTO t SELECT n, repeat('x', 99) FROM generate_series(1, 99) AS n",
    );
    run(&mut me, "ALTER TABLE t DROP a; ALTER TABLE t ADD b int; ALTER TABLE t ADD UNIQUE (b); ALTER TABLE t DROP b");
    run(&mut me, "BEGIN; ALTER TABLE t ADD c int; ROLLBACK");
    assert_eq!(reopened(&db).recovered().cut, 0);
    let other = fresh();
    let same = "CREATE TABLE t (id int PRIMARY KEY); INSERT INTO t SELECT * FROM generate_series(1, 99)";
    run(&mut other.connect(), same);
    let short = |db: &Database| {
        run(&mut db.connect(), "VACUUM");
        db.log_bytes().unwrap().len()
    };
    assert_eq!(short(&db), short(&other));
}

/// Its parameters get their types as in any other query, and no index or table is left if the query fails.
#[test]
fn a_table_can_be_made_of_a_query() {
    let db = fresh();
    let mut me = pets(&db);
    let make = "CREATE TABLE shares AS SELECT name, 12 / $1 AS share FROM person WHERE age > $2 ORDER BY id";
    let make = me.prepare(make, &[]).unwrap();
    assert_eq!((&make.params[..], make.columns.is_none()), (&[Type::Int4, Type::Int4][..], true));
    let before = db.log_bytes().unwrap().len();
    assert!(me.execute_and_sync(&make, &[Value::Int(0), Value::Int(9)]).is_err_and(|error| error.code == "22012"));
    assert_eq!(db.log_bytes().unwrap().len(), before);
    assert_eq!(me.execute_and_sync(&make, &[Value::Int(4), Value::Int(9)]).unwrap().tag, "SELECT 2");
    let mut again = reopened(&db).connect();
    for me in [&mut me, &mut again] {
        assert_eq!(rows(me, "SELECT * FROM shares"), "Ada|3\nDan|3");
        run(me, "VACUUM");
        run(me, "CREATE UNIQUE INDEX ON shares (name)");
        assert_eq!(rows(me, "SELECT share FROM shares WHERE name = 'Dan'"), "3");
    }
}

/// PostgreSQL has them, and so has everybody who drops the last column before adding another one.
#[test]
fn a_table_can_have_no_columns() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE none (); INSERT INTO none DEFAULT VALUES; CREATE TABLE t (a int PRIMARY KEY)");
    run(&mut me, "INSERT INTO t VALUES (1), (2); ALTER TABLE t DROP a");
    let mut again = reopened(&db).connect();
    for me in [&mut me, &mut again] {
        let count = "SELECT (SELECT count(*) FROM none), count(*) FROM t";
        assert_eq!(rows(me, count), "1|2");
        run(me, "VACUUM");
        assert_eq!(rows(me, count), "1|2");
        run(me, "ALTER TABLE t ADD a serial; DELETE FROM t WHERE a = 1");
        assert_eq!(rows(me, "SELECT * FROM t"), "2");
        run(me, "INSERT INTO t DEFAULT VALUES; ALTER TABLE t DROP a");
    }
}

// ---- Rows

#[test]
fn a_column_without_a_value_gets_its_default() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE t (id serial PRIMARY KEY, name text DEFAULT upper('none'), n int)");
    let insert = "INSERT INTO t (n, name) VALUES (1, 'a'), (2, DEFAULT) RETURNING *";
    assert_eq!(rows(&mut me, insert), "1|a|1\n2|NONE|2");
    assert_eq!(rows(&mut me, "INSERT INTO t DEFAULT VALUES RETURNING id, name, n IS NULL"), "3|NONE|t");
    assert_eq!(run(&mut me, "INSERT INTO t (n) SELECT n * 10 FROM t WHERE n IS NOT NULL"), "INSERT 0 2");
    assert_eq!(rows(&mut me, "SELECT id, n FROM t WHERE id > 3"), "4|10\n5|20");
    // As with PostgreSQL's sequences, a row that is taken back or refused has used its number up. But what is the same
    // for each row is worked out before there is one.
    assert!(error(&mut me, "INSERT INTO t (n) VALUES (1 / 0)").starts_with("22012"));
    run(&mut me, "BEGIN; INSERT INTO t (n) VALUES (0); ROLLBACK");
    assert!(error(&mut me, "INSERT INTO t (n) SELECT 3000000000 + n FROM t").starts_with("22003"));
    assert_eq!(rows(&mut me, "INSERT INTO t (n) VALUES (0) RETURNING id"), "8");
    // Another start of the database goes on where this one is.
    let mut again = reopened(&db).connect();
    assert_eq!(rows(&mut again, "INSERT INTO t (n) VALUES (0) RETURNING id"), "9");
}

#[test]
fn a_row_has_to_follow_the_rules_of_its_table() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE t (id int PRIMARY KEY, name varchar(3) UNIQUE, n int NOT NULL CHECK (n > 0))");
    run(&mut me, "INSERT INTO t VALUES (1, 'a', 1), (2, NULL, 2), (3, NULL, 3)");
    for (sql, wanted) in [
        (
            "INSERT INTO t VALUES (4, 'b', NULL)",
            "23502 null value in column \"n\" of relation \"t\" violates not-null constraint \
             Failing row contains (4, b, null).",
        ),
        (
            "UPDATE t SET n = n - 2",
            "23514 new row for relation \"t\" violates check constraint \"t_n_check\" Failing row contains (1, a, -1).",
        ),
        (
            "INSERT INTO t VALUES (4, 'c', 1), (1, 'b', 1)",
            "23505 duplicate key value violates unique constraint \"t_pkey\" Key (id)=(1) already exists.",
        ),
        (
            "UPDATE t SET name = 'a' WHERE id = 2",
            "23505 duplicate key value violates unique constraint \"t_name_key\" Key (name)=(a) already exists.",
        ),
        ("INSERT INTO t VALUES (4, 'long', 1)", "22001 value too long for type character varying(3)"),
        (
            "INSERT INTO t VALUES (4, 'b', '1'::text)",
            "42804 column \"n\" is of type integer but expression is of type text",
        ),
        ("INSERT INTO t VALUES (4, 'b', 'one')", "22P02 invalid input syntax for type integer: \"one\""),
    ] {
        assert_eq!(error(&mut me, sql), wanted);
    }
    assert_eq!(rows(&mut me, "SELECT * FROM t ORDER BY id"), "1|a|1\n2||2\n3||3");
}

#[test]
fn a_statement_does_not_see_what_it_writes() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE t (a int, b int); INSERT INTO t VALUES (1, 2), (3, 4)");
    assert_eq!(run(&mut me, "UPDATE t SET a = b, b = a"), "UPDATE 2");
    assert_eq!(rows(&mut me, "SELECT * FROM t ORDER BY a"), "2|1\n4|3");
    assert_eq!(run(&mut me, "INSERT INTO t SELECT a + 10, b FROM t"), "INSERT 0 2");
    assert_eq!(rows(&mut me, "UPDATE t AS x SET a = x.a + 1 WHERE x.a > 10 RETURNING a, x.b"), "13|1\n15|3");
    assert_eq!(rows(&mut me, "DELETE FROM t WHERE b = 3 RETURNING *"), "4|3\n15|3");
    assert_eq!(rows(&mut me, "SELECT * FROM t"), "2|1\n13|1");
}

#[test]
fn an_insert_can_turn_into_an_update() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE word (text text PRIMARY KEY, count int NOT NULL DEFAULT 1, place int UNIQUE)");
    let count = "INSERT INTO word (text) VALUES ('a'), ('b') ON CONFLICT (text) DO UPDATE \
                 SET count = word.count + excluded.count WHERE word.text <> 'b' RETURNING text, count";
    assert_eq!(rows(&mut me, count), "a|1\nb|1");
    assert_eq!(rows(&mut me, count), "a|2");
    assert_eq!(run(&mut me, "INSERT INTO word VALUES ('a', 9), ('c', 9) ON CONFLICT DO NOTHING"), "INSERT 0 1");
    assert_eq!(
        error(&mut me, "INSERT INTO word VALUES ('d'), ('d') ON CONFLICT (text) DO UPDATE SET count = 0"),
        "21000 ON CONFLICT DO UPDATE command cannot affect row a second time"
    );
    run(&mut me, "UPDATE word SET place = 1 WHERE text = 'a'");
    // Only the key that is named may be there already.
    assert_eq!(
        error(&mut me, "INSERT INTO word VALUES ('e', 1, 1) ON CONFLICT (text) DO NOTHING"),
        "23505 duplicate key value violates unique constraint \"word_place_key\" Key (place)=(1) already exists."
    );
    assert_eq!(
        error(&mut me, "INSERT INTO word VALUES ('e') ON CONFLICT (count) DO NOTHING"),
        "42P10 there is no unique or exclusion constraint matching the ON CONFLICT specification"
    );
}

// ---- Queries

/// People and the pets that some of them have
fn pets(db: &Database) -> Connection {
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE person (id int PRIMARY KEY, name text NOT NULL, age int)");
    run(&mut me, "CREATE TABLE pet (name text, owner int, kind text); CREATE INDEX ON pet (owner)");
    run(&mut me, "INSERT INTO person VALUES (1, 'Ada', 36), (2, 'Ben', 7), (3, 'Cleo', NULL), (4, 'Dan', 36)");
    run(
        &mut me,
        "INSERT INTO pet VALUES ('Rex', 1, 'dog'), ('Tom', 1, 'cat'), ('Kit', 3, 'cat'), ('Stray', NULL, 'dog')",
    );
    me
}

#[test]
fn a_query_chooses_orders_and_limits_rows() {
    let db = fresh();
    let mut me = pets(&db);
    let mut names = |rest: &str| rows(&mut me, &format!("SELECT name FROM person {rest}")).replace('\n', " ");
    assert_eq!(names("WHERE age > 10 AND name <> 'Ada'"), "Dan");
    assert_eq!(names("WHERE age IS NULL OR age < 10"), "Ben Cleo");
    assert_eq!(names("WHERE id IN (1, 3, 9)"), "Ada Cleo");
    assert_eq!(names("WHERE name LIKE '%n' AND id * 2 > 4"), "Dan");
    // NULL comes last, and first if the order is descending.
    assert_eq!(names("ORDER BY age, name DESC"), "Ben Dan Ada Cleo");
    assert_eq!(names("ORDER BY age DESC, name"), "Cleo Ada Dan Ben");
    assert_eq!(names("ORDER BY age DESC NULLS LAST, id DESC"), "Dan Ada Ben Cleo");
    assert_eq!(names("ORDER BY id DESC LIMIT 2"), "Dan Cleo");
    assert_eq!(names("ORDER BY id LIMIT 2 OFFSET 1"), "Ben Cleo");
    assert_eq!(names("ORDER BY length(name) DESC, 1 LIMIT 1"), "Cleo");
    assert_eq!(rows(&mut me, "SELECT DISTINCT age FROM person ORDER BY age"), "7\n36\n");
    assert_eq!(rows(&mut me, "SELECT 1 + 2 AS three WHERE true"), "3");
}

#[test]
fn a_query_joins_tables() {
    let db = fresh();
    let mut me = pets(&db);
    let mut pairs = |from: &str| {
        let all = rows(&mut me, &format!("SELECT p.name, q.name FROM {from}"));
        let mut lines: Vec<&str> = all.lines().collect();
        lines.sort();
        lines.join(" ")
    };
    assert_eq!(pairs("person p JOIN pet q ON q.owner = p.id"), "Ada|Rex Ada|Tom Cleo|Kit");
    assert_eq!(pairs("pet p JOIN pet q ON q.kind = p.kind AND q.name > p.name"), "Kit|Tom Rex|Stray");
    assert_eq!(pairs("person p LEFT JOIN pet q ON p.id = q.owner AND kind = 'cat'"), "Ada|Tom Ben| Cleo|Kit Dan|");
    assert_eq!(pairs("person p LEFT JOIN pet q ON p.id = q.owner WHERE q.owner IS NULL"), "Ben| Dan|");
    assert_eq!(pairs("person p, pet q WHERE p.age = 7"), "Ben|Kit Ben|Rex Ben|Stray Ben|Tom");
    assert_eq!(
        rows(
            &mut me,
            "SELECT a.name, count(q.name) FROM person a JOIN person b ON a.age = b.age \
                       LEFT JOIN pet q ON q.owner = b.id GROUP BY a.id ORDER BY 1"
        ),
        "Ada|2\nBen|0\nDan|2"
    );
}

#[test]
fn a_query_puts_rows_into_groups() {
    let db = fresh();
    let mut me = pets(&db);
    assert_eq!(
        rows(&mut me, "SELECT kind, count(*), min(name), string_agg(name, '+') FROM pet GROUP BY kind ORDER BY kind"),
        "cat|2|Kit|Tom+Kit\ndog|2|Rex|Rex+Stray"
    );
    assert_eq!(
        rows(&mut me, "SELECT count(*), count(age), sum(age), avg(age::float8) FROM person"),
        "4|3|79|26.333333333333332"
    );
    assert_eq!(rows(&mut me, "SELECT count(*), max(age) FROM person WHERE false"), "0|");
    assert_eq!(rows(&mut me, "SELECT age FROM person GROUP BY age HAVING count(*) > 1"), "36");
    assert_eq!(rows(&mut me, "SELECT count(DISTINCT kind), bool_and(owner > 0) FROM pet"), "2|t");
    assert_eq!(
        error(&mut me, "SELECT name, count(*) FROM pet"),
        "42803 column \"pet.name\" must appear in the GROUP BY clause or be used in an aggregate function"
    );
}

#[test]
fn generate_series_makes_rows() {
    let db = fresh();
    let mut me = db.connect();
    assert_eq!(rows(&mut me, "SELECT * FROM generate_series(1, 7, 3)"), "1\n4\n7");
    assert_eq!(rows(&mut me, "SELECT n * n FROM generate_series(3, 1, -1) AS n WHERE n <> 2"), "9\n1");
    // From one end of bigint to the other
    let far = "SELECT * FROM generate_series(-9223372036854775807, 9223372036854775807, 9223372036854775807)";
    assert_eq!(rows(&mut me, far), "-9223372036854775807\n0\n9223372036854775807");
    run(&mut me, "CREATE TABLE t (n int PRIMARY KEY); INSERT INTO t SELECT * FROM generate_series(1, 5000)");
    assert_eq!(rows(&mut me, "SELECT count(*), sum(a.n) FROM t a JOIN t b ON a.n = b.n + 1"), "4999|12502499");
}

/// NULL is unknown. What it could turn into decides whether an answer is known all the same.
#[test]
fn null_is_neither_true_nor_false() {
    let mut me = Database::memory().connect();
    for (sql, wanted) in [
        ("NULL AND false", "f"),
        ("NULL OR true", "t"),
        ("NULL AND true", ""),
        ("NOT NULL::boolean", ""),
        ("NULL = NULL", ""),
        ("1 IN (1, NULL)", "t"),
        ("1 IN (2, NULL)", ""),
        ("1 NOT IN (2, NULL)", ""),
        ("NULL IS NULL", "t"),
        ("NULL IS NOT DISTINCT FROM NULL", "t"),
        ("(NULL > 1) IS TRUE", "f"),
        ("coalesce(NULL, 2, 1 / 0)", "2"),
        ("CASE WHEN NULL THEN 1 ELSE 2 END", "2"),
        ("'a' || NULL", ""),
        ("concat('a', NULL, 1)", "a1"),
        ("greatest(1, NULL, 3)", "3"),
    ] {
        assert_eq!(rows(&mut me, &format!("SELECT {sql}")), wanted, "{sql}");
    }
}

#[test]
fn numbers_stay_in_their_type_or_are_refused() {
    let mut me = Database::memory().connect();
    for (sql, wanted) in [
        ("2147483647 + 1::bigint", "2147483648"),
        ("-7 / 2", "-3"),
        ("-7 % 3", "-1"),
        ("pg_typeof(1::smallint + 1)", "integer"),
        ("pg_typeof(3000000000)", "bigint"),
        ("1 / 4::float8", "0.25"),
        ("2.5::float8::int", "2"),
        ("3.5::float8::int", "4"),
        ("round(2.5::float8) * 1.5", "3"),
        ("'12'::int + '30'", "42"),
        ("'2024-02-28'::date + 2", "2024-03-01"),
    ] {
        assert_eq!(rows(&mut me, &format!("SELECT {sql}")), wanted, "{sql}");
    }
    for (sql, wanted) in [
        ("2147483647 + 1", "22003 integer out of range"),
        ("32767::smallint + 1::smallint", "22003 smallint out of range"),
        ("9223372036854775807 + 1", "22003 bigint out of range"),
        ("abs((-2147483648)::int)", "22003 integer out of range"),
        ("(-9223372036854775808) / (-1)", "22003 bigint out of range"),
        ("1 / 0", "22012 division by zero"),
        ("1 % 0", "22012 division by zero"),
        ("70000::smallint", "22003 smallint out of range"),
        ("'2000-01-01'::date + (-2147483648)", "22008 date out of range"),
        ("1e300::float8 * 1e300::float8", "22003 value out of range: overflow"),
        (
            "2::float8 % 1.5",
            "42883 operator does not exist: double precision % numeric No operator of that name accepts the given argument types.",
        ),
        ("coalesce(true, 1.5)", "42804 COALESCE types boolean and numeric cannot be matched"),
        ("CASE WHEN true THEN true ELSE 1.5 END", "42804 CASE types numeric and boolean cannot be matched"),
    ] {
        assert_eq!(error(&mut me, &format!("SELECT {sql}")), wanted, "{sql}");
    }
}

/// A caller of the library makes a numeric or an interval from its text, and has to give it back as it is kept.
#[test]
fn a_parameter_is_a_value_of_its_type() {
    let mut me = Database::memory().connect();
    run(&mut me, "CREATE TABLE sale (id int, cents bigint, price numeric(8, 2)); INSERT INTO sale VALUES (1, 7, 1.5)");
    let numeric = Type::named("numeric").unwrap();
    let find = me.prepare("SELECT price FROM sale WHERE price = $1", &[]).unwrap();
    assert_eq!(
        (&find.params[..], find.columns.as_ref().unwrap()[0].kind.to_string()),
        (&[numeric][..], "numeric(8,2)".into())
    );
    let price = me.execute(&find, &[numeric.parse("1.50").unwrap()]).unwrap();
    assert_eq!(price.text(0, 0).as_deref(), Some("1.50"));
    let sum = me.prepare("SELECT sum(cents) FROM sale HAVING sum(cents) > $1", &[]).unwrap();
    assert_eq!((&sum.params[..], sum.columns.as_ref().unwrap()[0].kind), (&[numeric][..], numeric));
    // Digits that no group has, a zero in front, a number that lacks its places, and nothing at all
    for wrong in [&[3, 16, 0, 0x9c, 0x40, 0, 0][..], &[3, 16, 0, 0, 0, 0, 0], &[3, 16, 0], &[]] {
        let error = me.execute(&sum, &[Value::Text(wrong.to_vec())]).err().unwrap();
        assert_eq!(error.to_string(), "ERROR 42804: parameter $1 is not a value of type numeric", "{wrong:?}");
    }
    // The first bytes of an interval follow from the others.
    let later = me.prepare("SELECT date '2024-01-01' + $1::interval", &[]).unwrap();
    let day = later.params[0].parse("1 day").unwrap();
    assert_eq!(me.execute(&later, &[day]).unwrap().text(0, 0).as_deref(), Some("2024-01-02 00:00:00"));
    for wrong in [&[][..], &[0; 10], &[0; 18]] {
        let error = me.execute(&later, &[Value::Text(wrong.to_vec())]).err().unwrap();
        assert_eq!(error.to_string(), "ERROR 42804: parameter $1 is not a value of type interval", "{wrong:?}");
    }
}

/// Drivers ask for many rows at once by a list in a parameter, whose numbers may be of a smaller type.
#[test]
fn an_array_in_a_parameter_is_looked_up_in_an_index() {
    let mut me = Database::memory().connect();
    run(&mut me, "CREATE TABLE event (id int PRIMARY KEY)");
    run(&mut me, "INSERT INTO event SELECT * FROM generate_series(1, 5000)");
    for kind in [None, Some(Type::Int2.array()), Some(Type::Int8.array())] {
        let find = me.prepare("SELECT id FROM event WHERE id = ANY ($1)", &[kind]).unwrap();
        let list = find.params[0].parse("{4999,NULL,17,5001}").unwrap();
        assert_eq!(find.params, [kind.unwrap_or(Type::Int4.array())]);
        assert_eq!(table(&me.execute(&find, &[list]).unwrap()), "17\n4999");
        let plan = me.prepare("EXPLAIN SELECT id FROM event WHERE id = ANY ($1)", &[kind]).unwrap();
        let list = plan.params[0].parse("{4999,NULL,17,5001}").unwrap();
        let wanted = "Index Scan using event_pkey on event\n  Index Cond: (id = ANY ($1))";
        assert_eq!(table(&me.execute(&plan, &[list]).unwrap()), wanted);
    }
}

/// The blanks at the end of a char(n) aren't kept. So an index on one is of use, whatever is looked for in it.
#[test]
fn a_char_is_found_through_its_index() {
    let mut me = Database::memory().connect();
    run(&mut me, "CREATE TABLE land (code char(3) PRIMARY KEY); INSERT INTO land VALUES ('DE'), ('FR '), ('USA')");
    for (value, found) in [
        ("'DE'", "DE "),
        ("'DE     '", "DE "),
        ("'DE'::char(9)", "DE "),
        ("'DE '::varchar(9)", "DE "),
        ("'DE'::text", "DE "),
        ("'DE '::text", ""),
    ] {
        let sql = format!("SELECT code FROM land WHERE code = {value}");
        assert_eq!(rows(&mut me, &sql), found, "{sql}");
        assert!(rows(&mut me, &format!("EXPLAIN {sql}")).starts_with("Index Scan"), "{sql}");
    }
    let find = me.prepare("SELECT code FROM land WHERE code = $1", &[]).unwrap();
    let kinds = (find.params[0].to_string(), find.columns.as_ref().unwrap()[0].kind.to_string());
    assert_eq!(kinds, ("bpchar".into(), "character(3)".into()));
    let land = me.execute(&find, &[Value::Text(b"DE  ".to_vec())]).unwrap();
    assert!(matches!(&land.rows[0][0], Value::Text(code) if code == b"DE"));
    assert_eq!(land.text(0, 0).as_deref(), Some("DE "));
}

/// Where one of several values is the answer, all of them get the same type. So do two that are compared.
#[test]
fn values_that_belong_together_get_one_type() {
    let mut me = Database::memory().connect();
    for (sql, wanted) in [
        ("pg_typeof(coalesce(1, 2::bigint))", "bigint"),
        ("greatest(1, '03')", "3"),
        // Only the values from this column have to be short.
        ("coalesce(NULL::varchar(2), 'long')", "long"),
        ("CASE '1' WHEN '01' THEN 'the same number' ELSE 'another text' END", "another text"),
    ] {
        assert_eq!(rows(&mut me, &format!("SELECT {sql}")), wanted, "{sql}");
    }
    assert_eq!(
        error(&mut me, "SELECT CASE '1' WHEN 1 THEN 2 END"),
        "42883 operator does not exist: text = integer No operator of that name accepts the given argument types."
    );
}

#[test]
fn functions_work_on_texts() {
    let db = fresh();
    let mut me = db.connect();
    let trimmed =
        "SELECT trim(' a '), trim(LEADING 'x' FROM 'xxaxx'), trim(TRAILING FROM 'b '), trim(BOTH 'xy' FROM 'yxcxy')";
    assert_eq!(rows(&mut me, trimmed), "a|axx|b|c");
    assert_eq!(rows(&mut me, "SELECT 'a' || 'b' || 1, concat('a', NULL, 1, true), 'a' || NULL"), "ab1|a1t|");
    assert_eq!(
        rows(&mut me, "SELECT upper('abc'), left('abc', 2), right('abc', -1), substring('abc', 2, 1)"),
        "ABC|ab|bc|b"
    );
    assert_eq!(rows(&mut me, "SELECT length('\u{e4}'), octet_length('\u{e4}'), strpos('abc', 'c')"), "1|2|3");
    assert_eq!(rows(&mut me, "SELECT replace('banana', 'an', 'o'), 'a%c' LIKE 'a\\%c', 'abc' LIKE '_b%'"), "booa|t|t");
    assert_eq!(rows(&mut me, "SELECT current_user, current_schema, current_database()"), "lemmadb|public|lemmadb");
    // They are of the type name, which a table can keep.
    run(&mut me, "CREATE TABLE t (who name PRIMARY KEY); INSERT INTO t VALUES (current_user)");
    assert_eq!(rows(&mut me, "SELECT who FROM t WHERE who = current_user"), "lemmadb");
    assert_eq!(rows(&mut me, "SELECT substring('abc', '2') IS NULL, substring('a2b', '2')"), "t|2");
}

/// All sessions share one engine, so nobody may keep it for hours or fill the memory.
#[test]
fn a_join_of_too_many_rows_is_refused() {
    let db = fresh();
    let mut me = db.connect();
    let count = "SELECT count(*) FROM generate_series(1, 40000) a JOIN generate_series(1, 40000) b ON";
    assert_eq!(rows(&mut me, &format!("{count} a.a = b.b + 1")), "39999");
    let refused = "54000 a query can't make more than 10000000 rows at once in LemmaDB";
    assert_eq!(error(&mut me, &format!("{count} a.a % 2 = b.b % 2")), refused);
    assert_eq!(error(&mut me, &format!("{count} a.a = b.b LEFT JOIN generate_series(1, 9000) c ON true")), refused);
    let refused = "54000 joins can't look at more than 1000000000 pairs of rows in LemmaDB";
    assert_eq!(error(&mut me, &format!("{count} a.a < b.b")), refused);
    assert_eq!(error(&mut me, &format!("{count} a.a % 1 = b.b % 1 AND a.a < b.b")), refused);
}

/// One equation alone has far more pairs here than a join may look at.
#[test]
fn a_join_takes_all_equations_together() {
    let db = fresh();
    let mut me = db.connect();
    let (a, b) = ("generate_series(1, 100000) a", "generate_series(1, 100000) b");
    let both = "a.a % 10 = b.b % 10 AND a.a / 10 = b.b / 10";
    assert_eq!(rows(&mut me, &format!("SELECT count(*), sum(b.b - a.a) FROM {a} JOIN {b} ON {both}")), "100000|0");
    assert_eq!(rows(&mut me, &format!("SELECT count(*) FROM {a}, {b} WHERE {both} AND a.a > b.b - 1")), "100000");
    let odd = format!("SELECT count(*), count(b.b) FROM {a} LEFT JOIN {b} ON {both} AND a.a % 2 = 1");
    assert_eq!(rows(&mut me, &odd), "100000|50000");
}

/// Each level of `replace` makes a text a thousand times as long. This stops before it takes the memory.
#[test]
fn an_expression_cannot_use_up_the_memory() {
    let db = fresh();
    let mut me = db.connect();
    let thousand = "a".repeat(1000);
    let million = format!("replace('{thousand}', 'a', '{thousand}')");
    let refused = "54000 an expression can't make a text of more than 64 MiB in LemmaDB";
    assert_eq!(rows(&mut me, &format!("SELECT length({million})")), "1000000");
    assert_eq!(error(&mut me, &format!("SELECT length(replace({million}, 'a', '{thousand}'))")), refused);
    assert_eq!(error(&mut me, &format!("SELECT string_agg({million}, '') FROM generate_series(1, 70)")), refused);
    assert_eq!(error(&mut me, &format!("SELECT length({})", vec![&million[..]; 70].join(" || "))), refused);
    assert_eq!(error(&mut me, &format!("SELECT concat_ws(',', {})", vec![&million[..]; 70].join(", "))), refused);
    assert_eq!(error(&mut me, &format!("SELECT format(repeat('%1$s', 70), {million})")), refused);
    for large in [
        "repeat('abc', 30000000)",
        "lpad('a', 2000000000)",
        "rpad('a', 2000000000, 'b')",
        "lpad('', 40000000, 'äöü')",
        "format('%-2000000000s', 'a')",
    ] {
        assert_eq!(error(&mut me, &format!("SELECT {large}")), refused, "{large}");
    }
    // So does what makes many entries of an array, and what makes a text of them.
    for (large, refused) in [
        (format!("array_fill({million}, ARRAY[70])"), refused),
        (format!("array_replace(array_fill(1::text, ARRAY[70]), '1', {million})"), refused),
        (format!("array_to_string(array_fill(1, ARRAY[70]), {million})"), refused),
        (format!("array_to_string(array_fill(NULL::int, ARRAY[70]), '', {million})"), refused),
        ("array_fill(1, ARRAY[2000001])".to_string(), "54000 array size exceeds the maximum allowed (2000000)"),
        (
            "string_to_array(repeat('a', 2000001), NULL)".to_string(),
            "54000 array size exceeds the maximum allowed (2000000)",
        ),
        (format!("array_agg({million}) FROM generate_series(1, 70)"), refused),
        (
            "array_agg(array_fill(1, ARRAY[500000])) FROM generate_series(1, 5)".to_string(),
            "54000 array size exceeds the maximum allowed (2000000)",
        ),
    ] {
        assert_eq!(error(&mut me, &format!("SELECT {large}")), refused, "{large}");
    }
    // A large array is only made for a row that asks for it, and then the limits of the statement hold.
    run(&mut me, "SET statement_timeout = '5s'");
    let many = vec!["cardinality(array_fill(1, ARRAY[2000000]))"; 300].join(", ");
    assert_eq!(rows(&mut me, &format!("SELECT {many} WHERE false")), "");
    run(&mut me, "RESET statement_timeout");
    // Each text here is small enough, but all of them are there at once.
    run(
        &mut me,
        &format!("CREATE TABLE long (t text); INSERT INTO long VALUES (replace({million}, 'a', '{}'))", "a".repeat(30)),
    );
    let nest =
        |depth: usize| format!("SELECT length({}t{}) FROM long", "replace(t, 'b', ".repeat(depth), ")".repeat(depth));
    assert_eq!(rows(&mut me, &nest(7)), "30000000");
    let refused = "54000 an expression can't hold more than 256 MiB of texts at once in LemmaDB";
    assert_eq!(error(&mut me, &nest(9)), refused);
}

/// The engine only gets conditions with few comparisons, since nobody can stop it. The others are tested behind it.
#[test]
fn a_long_condition_finds_the_same_rows() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE t (id int PRIMARY KEY); INSERT INTO t SELECT n FROM generate_series(1, 1000) AS n");
    let threes: Vec<String> = (0..500).map(|n| (n * 3).to_string()).collect();
    let is_three = format!("id IN ({})", threes.join(", "));
    let not_three = threes.iter().map(|n| format!("id <> {n}")).collect::<Vec<_>>().join(" AND ");
    for (condition, found) in [
        (is_three.clone(), "333|166833"),
        (not_three.clone(), "667|333667"),
        (format!("id = 6 AND {is_three}"), "1|6"),
        (format!("id = 6 AND {not_three}"), "0|"),
    ] {
        assert_eq!(rows(&mut me, &format!("SELECT count(*), sum(id) FROM t WHERE {condition}")), found);
    }
    let last = format!("SELECT id FROM t WHERE {is_three} ORDER BY id DESC LIMIT 2");
    assert_eq!(rows(&mut me, &last), "999\n996");
}

/// The code and the text of each are PostgreSQL's.
#[test]
fn what_makes_no_sense_is_refused_by_name() {
    let db = fresh();
    let mut me = pets(&db);
    for (sql, wanted) in [
        ("SELECT nosuch FROM person", "42703 column \"nosuch\" does not exist"),
        ("SELECT p.nosuch FROM person p", "42703 column p.nosuch does not exist"),
        ("SELECT person.id FROM person p", "42P01 invalid reference to FROM-clause entry for table \"person\""),
        ("SELECT x.id FROM person", "42P01 missing FROM-clause entry for table \"x\""),
        ("SELECT name FROM person, pet", "42702 column reference \"name\" is ambiguous"),
        ("SELECT 1 FROM pet, pet", "42712 table name \"pet\" specified more than once"),
        (
            "SELECT id = name FROM person",
            "42883 operator does not exist: integer = text No operator of that name accepts the given argument types.",
        ),
        (
            "SELECT lower(id) FROM person",
            "42883 function lower(integer) does not exist No function of that name accepts the given argument types.",
        ),
        ("SELECT nosuch(1)", "42883 function nosuch(integer) does not exist There is no function of that name."),
        ("SELECT 1 FROM person WHERE id", "42804 argument of WHERE must be type boolean, not type integer"),
        ("SELECT 1 FROM person WHERE count(*) > 1", "42803 aggregate functions are not allowed in WHERE"),
        ("SELECT CASE WHEN true THEN 1 ELSE true END", "42804 CASE types boolean and integer cannot be matched"),
        ("SELECT 1::uuid", "42846 cannot cast type integer to uuid"),
        ("SELECT name FROM person ORDER BY 2", "42P10 ORDER BY position 2 is not in select list"),
        ("SELECT 1 LIMIT -1", "2201W LIMIT must not be negative"),
        (
            "INSERT INTO person VALUES (9)",
            "23502 null value in column \"name\" of relation \"person\" violates \
                                           not-null constraint Failing row contains (9, null, null).",
        ),
        ("INSERT INTO person (id) VALUES (9, 9)", "42601 INSERT has more expressions than target columns"),
        ("INSERT INTO person (nosuch) VALUES (9)", "42703 column \"nosuch\" of relation \"person\" does not exist"),
        ("UPDATE person SET id = 1, id = 2", "42601 multiple assignments to same column \"id\""),
        ("SELECT $1", "42P02 there is no parameter $1"),
    ] {
        assert_eq!(error(&mut me, sql), wanted, "{sql}");
    }
}

/// EXPLAIN says what is done, since each step writes its own line while it runs.
#[test]
fn explain_tells_which_index_is_used() {
    let db = fresh();
    let mut me = pets(&db);
    run(&mut me, "CREATE VIEW grown AS SELECT * FROM person WHERE age > 3");
    run(&mut me, "CREATE VIEW named AS SELECT id, name FROM grown");
    for (sql, wanted) in [
        ("SELECT * FROM person WHERE id = 1", "Index Scan using person_pkey on person\n  Index Cond: (id = 1)"),
        ("SELECT * FROM person WHERE age = 1", "Seq Scan on person\n  Filter: (age = 1)"),
        (
            "SELECT * FROM person ORDER BY age LIMIT 1",
            "Limit\n  ->  Sort\n        Sort Key: age\n        ->  Seq Scan on person",
        ),
        ("SELECT * FROM person ORDER BY id LIMIT 1", "Limit\n  ->  Index Scan using person_pkey on person"),
        (
            "SELECT 1 FROM person p JOIN pet q ON q.owner = p.id",
            "Nested Loop\n  ->  Seq Scan on person p\n  ->  Index Scan using pet_owner_idx on pet q\n        \
             Index Cond: (q.owner = p.id)",
        ),
        (
            "SELECT 1 FROM person p LEFT JOIN pet q ON q.name = p.name AND p.age + 1 = length(q.kind) AND q.owner < p.id",
            "Hash Left Join\n  Hash Cond: ((q.name = p.name) AND (p.age + 1 = length(q.kind)))\n  \
             Join Filter: (q.owner < p.id)\n  ->  Seq Scan on person p\n  ->  Seq Scan on pet q",
        ),
        (
            "SELECT 1 FROM person p JOIN pet q ON q.owner < p.id",
            "Nested Loop\n  Join Filter: (q.owner < p.id)\n  ->  Seq Scan on person p\n  ->  Seq Scan on pet q",
        ),
        // The side of a RIGHT JOIN that stays is read first, so that an index helps with the other one.
        (
            "SELECT 1 FROM person p RIGHT JOIN pet q ON q.owner = p.id",
            "Nested Loop Left Join\n  ->  Seq Scan on pet q\n  ->  Index Scan using person_pkey on person p\n        \
             Index Cond: (q.owner = p.id)",
        ),
        (
            "SELECT 1 FROM person FULL JOIN pet USING (name) WHERE name > 'a'",
            "Hash Full Join\n  Hash Cond: (person.name = pet.name)\n  Filter: (name > 'a')\n  \
             ->  Seq Scan on person\n  ->  Seq Scan on pet",
        ),
        // Joins on the side that can be missing are made first, or for each row if an index finds what it asks for.
        (
            "SELECT 1 FROM pet LEFT JOIN (person p JOIN person q USING (age)) ON p.name = kind",
            "Hash Left Join\n  Hash Cond: (p.name = kind)\n  ->  Seq Scan on pet\n  ->  Hash Join\n        \
             Hash Cond: (p.age = q.age)\n        ->  Seq Scan on person p\n        ->  Seq Scan on person q",
        ),
        (
            "SELECT 1 FROM pet LEFT JOIN (person p JOIN person q USING (age)) ON p.id = owner AND q.id = 1 WHERE owner = 0",
            "Nested Loop Left Join\n  ->  Index Scan using pet_owner_idx on pet\n        Index Cond: (owner = 0)\n  \
             ->  Nested Loop\n        ->  Index Scan using person_pkey on person p\n              Index Cond: (p.id = owner)\n        \
             ->  Index Scan using person_pkey on person q\n              Index Cond: (q.id = 1)\n              Filter: (p.age = q.age)",
        ),
        // A condition about a query in FROM or a view goes into it.
        (
            "SELECT * FROM (SELECT name, id AS own FROM person WHERE age > 3) AS x WHERE own = 1 AND name > 'a'",
            "Subquery Scan on x\n  ->  Index Scan using person_pkey on person\n        Index Cond: (own = 1)\n        \
             Filter: ((age > 3) AND (name > 'a'))",
        ),
        (
            "SELECT 1 FROM pet LEFT JOIN named ON named.id = owner",
            "Nested Loop Left Join\n  ->  Seq Scan on pet\n  ->  Subquery Scan on named\n        \
             ->  Subquery Scan on grown\n              ->  Index Scan using person_pkey on person\n                    \
             Index Cond: (named.id = owner)\n                    Filter: (age > 3)",
        ),
        (
            "SELECT * FROM (SELECT id FROM person UNION SELECT owner FROM pet) AS x WHERE id = 1",
            "Subquery Scan on x\n  ->  Unique\n        Filter: (id = 1)\n        ->  Append\n              \
             ->  Seq Scan on person\n              ->  Seq Scan on pet",
        ),
        // Behind LATERAL, each row on the left has rows of its own.
        (
            "SELECT 1 FROM person p LEFT JOIN LATERAL (SELECT 1 FROM pet WHERE owner = p.id LIMIT 1) q ON true",
            "Nested Loop Left Join\n  ->  Seq Scan on person p\n  ->  Subquery Scan on q\n        ->  Limit\n              \
             ->  Index Scan using pet_owner_idx on pet\n                    Index Cond: (owner = p.id)",
        ),
        (
            "SELECT DISTINCT ON (owner) name FROM pet ORDER BY owner, name DESC LIMIT 1",
            "Limit\n  ->  Unique\n        ->  Sort\n              Sort Key: owner, name DESC\n              \
             ->  Seq Scan on pet",
        ),
        (
            "DELETE FROM person WHERE id = 1 AND age > 3",
            "Delete on person\n  ->  Index Scan using person_pkey on person\n        Index Cond: (id = 1)\n        \
             Filter: (age > 3)",
        ),
    ] {
        assert_eq!(rows(&mut me, &format!("EXPLAIN {sql}")), wanted, "{sql}");
    }
    assert_eq!(rows(&mut me, "SELECT count(*) FROM person"), "4");
}

/// The engine decides whether a range is worth an index, so this needs enough rows.
#[test]
fn conditions_are_met_through_an_index() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE event (id int PRIMARY KEY, tenant int, at int)");
    run(&mut me, "CREATE INDEX by_at ON event (tenant, at)");
    run(&mut me, "INSERT INTO event SELECT n, n % 10, n * 7 % 5003 FROM generate_series(1, 5000) AS n");
    for (sql, plan, found) in [
        (
            "SELECT id FROM event WHERE id > 4998",
            "Index Scan using event_pkey on event\n  Index Cond: (id > 4998)",
            "4999\n5000",
        ),
        (
            "SELECT id, at FROM event WHERE at <= 60 AND tenant = 3 AND id % 2 = 1",
            "Index Scan using by_at on event\n  Index Cond: ((tenant = 3) AND (at <= 60))\n  Filter: (id % 2 = 1)",
            "3|21\n723|58\n1433|25\n2863|29\n4293|33",
        ),
        (
            "SELECT id FROM event WHERE id > 10 AND tenant IS NULL",
            "Index Scan using by_at on event\n  Index Cond: (tenant IS NULL)\n  Filter: (id > 10)",
            "",
        ),
        (
            "SELECT count(*) FROM event WHERE id < 4000",
            "Aggregate\n  ->  Seq Scan on event\n        Filter: (id < 4000)",
            "3999",
        ),
        (
            "SELECT at FROM event WHERE tenant = 3 ORDER BY at DESC LIMIT 2",
            "Limit\n  ->  Index Scan Backward using by_at on event\n        Index Cond: (tenant = 3)",
            "4999\n4995",
        ),
        (
            "SELECT id FROM event WHERE id IN (7, 4, 9, 7) AND tenant IN (4, 9) AND id % 2 = 1",
            "Index Scan using event_pkey on event\n  Index Cond: (id IN (7, 4, 9, 7))\n  \
             Filter: ((tenant IN (4, 9)) AND (id % 2 = 1))",
            "9",
        ),
        (
            "SELECT id FROM event WHERE id = ANY ('{7,4,9,7}') AND tenant <> ALL ('{4,7}'::bigint[])",
            "Index Scan using event_pkey on event\n  Index Cond: (id = ANY ('{7,4,9,7}'))\n  \
             Filter: (tenant <> ALL ('{4,7}'::bigint[]))",
            "9",
        ),
        (
            "SELECT id FROM event WHERE id = ANY (ARRAY[7, 4] || ARRAY(SELECT 9)) AND tenant <> (ARRAY[4, 7])[2]",
            "Index Scan using event_pkey on event\n  Index Cond: (id = ANY (ARRAY[7, 4] || ARRAY(SELECT 9)))\n  \
             Filter: (tenant <> (ARRAY[4, 7])[2])\n  InitPlan 1\n    ->  Result",
            "4\n9",
        ),
        (
            "SELECT id FROM event WHERE tenant = 3 AND at < 30 OR id = 1433 OR id = 9",
            "Index Scan using by_at, event_pkey on event\n  \
             Index Cond: (tenant = 3 AND at < 30 OR id = 1433 OR id = 9)",
            "3\n9\n1433\n2863",
        ),
        (
            "SELECT count(*) FROM event WHERE tenant IN (4, 5) OR id = 7",
            "Aggregate\n  ->  Seq Scan on event\n        Filter: (tenant IN (4, 5) OR id = 7)",
            "1001",
        ),
        (
            "SELECT id FROM event WHERE at IN (1, 28) AND id < 4000 AND tenant = 4 ORDER BY id DESC LIMIT 1",
            "Limit\n  ->  Sort\n        Sort Key: id DESC\n        ->  Index Scan using by_at on event\n              \
             Index Cond: ((tenant = 4) AND (at IN (1, 28)))\n              Filter: (id < 4000)",
            "4",
        ),
        (
            "SELECT min(id), max(id) FROM event WHERE tenant = 3",
            "Aggregate\n  ->  Index Scan using event_pkey on event\n        Filter: (tenant = 3)\n  \
             ->  Index Scan Backward using event_pkey on event\n        Filter: (tenant = 3)",
            "3|4993",
        ),
        (
            "SELECT max(at) FROM event WHERE tenant = 3 HAVING max(at) > 1",
            "Aggregate\n  Filter: (max(at) > 1)\n  ->  Index Scan Backward using by_at on event\n        \
             Index Cond: (tenant = 3)",
            "4999",
        ),
        (
            "SELECT max(id), count(*) FROM event WHERE id > 4998",
            "Aggregate\n  ->  Index Scan using event_pkey on event\n        Index Cond: (id > 4998)",
            "5000|2",
        ),
        (
            "UPDATE event SET tenant = 11 WHERE id BETWEEN 5 AND 6 RETURNING id",
            "Update on event\n  ->  Index Scan using event_pkey on event\n        Index Cond: (id BETWEEN 5 AND 6)",
            "5\n6",
        ),
    ] {
        assert_eq!(rows(&mut me, &format!("EXPLAIN {sql}")), plan, "{sql}");
        assert_eq!(rows(&mut me, sql), found, "{sql}");
    }
}

/// A subquery is run before the rows around it are read, so what it finds can lead to them through an index.
#[test]
fn a_subquery_is_run_once_and_first() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE event (id int PRIMARY KEY, tenant int)");
    run(&mut me, "INSERT INTO event SELECT n, n % 10 FROM generate_series(1, 5000) AS n");
    for (sql, plan, found) in [
        (
            "SELECT * FROM event WHERE id = (SELECT max(id) - 1 FROM event)",
            "Index Scan using event_pkey on event\n  Index Cond: (id = (SELECT max(id) - 1 FROM event))\n  \
             InitPlan 1\n    ->  Aggregate\n          ->  Index Scan Backward using event_pkey on event",
            "4999|9",
        ),
        (
            "DELETE FROM event WHERE id IN (SELECT id FROM event WHERE tenant = 3 ORDER BY id LIMIT 2) RETURNING id",
            "Delete on event\n  ->  Index Scan using event_pkey on event\n        \
             Index Cond: (id IN (SELECT id FROM event WHERE tenant = 3 ORDER BY id LIMIT 2))\n  InitPlan 1\n    \
             ->  Limit\n          ->  Index Scan using event_pkey on event\n                Filter: (tenant = 3)",
            "3\n13",
        ),
        (
            "SELECT count(*) FROM event WHERE id NOT IN (SELECT id FROM event WHERE tenant < 9)",
            "Aggregate\n  ->  Seq Scan on event\n        \
             Filter: (id NOT IN (SELECT id FROM event WHERE tenant < 9))\n  InitPlan 1\n    ->  Seq Scan on event\n          \
             Filter: (tenant < 9)",
            "500",
        ),
        (
            "SELECT id FROM event WHERE id IN (SELECT tenant FROM event WHERE id = 0)",
            "Result\n  One-Time Filter: false\n  InitPlan 1\n    ->  Index Scan using event_pkey on event\n          \
             Index Cond: (id = 0)",
            "",
        ),
        (
            "SELECT EXISTS (SELECT 1 FROM event WHERE id = 7), (SELECT (SELECT 1))",
            "Result\n  InitPlan 1\n    ->  Index Scan using event_pkey on event\n          Index Cond: (id = 7)\n  \
             InitPlan 2\n    ->  Result\n  InitPlan 3\n    ->  Result",
            "t|1",
        ),
    ] {
        assert_eq!(rows(&mut me, &format!("EXPLAIN {sql}")), plan, "{sql}");
        assert_eq!(rows(&mut me, sql), found, "{sql}");
    }
    // To look up a value takes copies of it, so long ones are only compared.
    run(&mut me, "CREATE TABLE note (t text PRIMARY KEY)");
    run(&mut me, "INSERT INTO note SELECT repeat('x', 400000) || n FROM generate_series(1, 4) AS n");
    for (count, way) in [(2, "Index Scan"), (3, "Seq Scan")] {
        let sql = format!("SELECT right(t, 1) FROM note WHERE t IN (SELECT t FROM note ORDER BY t LIMIT {count})");
        assert!(rows(&mut me, &format!("EXPLAIN {sql}")).starts_with(way), "{sql}");
        assert_eq!(rows(&mut me, &sql).lines().count(), count, "{sql}");
    }
}

/// One that uses a column of the statement around it is asked for each row. It looks its rows up like a join.
#[test]
fn a_subquery_can_depend_on_the_row() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE event (id int PRIMARY KEY, tenant int)");
    run(&mut me, "INSERT INTO event SELECT n, n % 10 FROM generate_series(1, 5000) AS n");
    for (sql, plan, found) in [
        (
            "SELECT id, (SELECT count(*) FROM event o WHERE o.tenant = e.tenant AND o.id < e.id) FROM event e WHERE id = 25",
            "Index Scan using event_pkey on event e\n  Index Cond: (id = 25)\n  SubPlan 1\n    ->  Aggregate\n          \
             ->  Index Scan using event_pkey on event o\n                Index Cond: (o.id < e.id)\n                \
             Filter: (o.tenant = e.tenant)",
            "25|2",
        ),
        (
            "SELECT count(*) FROM event e WHERE EXISTS (SELECT 1 FROM event o WHERE o.id = e.id + 4000)",
            "Aggregate\n  ->  Seq Scan on event e\n        \
             Filter: (EXISTS (SELECT 1 FROM event AS o WHERE o.id = e.id + 4000))\n  SubPlan 1\n    \
             ->  Seq Scan on event o\n          Hash Cond: (o.id = e.id + 4000)",
            "1000",
        ),
        (
            "SELECT f.id FROM event e JOIN event f ON f.id = (SELECT e.id + 1) WHERE e.id < 3 AND f.id >= ALL (SELECT 3)",
            "Nested Loop\n  ->  Index Scan using event_pkey on event e\n        Index Cond: (e.id < 3)\n  \
             ->  Index Scan using event_pkey on event f\n        Index Cond: (f.id = (SELECT e.id + 1))\n        \
             Filter: (f.id >= ALL (SELECT 3))\n  SubPlan 1\n    ->  Result\n  InitPlan 2\n    ->  Result",
            "3",
        ),
        (
            "INSERT INTO event SELECT 0, 5 WHERE false RETURNING (SELECT count(*) FROM event o WHERE o.id < event.id)",
            "Insert on event\n  ->  Result\n        One-Time Filter: false\n  SubPlan 1 (never executed)",
            "",
        ),
    ] {
        assert_eq!(rows(&mut me, &format!("EXPLAIN {sql}")), plan, "{sql}");
        assert_eq!(rows(&mut me, sql), found, "{sql}");
    }
    // To go through all rows for each row would be far more pairs than a statement may look at.
    let (a, b) = ("generate_series(1, 100000) a", "generate_series(1, 100000) b");
    assert_eq!(
        rows(&mut me, &format!("SELECT count(*) FROM {a} WHERE EXISTS (SELECT FROM {b} WHERE b = a + 1)")),
        "99999"
    );
    let refused = "54000 joins can't look at more than 1000000000 pairs of rows in LemmaDB";
    let sql = format!("SELECT (SELECT count(*) FROM {a}, {b} WHERE a < b + n) FROM generate_series(1, 2) n");
    assert_eq!(error(&mut me, &sql), refused);
}

/// Nothing runs before somebody needs its rows, and a recursion makes one round after the other.
#[test]
fn a_with_makes_the_rows_that_are_needed() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE part (id int PRIMARY KEY, whole int); CREATE INDEX part_of ON part (whole)");
    run(&mut me, "INSERT INTO part SELECT n, n / 2 FROM generate_series(1, 5000) AS n");
    let count = "WITH RECURSIVE x AS (SELECT 1 AS n UNION ALL SELECT n + 1 FROM x)";
    for (sql, plan, found) in [
        (
            "WITH RECURSIVE tree AS (SELECT id FROM part WHERE id = 7 \
             UNION ALL SELECT p.id FROM part p JOIN tree ON p.whole = tree.id) SELECT count(*), max(id) FROM tree",
            "Aggregate\n  ->  CTE Scan on tree\n  CTE tree\n    ->  Recursive Union\n          \
             ->  Index Scan using part_pkey on part\n                Index Cond: (id = 7)\n          \
             ->  Nested Loop\n                ->  WorkTable Scan on tree\n                \
             ->  Index Scan using part_of on part p\n                      Index Cond: (p.whole = tree.id)",
            "1023|4095",
        ),
        (
            "WITH wrong AS (SELECT 1 / 0), few AS (SELECT id FROM part LIMIT 2) SELECT a.id FROM few a JOIN few b ON a.id < b.id",
            "Nested Loop\n  Join Filter: (a.id < b.id)\n  ->  CTE Scan on few a\n  ->  CTE Scan on few b\n  \
             CTE few\n    ->  Limit\n          ->  Seq Scan on part",
            "1",
        ),
        (
            &format!("{count} SELECT n FROM x LIMIT 3"),
            "Limit\n  ->  CTE Scan on x\n  CTE x\n    ->  Recursive Union\n          ->  Result\n          \
             ->  WorkTable Scan on x",
            "1\n2\n3",
        ),
        (
            &format!("{count} SELECT EXISTS (SELECT FROM x WHERE n = 100)"),
            "Result\n  CTE x\n    ->  Recursive Union\n          ->  Result\n          ->  WorkTable Scan on x\n  \
             InitPlan 2\n    ->  CTE Scan on x\n          Filter: (n = 100)",
            "t",
        ),
    ] {
        assert_eq!(rows(&mut me, &format!("EXPLAIN {sql}")), plan, "{sql}");
        assert_eq!(rows(&mut me, sql), found, "{sql}");
    }
    run(&mut me, "SET statement_timeout = '50ms'");
    let late = "57014 canceling statement due to statement timeout";
    assert_eq!(error(&mut me, &format!("{count} SELECT count(*) FROM x")), late);
}

/// Each of its queries can use an index, and equal rows are looked for once.
#[test]
fn a_union_runs_its_queries_one_after_the_other() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE event (id int PRIMARY KEY, tenant int)");
    run(&mut me, "INSERT INTO event SELECT n, n % 10 FROM generate_series(1, 5000) AS n");
    let sql = "SELECT id FROM event WHERE id = 7 UNION SELECT tenant FROM event WHERE id < 30 UNION ALL SELECT 1 \
               ORDER BY 1 DESC LIMIT 3";
    let plan = "Limit\n  ->  Sort\n        Sort Key: 1 DESC\n        ->  Append\n              ->  Unique\n                    \
                ->  Append\n                          ->  Index Scan using event_pkey on event\n                                \
                Index Cond: (id = 7)\n                          ->  Index Scan using event_pkey on event\n                                \
                Index Cond: (id < 30)\n              ->  Result";
    assert_eq!(rows(&mut me, &format!("EXPLAIN {sql}")), plan);
    assert_eq!(rows(&mut me, sql), "9\n8\n7");
    let sql = "SELECT id FROM event WHERE id < 5 EXCEPT ALL SELECT 2 INTERSECT SELECT tenant FROM event WHERE id = 2";
    let plan = "HashSetOp Except All\n  ->  Index Scan using event_pkey on event\n        Index Cond: (id < 5)\n  \
                ->  HashSetOp Intersect\n        ->  Result\n        ->  Index Scan using event_pkey on event\n              \
                Index Cond: (id = 2)";
    assert_eq!(rows(&mut me, &format!("EXPLAIN {sql}")), plan);
    assert_eq!(rows(&mut me, sql), "1\n3\n4");
    // It ends with a first query that has no rows, but the plan shows all of them.
    let (sql, plan) = (sql.replace("< 5", "< 0"), plan.replace("< 5", "< 0"));
    assert_eq!(rows(&mut me, &format!("EXPLAIN {sql}")), plan);
    assert_eq!(rows(&mut me, &sql), "");
    let many = vec!["SELECT 1"; 5000].join(" UNION ALL ");
    assert_eq!(rows(&mut me, &format!("SELECT count(*) FROM ({many}) AS x")), "5000");
    let six = "SELECT FROM generate_series(1, 6000000)";
    let refused = "54000 a query can't make more than 10000000 rows at once in LemmaDB";
    assert_eq!(error(&mut me, &format!("SELECT count(*) FROM ({six} UNION ALL {six}) AS x")), refused);
}

/// It helps a join if it begins with columns that have equations, and if these leave few rows for each on the left.
#[test]
fn a_join_uses_an_index_that_begins_with_its_columns() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE line (tenant int, number int, place int, PRIMARY KEY (tenant, number, place))");
    run(&mut me, "INSERT INTO line SELECT n % 2, n / 10, n % 10 FROM generate_series(0, 9999) AS n");
    for (sql, plan, found) in [
        (
            "SELECT count(*), sum(b.place) FROM line a JOIN line b ON a.tenant = b.tenant AND b.number = a.number \
             AND b.place > a.place WHERE a.place = 3 AND a.number < 100",
            "Aggregate\n  ->  Nested Loop\n        ->  Seq Scan on line a\n              \
             Filter: ((a.place = 3) AND (a.number < 100))\n        ->  Index Scan using line_pkey on line b\n              \
             Index Cond: ((a.tenant = b.tenant) AND (b.number = a.number))\n              Filter: (b.place > a.place)",
            "300|2100",
        ),
        (
            "SELECT count(*), sum(b.place) FROM line a JOIN line b ON a.tenant = b.tenant AND b.place = a.place + 2 \
             WHERE a.number = 7",
            "Aggregate\n  ->  Hash Join\n        Hash Cond: ((a.tenant = b.tenant) AND (b.place = a.place + 2))\n        \
             ->  Seq Scan on line a\n              Filter: (a.number = 7)\n        ->  Seq Scan on line b",
            "8000|44000",
        ),
        // Nothing reads the other side if there is nothing to join, but the plan shows it.
        (
            "SELECT b.place FROM line a JOIN line b ON b.place = a.place + 2 WHERE a.number = 1000",
            "Hash Join\n  Hash Cond: (b.place = a.place + 2)\n  ->  Seq Scan on line a\n        \
             Filter: (a.number = 1000)\n  ->  Seq Scan on line b",
            "",
        ),
    ] {
        assert_eq!(rows(&mut me, &format!("EXPLAIN {sql}")), plan, "{sql}");
        assert_eq!(rows(&mut me, sql), found, "{sql}");
    }
}

// ---- One transaction

#[test]
fn a_transaction_happens_as_a_whole_or_not_at_all() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE t (a int PRIMARY KEY)");
    // Without a BEGIN, the statements of one text are one transaction.
    assert!(error(&mut me, "INSERT INTO t VALUES (1); INSERT INTO t VALUES (1)").starts_with("23505"));
    assert_eq!(rows(&mut me, "SELECT * FROM t"), "");
    run(&mut me, "INSERT INTO t VALUES (1); COMMIT; INSERT INTO t VALUES (2)");
    assert!(error(&mut me, "INSERT INTO t VALUES (3); BEGIN; INSERT INTO t VALUES (1)").starts_with("23505"));
    assert_eq!(me.status(), Status::Failed);
    let ended = "25P02 current transaction is aborted, commands ignored until end of transaction block";
    assert_eq!(error(&mut me, "SELECT 1"), ended);
    // COMMIT says what really happened.
    assert_eq!(run(&mut me, "COMMIT"), "ROLLBACK");
    assert_eq!(rows(&mut me, "SELECT * FROM t"), "1\n2");
    run(&mut me, "BEGIN; DELETE FROM t");
    drop(me);
    assert_eq!(rows(&mut db.connect(), "SELECT * FROM t"), "1\n2");
}

#[test]
fn only_a_query_of_the_catalog_can_fail_and_leave_the_transaction_open() {
    let mut me = Database::memory().connect();
    run(&mut me, "CREATE TABLE t (a int)");
    let mut status = |sql: &str| {
        run(&mut me, "BEGIN; INSERT INTO t VALUES (1)");
        assert!(me.run(sql).is_err(), "{sql}");
        let status = me.status();
        run(&mut me, "ROLLBACK");
        status
    };
    for sql in [
        "SELECT tablename FROM pg_catalog.pg_stats",
        "/* names */ select 'into; ', c.tablename FROM t JOIN PG_CATALOG.pg_stats c ON true; ;",
        "SELECT count(*) FROM information_schema.user_mappings WHERE foreign_server_name = 'into'",
        "SELECT 1 FROM (SELECT tablename FROM pg_stats) AS c",
        "SELECT tablename FROM \"pg_catalog\".\"pg_stats\"",
        "SELECT pg_catalog.pg_stat_get_numscans(1)",
        "SELECT relname FROM pg_class TABLESAMPLE SYSTEM (10)",
    ] {
        assert_eq!(status(sql), Status::Open, "{sql}");
    }
    for sql in [
        "SELECT nothing FROM pg_class",
        "SELECT * FROM pg_nothing",
        "SELECT * FROM other.t",
        "SELECT 'x FROM pg_catalog.pg_class', * FROM other.t",
        "SELECT relname, FROM pg_catalog.pg_class",
        "SELECT relname INTO names FROM pg_catalog.pg_class",
        "SELECT tablename FROM pg_catalog.pg_stats; INSERT INTO t VALUES (2)",
        "INSERT INTO t VALUES (2); SELECT tablename FROM pg_catalog.pg_stats",
        "INSERT INTO t SELECT 1 FROM pg_catalog.pg_stats",
        "WITH gone AS (DELETE FROM t) SELECT tablename FROM pg_catalog.pg_stats",
    ] {
        assert_eq!(status(sql), Status::Failed, "{sql}");
    }
    // Without a BEGIN there is nothing to keep, and one that has failed stays as it is.
    assert!(me.run("SELECT tablename FROM pg_catalog.pg_stats").is_err());
    assert_eq!(me.status(), Status::Idle);
    assert!(me.run("BEGIN; SELECT 1 / 0").is_err());
    assert!(me.run("SELECT tablename FROM pg_catalog.pg_stats").is_err());
    assert_eq!(me.status(), Status::Failed);
}

#[test]
fn a_misplaced_begin_or_commit_only_warns() {
    let mut me = Database::memory().connect();
    let mut warning = |sql: &str| {
        let answer = me.run(sql).unwrap().pop().unwrap();
        (answer.tag, answer.notices.first().map(|notice| (notice.severity(), shown(notice))))
    };
    let none = Some(("WARNING", "25P01 there is no transaction in progress".to_string()));
    assert_eq!(warning("COMMIT"), ("COMMIT".to_string(), none.clone()));
    assert_eq!(warning("ROLLBACK"), ("ROLLBACK".to_string(), none));
    assert_eq!(warning("BEGIN"), ("BEGIN".to_string(), None));
    let twice = "25001 there is already a transaction in progress".to_string();
    assert_eq!(warning("BEGIN"), ("BEGIN".to_string(), Some(("WARNING", twice))));
}

/// What there is to say about a text as a whole comes with its first answer.
#[test]
fn a_name_that_loses_its_end_gets_a_notice() {
    let mut me = Database::memory().connect();
    let answers = me.run(&format!("SELECT 1; SELECT 2 AS {}", "n".repeat(64))).unwrap();
    assert_eq!((answers[0].notices[0].code, answers[1].notices.len()), ("42622", 0));
}

#[test]
fn a_query_settles_the_isolation_level() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "BEGIN; SET TRANSACTION ISOLATION LEVEL REPEATABLE READ; SELECT 1");
    let late = "25001 SET TRANSACTION ISOLATION LEVEL must be called before any query";
    assert_eq!(error(&mut me, "SET TRANSACTION ISOLATION LEVEL READ COMMITTED"), late);
    // One that only reads has no transaction in the engine.
    run(&mut me, "ROLLBACK; BEGIN; SELECT 1");
    assert_eq!(error(&mut me, "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ"), late);
    run(&mut me, "ROLLBACK; BEGIN; CREATE TABLE t (id int)");
    assert_eq!(error(&mut me, "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ"), late);
    run(&mut me, "ROLLBACK; BEGIN; SET TRANSACTION ISOLATION LEVEL REPEATABLE READ; COMMIT");
}

// ---- Several transactions

/// Two accounts with 100 each
fn accounts(db: &Database) -> (Connection, Connection) {
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE account (id int PRIMARY KEY, balance int NOT NULL)");
    run(&mut me, "INSERT INTO account VALUES (1, 100), (2, 100)");
    (me, db.connect())
}

const BALANCES: &str = "SELECT balance FROM account ORDER BY id";

#[test]
fn an_isolation_level_decides_what_a_transaction_sees() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    for (level, after) in [("READ COMMITTED", "50\n100"), ("REPEATABLE READ", "100\n100")] {
        run(&mut me, "UPDATE account SET balance = 100");
        run(&mut me, &format!("BEGIN ISOLATION LEVEL {level}"));
        assert_eq!(rows(&mut me, BALANCES), "100\n100");
        run(&mut other, "BEGIN; UPDATE account SET balance = 50 WHERE id = 1");
        assert_eq!(rows(&mut me, BALANCES), "100\n100", "{level} never shows what isn't committed");
        run(&mut other, "COMMIT");
        assert_eq!(rows(&mut me, BALANCES), after, "{level}");
        run(&mut me, "COMMIT");
        assert_eq!(rows(&mut me, BALANCES), "50\n100");
    }
}

/// Under READ COMMITTED the second UPDATE waits, and then works with the new balance. Nothing is lost.
#[test]
fn two_payments_from_one_account_both_count() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    run(&mut me, "BEGIN; UPDATE account SET balance = balance - 30 WHERE id = 1");
    let pay = "UPDATE account SET balance = balance - 80 WHERE id = 1 AND balance >= 80";
    // After the wait only 70 are left, so the condition doesn't hold any more.
    assert_eq!(waits(&mut other, pay, || drop(run(&mut me, "COMMIT"))), Ok("UPDATE 0".to_string()));
    run(&mut me, "BEGIN; UPDATE account SET balance = balance - 30 WHERE id = 1");
    let pay = "UPDATE account SET balance = balance - 40 WHERE id = 1 AND balance >= 40";
    assert_eq!(waits(&mut other, pay, || drop(run(&mut me, "COMMIT"))), Ok("UPDATE 1".to_string()));
    assert_eq!(rows(&mut me, BALANCES), "0\n100");
    run(&mut me, "BEGIN; DELETE FROM account WHERE id = 1");
    let pay = "UPDATE account SET balance = 1";
    assert_eq!(waits(&mut other, pay, || drop(run(&mut me, "COMMIT"))), Ok("UPDATE 1".to_string()));
}

/// The subquery was asked before the statement began to write. For the new row it can give the same answer again, but
/// not one for another value, since what it would see now isn't what the statement began with.
#[test]
fn a_subquery_keeps_to_what_the_statement_began_with() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    run(&mut me, "CREATE TABLE fee (id int, amount int); INSERT INTO fee VALUES (1, 5), (2, 7)");
    let conflict = Err("40001 could not serialize access due to concurrent update".to_string());
    for (key, wanted, after) in [("id", Ok("UPDATE 2".to_string()), "45\n93"), ("balance / 50", conflict, "50\n100")] {
        run(&mut me, "UPDATE account SET balance = 100");
        run(&mut me, "BEGIN; UPDATE fee SET amount = 9 - amount; UPDATE account SET balance = 50 WHERE id = 1");
        let pay =
            format!("UPDATE account a SET balance = balance - (SELECT sum(amount) FROM fee WHERE fee.id = a.{key})");
        assert_eq!(waits(&mut other, &pay, || drop(run(&mut me, "COMMIT"))), wanted, "{key}");
        assert_eq!(rows(&mut me, BALANCES), after, "{key}");
    }
}

/// Under REPEATABLE READ the second one can't have seen the first, so it has to begin again.
#[test]
fn a_lost_update_is_refused_under_repeatable_read() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    run(&mut other, "BEGIN ISOLATION LEVEL REPEATABLE READ");
    assert_eq!(rows(&mut other, BALANCES), "100\n100");
    run(&mut me, "BEGIN; UPDATE account SET balance = 70 WHERE id = 1");
    let update = "UPDATE account SET balance = 60 WHERE id = 1";
    let conflict = Err("40001 could not serialize access due to concurrent update".to_string());
    assert_eq!(waits(&mut other, update, || drop(run(&mut me, "COMMIT"))), conflict);
    assert_eq!(run(&mut other, "ROLLBACK"), "ROLLBACK");
    // If the first one gives up, the second one can go on.
    run(&mut other, "BEGIN ISOLATION LEVEL REPEATABLE READ");
    run(&mut me, "BEGIN; UPDATE account SET balance = 0 WHERE id = 1");
    assert_eq!(waits(&mut other, update, || drop(run(&mut me, "ROLLBACK"))), Ok("UPDATE 1".to_string()));
    run(&mut other, "COMMIT");
    assert_eq!(rows(&mut me, BALANCES), "60\n100");
}

/// ON CONFLICT is about the rows that are there now, and a snapshot can only update those that it has.
#[test]
fn on_conflict_does_not_reach_beyond_its_snapshot() {
    let db = fresh();
    let (mut me, mut other) = (db.connect(), db.connect());
    run(&mut me, "CREATE TABLE t (id int PRIMARY KEY, a text UNIQUE); INSERT INTO t VALUES (1, 'x'), (2, 'y')");
    let mut after = |change: &str, insert: &str| {
        run(&mut me, "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT * FROM t");
        run(&mut other, change);
        let result = me.run(insert).map(|answers| answers[0].tag.clone()).map_err(|error| shown(&error));
        run(&mut me, "ROLLBACK");
        result
    };
    let conflict = Err("40001 could not serialize access due to concurrent update".to_string());
    let gone = after("DELETE FROM t WHERE id = 2", "INSERT INTO t VALUES (2, 'z') ON CONFLICT (id) DO NOTHING");
    assert_eq!(gone, Ok("INSERT 0 1".to_string()));
    let new = after("INSERT INTO t VALUES (3, 'z')", "INSERT INTO t VALUES (3, 'q') ON CONFLICT (id) DO NOTHING");
    assert_eq!(new, conflict);
    let changed = after("UPDATE t SET a = 'w' WHERE id = 1", "INSERT INTO t VALUES (1) ON CONFLICT (id) DO NOTHING");
    assert_eq!(changed, conflict);
    // PostgreSQL refuses this too, since the row was written anew. Here it counts as the one of the snapshot.
    let same = after("UPDATE t SET a = a WHERE id = 1", "INSERT INTO t VALUES (1) ON CONFLICT (id) DO NOTHING");
    assert_eq!(same, Ok("INSERT 0 0".to_string()));
    // The snapshot still has the row that is gone, beside the new one with its key.
    let update = "INSERT INTO t VALUES (3) ON CONFLICT (id) DO UPDATE SET a = 'n' WHERE t.a = 'm'";
    let two = after("DELETE FROM t WHERE id = 3", &format!("INSERT INTO t VALUES (3, 'm'); {update}"));
    assert_eq!(two, conflict);
}

/// A snapshot still has a row that somebody else has deleted since, beside the transaction's own new row with its key.
/// These two are one group, though other columns depend on the key.
#[test]
fn two_rows_with_one_key_are_one_group() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    run(&mut me, "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT * FROM account");
    run(&mut other, "DELETE FROM account WHERE id = 1");
    run(&mut me, "INSERT INTO account (id, balance) VALUES (1, 7)");
    let groups = "SELECT id, count(*), sum(balance) FROM account GROUP BY id ORDER BY id";
    assert_eq!(rows(&mut me, groups), "1|2|107\n2|1|100");
}

/// Each checks that both accounts together have enough, and takes from another one. REPEATABLE READ allows
/// that in PostgreSQL too. The serializable test below runs the same schedule.
#[test]
fn write_skew_is_possible_under_repeatable_read() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    for (session, id) in [(&mut me, 1), (&mut other, 2)] {
        run(session, "BEGIN ISOLATION LEVEL REPEATABLE READ");
        assert_eq!(rows(session, "SELECT sum(balance) FROM account"), "200");
        run(session, &format!("UPDATE account SET balance = balance - 150 WHERE id = {id}"));
    }
    run(&mut me, "COMMIT");
    run(&mut other, "COMMIT");
    assert_eq!(rows(&mut me, BALANCES), "-50\n-50");
}

/// What sql.md says in place of a foreign key: whoever adds a person first writes the city's row, and whoever deletes
/// the city looks for people afterwards.
#[test]
fn a_person_keeps_the_city() {
    let db = fresh();
    let (mut me, mut other) = (db.connect(), db.connect());
    run(&mut me, "CREATE TABLE city (id int PRIMARY KEY); CREATE TABLE person (city int)");
    let add = "UPDATE city SET id = id WHERE id = 1";
    let people = "SELECT count(*) FROM person WHERE city = 1";
    let late = |what: &str| Err(format!("40001 could not serialize access due to concurrent {what}"));
    for (level, delete, update) in [
        ("READ COMMITTED", Ok("DELETE 1".to_string()), Ok("UPDATE 0".to_string())),
        ("REPEATABLE READ", late("update"), late("delete")),
    ] {
        run(&mut me, "INSERT INTO city VALUES (1)");
        let begin = format!("BEGIN ISOLATION LEVEL {level}; {people}");
        assert_eq!([rows(&mut me, &begin), rows(&mut other, &begin)], ["0", "0"]);
        assert_eq!(run(&mut me, add), "UPDATE 1");
        run(&mut me, "INSERT INTO person VALUES (1)");
        let done = waits(&mut other, "DELETE FROM city WHERE id = 1", || {
            run(&mut me, "COMMIT");
        });
        assert_eq!(done, delete, "{level}");
        if done.is_ok() {
            assert_eq!(rows(&mut other, people), "1");
        }
        run(&mut other, "ROLLBACK");
        // The other one comes first.
        run(&mut me, "DELETE FROM person");
        assert_eq!([rows(&mut me, &begin), rows(&mut other, &begin)], ["0", "0"]);
        run(&mut other, "DELETE FROM city WHERE id = 1");
        assert_eq!(rows(&mut other, people), "0");
        let done = waits(&mut me, add, || {
            run(&mut other, "COMMIT");
        });
        assert_eq!(done, update, "{level}");
        run(&mut me, "ROLLBACK");
    }
}

#[test]
fn of_two_that_wait_for_each_other_one_is_turned_away() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    run(&mut me, "BEGIN; UPDATE account SET balance = 1 WHERE id = 1");
    run(&mut other, "BEGIN; UPDATE account SET balance = 2 WHERE id = 2");
    let crossing = "UPDATE account SET balance = 2 WHERE id = 1";
    let done = waits(&mut other, crossing, || {
        assert_eq!(error(&mut me, "UPDATE account SET balance = 1 WHERE id = 2"), "40P01 deadlock detected");
        assert_eq!(me.status(), Status::Failed);
    });
    assert_eq!(done, Ok("UPDATE 1".to_string()));
    run(&mut other, "COMMIT");
    assert_eq!(rows(&mut other, BALANCES), "2\n2");
}

#[test]
fn a_key_waits_for_whoever_may_have_it() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    let insert = "INSERT INTO account VALUES (3, 1)";
    run(&mut me, "BEGIN; INSERT INTO account VALUES (3, 0)");
    let taken = "23505 duplicate key value violates unique constraint \"account_pkey\" Key (id)=(3) already exists.";
    assert_eq!(waits(&mut other, insert, || drop(run(&mut me, "COMMIT"))), Err(taken.to_string()));
    run(&mut me, "BEGIN; DELETE FROM account WHERE id = 3");
    assert_eq!(waits(&mut other, insert, || drop(run(&mut me, "COMMIT"))), Ok("INSERT 0 1".to_string()));
    run(&mut me, "BEGIN; UPDATE account SET balance = 50 WHERE id = 3");
    let add =
        "INSERT INTO account VALUES (3, 5) ON CONFLICT (id) DO UPDATE SET balance = account.balance + excluded.balance";
    assert_eq!(waits(&mut other, add, || drop(run(&mut me, "COMMIT"))), Ok("INSERT 0 1".to_string()));
    assert_eq!(rows(&mut me, BALANCES), "100\n100\n55");
}

#[test]
fn an_index_waits_for_those_who_write() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    run(&mut me, "BEGIN; INSERT INTO account VALUES (3, 100)");
    let index = "CREATE INDEX i ON account (balance)";
    assert_eq!(waits(&mut other, index, || drop(run(&mut me, "COMMIT"))), Ok("CREATE INDEX".to_string()));
    assert_eq!(rows(&mut me, "SELECT id FROM account WHERE balance = 100"), "1\n2\n3");
    // DROP INDEX writes the log anew, and so it waits for everybody who holds something.
    run(&mut me, "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT 1");
    let drop_index = "DROP INDEX i";
    assert_eq!(waits(&mut other, drop_index, || drop(run(&mut me, "COMMIT"))), Ok("DROP INDEX".to_string()));
}

/// An index can't be made for a table that is just being dropped, or the catalog would name it without a table.
#[test]
fn an_index_waits_for_a_drop_of_its_table() {
    let db = fresh();
    let (mut me, mut other) = (db.connect(), db.connect());
    run(&mut me, "CREATE TABLE t (a int)");
    run(&mut me, "BEGIN; DROP TABLE t");
    let gone = Err("42P01 relation \"t\" does not exist".to_string());
    assert_eq!(waits(&mut other, "CREATE INDEX ON t (a)", || drop(run(&mut me, "COMMIT"))), gone);
    run(&mut me, "CREATE TABLE t (a int)");
    run(&mut me, "BEGIN; DROP TABLE t");
    let made = Ok("CREATE INDEX".to_string());
    assert_eq!(waits(&mut other, "CREATE INDEX ON t (a)", || drop(run(&mut me, "ROLLBACK"))), made);
    assert_eq!(rows(&mut me, "SELECT kind, name FROM lemma_schema"), "table|t\nindex|t_a_idx");
}

/// Otherwise the DROP would take along what the other one has written, and half of a transfer could stay.
#[test]
fn a_drop_waits_for_those_who_write() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    run(&mut me, "BEGIN; UPDATE account SET balance = balance - 5 WHERE id = 1");
    let anew = "CREATE TABLE new (id int PRIMARY KEY, balance int NOT NULL); DROP TABLE account; COMMIT";
    let done = waits(&mut other, &format!("BEGIN; {anew}"), || {
        // It was there before the DROP, so it goes on.
        run(&mut me, "UPDATE account SET balance = balance + 5 WHERE id = 2");
        run(&mut me, "COMMIT");
    });
    assert_eq!(done, Ok("COMMIT".to_string()));
    assert_eq!(error(&mut me, BALANCES), "42P01 relation \"account\" does not exist");
    // The reader keeps its table lock until transaction end.
    run(&mut me, "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT * FROM new");
    let done = waits(&mut other, "DROP TABLE new", || drop(run(&mut me, "COMMIT")));
    assert_eq!(done, Ok("DROP TABLE".to_string()));
}

/// It looks for the table by its name again, since the name can belong to a new one by then, or to none.
#[test]
fn a_writer_waits_for_a_drop() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    let make = "CREATE TABLE account (id int PRIMARY KEY, balance int NOT NULL)";
    let insert = "INSERT INTO account VALUES (3, 7)";
    let none = |what: &str| Err(format!("42P01 {what} \"account\" does not exist"));
    for (sql, back, gone) in [
        (insert, "INSERT 0 1", none("relation")),
        ("UPDATE account SET balance = 1 WHERE id = 1", "UPDATE 1", none("relation")),
        ("DELETE FROM account", "DELETE 2", none("relation")),
        ("EXPLAIN DELETE FROM account", "EXPLAIN", none("relation")),
        ("TRUNCATE account", "TRUNCATE TABLE", none("relation")),
        ("DROP TABLE account", "DROP TABLE", none("table")),
        ("DROP TABLE IF EXISTS account", "DROP TABLE", Ok("DROP TABLE".to_string())),
    ] {
        run(&mut me, "BEGIN; DROP TABLE account");
        run(&mut other, "BEGIN");
        assert_eq!(waits(&mut other, sql, || drop(run(&mut me, "ROLLBACK"))), Ok(back.to_string()), "{sql}");
        run(&mut other, "ROLLBACK");
        run(&mut me, "BEGIN; DROP TABLE account");
        assert_eq!(waits(&mut other, sql, || drop(run(&mut me, "COMMIT"))), gone, "{sql}");
        run(&mut me, &format!("{make}; INSERT INTO account VALUES (1, 100), (2, 100)"));
    }
    run(&mut me, &format!("BEGIN; DROP TABLE account; {make}"));
    assert_eq!(waits(&mut other, insert, || drop(run(&mut me, "COMMIT"))), Ok("INSERT 0 1".to_string()));
    assert_eq!(rows(&mut me, BALANCES), "7");
    // A statement is prepared for the table that is there afterwards.
    run(&mut me, "BEGIN; DROP TABLE account; CREATE TABLE account (id text)");
    let kind = work_waits(
        other.cancel_token(),
        || other.prepare("INSERT INTO account VALUES ($1)", &[]).map(|it| it.params[0].name().to_string()),
        || drop(run(&mut me, "COMMIT")),
    );
    assert_eq!(kind, Ok("text".to_string()));
}

/// So its queries read the new table too, and not the one that was there when it came.
#[test]
fn a_writer_waits_before_its_with() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    let anew = "CREATE TABLE account (name text, id int); INSERT INTO account VALUES ('Ada', 7)";
    run(&mut me, &format!("BEGIN; DROP TABLE account; {anew}"));
    let copy = "WITH all_of_it AS (SELECT * FROM account) INSERT INTO account SELECT * FROM all_of_it";
    assert_eq!(waits(&mut other, copy, || drop(run(&mut me, "COMMIT"))), Ok("INSERT 0 1".to_string()));
    assert_eq!(rows(&mut me, "SELECT * FROM account"), "Ada|7\nAda|7");
}

/// Whoever makes a view and whoever takes away what it reads wait for each other. Otherwise nobody could read the view.
#[test]
fn a_view_and_a_drop_of_its_table_wait_for_each_other() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    let make = "CREATE VIEW rich AS SELECT id FROM account WHERE balance > 50";
    let read = "2BP01 cannot drop table account because other objects depend on it view rich depends on table account";
    let used = "0A000 cannot alter type of a column used by a view or rule rule _RETURN on view rich depends on column \
                \"balance\".";
    for (sql, back, gone) in [
        ("DROP TABLE account", "DROP TABLE", Err(read)),
        ("ALTER TABLE account ALTER balance TYPE bigint", "ALTER TABLE", Err(used)),
        ("ALTER TABLE account RENAME id TO number", "ALTER TABLE", Ok("ALTER TABLE")),
        ("TRUNCATE account", "TRUNCATE TABLE", Ok("TRUNCATE TABLE")),
    ] {
        run(&mut me, &format!("BEGIN; {make}"));
        run(&mut other, "BEGIN");
        assert_eq!(waits(&mut other, sql, || drop(run(&mut me, "ROLLBACK"))), Ok(back.to_string()), "{sql}");
        run(&mut other, "ROLLBACK");
        run(&mut me, &format!("BEGIN; {make}"));
        run(&mut other, "BEGIN");
        let gone = gone.map(str::to_string).map_err(str::to_string);
        assert_eq!(waits(&mut other, sql, || drop(run(&mut me, "COMMIT"))), gone, "{sql}");
        run(&mut other, "ROLLBACK");
        run(&mut me, "DROP VIEW rich");
    }
    run(&mut me, "BEGIN; ALTER TABLE account RENAME id TO number");
    let lost = Err("42703 column \"id\" does not exist".to_string());
    assert_eq!(waits(&mut other, make, || drop(run(&mut me, "COMMIT"))), lost);
    run(&mut me, "BEGIN; DROP TABLE account");
    let gone = Err("42P01 relation \"account\" does not exist".to_string());
    assert_eq!(waits(&mut other, make, || drop(run(&mut me, "COMMIT"))), gone);
}

/// Whoever writes down a schema runs the text of each view again.
#[test]
fn the_text_of_a_view_makes_it_again() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE t (a int, b int); CREATE TABLE u (a int, c text)");
    run(&mut me, "INSERT INTO t VALUES (1, 2), (3, 4); INSERT INTO u VALUES (1, 'x'), (5, 'y')");
    for (query, rows_of) in [
        ("SELECT * FROM t WHERE public.t.a = 1", "1|2"),
        ("SELECT public.t.*, public.u.c FROM t LEFT JOIN public.u USING (a) ORDER BY public.t.b", "1|2|x\n3|4|"),
        ("SELECT public.t.a, count(*) FROM t GROUP BY public.t.a HAVING max(public.t.b) > 2", "3|1"),
        ("SELECT a, (SELECT c FROM u WHERE public.u.a = public.t.a) FROM t ORDER BY a", "1|x\n3|"),
        ("WITH w AS (SELECT public.t.* FROM t) SELECT w.a, c FROM w, u WHERE public.u.a > w.a ORDER BY 1", "1|y\n3|y"),
        ("SELECT a FROM t WHERE EXISTS (SELECT FROM public.t WHERE public.t.a = 3) ORDER BY public.t.a", "1\n3"),
    ] {
        run(&mut me, &format!("CREATE VIEW v AS {query}"));
        let read = "SELECT sql FROM lemma_schema WHERE name = 'v'";
        let text = rows(&mut me, read);
        assert_eq!(rows(&mut me, "SELECT * FROM v"), rows_of, "{query}");
        run(&mut me, "DROP VIEW v");
        run(&mut me, &text);
        assert_eq!(rows(&mut me, read), text);
        assert_eq!(rows(&mut me, "SELECT * FROM v"), rows_of, "{text}");
        run(&mut me, "DROP VIEW v");
    }
}

/// It can't see such a view, and so it can't tell its owner of it either.
#[test]
fn a_snapshot_cannot_take_a_table_from_a_later_view() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    let conflict = "40001 could not serialize access due to concurrent update";
    for sql in [
        "DROP TABLE account",
        "DROP TABLE account CASCADE",
        "DROP SCHEMA public CASCADE",
        "ALTER TABLE account DROP COLUMN balance",
        "ALTER TABLE account ALTER balance TYPE bigint",
        "ALTER TABLE account RENAME TO accounts",
    ] {
        run(&mut me, "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT * FROM account");
        run(&mut other, "CREATE VIEW total AS SELECT sum(balance) FROM account");
        assert_eq!(error(&mut me, sql), conflict, "{sql}");
        run(&mut me, "ROLLBACK");
        assert_eq!(rows(&mut me, "SELECT * FROM total"), "200");
        run(&mut other, "DROP VIEW total");
    }
    // A view doesn't mind another name of a column, and one that the transaction has made itself is no reason.
    run(&mut me, "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT * FROM account");
    run(&mut other, "CREATE VIEW total AS SELECT sum(balance) FROM account");
    run(&mut me, "ALTER TABLE account RENAME balance TO much; COMMIT");
    assert_eq!(rows(&mut me, "SELECT * FROM total"), "200");
    run(&mut me, "DROP VIEW total");
    run(&mut me, "BEGIN ISOLATION LEVEL REPEATABLE READ; CREATE VIEW own AS SELECT 1 FROM account");
    assert_eq!(run(&mut me, "DROP TABLE account CASCADE; COMMIT"), "COMMIT");
}

/// The old rows are still there for a snapshot, but what it writes would be in no table.
#[test]
fn a_snapshot_cannot_write_to_a_table_that_is_gone() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    for (since, sql, wanted) in [
        ("DROP TABLE account", "INSERT INTO account VALUES (3, 1)", "42P01 relation \"account\" does not exist"),
        ("DROP TABLE account", "DELETE FROM account", "42P01 relation \"account\" does not exist"),
        ("DROP TABLE account", "DROP TABLE account", "42P01 table \"account\" does not exist"),
        // The snapshot doesn't have the index, so this transaction can't drop it.
        (
            "CREATE INDEX ON account (balance)",
            "DROP TABLE account",
            "40001 could not serialize access due to concurrent update",
        ),
    ] {
        run(&mut me, "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT 1");
        run(&mut other, since);
        assert_eq!(rows(&mut me, BALANCES), "100\n100");
        assert_eq!(error(&mut me, sql), wanted, "{sql}");
        run(&mut me, "ROLLBACK; DROP TABLE IF EXISTS account");
        run(
            &mut me,
            "CREATE TABLE account (id int PRIMARY KEY, balance int); INSERT INTO account VALUES (1, 100), (2, 100)",
        );
    }
    run(&mut me, "BEGIN ISOLATION LEVEL REPEATABLE READ; CREATE TABLE mine (a int); INSERT INTO mine VALUES (1)");
    assert_eq!(run(&mut me, "DROP TABLE mine; COMMIT"), "COMMIT");
}

/// The first key that somebody has decides, also if this transaction doesn't see who. A later one that it does see
/// would say that there is nothing to do.
#[test]
fn on_conflict_goes_by_the_first_key_that_is_taken() {
    let db = fresh();
    let (mut me, mut other) = (db.connect(), db.connect());
    run(&mut me, "CREATE TABLE t (id int PRIMARY KEY, u int UNIQUE); INSERT INTO t VALUES (1, 1)");
    let insert = "INSERT INTO t VALUES (2, 1) ON CONFLICT DO NOTHING";
    run(&mut other, "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT 1");
    run(&mut me, "INSERT INTO t VALUES (2, 2)");
    assert_eq!(error(&mut other, insert), "40001 could not serialize access due to concurrent update");
    run(&mut other, "ROLLBACK; DELETE FROM t WHERE id = 2");
    // Whoever has it can still give it back, so this waits.
    run(&mut me, "BEGIN; INSERT INTO t VALUES (2, 2)");
    assert_eq!(waits(&mut other, insert, || drop(run(&mut me, "ROLLBACK"))), Ok("INSERT 0 0".to_string()));
    // The first key is free, and the second one is a part of it.
    run(&mut me, "CREATE TABLE pair (a int, b int, UNIQUE (a, b), UNIQUE (a)); INSERT INTO pair VALUES (1, 1)");
    assert_eq!(run(&mut me, "INSERT INTO pair VALUES (1, 2) ON CONFLICT DO NOTHING"), "INSERT 0 0");
    // A key that is named comes before all others, also if one of those is taken for sure.
    let by_u = "INSERT INTO t VALUES (1, 3) ON CONFLICT (u) DO NOTHING";
    let taken = "23505 duplicate key value violates unique constraint \"t_pkey\" Key (id)=(1) already exists.";
    for (end, wanted) in [("ROLLBACK", Err(taken.to_string())), ("COMMIT", Ok("INSERT 0 0".to_string()))] {
        run(&mut me, "BEGIN; INSERT INTO t VALUES (3, 3)");
        assert_eq!(waits(&mut other, by_u, || drop(run(&mut me, end))), wanted, "{end}");
    }
    // Nobody has either of these keys any more, though the snapshot still has a row with the first one.
    run(&mut other, "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT 1");
    run(&mut me, "DELETE FROM t WHERE id = 1");
    run(&mut other, "DELETE FROM t WHERE id = 3");
    assert_eq!(run(&mut other, "INSERT INTO t VALUES (1, 3) ON CONFLICT DO NOTHING"), "INSERT 0 1");
}

/// PostgreSQL's documentation promises it for ON CONFLICT DO UPDATE, and an UPDATE or DELETE does it after a wait. So
/// whoever finds the condition false can count on that until the transaction ends.
#[test]
fn a_row_is_locked_too_if_it_does_not_meet_the_condition() {
    let db = fresh();
    let (mut me, mut other, mut third) = (db.connect(), db.connect(), db.connect());
    run(&mut me, "CREATE TABLE t (id int PRIMARY KEY, v int); INSERT INTO t VALUES (1, 10), (2, 10)");
    run(&mut third, "SET lock_timeout = '1ms'");
    // Whoever has locked the first row and has no answer yet is waiting for the second one.
    let mut has_begun = || while third.run("UPDATE t SET v = v WHERE id = 1").is_ok() {};
    let done = |tag: &str| Ok(tag.to_string());
    let upsert = "INSERT INTO t VALUES (1, 0), (2, 0) ON CONFLICT (id) DO UPDATE SET v = 7 WHERE t.v > 50";
    let change = "UPDATE t SET v = 10 WHERE id = 2";
    for level in ["READ COMMITTED", "REPEATABLE READ"] {
        run(&mut me, &format!("BEGIN ISOLATION LEVEL {level}"));
        assert_eq!(run(&mut me, upsert), "INSERT 0 0");
        assert_eq!(waits(&mut other, change, || drop(run(&mut me, "COMMIT"))), done("UPDATE 1"));
    }
    for (sql, tag) in [("UPDATE t SET v = 7 WHERE v > 5", "UPDATE 1"), ("DELETE FROM t WHERE v > 5", "DELETE 1")] {
        run(&mut me, "BEGIN; UPDATE t SET v = 0 WHERE id = 2");
        run(&mut other, "BEGIN");
        let end = || {
            has_begun();
            run(&mut me, "COMMIT");
        };
        assert_eq!(waits(&mut other, sql, end), done(tag));
        assert_eq!(waits(&mut me, change, || drop(run(&mut other, "ROLLBACK"))), done("UPDATE 1"));
    }
    // Whoever has waited for such a lock finds another row, or none.
    let gone = Err("40001 could not serialize access due to concurrent delete".to_string());
    let changes = [
        ("READ COMMITTED", "UPDATE t SET v = 60", done("INSERT 0 1")),
        ("READ COMMITTED", "DELETE FROM t", done("INSERT 0 1")),
        ("REPEATABLE READ", "DELETE FROM t", gone),
    ];
    for (level, change, wanted) in changes {
        let only_2 = "INSERT INTO t VALUES (2, 0) ON CONFLICT (id) DO UPDATE SET v = 7 WHERE t.v > 50";
        run(&mut me, &format!("BEGIN; {only_2}"));
        run(&mut other, &format!("BEGIN ISOLATION LEVEL {level}"));
        let end = || {
            has_begun();
            run(&mut me, &format!("{change} WHERE id = 2; COMMIT"));
        };
        assert_eq!(waits(&mut other, upsert, end), wanted, "{level}, {change}");
        run(&mut other, "COMMIT");
    }
}

/// A snapshot can still have a row that is gone by now, and lacks those that came since. The error is about what is
/// there. The rows of the transaction itself count too, and they are gone after the error.
#[test]
fn a_duplicate_names_the_key_that_is_taken() {
    let db = fresh();
    let (mut me, mut other) = (db.connect(), db.connect());
    run(&mut me, "CREATE TABLE t (id int PRIMARY KEY, email text UNIQUE, n int)");
    let taken = |index: &str, key: &str| {
        format!("23505 duplicate key value violates unique constraint \"{index}\" Key {key} already exists.")
    };
    let id = |key: &str| taken("t_pkey", &format!("(id)=({key})"));
    let email = |key: &str| taken("t_email_key", &format!("(email)=({key})"));
    for (level, since, sql, wanted) in [
        ("REPEATABLE READ", "DELETE FROM t WHERE id = 1", "INSERT INTO t VALUES (1, 'b')", email("b")),
        ("REPEATABLE READ", "UPDATE t SET id = 5 WHERE id = 1", "INSERT INTO t VALUES (1, 'b')", email("b")),
        ("REPEATABLE READ", "INSERT INTO t VALUES (5, 'e')", "INSERT INTO t VALUES (5, 'b')", id("5")),
        ("REPEATABLE READ", "INSERT INTO t VALUES (5, 'e')", "UPDATE t SET email = 'e' WHERE id = 2", email("e")),
        ("REPEATABLE READ", "INSERT INTO t VALUES (5, 'e')", "UPDATE t SET id = 5, email = 'c' WHERE id = 2", id("5")),
        ("READ COMMITTED", "SELECT 1", "INSERT INTO t VALUES (6, 'f'), (7, 'f')", email("f")),
        ("READ COMMITTED", "SELECT 1", "DELETE FROM t WHERE id = 1; INSERT INTO t VALUES (1, 'b')", email("b")),
        ("READ COMMITTED", "SELECT 1", "UPDATE t SET email = 'c' WHERE id = 2", email("c")),
    ] {
        run(&mut me, "INSERT INTO t VALUES (1, 'a', 1), (2, 'b', 2), (3, 'c', 3)");
        run(&mut other, &format!("BEGIN ISOLATION LEVEL {level}; SELECT 1"));
        run(&mut me, since);
        assert_eq!(error(&mut other, sql), wanted, "after {since}");
        run(&mut other, "ROLLBACK");
        run(&mut me, "DELETE FROM t");
    }
    // The key can be one that the table didn't have at the time of the snapshot.
    run(&mut me, "INSERT INTO t VALUES (2, 'b', 2)");
    run(&mut other, "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT 1");
    run(&mut me, "CREATE UNIQUE INDEX one ON t (n)");
    assert_eq!(error(&mut other, "INSERT INTO t VALUES (6, 'f', 2)"), taken("one", "(n)=(2)"));
}

/// A session keeps the definitions that it has looked up, so it has to notice when somebody changes one.
#[test]
fn a_session_notices_each_change_of_a_definition() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    let all = "SELECT * FROM account ORDER BY 1";
    let old = "1 100\n2 100";
    let seen = |me: &mut Connection| rows(me, all).replace('|', " ");
    assert_eq!(seen(&mut me), old);
    // A snapshot goes on with the table that it sees, and that isn't the one to take afterwards.
    run(&mut me, "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT 1");
    let anew = |table: &str| format!("BEGIN; DROP TABLE account; {table}; COMMIT");
    run(&mut other, &anew("CREATE TABLE account (name text); INSERT INTO account VALUES ('Ada')"));
    assert_eq!(seen(&mut me), old);
    run(&mut me, "COMMIT");
    assert_eq!(seen(&mut me), "Ada");
    // Its own change counts for itself at once, and for nobody after a ROLLBACK.
    run(&mut me, "BEGIN; DROP TABLE account; CREATE TABLE account (n int); INSERT INTO account VALUES (7)");
    assert_eq!(seen(&mut me), "7");
    let read = work_waits(
        other.cancel_token(),
        || other.run(all).map(|answers| table(&answers[0])),
        || drop(run(&mut me, "ROLLBACK")),
    );
    assert_eq!(read, Ok("Ada".to_string()));
    assert_eq!((seen(&mut me), seen(&mut other)), ("Ada".to_string(), "Ada".to_string()));
    // A shorter log gives the tables other numbers.
    run(&mut other, "CREATE TABLE gone (n int); CREATE TABLE stays (n int); INSERT INTO stays VALUES (8)");
    assert_eq!(rows(&mut me, "SELECT n FROM stays"), "8");
    run(&mut other, "DROP TABLE gone");
    assert_eq!(rows(&mut me, "SELECT n FROM stays"), "8");
    run(&mut other, "VACUUM");
    assert_eq!((rows(&mut me, "SELECT n FROM stays"), seen(&mut me)), ("8".to_string(), "Ada".to_string()));
    // The first of these leaves the rows where they are, and the others make a new table for them.
    for (change, expected) in [
        ("ALTER TABLE stays ADD CHECK (n > 0)", "8"),
        ("ALTER TABLE stays ADD COLUMN m int DEFAULT 5", "8|5"),
        ("ALTER TABLE stays DROP COLUMN n", "5"),
        ("TRUNCATE stays", ""),
    ] {
        run(&mut other, change);
        assert_eq!(rows(&mut me, "SELECT * FROM stays"), expected, "{change}");
    }
    run(&mut other, "ALTER TABLE stays RENAME m TO k");
    assert_eq!(rows(&mut me, "SELECT k FROM stays"), "");
    // One that is gone comes with no new definition.
    run(&mut other, "INSERT INTO stays SELECT n FROM generate_series(1, 500) AS n; CREATE INDEX i ON stays (k)");
    assert_eq!(rows(&mut me, "SELECT k FROM stays WHERE k = 7"), "7");
    run(&mut other, "BEGIN; DROP INDEX i; COMMIT; DELETE FROM stays WHERE k = 7; INSERT INTO stays VALUES (7)");
    assert_eq!(rows(&mut me, "SELECT k FROM stays WHERE k = 7"), "7");
    run(&mut other, "DROP TABLE stays");
    assert_eq!(error(&mut me, "SELECT k FROM stays"), "42P01 relation \"stays\" does not exist");
}

#[test]
fn table_locks_detect_a_deadlock_across_a_row_and_a_session_read() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    run(&mut me, "CREATE TABLE t (id int)");
    run(&mut me, "BEGIN; SELECT * FROM t");
    run(&mut other, "BEGIN; UPDATE account SET balance = 2 WHERE id = 1");
    let done = waits(&mut other, "LOCK t", || {
        assert_eq!(error(&mut me, "UPDATE account SET balance = 1 WHERE id = 1"), "40P01 deadlock detected");
    });
    assert_eq!(done, Ok("LOCK TABLE".to_string()));
    run(&mut other, "COMMIT");
    run(&mut me, "ROLLBACK; BEGIN; LOCK t NOWAIT; COMMIT");
}

#[test]
fn an_upgrade_cannot_pass_a_conflicting_holder_later_in_the_queue() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    let mut third = db.connect();
    run(&mut me, "BEGIN; LOCK account IN SHARE MODE");
    run(&mut other, "BEGIN");
    let done = waits(&mut other, "LOCK account IN ROW EXCLUSIVE MODE", || {
        run(&mut third, "BEGIN; LOCK account IN ROW SHARE MODE NOWAIT");
        run(&mut me, "SAVEPOINT s");
        let busy = "55P03 could not obtain lock on relation \"account\"";
        assert_eq!(error(&mut me, "LOCK account IN EXCLUSIVE MODE NOWAIT"), busy);
        run(&mut me, "ROLLBACK TO s");
        run(&mut third, "COMMIT");
        run(&mut me, "LOCK account IN EXCLUSIVE MODE NOWAIT; COMMIT");
    });
    assert_eq!(done, Ok("LOCK TABLE".to_string()));
}

#[test]
fn a_circle_of_waits_can_go_through_a_table() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    let stuck = "40P01 deadlock detected";
    run(&mut me, "CREATE TABLE t (a int)");
    run(&mut me, "BEGIN; DROP TABLE t");
    run(&mut other, "BEGIN; UPDATE account SET balance = 2 WHERE id = 1");
    let done = waits(&mut other, "INSERT INTO t VALUES (1)", || {
        assert_eq!(error(&mut me, "UPDATE account SET balance = 1 WHERE id = 1"), stuck);
    });
    assert_eq!(done, Ok("INSERT 0 1".to_string()));
    run(&mut me, "ROLLBACK");
    run(&mut me, "BEGIN; INSERT INTO t VALUES (2)");
    let done = waits(&mut other, "DROP TABLE t", || assert_eq!(error(&mut me, "DROP TABLE t"), stuck));
    assert_eq!(done, Ok("DROP TABLE".to_string()));
}

/// New writers wait behind a DROP that waits itself. Here that would leave all three waiting, so one goes first.
#[test]
fn a_writer_goes_before_a_drop_that_would_wait_for_it() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    let mut third = db.connect();
    run(&mut me, "CREATE TABLE t (a int)");
    run(&mut me, "BEGIN; INSERT INTO t VALUES (1)");
    run(&mut third, "BEGIN; UPDATE account SET balance = 3 WHERE id = 1");
    let done = waits(&mut other, "DROP TABLE t", || {
        let done = waits(&mut third, "INSERT INTO t VALUES (3); COMMIT", || {
            assert_eq!(run(&mut me, "UPDATE account SET balance = balance + 1 WHERE id = 1"), "UPDATE 1");
        });
        assert_eq!(done, Ok("COMMIT".to_string()));
        assert_eq!(rows(&mut me, "SELECT * FROM t"), "1\n3");
        run(&mut me, "COMMIT");
    });
    assert_eq!(done, Ok("DROP TABLE".to_string()));
    assert_eq!(rows(&mut me, BALANCES), "4\n100");
}

#[test]
fn whoever_gives_up_waiting_for_a_table_is_in_nobodys_way() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    let mut third = db.connect();
    run(&mut me, "BEGIN; INSERT INTO account VALUES (3, 1)");
    let stop = other.cancel_token();
    let done = waits(&mut other, "DROP TABLE account", || {
        // This one waits behind the DROP, and not for the one that writes.
        let done = waits(&mut third, "INSERT INTO account VALUES (4, 1)", || stop.cancel());
        assert_eq!(done, Ok("INSERT 0 1".to_string()));
    });
    assert_eq!(done, Err("57014 canceling statement due to user request".to_string()));
    for (setting, wanted) in [
        ("lock_timeout", "55P03 canceling statement due to lock timeout"),
        ("statement_timeout", "57014 canceling statement due to statement timeout"),
    ] {
        run(&mut other, &format!("SET {setting} = '20ms'"));
        for sql in ["DROP TABLE account", "CREATE INDEX ON account (balance)"] {
            assert_eq!(error(&mut other, sql), wanted);
        }
        run(&mut other, "RESET ALL");
        assert_eq!(error(&mut other, &format!("BEGIN; SET LOCAL {setting} = '20ms'; DROP TABLE account")), wanted);
        assert_eq!(rows(&mut other, &format!("ROLLBACK; SHOW {setting}")), "0");
    }
    run(&mut third, "INSERT INTO account VALUES (5, 1)");
}

/// As in PostgreSQL, a write that a transaction may not do doesn't wait for the sequence that it would count with.
#[test]
fn a_refused_write_waits_for_no_sequence() {
    let db = fresh();
    let (mut me, mut other) = (db.connect(), db.connect());
    run(&mut me, "CREATE TABLE t (v int); CREATE SEQUENCE q");
    run(&mut me, "BEGIN; ALTER SEQUENCE q INCREMENT BY 3");
    run(&mut other, "SET lock_timeout = '1ms'");
    let next = "nextval('q')";
    for (sql, what) in [
        (format!("INSERT INTO t VALUES ({next})"), "INSERT"),
        (format!("WITH w AS (SELECT 1) INSERT INTO t SELECT {next} FROM w"), "INSERT"),
        (format!("UPDATE t SET v = {next}"), "UPDATE"),
        (format!("CREATE TABLE u AS SELECT {next}"), "CREATE TABLE AS"),
    ] {
        let refused = format!("25006 cannot execute {what} in a read-only transaction");
        assert_eq!(error(&mut other, &format!("BEGIN READ ONLY; {sql}")), refused);
        let waited = "55P03 canceling statement due to lock timeout";
        assert_eq!(error(&mut other, &format!("ROLLBACK; {sql}")), waited);
    }
}

/// As in PostgreSQL, a statement that waits twice may wait as long as `lock_timeout` says each time.
#[test]
fn each_wait_has_the_whole_lock_timeout() {
    let db = fresh();
    let (mut me, mut other, mut third) = (db.connect(), db.connect(), db.connect());
    run(&mut me, "CREATE TABLE t (id int, v int); INSERT INTO t VALUES (1, 0), (2, 0)");
    // Long enough for a slow machine to end the first wait in time
    run(&mut other, "SET lock_timeout = '1s'");
    for (mine, theirs, both) in [
        ("UPDATE t SET v = 1 WHERE id = 1", "UPDATE t SET v = 1 WHERE id = 2", "UPDATE t SET v = 2"),
        ("UPDATE t SET v = 1 WHERE id = 1", "CREATE TABLE taken (id int)", "CREATE INDEX taken ON t (v)"),
        (
            "SELECT pg_advisory_xact_lock(1)",
            "SELECT pg_advisory_xact_lock(2)",
            "SELECT pg_advisory_lock(1), pg_advisory_lock(2)",
        ),
    ] {
        run(&mut me, &format!("BEGIN; {mine}"));
        run(&mut third, &format!("BEGIN; {theirs}"));
        let mut second = Instant::now();
        let done = waits(&mut other, both, || {
            second = Instant::now();
            run(&mut me, "COMMIT");
        });
        assert_eq!(done, Err("55P03 canceling statement due to lock timeout".to_string()));
        assert!(second.elapsed() >= Duration::from_secs(1), "{both} has waited for {:?}", second.elapsed());
        run(&mut third, "ROLLBACK");
    }
}

/// Under READ COMMITTED each statement looks at everything anew, so one that has only read holds nothing until the next.
/// PostgreSQL lets it hold up VACUUM and DROP INDEX all the same.
#[test]
fn an_idle_transaction_is_in_the_way_only_if_it_holds_something() {
    let db = fresh();
    let (mut me, mut idle) = accounts(&db);
    for (begin, is_in_the_way) in [
        ("BEGIN; SELECT * FROM account", false),
        ("BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT * FROM account", true),
        // It finds no row, but nobody may drop the table now.
        ("BEGIN; UPDATE account SET balance = 1 WHERE id = 9", true),
        ("BEGIN; CREATE TABLE new (a int)", true),
    ] {
        run(&mut idle, begin);
        assert_eq!(me.run("VACUUM").unwrap()[0].notices.len() == 1, is_in_the_way, "{begin}");
        run(&mut idle, "ROLLBACK");
    }
    // It is one transaction in all that can be seen of it.
    let start = rows(&mut idle, "BEGIN; SELECT now()");
    assert_eq!(rows(&mut idle, "SELECT now()"), start);
    let late = "25001 SET TRANSACTION ISOLATION LEVEL must be called before any query";
    assert_eq!(error(&mut idle, "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ"), late);
}

/// On a busy table somebody always writes. So new writers wait behind an index that waits for those who are there.
#[test]
fn an_index_gets_its_turn() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    let mut third = db.connect();
    run(&mut me, "BEGIN; INSERT INTO account VALUES (3, 100)");
    let done = waits(&mut other, "CREATE INDEX i ON account (balance)", || {
        let done = waits(&mut third, "INSERT INTO account VALUES (4, 100)", || drop(run(&mut me, "COMMIT")));
        assert_eq!(done, Ok("INSERT 0 1".to_string()));
    });
    assert_eq!(done, Ok("CREATE INDEX".to_string()));
    assert_eq!(rows(&mut me, "SELECT id FROM account WHERE balance = 100 ORDER BY id"), "1\n2\n3\n4");
}

/// A statement that takes a view or a sequence along with a table waits for whoever is changing it, and then takes it
/// along under its new name.
#[test]
fn what_goes_with_a_table_goes_with_it_under_a_new_name() {
    let start = "CREATE TABLE t (id int, n int); CREATE VIEW v AS SELECT n FROM t; CREATE SEQUENCE own OWNED BY t.n;
        CREATE SEQUENCE q; CREATE TABLE c (i int DEFAULT nextval('q'), k serial)";
    let used = "2BP01 cannot drop table t because other objects depend on it view w depends on table t";
    for (first, then, wanted, left) in [
        ("ALTER VIEW v RENAME TO w", "DROP TABLE t", used, "c c_k_seq own q t w"),
        ("ALTER VIEW v RENAME TO w", "DROP TABLE t CASCADE", "DROP TABLE", "c c_k_seq q"),
        ("ALTER VIEW v RENAME TO w; CREATE VIEW v AS SELECT 1", "DROP TABLE t CASCADE", "DROP TABLE", "c c_k_seq q v"),
        ("ALTER VIEW v RENAME TO w", "ALTER TABLE t RENAME TO late", "ALTER TABLE", "c c_k_seq late own q w"),
        ("ALTER SEQUENCE own RENAME TO r", "DROP TABLE t CASCADE", "DROP TABLE", "c c_k_seq q"),
        ("ALTER SEQUENCE own RENAME TO r", "ALTER TABLE t DROP n CASCADE", "ALTER TABLE", "c c_k_seq q t"),
        ("CREATE SEQUENCE more OWNED BY t.n", "DROP TABLE t CASCADE", "DROP TABLE", "c c_k_seq q"),
        ("ALTER SEQUENCE q OWNED BY t.id", "ALTER TABLE t DROP id CASCADE", "ALTER TABLE", "c c_k_seq own t v"),
        ("ALTER TABLE c RENAME TO late", "ALTER SEQUENCE q RENAME TO r", "ALTER SEQUENCE", "c_k_seq late own r t v"),
        ("ALTER TABLE c RENAME TO late", "DROP SEQUENCE q CASCADE", "DROP SEQUENCE", "c_k_seq late own t v"),
        (
            "ALTER TABLE t ALTER n SET DEFAULT nextval('q')",
            "ALTER SEQUENCE q RENAME TO r",
            "ALTER SEQUENCE",
            "c c_k_seq own r t v",
        ),
        ("ALTER TABLE c RENAME TO late", "ALTER SEQUENCE c_k_seq RENAME TO r", "ALTER SEQUENCE", "late own q r t v"),
        ("ALTER TABLE t RENAME TO late; CREATE TABLE more (a int)", "DROP SCHEMA public CASCADE", "DROP SCHEMA", ""),
    ] {
        let db = fresh();
        let (mut me, mut other) = (db.connect(), db.connect());
        run(&mut me, start);
        run(&mut me, &format!("BEGIN; {first}"));
        let done = waits(&mut other, then, || drop(run(&mut me, "COMMIT")));
        assert_eq!(done.unwrap_or_else(|error| error), wanted, "{then} beside {first}");
        let names = "SELECT string_agg(relname, ' ' ORDER BY relname) FROM pg_class
            WHERE relnamespace = 'public'::regnamespace AND relkind ";
        assert_eq!(rows(&mut me, &format!("{names} <> 'i'")), left, "{then} beside {first}");
        // None of them lacks what it needs.
        rows(&mut me, &format!("{names} = 'v'")).split_whitespace().for_each(|view| {
            rows(&mut me, &format!("SELECT * FROM {view}"));
        });
        rows(&mut me, &format!("{names} = 'r'")).split_whitespace().for_each(|table| {
            run(&mut me, &format!("INSERT INTO {table} DEFAULT VALUES"));
        });
    }
}

/// The snapshot of such a transaction goes on showing the old name, under which nobody can drop the view any more.
#[test]
fn a_snapshot_with_an_old_name_drops_nothing() {
    for sql in ["DROP TABLE t CASCADE", "ALTER TABLE t DROP n CASCADE", "DROP SCHEMA public CASCADE"] {
        let db = fresh();
        let (mut me, mut other) = (db.connect(), db.connect());
        run(&mut me, "CREATE TABLE t (n int); CREATE VIEW v AS SELECT n FROM t");
        run(&mut me, "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT 1");
        run(&mut other, "ALTER VIEW v RENAME TO w");
        assert_eq!(error(&mut me, sql), "40001 could not serialize access due to concurrent update", "{sql}");
        run(&mut me, "ROLLBACK");
        assert_eq!(rows(&mut me, "SELECT count(*) FROM w"), "0", "{sql}");
    }
}

/// In PostgreSQL the second one fails with 23505 each time. Here it sees what the first one has done.
#[test]
fn two_indexes_at_the_same_time_are_made_one_by_one() {
    let db = fresh();
    let (mut me, mut other, mut third) = (db.connect(), db.connect(), db.connect());
    run(&mut me, "CREATE TABLE t (a int)");
    let made = Ok("CREATE INDEX".to_string());
    let taken = Err("42P07 relation \"i\" already exists".to_string());
    for (sql, wanted) in [
        ("CREATE INDEX ON t (a)", &made),
        ("CREATE INDEX i ON t (a)", &taken),
        ("CREATE INDEX IF NOT EXISTS j ON t (a)", &made),
    ] {
        run(&mut me, "BEGIN; INSERT INTO t VALUES (1)");
        let mut two = Vec::new();
        let one = waits(&mut other, sql, || two.push(waits(&mut third, sql, || drop(run(&mut me, "COMMIT")))));
        two.push(one);
        two.sort();
        assert_eq!([&two[0], &two[1]], [&made, wanted], "{sql}");
    }
    let names = rows(&mut me, "SELECT name FROM lemma_schema WHERE kind = 'index' ORDER BY name");
    assert_eq!(names, "i\nj\nt_a_idx\nt_a_idx1");
}

/// Each statement writes the counters that have moved, also those of a session that waits. If that came between an
/// index and its name, a start after a crash there would have to make a shorter log. As it is, a start only cuts.
#[test]
fn nothing_comes_between_an_index_and_its_name() {
    let db = fresh();
    let (mut me, mut other, mut third) = (db.connect(), db.connect(), db.connect());
    run(&mut me, "CREATE TABLE t (a int); CREATE TABLE note (id serial, n int UNIQUE)");
    run(&mut me, "BEGIN; INSERT INTO note (n) VALUES (1)");
    let done = waits(&mut other, "INSERT INTO note (n) VALUES (1)", || {
        run(&mut third, "CREATE UNIQUE INDEX one ON t (a)");
        run(&mut me, "ROLLBACK");
    });
    assert_eq!(done, Ok("INSERT 0 1".to_string()));
    let log = db.log_bytes().unwrap();
    for end in 0..log.len() {
        let again = Database::on(Memory(log[..end].to_vec())).unwrap();
        assert!(log.starts_with(&again.log_bytes().unwrap()), "with the first {end} bytes of the log");
        let mut me = again.connect();
        let wanted = match rows(&mut me, "SELECT name FROM lemma_schema WHERE parent = 't' ORDER BY name").as_str() {
            "" => Some("42P01"),
            "t" => None,
            _ => Some("23505"),
        };
        let twice = me.run("INSERT INTO t VALUES (1), (1)").map_err(|error| error.code).err();
        assert_eq!(twice, wanted, "with the first {end} bytes of the log");
    }
}

/// Money moves between accounts from four threads at once. In between and at the end, none is made or lost.
#[test]
fn many_sessions_move_money_around() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE account (id int PRIMARY KEY, balance int NOT NULL CHECK (balance >= 0))");
    run(&mut me, "INSERT INTO account SELECT n, 100 FROM generate_series(0, 4) AS n");
    thread::scope(|scope| {
        for number in 0..4 {
            let mut session = db.connect();
            scope.spawn(move || {
                for round in 0..50 {
                    let (from, to, sum) = ((number + round) % 5, (number * 2 + round * 3) % 5, round % 7);
                    let transfer = format!(
                        "BEGIN; UPDATE account SET balance = balance - {sum} WHERE id = {from}; \
                         UPDATE account SET balance = balance + {sum} WHERE id = {to}; COMMIT"
                    );
                    if let Err(error) = session.run(&transfer) {
                        assert!(["40P01", "23514"].contains(&error.code), "{error}");
                        run(&mut session, "ROLLBACK");
                    }
                    assert_eq!(rows(&mut session, "SELECT sum(balance) FROM account"), "500");
                }
            });
        }
    });
}

// ---- Savepoints

/// What an error or a ROLLBACK TO takes back is free for others at once, while the transaction stays open.
#[test]
fn whoever_waits_goes_on_when_a_savepoint_gives_back_what_it_wants() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    for (mine, theirs, tag) in [
        ("UPDATE account SET balance = 5 WHERE id = 1", "DELETE FROM account WHERE id = 1", "DELETE 1"),
        ("INSERT INTO account VALUES (3, 5)", "INSERT INTO account VALUES (3, 6)", "INSERT 0 1"),
        ("INSERT INTO account VALUES (3, 5)", "DROP TABLE account", "DROP TABLE"),
        ("DROP TABLE account", "INSERT INTO account VALUES (3, 6)", "INSERT 0 1"),
        ("CREATE TABLE new (a int)", "CREATE TABLE new (b int)", "CREATE TABLE"),
    ] {
        for back in ["ROLLBACK TO a", "SELECT 1 / 0"] {
            run(&mut me, &format!("BEGIN; CREATE TABLE mine (a int); SAVEPOINT a; {mine}"));
            run(&mut other, "BEGIN");
            assert_eq!(waits(&mut other, theirs, || drop(me.run(back))), Ok(tag.to_string()), "{theirs} after {back}");
            run(&mut other, "ROLLBACK");
            run(&mut me, "ROLLBACK TO a; COMMIT; DROP TABLE mine");
        }
    }
    // What it had before the savepoint is still its own, so the other one waits for the COMMIT and finds a 5.
    run(&mut me, "BEGIN; UPDATE account SET balance = 5 WHERE id = 1; SAVEPOINT a; UPDATE account SET balance = 6");
    let done = waits(&mut other, "UPDATE account SET balance = balance + 1 WHERE id = 1", || {
        run(&mut me, "ROLLBACK TO a");
        let free = "SET lock_timeout = '10s'; UPDATE account SET balance = balance + 2 WHERE id = 2";
        assert_eq!(run(&mut db.connect(), free), "UPDATE 1");
        run(&mut me, "COMMIT");
    });
    assert_eq!(done, Ok("UPDATE 1".to_string()));
    assert_eq!(rows(&mut me, BALANCES), "6\n102");
}

/// Only what is behind the savepoint is lost with the error, and so the transaction can try that again.
#[test]
fn a_transaction_goes_on_after_a_deadlock_behind_a_savepoint() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    let pay = |id: i32, sum: i32| format!("UPDATE account SET balance = balance + {sum} WHERE id = {id}");
    run(&mut me, &format!("BEGIN; {}", pay(1, 1)));
    run(&mut other, &format!("BEGIN; INSERT INTO account VALUES (3, 5); SAVEPOINT a; {}", pay(2, 10)));
    let done = waits(&mut me, &pay(2, 1), || {
        assert_eq!(error(&mut other, &pay(1, 10)), "40P01 deadlock detected");
    });
    assert_eq!(done, Ok("UPDATE 1".to_string()));
    run(&mut me, "COMMIT");
    run(&mut other, &format!("ROLLBACK TO a; {}; {}; COMMIT", pay(1, 10), pay(2, 10)));
    assert_eq!(rows(&mut me, BALANCES), "111\n111\n5");
}

/// The engine gives a table no index as long as a transaction is open that has written to it, also if that was taken
/// back. So the rows go into a new table that has the index, and nobody waits.
#[test]
fn an_index_waits_for_nothing_that_was_taken_back() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    run(&mut me, "BEGIN; CREATE TABLE mine (a int); SAVEPOINT a; INSERT INTO account VALUES (3, 5); ROLLBACK TO a");
    run(&mut other, "SET lock_timeout = '10s'");
    assert_eq!(run(&mut other, "CREATE UNIQUE INDEX i ON account (balance, id)"), "CREATE INDEX");
    run(&mut me, "INSERT INTO account VALUES (4, 5); COMMIT");
    assert_eq!(rows(&mut other, "SELECT id FROM account ORDER BY id"), "1\n2\n4");
}

/// Whoever changes a table keeps all others away from it, but not after going back. A new table made of the rows that a
/// REPEATABLE READ transaction sees would then lose those of the others.
#[test]
fn a_table_is_free_again_once_its_change_was_taken_back() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    run(&mut me, "BEGIN ISOLATION LEVEL REPEATABLE READ; SAVEPOINT a");
    run(&mut me, "ALTER TABLE account ADD CHECK (balance > 0); ROLLBACK TO a");
    run(&mut other, "SET lock_timeout = '10s'; INSERT INTO account VALUES (3, 6)");
    assert!(error(&mut me, "ALTER TABLE account ADD c int").starts_with("0A000"));
    run(&mut me, "ROLLBACK");
    assert_eq!(rows(&mut other, BALANCES), "100\n100\n6");
}

/// The tables and indexes of the engine don't belong to a transaction. Those from behind a savepoint only have no name any
/// more, and the next shorter log leaves them out.
#[test]
fn nothing_is_left_of_what_was_made_behind_a_savepoint() {
    let (db, other) = (fresh(), fresh());
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE t (id serial, a int); INSERT INTO t (a) VALUES (1)");
    run(&mut me, "BEGIN; INSERT INTO t (a) VALUES (2); SAVEPOINT a; CREATE TABLE new (b text UNIQUE)");
    run(
        &mut me,
        "INSERT INTO new VALUES ('x'); CREATE UNIQUE INDEX i ON t (a); ALTER TABLE t ADD c int; ROLLBACK TO a",
    );
    run(&mut me, "DROP TABLE t; CREATE TABLE t (b text); ROLLBACK TO a; COMMIT");
    run(&mut other.connect(), "CREATE TABLE t (id serial, a int); INSERT INTO t (a) VALUES (1), (2)");
    assert_eq!((reopened(&db).recovered().cut, content(&db)), (0, content(&other)));
    let short = |db: &Database| {
        run(&mut db.connect(), "VACUUM");
        db.log_bytes().unwrap().len()
    };
    assert_eq!(short(&db), short(&other));
}

// ---- Advisory locks

/// Takes the lock 7 behind another one, by which `until_it_waits` knows that the session has come so far.
fn lock_seven(mark: i32) -> String {
    format!("SELECT pg_advisory_lock(n) FROM (VALUES ({mark}), (7)) v (n)")
}

fn until_it_waits(db: &Database, mark: i32) {
    while rows(&mut db.connect(), &format!("SELECT pg_try_advisory_lock({mark})")) == "t" {
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn an_advisory_lock_goes_to_whoever_asked_first() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE came (who int); SELECT pg_advisory_lock(7)");
    thread::scope(|scope| {
        for who in 1..=4 {
            let mut other = db.connect();
            let sql = format!("{}; INSERT INTO came VALUES ({who}); SELECT pg_advisory_unlock(7)", lock_seven(who));
            scope.spawn(move || run(&mut other, &sql));
            until_it_waits(&db, who);
        }
        // Whoever has it already gets it again at once.
        run(&mut me, "SELECT pg_advisory_lock(7)");
        assert_eq!(rows(&mut me, "SELECT pg_advisory_unlock(7), pg_try_advisory_lock(7)"), "t|t");
        // The first of the others has it from here on.
        let give = "SELECT pg_advisory_unlock(7), pg_advisory_unlock(7), pg_try_advisory_lock(7)";
        assert_eq!(rows(&mut me, give), "t|t|f");
    });
    assert_eq!(rows(&mut me, "SELECT * FROM came"), "1\n2\n3\n4");
}

#[test]
fn whoever_waits_for_an_advisory_lock_gets_it_once_it_is_free() {
    let db = fresh();
    let mut other = db.connect();
    run(&mut other, "CREATE TABLE t (a int PRIMARY KEY)");
    let (stays, goes) = ("SELECT pg_advisory_lock(7)", "SELECT pg_advisory_xact_lock(7)");
    for (before, mine, end) in [
        ("", stays, "SELECT pg_advisory_unlock(7)"),
        ("", stays, "SELECT pg_advisory_unlock_all()"),
        ("", stays, "DISCARD ALL"),
        ("BEGIN", stays, "SELECT pg_advisory_unlock(7)"),
        ("BEGIN", goes, "COMMIT"),
        ("BEGIN", goes, "ROLLBACK"),
        ("BEGIN", goes, "SELECT 1 / 0"),
        ("BEGIN; INSERT INTO t VALUES (1)", goes, "COMMIT"),
        ("BEGIN; SAVEPOINT a", goes, "ROLLBACK TO a"),
        ("BEGIN; SAVEPOINT a", goes, "SELECT 1 / 0"),
        ("BEGIN; INSERT INTO t VALUES (2); SAVEPOINT a", goes, "ROLLBACK TO a"),
        ("BEGIN; INSERT INTO t VALUES (2); SAVEPOINT a; SAVEPOINT b", goes, "RELEASE b; ROLLBACK TO a"),
    ] {
        let mut me = db.connect();
        run(&mut me, &format!("{before}; {mine}"));
        let done = waits(&mut other, "SELECT pg_advisory_xact_lock(7)", || drop(me.run(end)));
        assert_eq!(done, Ok("SELECT 1".to_string()), "{before}; {mine}; {end}");
    }
    // The end of a session does it too, and so does the end of a text. EXPLAIN takes none.
    let mut me = db.connect();
    run(&mut me, "SELECT pg_advisory_lock(7); EXPLAIN SELECT pg_try_advisory_lock(6), pg_advisory_unlock(7)");
    assert_eq!(rows(&mut other, "SELECT pg_try_advisory_xact_lock(6), pg_try_advisory_xact_lock(7)"), "t|f");
    assert_eq!(waits(&mut other, "SELECT pg_advisory_xact_lock(7)", || drop(me)), Ok("SELECT 1".to_string()));
    assert_eq!(rows(&mut db.connect(), "SELECT pg_try_advisory_lock(7)"), "t");
}

/// What ends the wait ends the statement, and nobody has to wait for a session that doesn't want the lock any more.
#[test]
fn a_wait_for_an_advisory_lock_can_be_ended() {
    let db = fresh();
    let (mut me, mut other) = (db.connect(), db.connect());
    run(&mut me, "SELECT pg_advisory_lock(7)");
    for (setting, wanted) in [
        ("", "57014 canceling statement due to user request"),
        ("lock_timeout", "55P03 canceling statement due to lock timeout"),
        ("statement_timeout", "57014 canceling statement due to statement timeout"),
    ] {
        if !setting.is_empty() {
            // Long enough for a slow machine to see it wait
            run(&mut other, &format!("SET {setting} = '500ms'"));
        }
        let stop = other.cancel_token();
        let done = waits(&mut other, &lock_seven(1), || {
            if setting.is_empty() {
                stop.cancel();
            }
        });
        assert_eq!(done, Err(wanted.to_string()));
        // It keeps the one that it had by then.
        assert_eq!(rows(&mut other, "RESET ALL; SELECT pg_advisory_unlock(1), pg_advisory_unlock(7)"), "t|f");
    }
    let mut third = db.connect();
    let done = waits(&mut third, "SELECT pg_advisory_lock(7)", || {
        run(&mut me, "SELECT pg_advisory_unlock(7)");
    });
    assert_eq!(done, Ok("SELECT 1".to_string()));
}

#[test]
fn a_circle_of_waits_can_go_through_an_advisory_lock() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    let stuck = "40P01 deadlock detected";
    // Two locks, whether the sessions keep them or their transactions do
    run(&mut me, "SELECT pg_advisory_lock(1)");
    run(&mut other, "BEGIN; SELECT pg_advisory_xact_lock(2)");
    let done = waits(&mut other, "SELECT pg_advisory_lock(1)", || {
        assert_eq!(error(&mut me, "SELECT pg_advisory_lock(2)"), stuck);
        run(&mut me, "SELECT pg_advisory_unlock(1)");
    });
    assert_eq!(done, Ok("SELECT 1".to_string()));
    run(&mut other, "ROLLBACK; SELECT pg_advisory_unlock(1)");
    // A row, or a table
    for (theirs, mine) in [
        ("UPDATE account SET balance = 5 WHERE id = 1", "UPDATE account SET balance = 6 WHERE id = 1"),
        ("INSERT INTO account VALUES (3, 5)", "DROP TABLE account"),
        ("DROP TABLE account", "INSERT INTO account VALUES (3, 6)"),
    ] {
        run(&mut me, "SELECT pg_advisory_lock(1)");
        run(&mut other, &format!("BEGIN; {theirs}"));
        let done = waits(&mut other, "SELECT pg_advisory_xact_lock(1)", || {
            assert_eq!(error(&mut me, mine), stuck, "{mine}");
            run(&mut me, "SELECT pg_advisory_unlock(1)");
        });
        assert_eq!(done, Ok("SELECT 1".to_string()), "{theirs}");
        run(&mut other, "ROLLBACK");
        // The other way round, whoever asks for the lock closes the circle.
        run(&mut me, "SELECT pg_advisory_lock(1)");
        run(&mut other, &format!("BEGIN; {theirs}"));
        let done = waits(&mut me, mine, || {
            assert_eq!(error(&mut other, "SELECT pg_advisory_xact_lock(1)"), stuck, "{theirs}");
        });
        assert!(done.is_ok(), "{mine} gives {done:?}");
        run(&mut other, "ROLLBACK");
        run(&mut me, "SELECT pg_advisory_unlock(1); DROP TABLE IF EXISTS account");
        (me, other) = accounts(&db);
    }
}

/// Programs can wait for days until they have a lock, for example to take over from another one.
#[test]
fn a_query_waiting_for_an_advisory_lock_keeps_its_read_lock() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    let mut third = db.connect();
    run(&mut me, "SELECT pg_advisory_lock(7)");
    for before in ["SELECT 1", "BEGIN; SELECT * FROM account"] {
        run(&mut other, before);
        let done = waits(&mut other, "SELECT pg_advisory_lock(7), count(*) FROM account", || {
            run(&mut third, "CREATE INDEX i ON account (balance)");
            run(&mut third, "SET lock_timeout = '10s'; UPDATE account SET balance = balance + 1");
            run(&mut third, "SET lock_timeout = '50ms'");
            assert_eq!(error(&mut third, "DROP INDEX i"), "55P03 canceling statement due to lock timeout");
            assert_eq!(third.run("VACUUM").unwrap()[0].notices.len(), 0);
            run(&mut me, "SELECT pg_advisory_unlock(7)");
        });
        assert_eq!(done, Ok("SELECT 1".to_string()));
        run(&mut other, "COMMIT; SELECT pg_advisory_unlock(7)");
        assert_eq!(run(&mut third, "DROP INDEX i"), "DROP INDEX");
        run(&mut me, "SELECT pg_advisory_lock(7)");
    }
}

/// DROP INDEX by itself waits until no transaction is open. One of those can wait for a lock of this very session.
#[test]
fn whoever_has_an_advisory_lock_can_drop_an_index() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    run(&mut me, "CREATE TABLE t (a int); CREATE INDEX i ON t (a); INSERT INTO t VALUES (1)");
    run(&mut me, "SELECT pg_advisory_lock(7)");
    run(&mut other, "BEGIN; UPDATE account SET balance = 5");
    let done = waits(&mut other, "SELECT pg_advisory_lock(7)", || {
        run(&mut me, "SET statement_timeout = '10s'; DROP INDEX i");
        run(&mut me, "SELECT pg_advisory_unlock(7)");
    });
    assert_eq!(done, Ok("SELECT 1".to_string()));
    run(&mut other, "COMMIT");
}

// ---- The log

/// Wherever a crash cuts the log, a transfer has happened as a whole or not at all.
#[test]
fn the_money_is_there_after_a_crash_at_any_byte() {
    let db = fresh();
    let (mut me, _) = accounts(&db);
    let start = db.log_bytes().unwrap().len();
    for _ in 0..3 {
        run(&mut me, "BEGIN; UPDATE account SET balance = balance - 10 WHERE id = 1");
        run(&mut me, "UPDATE account SET balance = balance + 10 WHERE id = 2; COMMIT");
    }
    let log = db.log_bytes().unwrap();
    let mut seen = Vec::new();
    for end in start..=log.len() {
        let cut = Database::on(Memory(log[..end].to_vec())).unwrap();
        let balances = rows(&mut cut.connect(), BALANCES);
        if seen.last() != Some(&balances) {
            seen.push(balances);
        }
    }
    assert_eq!(seen, ["100\n100", "90\n110", "80\n120", "70\n130"]);
}

#[test]
fn vacuum_makes_the_log_short_again() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE gone (a text); INSERT INTO gone VALUES ('x')");
    run(
        &mut me,
        "CREATE TABLE t (id serial PRIMARY KEY, n int UNIQUE); CREATE INDEX ON t (n); INSERT INTO t (n) VALUES (0)",
    );
    for _ in 0..200 {
        run(&mut me, "UPDATE t SET n = n + 1");
    }
    run(&mut me, "DROP TABLE gone");
    let before = db.log_bytes().unwrap().len();
    assert_eq!(run(&mut me, "VACUUM"), "VACUUM");
    let after = db.log_bytes().unwrap().len();
    assert!(after * 10 < before, "{before} bytes became {after}");
    assert_eq!(rows(&mut me, "INSERT INTO t (n) VALUES (0) RETURNING *"), "2|0");
    assert!(error(&mut me, "INSERT INTO t (n) VALUES (200)").starts_with("23505"));
    // The log can't get shorter under a transaction that is open.
    run(&mut db.connect(), "SELECT 1");
    let mut other = db.connect();
    run(&mut other, "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT * FROM t");
    assert_eq!(me.run("VACUUM").unwrap()[0].notices.len(), 1);
    assert_eq!(error(&mut other, "VACUUM"), "25001 VACUUM cannot run inside a transaction block");
}

/// A crash between the engine's index and its row in the catalog leaves an index that nobody can name. If it
/// went on refusing rows, nobody could drop it.
#[test]
fn an_index_without_a_name_is_gone_after_the_next_start() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE t (a int); INSERT INTO t VALUES (1)");
    let number = rows(&mut me, "SELECT number FROM lemma_schema WHERE name = 't'").parse().unwrap();
    for is_last in [true, false] {
        let (mut engine, _) = Db::recover(&db.log_bytes().unwrap());
        engine.create_index(number, vec![0], true);
        if !is_last {
            let xid = engine.begin(false);
            assert!(matches!(engine.insert(xid, number, vec![Value::Int(2)]), Outcome::Row(_)));
            assert_eq!(engine.commit(xid), Outcome::Done);
        }
        let again = Database::on(Memory(engine.log().to_vec())).unwrap();
        assert_eq!(again.recovered().cut > 0, is_last);
        assert_eq!(run(&mut again.connect(), "INSERT INTO t VALUES (1)"), "INSERT 0 1");
        run(&mut again.connect(), "CREATE INDEX ON t (a)");
        let found = rows(&mut reopened(&again).connect(), "SELECT a FROM t WHERE a = 1");
        assert_eq!(found, "1\n1");
    }
}

/// The engine keeps the tables and indexes of a CREATE TABLE that is rolled back, until the log gets shorter. The next
/// start may not take them for something that a crash has broken off, and warn of it.
#[test]
fn a_table_that_is_rolled_back_is_no_damage() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "BEGIN; CREATE TABLE t (a int PRIMARY KEY, b int UNIQUE); ROLLBACK");
    assert_eq!(reopened(&db).recovered().cut, 0);
    run(&mut me, "CREATE TABLE t (a int PRIMARY KEY); INSERT INTO t VALUES (1)");
    run(&mut me, "BEGIN; DROP TABLE t; CREATE TABLE t (b int); CREATE INDEX ON t (b); ROLLBACK");
    let again = reopened(&db);
    assert_eq!((again.recovered().cut, &content(&again)), (0, &content(&db)));
}

/// A newer version may know more types. The table that has one is of no use here, and all others are.
#[test]
fn a_table_with_an_unknown_type_leaves_the_others_alone() {
    let db = fresh();
    run(&mut db.connect(), "CREATE TABLE t (a int); INSERT INTO t VALUES (1)");
    let (mut engine, _) = Db::recover(&db.log_bytes().unwrap());
    let number = Value::Int(engine.create_table(1).unwrap() as i64);
    let text = |it: &str| Value::Text(it.into());
    let row = vec![text("table"), text("moon"), text("moon"), number, text("CREATE TABLE moon (phase lunar)")];
    let xid = engine.begin(false);
    assert!(matches!(engine.insert(xid, 0, row), Outcome::Row(_)));
    assert_eq!(engine.commit(xid), Outcome::Done);
    let again = Database::on(Memory(engine.log().to_vec())).unwrap();
    let mut me = again.connect();
    assert_eq!(rows(&mut me, "SELECT a FROM t"), "1");
    let unread = "0A000 the definition of \"moon\" can't be read by this version of LemmaDB A newer version may have \
                  written it. This one says: type \"lunar\" does not exist";
    let all = "SELECT relname FROM pg_class";
    for sql in ["SELECT * FROM moon", "INSERT INTO moon VALUES (1)", "CREATE INDEX ON moon (phase)", all] {
        assert_eq!(error(&mut me, sql), unread);
    }
    run(&mut me, "CREATE UNIQUE INDEX t_a ON t (a)");
    // A shorter log would lose the table, so the old one stays.
    let before = again.log_bytes().unwrap();
    for sql in ["VACUUM", "DROP INDEX t_a"] {
        assert_eq!(error(&mut me, sql), unread);
    }
    assert_eq!(again.log_bytes().unwrap(), before);
    assert!(error(&mut me, "INSERT INTO t VALUES (1)").starts_with("23505"));
    run(&mut me, "INSERT INTO t VALUES (2)");
    assert_eq!(rows(&mut reopened(&again).connect(), "SELECT a FROM t ORDER BY a"), "1\n2");
    // Its name can be free again.
    run(&mut me, "DROP TABLE moon; CREATE TABLE moon (phase int)");
    assert_eq!(rows(&mut me, "SELECT * FROM moon"), "");
}

// ---- Prepared statements and settings

#[test]
fn a_parameter_gets_its_type_from_where_it_stands() {
    let db = fresh();
    let mut me = pets(&db);
    let find = me.prepare("SELECT name FROM person WHERE id = $1 AND age > $2 + 1", &[]).unwrap();
    assert_eq!(find.params, [Type::Int4, Type::Int4]);
    assert_eq!(find.columns.as_ref().unwrap()[0].kind, Type::Text);
    for (id, wanted) in [(1, "Ada"), (2, "")] {
        let answer = me.execute(&find, &[Value::Int(id), Value::Int(9)]).unwrap();
        me.sync().unwrap();
        assert_eq!(table(&answer), wanted);
    }
    assert!(me.execute(&find, &[Value::Text(b"1".to_vec()), Value::Null]).is_err_and(|error| error.code == "42804"));
    // While it is prepared, no subquery runs. This one would divide by zero then.
    let part =
        "SELECT id, (SELECT 100 / $1) FROM person WHERE id IN (SELECT owner FROM pet WHERE name = $2) ORDER BY id";
    let part = me.prepare(part, &[]).unwrap();
    assert_eq!(part.params, [Type::Int4, Type::Text]);
    let answer = me.execute(&part, &[Value::Int(4), Value::Text(b"Rex".to_vec())]).unwrap();
    assert_eq!(table(&answer), "1|25");
    let with = "WITH RECURSIVE x AS (SELECT $1 * 2 AS n UNION ALL SELECT n + 1 FROM x WHERE n < $2), \
                y AS (SELECT age FROM person WHERE name = $3) SELECT max(n), sum(age) FROM x, y WHERE age > $4";
    let with = me.prepare(with, &[]).unwrap();
    assert_eq!(with.params, [Type::Int4, Type::Int4, Type::Text, Type::Int4]);
    assert_eq!(with.columns.as_ref().unwrap()[1].kind, Type::Int8);
    let answer =
        me.execute(&with, &[Value::Int(2), Value::Int(6), Value::Text(b"Ada".to_vec()), Value::Int(9)]).unwrap();
    assert_eq!(table(&answer), "6|108");
    let uuid = me.prepare("SELECT $1::uuid", &[]).unwrap();
    assert!(me.execute(&uuid, &[Value::Text(vec![1, 2, 3])]).is_err_and(|error| error.code == "42804"));
    let array = me.prepare("SELECT $1::int[]", &[]).unwrap();
    let answer = me.execute(&array, &[array.params[0].parse("{1,NULL}").unwrap()]).unwrap();
    assert_eq!(table(&answer), "{1,NULL}");
    assert!(me.execute(&array, &[Value::Text(vec![1, 2, 3])]).is_err_and(|error| error.code == "42804"));
    assert!(me.prepare("SELECT $1 IS NULL", &[]).is_err_and(|error| error.code == "42P18"));
    assert!(me.prepare("SELECT 1; SELECT 2", &[]).is_err_and(|error| error.code == "42601"));
}

/// Two or more values of a list that name no column get one type together with what is on the left. A lone one is
/// compared by `=`, and for that a varchar is a text.
#[test]
fn parameters_in_a_list_have_the_type_of_the_column() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE t (id int, big bigint, name varchar(5), note text, code char(3), day date)");
    let (int, big, varchar, text) = (Type::Int4, Type::Int8, Type::Varchar(None), Type::Text);
    for (test, wanted) in [
        ("name IN ($1, $2)", vec![varchar, varchar]),
        ("name NOT IN ($1, 'a', $2)", vec![varchar, varchar]),
        ("name IN ($1, $2, note)", vec![varchar, varchar]),
        ("name IN ($1, NULL)", vec![varchar]),
        ("name IN ($1)", vec![text]),
        ("name IN ($1, note)", vec![text]),
        ("note IN ($1, 'a'::varchar)", vec![text]),
        ("code IN ($1, $2)", vec![Type::Char(None), Type::Char(None)]),
        ("id IN ($1, big)", vec![int]),
        ("id IN ($1, 5000000000)", vec![big]),
        ("day IN ($1, $2)", vec![Type::Date, Type::Date]),
        ("$1 IN ($2, 'a'::varchar)", vec![text, varchar]),
    ] {
        let find = me.prepare(&format!("SELECT id FROM t WHERE {test}"), &[]).unwrap();
        assert_eq!(find.params, wanted, "{test}");
    }
}

/// Drivers send statements one by one and then a Sync, which commits them together.
#[test]
fn prepared_statements_are_one_transaction_until_the_next_sync() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    let pay = me.prepare("UPDATE account SET balance = balance + $1 WHERE id = $2", &[]).unwrap();
    me.execute(&pay, &[Value::Int(-10), Value::Int(1)]).unwrap();
    me.execute(&pay, &[Value::Int(10), Value::Int(2)]).unwrap();
    assert_eq!((me.status(), rows(&mut other, BALANCES)), (Status::Idle, "100\n100".to_string()));
    me.sync().unwrap();
    assert_eq!(rows(&mut other, BALANCES), "90\n110");
    me.execute(&pay, &[Value::Int(-10), Value::Int(1)]).unwrap();
    // The protocol calls this for an error of its own.
    me.fail().unwrap();
    me.sync().unwrap();
    assert_eq!(rows(&mut other, BALANCES), "90\n110");
    me.execute(&pay, &[Value::Int(-10), Value::Int(1)]).unwrap();
    me.execute_and_sync(&pay, &[Value::Int(10), Value::Int(2)]).unwrap();
    assert_eq!(rows(&mut other, BALANCES), "80\n120");
    run(&mut me, "BEGIN");
    me.execute_and_sync(&pay, &[Value::Int(-10), Value::Int(1)]).unwrap();
    assert_eq!((me.status(), run(&mut me, "ROLLBACK")), (Status::Open, "ROLLBACK".to_string()));
    assert_eq!(rows(&mut other, BALANCES), "80\n120");
    let all = me.prepare("SELECT * FROM account", &[]).unwrap();
    run(&mut me, "DROP TABLE account; CREATE TABLE account (id text)");
    assert!(me.execute(&all, &[]).is_err_and(|error| error.message == "cached plan must not change result type"));
}

/// To prepare a statement in a transaction has its snapshot taken, and the table that it writes to stays there.
#[test]
fn a_transaction_begins_with_the_first_statement_that_is_prepared() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    run(&mut me, "BEGIN ISOLATION LEVEL REPEATABLE READ");
    me.prepare("SELECT 1", &[]).unwrap();
    run(&mut other, "DELETE FROM account WHERE id = 1");
    assert_eq!(rows(&mut me, BALANCES), "100\n100");
    run(&mut me, "COMMIT; BEGIN");
    let add = me.prepare("INSERT INTO account VALUES ($1, 0)", &[]).unwrap();
    let dropped = waits(&mut other, "DROP TABLE account", || {
        me.execute(&add, &[Value::Int(3)]).unwrap();
        run(&mut me, "COMMIT");
    });
    assert_eq!(dropped, Ok("DROP TABLE".to_string()));
}

/// Many drivers send the zone of their machine as they connect. One that isn't there is an error, and never UTC.
#[test]
fn a_session_has_a_time_zone_of_its_own() {
    let db = fresh();
    let (mut me, mut other) = (db.connect(), db.connect());
    me.configure("TimeZone", "europe/berlin").unwrap();
    let wrong = "ERROR 22023: invalid value for parameter \"TimeZone\": \"Mars/Base\"";
    assert_eq!(me.configure("TimeZone", "Mars/Base").unwrap_err().to_string(), wrong);
    run(
        &mut me,
        "CREATE TABLE t (at timestamptz); INSERT INTO t VALUES ('2024-07-01 12:00:00'); SET timezone = 'America/Chicago'",
    );
    assert_eq!(rows(&mut me, "SELECT at FROM t"), "2024-07-01 05:00:00-05");
    run(&mut me, "RESET timezone");
    assert_eq!(rows(&mut me, "SELECT at, current_setting('timezone') FROM t"), "2024-07-01 12:00:00+02|Europe/Berlin");
    assert_eq!(rows(&mut other, "SELECT at, current_setting('timezone') FROM t"), "2024-07-01 10:00:00+00|UTC");
}

#[test]
fn a_setting_belongs_to_its_session() {
    let db = fresh();
    let (mut me, mut other) = (db.connect(), db.connect());
    run(&mut me, "SET application_name = 'mine'");
    assert_eq!(rows(&mut me, "SHOW application_name"), "mine");
    assert_eq!(rows(&mut other, "SHOW application_name"), "");
    run(&mut me, "BEGIN; SET application_name = 'other'; ROLLBACK");
    assert_eq!(rows(&mut me, "SHOW application_name"), "mine");
    run(&mut me, "SET default_transaction_isolation = 'repeatable read'");
    assert_eq!(rows(&mut me, "SHOW transaction_isolation"), "repeatable read");
    assert!(rows(&mut me, "SHOW ALL").contains("\ntransaction_isolation|repeatable read|\n"));
    run(&mut me, "RESET ALL");
    assert_eq!(rows(&mut me, "SHOW transaction_isolation"), "read committed");
    run(&mut me, "SET search_path = tenant");
    assert_eq!(rows(&mut me, "SELECT current_schema() IS NULL"), "t");
    run(&mut me, "RESET search_path");
    assert!(error(&mut me, "SET transaction_timeout = '5s'").starts_with("0A000 a time limit for a transaction"));
    assert_eq!(
        error(&mut me, "SET timezone = 'Mars/Base'"),
        "22023 invalid value for parameter \"TimeZone\": \"Mars/Base\""
    );
    assert_eq!(error(&mut me, "SHOW nosuch"), "42704 unrecognized configuration parameter \"nosuch\"");
    assert_eq!(error(&mut me, "SET server_version = '1'"), "55P02 parameter \"server_version\" cannot be changed");
}

/// Nobody but the client knows what these are for, so it could keep anything in them.
#[test]
fn a_session_has_1_mib_for_settings_of_its_own() {
    let db = fresh();
    let mut me = db.connect();
    let full = "54000 a session can't keep more than 1 MiB in settings of its own in LemmaDB";
    let set = |name: &str, size: usize| format!("SET {name} = '{}'", "x".repeat(size));
    run(&mut me, &set("shop.large", 600_000));
    assert_eq!(error(&mut me, &set("shop.other", 500_000)), full);
    assert_eq!(error(&mut me, "SHOW shop.other"), "42704 unrecognized configuration parameter \"shop.other\"");
    // One that gets another value needs no room for both. The names count too, and stay when the values go.
    run(&mut me, &set("shop.large", 1_000_000));
    let long = format!("SELECT set_config('shop.{}', '', false)", "x".repeat(50_000));
    assert_eq!(error(&mut me, &long), full);
    assert_eq!(rows(&mut me, "SELECT length(current_setting('shop.large'))"), "1000000");
    run(&mut me, &format!("RESET ALL; {long}"));
    assert_eq!(error(&mut me, &set("shop.large", 1_000_000)), full);
    run(&mut me, &set("shop.large", 990_000));
}

#[test]
fn short_dates_do_not_change_a_stored_rule_in_another_session() {
    let db = fresh();
    let mut first = db.connect();
    let mut second = db.connect();
    run(&mut first, "SET DateStyle TO 'ISO, DMY'");
    run(&mut first, "CREATE TABLE t (d date DEFAULT '01/02/03', CHECK (d >= '01/02/03'))");
    run(&mut second, "INSERT INTO t DEFAULT VALUES");
    assert!(error(&mut second, "INSERT INTO t VALUES ('01/31/03')").starts_with("23514"));
    assert_eq!(rows(&mut first, "SELECT d FROM t"), "2003-02-01");
    assert_eq!(rows(&mut first, "SELECT '01/02/03'::date"), "2003-02-01");
    assert_eq!(rows(&mut second, "SELECT '01/02/03'::date"), "2003-01-02");
}

#[test]
fn a_small_cache_keeps_every_subquery_answer_needed_for_writes() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "SET work_mem TO '64kB'");
    run(&mut me, "CREATE TABLE t (id int, v text)");
    run(&mut me, "INSERT INTO t VALUES (1, 'a'), (2, 'b')");
    run(&mut me, "UPDATE t SET v = (SELECT repeat(t.v, 70000))");
    assert_eq!(rows(&mut me, "SELECT id, length(v), left(v, 1) FROM t ORDER BY id"), "1|70000|a\n2|70000|b");
}

/// Everything here runs with the 2 MB of stack that a thread has, also in a build without optimization.
#[test]
fn a_json_can_be_deep() {
    let db = fresh();
    let mut me = db.connect();
    let too_deep = "54001 stack depth limit exceeded A JSON value can be 1000 levels deep in LemmaDB.";
    run(&mut me, "CREATE TABLE deep (j jsonb, path text[])");
    for (open, close, step) in [("[", "]", "0"), ("{\"a\":", "}", "a")] {
        let nest = |levels: usize| format!("{}1.50{}", open.repeat(levels), close.repeat(levels));
        run(&mut me, "TRUNCATE deep");
        run(&mut me, &format!("INSERT INTO deep VALUES ('{}', array_fill('{step}'::text, ARRAY[1000]))", nest(1000)));
        let same = "SELECT j = j, j @> j, j::text::json::jsonb = j, j::text::json #>> path, j #>> path, j #- path @> j,
            j #- path <@ j FROM deep";
        assert_eq!(rows(&mut me, same), "t|t|t|1.50|1.50|f|t");
        let set = |steps: usize, new: String| format!("SELECT jsonb_set(j, path[1:{steps}], '{new}') = j FROM deep");
        for (steps, levels) in [(1000, 0), (999, 1), (500, 500)] {
            assert_eq!(rows(&mut me, &set(steps, nest(levels))), "t");
            assert_eq!(error(&mut me, &set(steps, nest(levels + 1))), too_deep);
        }
        for kind in ["json", "jsonb"] {
            for text in [nest(1001), open.repeat(10_000_000)] {
                assert_eq!(error(&mut me, &format!("SELECT '{text}'::{kind}")), too_deep);
            }
        }
    }
    // The object that is left there now would stand in an array, and so nothing gets deeper than what is read again.
    assert_eq!(error(&mut me, "SELECT '[]' || j FROM deep"), too_deep);
    let double = "UPDATE deep SET j = j || j";
    run(&mut me, &format!("UPDATE deep SET j = '[\"{}\"]'", "a".repeat(5 << 20)));
    run(&mut me, double);
    run(&mut me, double);
    run(&mut me, double);
    assert_eq!(error(&mut me, double), "54000 a jsonb can't have more than 64 MiB in LemmaDB");
}

/// Each step of a path can walk over the whole value, and a short number can have a great many digits.
#[test]
fn a_large_json_keeps_to_the_limits() {
    let db = fresh();
    let mut me = db.connect();
    let list = format!("[1{}]", ",1".repeat(1_000_000));
    let deep = format!("{}{list}{}", "[".repeat(900), "]".repeat(900));
    run(&mut me, "CREATE TABLE large (deep jsonb, list jsonb, row jsonb, path text[], back text[], keys text[])");
    run(&mut me, "INSERT INTO large (path) VALUES (array_fill('0'::text, ARRAY[901]))");
    run(&mut me, &format!("UPDATE large SET deep = '{deep}', list = '{list}', row = '{{\"a\": {deep}}}'"));
    run(&mut me, "UPDATE large SET back = array_fill('-1'::text, ARRAY[901])");
    run(&mut me, "UPDATE large SET keys = (SELECT array_agg('x' || i) FROM generate_series(1, 10000) i)");
    let queries = [
        "SELECT deep::json #>> back FROM large",
        "SELECT list ?| keys FROM large",
        "SELECT r.a FROM large, jsonb_to_record(row) AS r(a int[])",
    ];
    run(&mut me, "SET statement_timeout = 300");
    for query in queries {
        let start = Instant::now();
        assert_eq!(error(&mut me, query), "57014 canceling statement due to statement timeout", "{query}");
        assert!(start.elapsed().as_secs() < 5, "{query}");
    }
    run(&mut me, "RESET statement_timeout");
    // These go through the value once, however long the path is.
    let once = "SELECT deep #> path, deep #> back, deep::json #> path, jsonb_set(deep, path, '1') = deep,
        length((deep #- path)::text), length(jsonb_insert(deep, back, '2.50', true)::text) FROM large";
    assert_eq!(rows(&mut me, once), "1|1|1|t|3001800|3001809");
    // An entry can be a single byte, and a list of them all would take many times the memory of the value.
    run(&mut me, "CREATE TABLE nulls (j jsonb)");
    run(&mut me, "INSERT INTO nulls VALUES (('[' || repeat('null,', 2100000) || '1]')::jsonb)");
    let lengths = "SELECT jsonb_array_length(j || j || '1'), jsonb_array_length(j - 0), jsonb_array_length(j - 'a'), j -> -1, j ? 'a'
        FROM nulls";
    assert_eq!(rows(&mut me, lengths), "4200003|2100000|2100001|1|f");
    for query in ["jsonb_array_elements(j)", "json_array_elements(j::json)", "jsonb_to_record(j || '{}') AS r(a int)"] {
        let too_many = "54000 array size exceeds the maximum allowed (2000000)";
        let query = format!("SELECT count(*) FROM nulls, {query}");
        let expected =
            if query.contains("record") { "22023 cannot call populate_composite on an array" } else { too_many };
        assert_eq!(error(&mut me, &query), expected);
    }
    let too_large = "54000 a jsonb can't have more than 64 MiB in LemmaDB";
    let numbers = |count: usize| format!("('[' || repeat('1e131071,', {count}) || '1]')::jsonb");
    assert_eq!(error(&mut me, &format!("SELECT {}", numbers(512))), too_large);
    assert_eq!(error(&mut me, &format!("SELECT x || x FROM (SELECT {}) AS t(x)", numbers(300))), too_large);
    assert_eq!(rows(&mut me, &format!("SELECT length({}::text)", numbers(20))), "2621483");
    let pretty = error(&mut me, "SELECT jsonb_pretty(deep) FROM large");
    assert_eq!(pretty, "54000 an expression can't make a text of more than 64 MiB in LemmaDB");
}

#[test]
fn for_update_rechecks_the_original_rows_after_waiting() {
    for (change, expected) in [
        ("UPDATE account SET balance = 90 WHERE id = 1", "90"),
        ("UPDATE account SET balance = 0 WHERE id = 1", "100"),
        ("DELETE FROM account WHERE id = 1", "100"),
    ] {
        let db = fresh();
        let (mut me, mut other) = accounts(&db);
        run(&mut me, "BEGIN");
        run(&mut me, change);
        let sql = "SELECT balance FROM account WHERE balance > 0 ORDER BY id LIMIT 1 FOR UPDATE";
        let done = work_waits(
            other.cancel_token(),
            || other.run(sql).map(|a| a[0].text(0, 0).unwrap()),
            || {
                run(&mut me, "INSERT INTO account VALUES (0, 5); COMMIT");
            },
        );
        assert_eq!(done, Ok(expected.to_string()));
    }
}

#[test]
fn for_update_keeps_only_locks_before_the_savepoint() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    run(&mut me, "BEGIN; SELECT * FROM account WHERE id = 1 FOR UPDATE; SAVEPOINT s");
    run(&mut me, "SELECT * FROM account ORDER BY id FOR UPDATE");
    assert_eq!(rows(&mut other, BALANCES), "100\n100");
    let done = waits(&mut other, "UPDATE account SET balance = 0 WHERE id = 2", || {
        run(&mut me, "ROLLBACK TO s");
    });
    assert_eq!(done, Ok("UPDATE 1".to_string()));
    let done = waits(&mut other, "DELETE FROM account WHERE id = 1", || {
        run(&mut me, "ROLLBACK");
    });
    assert_eq!(done, Ok("DELETE 1".to_string()));
}

#[test]
fn for_update_refuses_a_row_changed_since_the_snapshot() {
    for (change, action) in [("DELETE FROM account", "delete"), ("UPDATE account SET balance = 0", "update")] {
        let db = fresh();
        let (mut me, mut other) = accounts(&db);
        run(&mut me, "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT * FROM account");
        run(&mut other, "BEGIN");
        run(&mut other, change);
        let done = waits(&mut me, "SELECT * FROM account FOR UPDATE", || {
            run(&mut other, "COMMIT");
        });
        assert_eq!(done, Err(format!("40001 could not serialize access due to concurrent {action}")));
    }
}

#[test]
fn nowait_names_the_table_and_skipped_rows_do_not_count_toward_the_limit() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    run(&mut me, "BEGIN; SELECT * FROM account WHERE id = 1 FOR UPDATE");
    run(&mut other, "SET lock_timeout = '1s'; BEGIN; SAVEPOINT s");
    let sql = "SELECT id FROM account a ORDER BY id LIMIT 1 FOR UPDATE OF a";
    let busy = "55P03 could not obtain lock on row in relation \"account\"";
    assert_eq!(error(&mut other, &format!("{sql} NOWAIT")), busy);
    run(&mut other, "ROLLBACK TO s");
    assert_eq!(rows(&mut other, &format!("{sql} SKIP LOCKED")), "2");
    assert_eq!(rows(&mut me, "SELECT id FROM account ORDER BY id FOR UPDATE SKIP LOCKED"), "1");
    run(&mut me, "ROLLBACK");
    assert_eq!(rows(&mut other, &format!("{sql} NOWAIT")), "1");
    run(&mut other, "COMMIT");
}

#[test]
fn row_locks_conflict_as_in_postgres() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    let modes = ["KEY SHARE", "SHARE", "NO KEY UPDATE", "UPDATE"];
    let busy = "55P03 could not obtain lock on row in relation \"account\"";
    run(&mut other, "SET lock_timeout = '1s'");
    for (held, conflicts) in modes.iter().zip(["...X", "..XX", ".XXX", "XXXX"]) {
        run(&mut me, &format!("BEGIN; SELECT id FROM account WHERE id = 1 FOR {held}"));
        for (asked, conflict) in modes.iter().zip(conflicts.chars()) {
            let sql = format!("SELECT id FROM account WHERE id = 1 FOR {asked} NOWAIT");
            if conflict == 'X' {
                assert_eq!(error(&mut other, &sql), busy, "{held} and {asked}");
            } else {
                assert_eq!(rows(&mut other, &sql), "1", "{held} and {asked}");
            }
        }
        run(&mut me, "ROLLBACK");
    }
}

#[test]
fn a_locking_read_reports_the_delete_that_it_waited_for() {
    let db = fresh();
    let (mut reader, mut writer) = accounts(&db);
    run(&mut reader, "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT * FROM account; SAVEPOINT s");
    run(&mut writer, "BEGIN; DELETE FROM account WHERE id = 1");
    let done = waits(&mut reader, "SELECT * FROM account WHERE id = 1 FOR SHARE", || {
        run(&mut writer, "COMMIT");
    });
    assert_eq!(done, Err("40001 could not serialize access due to concurrent delete".to_string()));
    assert_eq!(rows(&mut reader, "ROLLBACK TO s; SELECT count(*) FROM account"), "2");
    assert_eq!(rows(&mut reader, "ROLLBACK; SELECT count(*) FROM account"), "1");
}

#[test]
fn key_share_checks_later_versions_after_a_non_key_update() {
    let db = fresh();
    let (mut writer, mut reader) = accounts(&db);
    for (action, end, expected) in [
        ("DELETE FROM account", "ROLLBACK", "1|100"),
        ("SELECT * FROM account FOR UPDATE", "COMMIT", "1|100"),
        ("UPDATE account SET id = 3 WHERE id = 1; UPDATE account SET id = 1 WHERE id = 3", "COMMIT", "1|101"),
        ("UPDATE account SET id = 3 WHERE id = 1", "COMMIT", "3|101"),
    ] {
        run(&mut writer, "BEGIN; UPDATE account SET balance = 101 WHERE id = 1");
        run(&mut writer, action);
        let sql = "SELECT id, balance FROM account WHERE id <> 2 FOR KEY SHARE NOWAIT";
        let stop = reader.cancel_token();
        let done = work_waits(
            stop,
            || reader.run(sql).map(|answers| table(&answers[0])),
            || {
                run(&mut writer, end);
            },
        );
        assert_eq!(done, Ok(expected.to_string()));
        run(&mut writer, "UPDATE account SET balance = 100 WHERE id = 1");
    }
}

#[test]
fn key_share_allows_a_change_that_keeps_the_key() {
    let db = fresh();
    let (mut me, mut other) = accounts(&db);
    run(&mut me, "BEGIN; SELECT * FROM account WHERE id = 1 FOR KEY SHARE");
    run(&mut other, "SET lock_timeout = '1s'; UPDATE account SET balance = 9 WHERE id = 1");
    run(&mut me, "SAVEPOINT s; SELECT * FROM account WHERE id = 1 FOR UPDATE; ROLLBACK TO s");
    run(&mut other, "UPDATE account SET balance = 8 WHERE id = 1");
    let done = waits(&mut other, "UPDATE account SET id = 3 WHERE id = 1", || {
        run(&mut me, "COMMIT");
    });
    assert_eq!(done, Ok("UPDATE 1".to_string()));
}

#[test]
fn serializable_writers_validate_the_snapshot_at_commit() {
    let db = fresh();
    let (mut a, mut b) = accounts(&db);
    for (session, id) in [(&mut a, 1), (&mut b, 2)] {
        run(session, "BEGIN ISOLATION LEVEL SERIALIZABLE");
        assert_eq!(rows(session, "SHOW transaction_isolation"), "serializable");
        assert_eq!(rows(session, "SELECT sum(balance) FROM account"), "200");
        run(session, &format!("UPDATE account SET balance=balance-150 WHERE id={id}"));
    }
    run(&mut a, "COMMIT");
    assert!(error(&mut b, "COMMIT").starts_with("40001 "));
    assert_eq!(rows(&mut b, BALANCES), "-50\n100");
    run(&mut b, "BEGIN ISOLATION LEVEL SERIALIZABLE READ ONLY DEFERRABLE");
    assert_eq!(rows(&mut b, BALANCES), "-50\n100");
    run(&mut a, "UPDATE account SET balance=0 WHERE id=1");
    assert_eq!(rows(&mut b, BALANCES), "-50\n100");
    run(&mut b, "COMMIT");
    assert_eq!(rows(&mut b, BALANCES), "0\n100");
}

#[test]
fn serializable_phantoms_and_sequences() {
    let db = fresh();
    let (mut a, mut b) = accounts(&db);
    run(&mut a, "CREATE TABLE seats (id serial PRIMARY KEY, n integer)");
    run(&mut a, "BEGIN ISOLATION LEVEL SERIALIZABLE");
    assert_eq!(rows(&mut a, "SELECT count(*) FROM seats WHERE n=3"), "0");
    run(&mut b, "INSERT INTO seats(n) VALUES(3)");
    run(&mut a, "SAVEPOINT s; INSERT INTO seats(n) VALUES (3); ROLLBACK TO s; INSERT INTO seats(n) VALUES (3)");
    assert!(error(&mut a, "COMMIT").starts_with("40001 "));
    run(&mut a, "BEGIN; SET TRANSACTION ISOLATION LEVEL SERIALIZABLE; INSERT INTO seats(n) VALUES (2); COMMIT");
    assert_eq!(rows(&mut b, "SELECT n FROM seats ORDER BY n"), "2\n3");
}

#[test]
fn concurrent_null_keys() {
    let db = fresh();
    let (mut a, mut b) = accounts(&db);
    run(&mut a, "CREATE TABLE keys_test (n int UNIQUE NULLS NOT DISTINCT)");
    run(&mut a, "BEGIN; INSERT INTO keys_test VALUES (NULL)");
    run(&mut b, "SET lock_timeout='10ms'");
    assert!(error(&mut b, "INSERT INTO keys_test VALUES (NULL)").starts_with("55P03 "));
    run(&mut a, "ROLLBACK");
    run(&mut a, "BEGIN ISOLATION LEVEL REPEATABLE READ");
    assert_eq!(rows(&mut a, "SELECT count(*) FROM keys_test"), "0");
    run(&mut b, "INSERT INTO keys_test VALUES (NULL)");
    assert!(error(&mut a, "INSERT INTO keys_test VALUES (NULL)").starts_with("40001 "));
    run(&mut a, "ROLLBACK");
    assert!(error(&mut a, "INSERT INTO keys_test VALUES (NULL)").starts_with("23505 "));
    assert_eq!(rows(&mut a, "SELECT count(*) FROM keys_test"), "1");
}

#[test]
fn enum_definitions_survive_compaction_and_restart() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TYPE signal AS ENUM ('z','a')");
    run(&mut me, "BEGIN; SAVEPOINT sp; ALTER TYPE signal ADD VALUE 'b'; ROLLBACK TO sp; COMMIT");
    run(&mut me, "ALTER TYPE signal ADD VALUE 'm' BEFORE 'a'");
    run(&mut me, "ALTER TYPE signal RENAME VALUE 'm' TO 'high'");
    run(&mut me, "VACUUM");
    let db = Database::on(Memory(db.log_bytes().unwrap())).unwrap();
    let mut me = db.connect();
    assert_eq!(rows(&mut me, "SELECT enum_range(NULL::signal), 'z'::signal < 'high'"), "{z,high,a}|t");
    run(&mut me, "DROP TYPE signal");
    assert!(error(&mut me, "SELECT 'z'::signal").starts_with("42704 "));
}

#[test]
fn moved_types_preserve_ids_and_checks_on_all_columns() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE SCHEMA warehouse; CREATE SCHEMA inventory");
    run(&mut me, "CREATE TYPE warehouse.phase AS ENUM ('new', 'sold')");
    run(&mut me, "ALTER TYPE warehouse.phase ADD VALUE 'held' BEFORE 'sold'");
    run(&mut me, "CREATE DOMAIN warehouse.qty AS int NOT NULL DEFAULT 2 CHECK (VALUE > 0)");
    run(&mut me, "CREATE TABLE cart (a warehouse.qty, b warehouse.qty DEFAULT 4)");
    run(&mut me, "CREATE TABLE warehouse.line (n warehouse.qty)");
    run(&mut me, "INSERT INTO cart DEFAULT VALUES");
    let before = rows(&mut me, "SELECT 'warehouse.qty'::regtype::oid, 'warehouse.phase'::regtype::oid");
    run(&mut me, "BEGIN; ALTER TYPE warehouse.phase SET SCHEMA inventory");
    run(&mut me, "ALTER DOMAIN warehouse.qty RENAME TO units; SAVEPOINT s");
    run(&mut me, "ALTER DOMAIN warehouse.units SET SCHEMA public; ROLLBACK TO s");
    run(&mut me, "ALTER DOMAIN warehouse.units SET SCHEMA inventory; COMMIT");
    run(&mut me, "ALTER DOMAIN inventory.units ADD CHECK (VALUE < 8)");
    assert_eq!(before, rows(&mut me, "SELECT 'inventory.units'::regtype::oid, 'inventory.phase'::regtype::oid"));
    run(&mut me, "CREATE DOMAIN warehouse.qty AS int CHECK (VALUE < 0)");
    assert!(error(&mut me, "ALTER DOMAIN inventory.units RENAME TO phase").starts_with("42710 "));
    for compact in [false, true] {
        if compact {
            run(&mut me, "VACUUM");
        }
        let copy = reopened(&db);
        let mut other = copy.connect();
        let query = "SELECT a,b,pg_typeof(a),pg_typeof(b),enum_range(NULL::inventory.phase) FROM cart";
        assert_eq!(rows(&mut other, query), "2|4|inventory.units|inventory.units|{new,held,sold}");
        assert_eq!(rows(&mut other, "INSERT INTO cart DEFAULT VALUES RETURNING a,b"), "2|4");
        assert!(error(&mut other, "INSERT INTO cart VALUES(1,0)").contains("qty_check"));
        assert!(error(&mut other, "INSERT INTO warehouse.line VALUES(8)").contains("units_check"));
        assert!(error(&mut other, "DROP DOMAIN inventory.units").starts_with("2BP01 "));
        run(&mut other, "DROP DOMAIN warehouse.qty");
    }
}

#[test]
fn named_types_keep_their_bindings_across_restart_and_vacuum() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE SCHEMA stock; CREATE TYPE stock.stage AS ENUM ('a','c')");
    run(&mut me, "ALTER TYPE stock.stage ADD VALUE 'b' BEFORE 'c'");
    run(&mut me, "CREATE DOMAIN qty AS int CHECK (VALUE < 0)");
    run(&mut me, "CREATE DOMAIN stock.qty AS int DEFAULT 4 CHECK (VALUE > 0)");
    run(&mut me, "SET search_path = stock, public; CREATE TABLE public.cart (n qty); RESET search_path");
    run(&mut me, "CREATE TABLE stock.items (n stock.qty); INSERT INTO cart DEFAULT VALUES");
    run(&mut me, "BEGIN; ALTER DOMAIN stock.qty ADD CHECK (VALUE < 5); ROLLBACK");
    run(&mut me, "INSERT INTO cart VALUES (6)");
    let query = "SELECT pg_typeof(n), n, enum_range(NULL::stock.stage) FROM cart ORDER BY n";
    for compact in [false, true] {
        if compact {
            run(&mut me, "VACUUM");
        }
        let copy = reopened(&db);
        let mut other = copy.connect();
        assert_eq!(rows(&mut other, query), "stock.qty|4|{a,b,c}\nstock.qty|6|{a,b,c}");
        assert!(error(&mut other, "INSERT INTO cart VALUES (-1)").starts_with("23514 "));
        assert!(error(&mut other, "DROP SCHEMA stock CASCADE").starts_with("0A000 "));
        assert_eq!(rows(&mut other, "INSERT INTO stock.items DEFAULT VALUES RETURNING n"), "4");
        run(&mut other, "DROP TABLE cart; DROP SCHEMA stock CASCADE");
        assert_eq!(rows(&mut other, "SELECT (-2)::qty, to_regtype('stock.stage')"), "-2|");
        let copy = reopened(&copy);
        assert_eq!(rows(&mut copy.connect(), "SELECT to_regtype('stock.qty') IS NULL"), "t");
    }
}

#[test]
fn scalar_functions_survive_restart_and_reject_statement_bodies() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE FUNCTION triple(int) RETURNS int LANGUAGE sql AS 'SELECT $1*3'");
    run(&mut me, "CREATE TABLE keep (n int); INSERT INTO keep VALUES (7)");
    assert!(
        me.run("CREATE OR REPLACE FUNCTION triple(int) RETURNS int LANGUAGE sql AS 'SELECT 1; DELETE FROM keep'")
            .is_err()
    );
    assert!(me.run("CREATE FUNCTION recurse(int) RETURNS int LANGUAGE sql AS 'SELECT recurse($1)'").is_err());
    run(&mut me, "VACUUM");
    let db = Database::on(Memory(db.log_bytes().unwrap())).unwrap();
    let mut me = db.connect();
    assert_eq!(rows(&mut me, "SELECT triple(n) FROM keep"), "21");
    run(&mut me, "DROP FUNCTION triple(int)");
    assert!(error(&mut me, "SELECT triple(1)").starts_with("42883 "));
}

#[test]
fn function_queries_recheck_the_callers_access_and_survive_restart() {
    let db = fresh();
    let mut me = db.connect();
    run(
        &mut me,
        "SET check_function_bodies = off;
         CREATE FUNCTION find_code(int) RETURNS text LANGUAGE sql AS 'SELECT code FROM entries WHERE id=$1';
         SET check_function_bodies = on;
         CREATE TABLE entries(id int PRIMARY KEY, code text);
         INSERT INTO entries VALUES (1,'first');
         CREATE ROLE lookup_reader;
         GRANT SELECT ON entries TO lookup_reader",
    );
    run(&mut me, "VACUUM");
    let db = reopened(&db);
    let mut me = db.connect();
    run(&mut me, "SET ROLE lookup_reader");
    let prepared = me.prepare("SELECT find_code($1)", &[Some(Type::Int4)]).unwrap();
    let execute = |me: &mut Connection| me.execute_and_sync(&prepared, &[Value::Int(1)]);
    assert_eq!(table(&execute(&mut me).unwrap()), "first");
    run(&mut db.connect(), "REVOKE SELECT ON entries FROM lookup_reader");
    assert_eq!(execute(&mut me).err().unwrap().code, "42501");
    run(&mut db.connect(), "GRANT SELECT(id) ON entries TO lookup_reader");
    assert_eq!(execute(&mut me).err().unwrap().code, "42501");
    run(&mut db.connect(), "GRANT SELECT(code) ON entries TO lookup_reader; UPDATE entries SET code='second'");
    assert_eq!(table(&execute(&mut me).unwrap()), "second");
}

#[test]
fn function_queries_reject_writes_calls_and_row_locks() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE amounts(n int); INSERT INTO amounts VALUES(7)");
    for body in [
        "SELECT n FROM amounts; DELETE FROM amounts",
        "SELECT n FROM amounts FOR UPDATE",
        "SELECT lookup_value() FROM amounts",
        "SELECT n FROM amounts WHERE random() > 0",
        "SELECT n FROM amounts, amounts AS other",
    ] {
        let sql = format!("CREATE FUNCTION lookup_value() RETURNS int LANGUAGE sql AS '{body}'");
        assert!(error(&mut me, &sql).starts_with("0A000 "), "{sql}");
    }
    run(&mut me, "CREATE FUNCTION lookup_value() RETURNS int LANGUAGE sql AS 'SELECT n FROM amounts'");
    assert!(error(&mut me, "INSERT INTO amounts VALUES(lookup_value())").starts_with("0A000 "));
    assert_eq!(rows(&mut me, "SELECT n,lookup_value() FROM amounts"), "7|7");
}

#[test]
fn functions_keep_their_signatures_and_trigger_bindings_through_vacuum() {
    let db = fresh();
    let mut me = db.connect();
    run(
        &mut me,
        "CREATE ROLE developer;
         CREATE SCHEMA tools AUTHORIZATION developer;
         CREATE TABLE tally(n int);
         CREATE VIEW totals AS SELECT n FROM tally;
         SET ROLE developer;
         CREATE FUNCTION tools.step(int) RETURNS int LANGUAGE sql AS 'SELECT $1+1';
         CREATE FUNCTION tools.step(text) RETURNS text LANGUAGE sql AS 'SELECT upper($1)';
         CREATE FUNCTION tools.step() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN NEW.n := NEW.n+3; RETURN NEW; END';
         RESET ROLE;
         SET search_path=tools,public;
         CREATE TRIGGER first BEFORE INSERT ON tally FOR EACH ROW EXECUTE FUNCTION step();
         RESET search_path;
         ALTER SCHEMA tools RENAME TO counting",
    );
    for db in [reopened(&db), {
        run(&mut me, "VACUUM");
        reopened(&db)
    }] {
        let mut me = db.connect();
        assert_eq!(rows(&mut me, "SELECT count(*) FROM pg_proc WHERE proname='step'"), "3");
        assert_eq!(rows(&mut me, "SELECT counting.step(4),counting.step('abc')"), "5|ABC");
        assert_eq!(rows(&mut me, "INSERT INTO tally VALUES(7) RETURNING n"), "10");
        run(&mut me, "SET ROLE developer; DROP FUNCTION counting.step(int); RESET ROLE");
        assert!(error(&mut me, "DROP FUNCTION counting.step()").starts_with("2BP01 "));
        run(&mut me, "BEGIN; DROP SCHEMA counting CASCADE");
        assert_eq!(rows(&mut me, "INSERT INTO tally VALUES(7) RETURNING n"), "7");
        run(&mut me, "ROLLBACK");
        assert_eq!(rows(&mut me, "INSERT INTO tally VALUES(7) RETURNING n"), "10");
    }
}

#[test]
fn function_replacement_is_visible_only_after_commit() {
    let db = fresh();
    let (mut writer, mut reader) = (db.connect(), db.connect());
    run(
        &mut writer,
        "CREATE SCHEMA calc; CREATE FUNCTION calc.multiply_input(int) RETURNS int LANGUAGE sql AS 'SELECT $1*2'",
    );
    assert_eq!(rows(&mut reader, "SELECT calc.multiply_input(1)"), "2");
    run(
        &mut writer,
        "BEGIN; CREATE OR REPLACE FUNCTION calc.multiply_input(int) RETURNS int LANGUAGE sql AS 'SELECT $1*3'",
    );
    assert_eq!(rows(&mut reader, "SELECT calc.multiply_input(1)"), "2");
    assert_eq!(rows(&mut writer, "SELECT calc.multiply_input(1)"), "3");
    run(&mut writer, "COMMIT");
    assert_eq!(rows(&mut reader, "SELECT calc.multiply_input(1)"), "3");
}

#[test]
fn triggers_survive_restart_and_protect_the_function() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE counts(id int PRIMARY KEY, n int)");
    run(
        &mut me,
        "CREATE FUNCTION advance() RETURNS trigger LANGUAGE plpgsql AS 'BEGIN NEW.n := NEW.n + 1; RETURN NEW; END'",
    );
    run(&mut me, "CREATE TRIGGER first BEFORE INSERT OR UPDATE ON counts FOR EACH ROW EXECUTE FUNCTION advance()");
    assert!(error(&mut me, "DROP FUNCTION advance()").starts_with("2BP01 "));
    run(&mut me, "INSERT INTO counts VALUES (1,10)");
    run(&mut me, "ALTER TABLE counts DISABLE TRIGGER first");
    run(&mut me, "VACUUM");
    let db = Database::on(Memory(db.log_bytes().unwrap())).unwrap();
    let mut me = db.connect();
    assert_eq!(rows(&mut me, "UPDATE counts SET n=n RETURNING n"), "11");
    run(&mut me, "ALTER TABLE counts ENABLE TRIGGER first");
    assert_eq!(rows(&mut me, "UPDATE counts SET n=n RETURNING n"), "12");
    run(&mut me, "DROP TABLE counts; DROP FUNCTION advance()");
}

#[test]
fn statement_triggers_survive_vacuum_and_only_run_on_execution() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE counts(n int); CREATE TABLE audit(event text)");
    run(
        &mut me,
        "CREATE FUNCTION record_event() RETURNS trigger LANGUAGE plpgsql AS
         'BEGIN INSERT INTO audit VALUES(TG_OP); RETURN NULL; END'",
    );
    run(&mut me, "CREATE TRIGGER record_all AFTER INSERT OR DELETE ON counts EXECUTE FUNCTION record_event()");
    run(&mut me, "ALTER TABLE counts DISABLE TRIGGER record_all");
    assert!(error(&mut me, "DROP FUNCTION record_event()").starts_with("2BP01 "));
    run(&mut me, "VACUUM");
    let again = reopened(&db);
    let mut me = again.connect();
    run(&mut me, "INSERT INTO counts VALUES (1),(2)");
    run(&mut me, "ALTER TABLE counts ENABLE TRIGGER record_all");
    run(&mut me, "EXPLAIN DELETE FROM counts");
    let prepared = me.prepare("DELETE FROM counts WHERE false", &[]).unwrap();
    assert_eq!(rows(&mut me, "SELECT count(*) FROM audit"), "0");
    me.execute_and_sync(&prepared, &[]).unwrap();
    assert_eq!(rows(&mut me, "SELECT event FROM audit"), "DELETE");
    assert_eq!(rows(&mut me, "SELECT count(*) FROM counts"), "2");
}

#[test]
fn after_row_triggers_survive_vacuum_and_run_as_the_writer() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE counts(n int); CREATE TABLE audit(n int)");
    run(
        &mut me,
        "CREATE FUNCTION record_count() RETURNS trigger LANGUAGE plpgsql AS
         'BEGIN INSERT INTO audit VALUES(NEW.n); RETURN NEW; END'",
    );
    run(&mut me, "CREATE TRIGGER record AFTER INSERT ON counts FOR EACH ROW EXECUTE FUNCTION record_count()");
    run(&mut me, "ALTER TABLE counts DISABLE TRIGGER record");
    assert!(error(&mut me, "DROP FUNCTION record_count()").starts_with("2BP01 "));
    run(&mut me, "VACUUM");
    let again = reopened(&db);
    let mut me = again.connect();
    run(&mut me, "INSERT INTO counts VALUES (1); ALTER TABLE counts ENABLE TRIGGER record");
    run(&mut me, "CREATE ROLE writer; GRANT INSERT ON counts TO writer; SET ROLE writer");
    assert!(error(&mut me, "INSERT INTO counts VALUES(2),(3)").starts_with("42501 "));
    run(&mut me, "RESET ROLE; GRANT INSERT ON audit TO writer; SET ROLE writer");
    run(&mut me, "INSERT INTO counts VALUES(4),(5); RESET ROLE");
    assert_eq!(rows(&mut me, "SELECT n FROM counts ORDER BY n"), "1\n4\n5");
    assert_eq!(rows(&mut me, "SELECT n FROM audit ORDER BY n"), "4\n5");
}

#[test]
fn after_row_triggers_wait_for_the_last_row_and_discard_failed_events() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE counts(n int PRIMARY KEY)");
    run(
        &mut me,
        "CREATE FUNCTION reject_count() RETURNS trigger LANGUAGE plpgsql AS
         'BEGIN RAISE EXCEPTION ''rejected %'', NEW.n; END'",
    );
    run(&mut me, "CREATE TRIGGER reject AFTER INSERT ON counts FOR EACH ROW EXECUTE FUNCTION reject_count()");
    run(&mut me, "BEGIN; SAVEPOINT s");
    assert!(error(&mut me, "INSERT INTO counts VALUES(1),(1)").starts_with("23505 "));
    run(&mut me, "ROLLBACK TO s");
    assert_eq!(error(&mut me, "INSERT INTO counts VALUES(2)"), "P0001 rejected 2");
    run(&mut me, "ROLLBACK TO s; DROP TRIGGER reject ON counts; INSERT INTO counts VALUES(3); COMMIT");
    assert_eq!(rows(&mut me, "SELECT n FROM counts"), "3");
}

#[test]
fn transition_tables_are_private_to_the_trigger_and_survive_restart() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE counts(n int); CREATE TABLE audit(n int PRIMARY KEY)");
    run(
        &mut me,
        "CREATE FUNCTION log_counts() RETURNS trigger LANGUAGE plpgsql AS
         'BEGIN INSERT INTO audit SELECT n FROM changed; RETURN NULL; END'",
    );
    run(
        &mut me,
        "CREATE TRIGGER log AFTER INSERT ON counts REFERENCING NEW TABLE changed EXECUTE FUNCTION log_counts()",
    );
    run(&mut me, "ALTER TABLE counts DISABLE TRIGGER log");
    assert!(error(&mut me, "DROP FUNCTION log_counts()").starts_with("2BP01 "));
    run(&mut me, "VACUUM");
    let again = reopened(&db);
    let mut me = again.connect();
    run(&mut me, "INSERT INTO counts VALUES(1); ALTER TABLE counts ENABLE TRIGGER log");
    run(&mut me, "CREATE ROLE writer; GRANT INSERT ON counts TO writer; SET ROLE writer");
    assert!(error(&mut me, "INSERT INTO counts VALUES(2),(3)").starts_with("42501 "));
    run(&mut me, "RESET ROLE; GRANT INSERT ON audit TO writer; SET ROLE writer");
    run(&mut me, "INSERT INTO counts VALUES(4),(5); RESET ROLE");
    assert!(error(&mut me, "SELECT * FROM changed").starts_with("42P01 "));
    assert!(error(&mut me, "INSERT INTO counts VALUES(6),(5)").starts_with("23505 "));
    assert_eq!(rows(&mut me, "SELECT n FROM counts ORDER BY n"), "1\n4\n5");
    assert_eq!(rows(&mut me, "SELECT n FROM audit ORDER BY n"), "4\n5");
    run(&mut me, "CREATE TABLE unrelated(n int)");
    run(
        &mut me,
        "CREATE OR REPLACE FUNCTION log_counts() RETURNS trigger LANGUAGE plpgsql AS
         'BEGIN INSERT INTO audit SELECT n FROM unrelated; RETURN NULL; END'",
    );
    assert!(error(&mut me, "INSERT INTO counts VALUES(7)").starts_with("0A000 "));
    assert_eq!(rows(&mut me, "SELECT count(*) FROM counts"), "3");
}

#[test]
fn update_triggers_follow_renames_through_vacuum_and_restart() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE counts(n int, hits int); INSERT INTO counts VALUES (1,0)");
    run(
        &mut me,
        "CREATE FUNCTION bump() RETURNS trigger LANGUAGE plpgsql AS
                  'BEGIN NEW.hits := NEW.hits+1; RETURN NEW; END'",
    );
    run(&mut me, "CREATE TRIGGER bump BEFORE UPDATE OF n ON counts FOR EACH ROW EXECUTE FUNCTION bump()");
    run(&mut me, "ALTER TABLE counts RENAME COLUMN n TO value; ALTER TABLE counts DISABLE TRIGGER bump");
    assert!(error(&mut me, "DROP FUNCTION bump()").starts_with("2BP01 "));
    assert!(error(&mut me, "ALTER TABLE counts DROP COLUMN value").starts_with("2BP01 "));
    run(&mut me, "VACUUM");
    let again = reopened(&db);
    let mut me = again.connect();
    assert_eq!(rows(&mut me, "UPDATE counts SET value=value RETURNING hits"), "0");
    run(&mut me, "ALTER TABLE counts ENABLE TRIGGER bump");
    assert_eq!(rows(&mut me, "UPDATE counts SET value=value RETURNING hits"), "1");
    assert_eq!(rows(&mut me, "UPDATE counts SET hits=hits RETURNING hits"), "1");
    run(&mut me, "BEGIN; ALTER TABLE counts DROP COLUMN value CASCADE; ROLLBACK");
    assert_eq!(rows(&mut me, "UPDATE counts SET value=value RETURNING hits"), "2");
    run(&mut me, "ALTER TABLE counts DROP COLUMN value CASCADE; DROP FUNCTION bump()");
    assert_eq!(rows(&mut me, "SELECT count(*) FROM pg_trigger WHERE tgname='bump'"), "0");
}

#[test]
fn unsupported_statement_triggers_cannot_leave_partial_writes() {
    let db = fresh();
    let mut me = db.connect();
    run(
        &mut me,
        "CREATE TABLE counts(n int PRIMARY KEY); CREATE TABLE audit(n int REFERENCES counts ON DELETE CASCADE)",
    );
    run(
        &mut me,
        "CREATE FUNCTION record_event() RETURNS trigger LANGUAGE plpgsql AS
         'BEGIN INSERT INTO audit VALUES(1); RETURN NULL; END'",
    );
    run(&mut me, "CREATE TRIGGER record_all AFTER INSERT ON counts EXECUTE FUNCTION record_event()");
    run(&mut me, "CREATE TRIGGER nested AFTER INSERT ON audit EXECUTE FUNCTION record_event()");
    assert!(error(&mut me, "INSERT INTO counts VALUES(1)").starts_with("0A000 "));
    assert_eq!(rows(&mut me, "SELECT count(*) FROM counts"), "0");
    assert_eq!(rows(&mut me, "SELECT count(*) FROM audit"), "0");
    run(&mut me, "DROP TRIGGER nested ON audit; INSERT INTO counts VALUES(1)");
    run(&mut me, "CREATE TRIGGER nested AFTER DELETE ON audit EXECUTE FUNCTION record_event()");
    assert!(error(&mut me, "DELETE FROM counts").starts_with("0A000 "));
    assert_eq!(rows(&mut me, "SELECT n FROM counts"), "1");
    assert_eq!(rows(&mut me, "SELECT n FROM audit"), "1");
    let unsupported =
        "CREATE TRIGGER x AFTER UPDATE OF n ON counts REFERENCING NEW TABLE AS changed EXECUTE FUNCTION record_event()";
    assert!(error(&mut me, unsupported).starts_with("0A000 "));
    let qualified = "CREATE TRIGGER x AFTER UPDATE ON counts EXECUTE FUNCTION missing.record_event()";
    assert_eq!(error(&mut me, qualified), "3F000 schema \"missing\" does not exist");
}

#[test]
fn trigger_writes_use_the_callers_privileges() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE counts(n int); CREATE SCHEMA logs; CREATE TABLE logs.audit(event text)");
    run(
        &mut me,
        "CREATE FUNCTION record_event() RETURNS trigger LANGUAGE plpgsql AS
         'BEGIN INSERT INTO logs.audit VALUES(TG_OP); RETURN NULL; END'",
    );
    run(&mut me, "CREATE TRIGGER record_all AFTER INSERT ON counts EXECUTE FUNCTION record_event()");
    run(&mut me, "CREATE ROLE writer; GRANT INSERT ON counts TO writer; SET ROLE writer");
    assert!(error(&mut me, "INSERT INTO counts VALUES(1)").starts_with("42501 "));
    run(&mut me, "RESET ROLE; GRANT INSERT ON logs.audit TO writer; SET ROLE writer");
    assert!(error(&mut me, "INSERT INTO counts VALUES(2)").starts_with("42501 "));
    run(&mut me, "RESET ROLE; GRANT USAGE ON SCHEMA logs TO writer; SET ROLE writer");
    run(&mut me, "INSERT INTO counts VALUES(3); RESET ROLE");
    assert_eq!(rows(&mut me, "SELECT n FROM counts"), "3");
    assert_eq!(rows(&mut me, "SELECT event FROM logs.audit"), "INSERT");
}

#[test]
fn domain_checks_follow_the_catalog_after_rollback_and_restart() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE DOMAIN score AS int DEFAULT 1 CHECK (VALUE BETWEEN 0 AND 100)");
    run(&mut me, "CREATE TABLE scores (v score)");
    run(&mut me, "INSERT INTO scores DEFAULT VALUES");
    assert!(error(&mut me, "DROP DOMAIN score").starts_with("2BP01 "));
    assert!(me.run("DROP TYPE score").is_err());
    run(&mut me, "BEGIN; ALTER DOMAIN score ADD CHECK (VALUE<5); ROLLBACK");
    run(&mut me, "INSERT INTO scores VALUES(8)");
    run(&mut me, "ALTER DOMAIN score ADD CHECK (VALUE<10)");
    run(&mut me, "VACUUM");
    let db = Database::on(Memory(db.log_bytes().unwrap())).unwrap();
    let mut me = db.connect();
    assert_eq!(rows(&mut me, "SELECT v FROM scores ORDER BY v"), "1\n8");
    assert!(error(&mut me, "INSERT INTO scores VALUES(11)").starts_with("23514 "));
    run(&mut me, "DROP TABLE scores; DROP DOMAIN score");
}

#[test]
fn view_inserts_rebind_after_rename_and_keep_the_check_option() {
    let db = fresh();
    let mut a = db.connect();
    run(
        &mut a,
        "CREATE TABLE work_items(id int PRIMARY KEY, label text DEFAULT 'ready', qty int DEFAULT 4);
      CREATE VIEW work AS SELECT qty AS available,id AS item FROM work_items WHERE qty > 0 WITH LOCAL CHECK OPTION",
    );
    let prepared = a.prepare("INSERT INTO work(item) VALUES($1) RETURNING *", &[Some(Type::Int4)]).unwrap();
    run(&mut db.connect(), "ALTER TABLE work_items RENAME COLUMN qty TO remaining");
    assert_eq!(table(&a.execute_and_sync(&prepared, &[Value::Int(1)]).unwrap()), "4|1");
    run(&mut a, "BEGIN; SAVEPOINT s");
    assert!(error(&mut a, "INSERT INTO work VALUES(5,2),(0,3)").starts_with("44000 "));
    run(&mut a, "ROLLBACK TO s; COMMIT");
    assert_eq!(rows(&mut a, "SELECT * FROM work_items"), "1|ready|4");
    run(&mut a, "VACUUM");
    let mut after = reopened(&db).connect();
    assert!(error(&mut after, "UPDATE work SET available=NULL WHERE item=1").starts_with("44000 "));
    assert!(error(&mut after, "INSERT INTO work VALUES(-1,2)").starts_with("44000 "));
    assert_eq!(rows(&mut after, "INSERT INTO work VALUES(5,3) RETURNING *"), "5|3");
    assert_eq!(rows(&mut after, "SELECT * FROM work_items ORDER BY id"), "1|ready|4\n3|ready|5");
}

#[test]
fn view_inserts_recheck_permissions_and_reject_ambiguous_targets() {
    let db = fresh();
    let mut c = db.connect();
    run(
        &mut c,
        "CREATE TABLE source_rows(id int PRIMARY KEY, label text);
        CREATE VIEW inputs AS SELECT id AS item FROM source_rows;
        CREATE VIEW nested AS SELECT * FROM inputs;
        CREATE VIEW computed AS SELECT id*2 AS value FROM source_rows;
        CREATE VIEW repeated AS SELECT id AS a,id AS b FROM source_rows",
    );
    for sql in [
        "INSERT INTO inputs VALUES(1) ON CONFLICT DO NOTHING",
        "INSERT INTO nested VALUES(2)",
        "INSERT INTO computed VALUES(3)",
        "INSERT INTO repeated VALUES(4,5)",
        "CREATE VIEW indirect AS SELECT * FROM inputs WITH CHECK OPTION",
    ] {
        assert!(error(&mut c, sql).starts_with("0A000 "), "{sql}");
    }
    run(
        &mut c,
        "CREATE ROLE sender; GRANT INSERT(id),SELECT(id) ON source_rows TO sender;
         ALTER VIEW inputs OWNER TO sender",
    );
    let prepared = c.prepare("INSERT INTO inputs VALUES($1) RETURNING item", &[Some(Type::Int4)]).unwrap();
    assert_eq!(table(&c.execute_and_sync(&prepared, &[Value::Int(6)]).unwrap()), "6");
    run(&mut db.connect(), "REVOKE INSERT(id) ON source_rows FROM sender");
    assert_eq!(c.execute_and_sync(&prepared, &[Value::Int(7)]).err().unwrap().code, "42501");
    assert_eq!(rows(&mut c, "SELECT id FROM source_rows"), "6");
}

#[test]
fn materialized_results_survive_source_changes_and_compaction() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE stock (id int PRIMARY KEY, qty int)");
    run(&mut me, "INSERT INTO stock VALUES (1,2),(2,3)");
    run(&mut me, "CREATE MATERIALIZED VIEW counts AS SELECT id,qty FROM stock");
    run(&mut me, "UPDATE stock SET qty=9");
    assert!(error(&mut me, "DROP TABLE stock").starts_with("2BP01 "));
    assert!(me.run("DROP VIEW counts").is_err());
    assert!(me.run("DELETE FROM counts").is_err());
    run(&mut me, "VACUUM");
    let db = Database::on(Memory(db.log_bytes().unwrap())).unwrap();
    let mut me = db.connect();
    assert_eq!(rows(&mut me, "SELECT qty FROM counts ORDER BY id"), "2\n3");
    run(&mut me, "REFRESH MATERIALIZED VIEW counts");
    assert_eq!(rows(&mut me, "SELECT qty FROM counts ORDER BY id"), "9\n9");
    run(&mut me, "CREATE MATERIALIZED VIEW ratio AS SELECT 100/qty AS q FROM stock");
    run(&mut me, "UPDATE stock SET qty=0");
    assert!(error(&mut me, "REFRESH MATERIALIZED VIEW ratio").starts_with("22012 "));
    assert_eq!(rows(&mut me, "SELECT q FROM ratio"), "11\n11");
    run(&mut me, "DROP TABLE stock CASCADE");
    assert!(me.run("SELECT * FROM ratio").is_err());
}

#[test]
fn concurrent_refresh_publishes_once_and_keeps_old_snapshots() {
    let db = fresh();
    let (mut writer, mut reader, mut other) = (db.connect(), db.connect(), db.connect());
    let refresh = "REFRESH MATERIALIZED VIEW CONCURRENTLY counts";
    let read = "SELECT id,qty FROM counts ORDER BY id";
    run(
        &mut writer,
        "SET lock_timeout='1s'; CREATE TABLE stock(id int,qty int); INSERT INTO stock VALUES(1,2),(2,3);
        CREATE MATERIALIZED VIEW counts AS SELECT * FROM stock;
        CREATE UNIQUE INDEX counts_id ON counts(id);
        UPDATE stock SET qty=12 WHERE id=1; DELETE FROM stock WHERE id=2; INSERT INTO stock VALUES(3,4)",
    );
    run(&mut reader, "SET lock_timeout='1s'; BEGIN ISOLATION LEVEL REPEATABLE READ");
    assert_eq!(rows(&mut reader, read), "1|2\n2|3");
    run(&mut other, "SET lock_timeout='50ms'");
    run(&mut writer, "BEGIN; SAVEPOINT keep");
    run(&mut writer, refresh);
    assert_eq!(rows(&mut writer, read), "1|12\n3|4");
    assert_eq!(rows(&mut other, read), "1|2\n2|3");
    assert!(error(&mut other, refresh).starts_with("55P03 "));
    run(&mut writer, "ROLLBACK TO keep");
    assert_eq!(rows(&mut writer, read), "1|2\n2|3");
    run(&mut writer, refresh);
    run(&mut writer, "COMMIT");
    assert_eq!(rows(&mut other, read), "1|12\n3|4");
    assert_eq!(rows(&mut reader, read), "1|2\n2|3");
    run(&mut reader, "COMMIT");
    assert_eq!(rows(&mut reader, read), "1|12\n3|4");
    run(&mut writer, "BEGIN; REFRESH MATERIALIZED VIEW counts");
    assert!(error(&mut other, read).starts_with("55P03 "));
    run(&mut writer, "ROLLBACK");
}

#[test]
fn materialized_indexes_and_population_survive_restart_and_compaction() {
    let db = fresh();
    let mut c = db.connect();
    let refresh = "REFRESH MATERIALIZED VIEW CONCURRENTLY daily";
    run(&mut c, "CREATE TABLE entries(id int,label text); INSERT INTO entries VALUES (1,'Day')");
    assert_eq!(
        run(&mut c, "CREATE MATERIALIZED VIEW daily AS SELECT * FROM entries WITH NO DATA"),
        "CREATE MATERIALIZED VIEW"
    );
    run(
        &mut c,
        "CREATE UNIQUE INDEX daily_id ON daily(id);
        CREATE UNIQUE INDEX daily_name ON daily(lower(label));
        CREATE INDEX daily_positive ON daily(id) WHERE id>0",
    );
    run(&mut c, "VACUUM");
    let db = reopened(&db);
    let mut c = db.connect();
    assert!(error(&mut c, "SELECT * FROM daily").starts_with("55000 "));
    assert!(error(&mut c, refresh).starts_with("0A000 "));
    run(&mut c, "REFRESH MATERIALIZED VIEW daily; INSERT INTO entries VALUES (2,'day')");
    assert!(error(&mut c, refresh).starts_with("23505 "));
    assert_eq!(rows(&mut c, "SELECT * FROM daily WHERE lower(label)='day'"), "1|Day");
    run(&mut c, "UPDATE entries SET label='Night' WHERE id=2");
    run(&mut c, refresh);
    run(&mut c, "VACUUM");
    let db = reopened(&db);
    let mut c = db.connect();
    assert_eq!(rows(&mut c, "SELECT * FROM daily WHERE id=2"), "2|Night");
    assert_eq!(rows(&mut c, "SELECT * FROM daily WHERE lower(label)='night'"), "2|Night");
    run(&mut c, refresh);
    run(&mut c, "DROP INDEX daily_id");
    assert!(error(&mut c, refresh).starts_with("55000 "));
}

#[test]
fn partial_indexes_recheck_the_exact_comparison_after_recovery() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE stock(id int, units int)");
    run(&mut me, "INSERT INTO stock VALUES (1,NULL),(1,-1),(1,0),(1,1)");
    let cases = [(">", "1"), (">=", "0\n1"), ("=", "0"), ("<>", "-1\n1"), ("<", "-1"), ("<=", "-1\n0")];
    for (i, (op, _)) in cases.iter().enumerate() {
        run(&mut me, &format!("CREATE INDEX i{i} ON stock(id) WHERE units {op} 0"));
    }
    run(&mut me, "VACUUM");
    let reopened = Database::on(Memory(db.log_bytes().unwrap())).unwrap();
    let mut me = reopened.connect();
    for (i, (op, expected)) in cases.iter().enumerate() {
        let query = format!("SELECT units FROM stock WHERE id=1 AND units {op} 0");
        let plan = rows(&mut me, &format!("EXPLAIN {query}"));
        assert!(plan.contains(&format!("Index Scan using i{i} ")), "{plan}");
        assert_eq!(&rows(&mut me, &format!("{query} ORDER BY units")), expected);
    }
    assert_eq!(rows(&mut me, "SELECT count(*) FROM stock WHERE id=1"), "4");
    assert_eq!(rows(&mut me, "SELECT units FROM stock WHERE id=1 AND units >= -1 ORDER BY units"), "-1\n0\n1");
}

#[test]
fn unique_expression_keys_wait_for_writers_and_survive_recovery() {
    let db = fresh();
    let (mut a, mut b) = (db.connect(), db.connect());
    run(&mut a, "CREATE TABLE tags (label text, n int)");
    run(&mut a, "CREATE UNIQUE INDEX folded ON tags (lower(label))");
    run(&mut a, "CREATE INDEX capitals ON tags (upper(label) DESC)");
    run(&mut a, "BEGIN; INSERT INTO tags VALUES ('Tea',1)");
    let add = "INSERT INTO tags VALUES ('TEA',2) ON CONFLICT (lower(label)) DO UPDATE SET n=excluded.n";
    assert_eq!(waits(&mut b, add, || drop(run(&mut a, "COMMIT"))), Ok("INSERT 0 1".into()));
    run(&mut a, "BEGIN; UPDATE tags SET label='Mint'; ROLLBACK");
    let check = |c: &mut Connection| {
        for (filter, index) in [("lower(label)='tea'", "folded"), ("upper(label)='TEA'", "capitals")] {
            let query = format!("SELECT * FROM tags WHERE {filter}");
            let plan = rows(c, &format!("EXPLAIN {query}"));
            assert!(plan.contains(&format!("Index Scan using {index} ")), "{plan}");
            assert_eq!(rows(c, &query), "Tea|2");
        }
        assert_eq!(rows(c, "SELECT * FROM tags WHERE label='Tea'"), "Tea|2");
        assert_eq!(rows(c, "SELECT * FROM tags WHERE label='tea'"), "");
        assert!(error(c, "INSERT INTO tags VALUES ('teA',3)").starts_with("23505 "));
    };
    check(&mut a);
    run(&mut a, "VACUUM");
    let again = reopened(&db);
    let mut c = again.connect();
    check(&mut c);
    run(&mut c, "DROP INDEX folded; INSERT INTO tags VALUES ('tea',3)");
    assert_eq!(rows(&mut c, "SELECT n FROM tags WHERE upper(label)='TEA' ORDER BY n"), "2\n3");
}

#[test]
fn a_partial_expression_key_waits_only_for_rows_in_its_filter() {
    let db = fresh();
    let (mut a, mut b) = (db.connect(), db.connect());
    run(&mut a, "CREATE TABLE items(id int, label text, live bool, deleted int)");
    run(&mut a, "CREATE UNIQUE INDEX folded ON items(lower(label)) WHERE live AND deleted IS NULL");
    run(&mut a, "BEGIN; INSERT INTO items VALUES(1,'Tea',true,NULL)");
    run(&mut b, "INSERT INTO items VALUES(2,'TEA',false,NULL),(3,'tea',true,1)");
    let add = "INSERT INTO items VALUES(4,'TEA',true,NULL) ON CONFLICT (lower(label)) WHERE live AND deleted IS NULL DO NOTHING";
    assert_eq!(waits(&mut b, add, || drop(run(&mut a, "COMMIT"))), Ok("INSERT 0 0".into()));
    run(&mut a, "VACUUM");
    let db = reopened(&db);
    let mut c = db.connect();
    let all = "SELECT id FROM items WHERE lower(label)='tea'";
    let live = format!("{all} AND live AND deleted IS NULL");
    assert!(rows(&mut c, &format!("EXPLAIN {live}")).contains("Index Scan using folded"));
    assert_eq!(rows(&mut c, &live), "1");
    assert_eq!(rows(&mut c, &format!("{all} AND live ORDER BY id")), "1\n3");
    assert_eq!(rows(&mut c, &format!("{all} ORDER BY id")), "1\n2\n3");
    assert!(error(&mut c, "UPDATE items SET live=true WHERE id=2").starts_with("23505 "));
    run(&mut c, "BEGIN; UPDATE items SET deleted=1 WHERE id=1; UPDATE items SET live=true WHERE id=2");
    assert_eq!(rows(&mut c, &live), "2");
    run(&mut c, "ROLLBACK");
    assert_eq!(rows(&mut c, &live), "1");
}

#[test]
fn a_mixed_expression_key_compares_every_part_after_a_wait_and_restart() {
    let db = fresh();
    let (mut a, mut b) = (db.connect(), db.connect());
    run(&mut a, "CREATE TABLE stock(id int, shop numeric, label text, code text, live bool)");
    run(&mut a, "CREATE UNIQUE INDEX per_shop ON stock(shop,lower(label),upper(code)) INCLUDE (id) WHERE live");
    run(&mut a, "BEGIN; INSERT INTO stock VALUES(1,1.0,'Tea','x',true)");
    run(&mut b, "INSERT INTO stock VALUES(2,2,'tea','X',true),(3,1,'tea','Y',true),(4,1,'tea','X',false)");
    let add = "INSERT INTO stock VALUES(5,1.00,'TEA','X',true) ON CONFLICT (upper(code),shop,lower(label))
               WHERE live DO UPDATE SET id=excluded.id";
    assert_eq!(waits(&mut b, add, || drop(run(&mut a, "COMMIT"))), Ok("INSERT 0 1".into()));
    let check = |c: &mut Connection| {
        let prefix = "SELECT id FROM stock WHERE shop=1 AND lower(label)='tea'";
        let full = format!("{prefix} AND 'X'=upper(code)");
        let live = format!("{full} AND live");
        let plan = rows(c, &format!("EXPLAIN {live}"));
        assert!(plan.contains("Index Scan using per_shop"), "{plan}");
        assert_eq!(rows(c, &live), "5");
        assert_eq!(rows(c, &format!("{prefix} AND live ORDER BY id")), "3\n5");
        assert_eq!(rows(c, &format!("{full} ORDER BY id")), "4\n5");
        assert_eq!(rows(c, "SELECT shop,label,code FROM stock WHERE id=5"), "1.0|Tea|x");
        assert!(error(c, "UPDATE stock SET live=true WHERE id=4").starts_with("23505 "));
    };
    check(&mut a);
    run(&mut a, "BEGIN; UPDATE stock SET live=false WHERE id=5; UPDATE stock SET live=true WHERE id=4; ROLLBACK");
    run(&mut a, "REINDEX INDEX per_shop");
    run(&mut a, "VACUUM");
    let again = reopened(&db);
    let mut c = again.connect();
    check(&mut c);
    run(&mut c, "DROP INDEX per_shop; UPDATE stock SET live=true WHERE id=4");
    assert_eq!(rows(&mut c, "SELECT count(*) FROM stock WHERE live"), "4");
}

#[test]
fn computed_keys_match_only_their_calls_divisor_and_filter() {
    let db = fresh();
    let (mut a, mut b) = (db.connect(), db.connect());
    run(&mut a, "CREATE TABLE tags (n int, label text, code text, live bool)");
    run(&mut a, "INSERT INTO tags VALUES (9,' Tea ','café',true),(5,'tea','bean',false)");
    run(&mut a, "CREATE UNIQUE INDEX bucket ON tags ((n % 4), lower(btrim(label)), length(code)) WHERE live");
    run(&mut a, "CREATE INDEX bytes ON tags (octet_length(code))");
    run(&mut a, "BEGIN; INSERT INTO tags VALUES (-5,' Late ','test',true)");
    let add = "INSERT INTO tags VALUES (-1,'LATE','food',true)
               ON CONFLICT (length(code), (n % 4), lower(btrim(label))) WHERE live DO NOTHING";
    assert_eq!(waits(&mut b, add, || drop(run(&mut a, "COMMIT"))), Ok("INSERT 0 0".into()));
    assert!(error(&mut b, &add.replace("% 4", "% 2")).starts_with("42P10 "));
    let check = |c: &mut Connection| {
        let query = "SELECT n FROM tags WHERE n % 4 = 1 AND lower(btrim(label))='tea' AND length(code)=4";
        let live = format!("{query} AND live");
        assert!(rows(c, &format!("EXPLAIN {live}")).contains("Index Scan using bucket"));
        assert_eq!(rows(c, &live), "9");
        assert_eq!(rows(c, &format!("{query} ORDER BY n")), "5\n9");
        assert_eq!(rows(c, &live.replace("% 4", "% 3")), "");
        assert_eq!(rows(c, &live.replace("btrim(label)", "label")), "");
        let bytes = "SELECT n FROM tags WHERE octet_length(code)=5";
        assert!(rows(c, &format!("EXPLAIN {bytes}")).contains("Index Scan using bytes"));
        assert_eq!(rows(c, bytes), "9");
        assert!(error(c, "UPDATE tags SET live=true WHERE n=5").starts_with("23505 "));
    };
    check(&mut a);
    run(&mut a, "BEGIN; DELETE FROM tags WHERE n=9; UPDATE tags SET live=true WHERE n=5; ROLLBACK");
    run(&mut a, "REINDEX INDEX bucket");
    assert!(error(&mut a, "ALTER TABLE tags ALTER COLUMN n TYPE bigint").starts_with("0A000 "));
    check(&mut reopened(&db).connect());
    run(&mut a, "VACUUM");
    check(&mut reopened(&db).connect());
}

#[test]
fn computed_index_scans_follow_snapshots_and_rebuilds() {
    let db = fresh();
    let mut a = db.connect();
    run(&mut a, "CREATE TABLE items (id int PRIMARY KEY, label text, qty int)");
    run(&mut a, "INSERT INTO items VALUES (1,'Tea',5),(2,'Tea',0),(3,NULL,4)");
    run(&mut a, "CREATE INDEX labelled ON items (lower(label))");
    run(&mut a, "CREATE INDEX stocked ON items (id) WHERE qty > 1");
    run(&mut a, "CREATE INDEX exact ON items USING hash (label)");
    run(&mut a, "CREATE INDEX ordinary ON items (qty)");
    run(&mut a, "INSERT INTO items VALUES (4,'40704',9),(5,'122335',9)");
    assert_eq!(rows(&mut a, "SELECT hashtext('40704')=hashtext('122335')"), "t");
    let check = |a: &mut Connection| {
        for (index, query, result) in [
            ("labelled", "SELECT id FROM items WHERE lower(label)='tea'", "1\n2"),
            ("stocked", "SELECT id FROM items WHERE id=1 AND qty>1", "1"),
            ("exact", "SELECT id FROM items WHERE label='40704'", "4"),
        ] {
            let plan = rows(a, &format!("EXPLAIN {query}"));
            assert!(plan.contains(&format!("Index Scan using {index} ")), "{plan}");
            assert_eq!(rows(a, &format!("{query} ORDER BY id")), result);
        }
        assert_eq!(rows(a, "SELECT id FROM items WHERE id=2"), "2");
        assert_eq!(rows(a, "SELECT id FROM items WHERE qty>0 AND id=3"), "3");
    };
    check(&mut a);
    let mut b = db.connect();
    run(&mut b, "BEGIN; UPDATE items SET label='other',qty=0 WHERE id=1");
    assert_eq!(rows(&mut b, "SELECT id FROM items WHERE id=1 AND qty>1"), "");
    assert_eq!(rows(&mut b, "SELECT id FROM items WHERE lower(label)='other'"), "1");
    check(&mut a);
    run(&mut b, "ROLLBACK");
    run(&mut a, "DROP INDEX ordinary");
    run(&mut a, "VACUUM");
    let db = Database::on(Memory(db.log_bytes().unwrap())).unwrap();
    let mut a = db.connect();
    check(&mut a);
    run(&mut a, "ALTER TABLE items ADD COLUMN extra int DEFAULT 1");
    check(&mut a);
    run(&mut a, "ALTER TABLE items DROP COLUMN qty");
    assert_eq!(rows(&mut a, "SELECT id FROM items WHERE label='122335'"), "5");
    assert_eq!(rows(&mut a, "SELECT count(*) FROM pg_indexes WHERE indexname='stocked'"), "0");
}

#[test]
fn temporary_tables_belong_to_the_connection() {
    let db = fresh();
    let (mut a, mut b) = (db.connect(), db.connect());
    let before = db.log_bytes().unwrap();
    let create = "CREATE TEMP TABLE scratch (i int NOT NULL CHECK (i > 0))";
    run(&mut a, create);
    run(&mut a, "INSERT INTO scratch VALUES (1)");
    let catalog = "SELECT relpersistence FROM pg_class WHERE relname='scratch'";
    assert_eq!(rows(&mut a, catalog), "t");
    assert_eq!(rows(&mut b, catalog), "");
    let answer = a.run("SELECT i FROM scratch").unwrap();
    let (oid, column) = answer[0].columns.as_ref().unwrap()[0].origin;
    assert_eq!(column, 1);
    assert_eq!(rows(&mut a, "SELECT 'scratch'::regclass::oid"), oid.to_string());
    assert!(error(&mut b, "SELECT * FROM scratch").starts_with("42P01 "));
    run(&mut b, create);
    run(&mut b, "INSERT INTO scratch VALUES (2)");
    assert_eq!(rows(&mut a, "SELECT * FROM scratch"), "1");
    assert_eq!(rows(&mut b, "SELECT * FROM scratch"), "2");
    for (value, code) in [("null", "23502"), ("-1", "23514")] {
        let failure = a.run(&format!("INSERT INTO scratch VALUES (3),({value})")).err().unwrap();
        assert_eq!(failure.code, code);
        assert_eq!(failure.names.unwrap().schema, "pg_temp");
        assert_eq!(rows(&mut a, "SELECT * FROM scratch"), "1");
    }
    run(&mut a, "BEGIN; SAVEPOINT s; TRUNCATE scratch; ROLLBACK TO s; COMMIT");
    assert_eq!(rows(&mut a, "SELECT * FROM scratch"), "1");
    drop(a);
    assert!(error(&mut db.connect(), "SELECT * FROM scratch").starts_with("42P01 "));
    run(&mut b, "DISCARD ALL");
    assert!(error(&mut b, "SELECT * FROM scratch").starts_with("42P01 "));
    assert_eq!(db.log_bytes().unwrap(), before);
}

#[test]
fn temporary_expression_keys_and_their_errors_belong_to_one_session() {
    let db = fresh();
    let before = db.log_bytes().unwrap();
    let (mut a, mut b) = (db.connect(), db.connect());
    let create = "CREATE TEMP TABLE items(id int, label text, active bool)";
    let index = "CREATE UNIQUE INDEX folded ON items(lower(label)) WHERE active";
    let lookup = "SELECT pg_get_indexdef('pg_temp.folded'::regclass,1,true)";
    let duplicate = |c: &mut Connection, sql: &str| {
        let failure = c.run(sql).err().unwrap();
        assert_eq!(failure.code, "23505");
        assert!(failure.detail.unwrap().contains("(lower(label))=(tea)"));
        let names = failure.names.unwrap();
        assert_eq!(names.schema, "pg_temp");
        assert_eq!(names.table, "items");
        assert_eq!(names.constraint.as_deref(), Some("folded"));
    };
    run(&mut a, create);
    run(&mut a, "INSERT INTO items VALUES (1,'Tea',true),(2,'TEA',true)");
    duplicate(&mut a, index);
    assert!(error(&mut a, lookup).starts_with("42P01 "));
    run(&mut a, "UPDATE items SET active=false WHERE id=2");
    run(&mut a, index);
    assert_eq!(rows(&mut a, lookup), "lower(label)");
    assert!(error(&mut b, lookup).starts_with("42P01 "));
    run(&mut b, create);
    run(&mut b, "CREATE UNIQUE INDEX folded ON items(upper(label))");
    assert_eq!(rows(&mut b, lookup), "upper(label)");
    run(&mut b, "INSERT INTO items VALUES (1,'Tea',true)");
    duplicate(&mut a, "INSERT INTO items VALUES (3,'new',true),(4,'tea',true)");
    duplicate(&mut a, "UPDATE items SET active=true WHERE id=2");
    assert_eq!(rows(&mut a, "SELECT * FROM items ORDER BY id"), "1|Tea|t\n2|TEA|f");
    run(&mut b, "DROP INDEX pg_temp.folded");
    assert!(error(&mut b, lookup).starts_with("42P01 "));
    assert_eq!(rows(&mut a, lookup), "lower(label)");
    run(&mut a, "DISCARD TEMP");
    assert!(error(&mut a, lookup).starts_with("42P01 "));
    assert_eq!(db.log_bytes().unwrap(), before);
}

#[test]
fn temporary_views_are_local_through_rollback_compaction_and_restart() {
    let db = fresh();
    let (mut a, mut b) = (db.connect(), db.connect());
    run(&mut a, "CREATE VIEW current_rows AS SELECT 11 AS i");
    let before = db.log_bytes().unwrap();
    let query = "SELECT * FROM current_rows";
    for (session, value) in [(&mut a, 1), (&mut b, 2)] {
        run(
            session,
            &format!(
                "CREATE TEMP TABLE inputs(i int); INSERT INTO inputs VALUES ({value});
             CREATE TEMP VIEW current_rows AS SELECT i FROM inputs;
             CREATE VIEW twice AS SELECT i * 2 AS j FROM current_rows"
            ),
        );
    }
    assert_eq!(rows(&mut a, query), "1");
    assert_eq!(rows(&mut b, query), "2");
    run(&mut a, "BEGIN; SAVEPOINT s; DROP TABLE inputs CASCADE");
    assert_eq!(rows(&mut a, query), "11");
    run(&mut a, "ROLLBACK TO s; COMMIT");
    assert_eq!(rows(&mut a, "SELECT * FROM twice"), "2");
    assert_eq!(rows(&mut b, "SELECT * FROM twice"), "4");
    assert_eq!(db.log_bytes().unwrap(), before);
    drop(b);
    assert_eq!(rows(&mut db.connect(), query), "11");
    run(&mut a, "VACUUM");
    assert_eq!(rows(&mut a, query), "1");
    let mut after = reopened(&db).connect();
    assert_eq!(rows(&mut after, query), "11");
    assert!(error(&mut after, "SELECT * FROM twice").starts_with("42P01 "));
    assert!(error(&mut after, "SELECT * FROM pg_temp.current_rows").starts_with("42P01 "));
}

#[test]
fn temporary_view_access_and_dependencies() {
    let db = fresh();
    let mut c = db.connect();
    run(&mut c, "CREATE ROLE local_reader; CREATE TABLE saved(i int); CREATE TEMP TABLE batch(i int)");
    for ddl in [
        "CREATE TEMP VIEW v AS SELECT * FROM saved",
        "CREATE VIEW v AS SELECT * FROM saved JOIN batch USING (i)",
        "CREATE MATERIALIZED VIEW v AS SELECT * FROM batch",
    ] {
        assert!(error(&mut c, ddl).starts_with("0A000 "), "{ddl}");
    }
    run(&mut c, "SET ROLE local_reader; CREATE TEMP VIEW v AS SELECT 1 AS i");
    assert_eq!(rows(&mut c, "SELECT * FROM v"), "1");
    run(&mut c, "RESET ROLE; CREATE ROLE another_reader; SET ROLE another_reader");
    for sql in
        ["SELECT * FROM v", "DROP VIEW v", "ALTER VIEW v RENAME TO t", "CREATE OR REPLACE TEMP VIEW v AS SELECT 2 AS i"]
    {
        assert!(error(&mut c, sql).starts_with("42501 "), "{sql}");
    }
    run(&mut c, "RESET ROLE");
    assert_eq!(rows(&mut c, "SELECT * FROM v"), "1");
}

#[test]
fn temporary_table_shadows_only_unqualified_access() {
    let db = fresh();
    let mut a = db.connect();
    run(&mut a, "CREATE TABLE t (n int PRIMARY KEY); INSERT INTO t VALUES (1); CREATE VIEW v AS SELECT * FROM t");
    run(&mut a, "CREATE TEMP TABLE t(n int); INSERT INTO t VALUES (2)");
    assert!(error(&mut a, "CREATE INDEX i ON t (lower(n))").starts_with("42883 "));
    for ddl in ["ALTER TABLE t ADD COLUMN extra int", "CREATE INDEX i ON t USING hash (n)"] {
        assert!(error(&mut a, ddl).starts_with("0A000 "), "{ddl}");
    }
    run(&mut a, "CREATE VIEW hidden AS SELECT * FROM t");
    assert_eq!(rows(&mut a, "SELECT * FROM hidden"), "2");
    assert!(error(&mut db.connect(), "SELECT * FROM hidden").starts_with("42P01 "));
    run(&mut a, "DROP VIEW hidden");
    assert!(error(&mut a, "CREATE TABLE child (n int REFERENCES t)").starts_with("42P16 "));
    run(&mut a, "CREATE UNIQUE INDEX i ON t(n)");
    assert!(error(&mut a, "INSERT INTO t VALUES(2)").starts_with("23505 "));
    run(&mut a, "DROP INDEX i");
    assert_eq!(rows(&mut a, "SELECT * FROM v"), "1");
    assert_eq!(rows(&mut a, "SELECT * FROM t"), "2");
    run(&mut a, "BEGIN; INSERT INTO t VALUES (3)");
    assert!(error(&mut a, "INSERT INTO public.t VALUES (1)").starts_with("23505 "));
    run(&mut a, "ROLLBACK");
    assert_eq!(rows(&mut a, "SELECT * FROM t"), "2");
    run(&mut a, "DROP TABLE t");
    assert_eq!(rows(&mut a, "SELECT * FROM t"), "1");
}

#[test]
fn range_partitions_route_rows_and_follow_the_catalog_snapshot() {
    let db = fresh();
    let (mut a, mut b) = (db.connect(), db.connect());
    run(&mut a, "CREATE TABLE events (val text, id bigint) PARTITION BY RANGE(id)");
    run(&mut a, "CREATE TABLE early PARTITION OF events FOR VALUES FROM (-10) TO (0)");
    run(&mut a, "INSERT INTO events VALUES ('one', -1)");
    run(&mut b, "BEGIN ISOLATION LEVEL REPEATABLE READ");
    assert_eq!(rows(&mut b, "SELECT id FROM events"), "-1");
    run(&mut a, "CREATE TABLE late PARTITION OF events FOR VALUES FROM (0) TO (10)");
    run(&mut a, "INSERT INTO events VALUES ('two',1)");
    assert_eq!(rows(&mut b, "SELECT id FROM events"), "-1");
    run(&mut b, "COMMIT");
    assert_eq!(rows(&mut b, "SELECT id FROM events ORDER BY id"), "-1\n1");
    for bounds in ["(-11) TO (-9)", "(0) TO (2)", "(10) TO (10)"] {
        assert!(
            error(&mut a, &format!("CREATE TABLE bad PARTITION OF events FOR VALUES FROM {bounds}"))
                .starts_with("42P17 ")
        );
    }
    run(&mut a, "CREATE INDEX i ON early(id)");
    run(&mut a, "CREATE UNIQUE INDEX event_id ON events(id)");
    assert_eq!(rows(&mut b, "SELECT val FROM events WHERE id=-1"), "one");
    assert!(error(&mut b, "INSERT INTO events VALUES('again',-1)").starts_with("23505 "));
    run(&mut a, "CREATE INDEX lowered ON events(lower(val))");
    for stmt in [
        "CREATE UNIQUE INDEX incomplete ON events(lower(val)) INCLUDE(id)",
        "ALTER TABLE events ADD status int",
        "ALTER TABLE late RENAME TO new_name",
    ] {
        assert!(error(&mut a, stmt).starts_with("0A000 "), "{stmt}");
    }
    assert!(error(&mut a, "UPDATE late SET id=-1").starts_with("23514 "));
    run(&mut a, "UPDATE events SET id=id+3");
    assert_eq!(rows(&mut a, "SELECT id FROM late ORDER BY id"), "2\n4");
    assert_eq!(rows(&mut a, "SELECT count(*) FROM early"), "0");
    run(&mut a, "BEGIN; SAVEPOINT s; DROP TABLE events; ROLLBACK TO s; COMMIT");
    assert_eq!(rows(&mut a, "SELECT id FROM events ORDER BY id"), "2\n4");
    let opened = reopened(&db);
    assert_eq!(rows(&mut opened.connect(), "SELECT count(*) FROM events"), "2");
    assert!(error(&mut opened.connect(), "INSERT INTO late VALUES ('again',2)").starts_with("23505 "));
    assert_eq!(
        rows(&mut opened.connect(), "SELECT indexname FROM pg_indexes WHERE tablename='early' ORDER BY indexname"),
        "early_id_idx\nearly_lower_idx\ni"
    );
}

#[test]
fn partition_expression_keys_follow_the_destination_and_survive_restart() {
    let db = fresh();
    let (mut a, mut b) = (db.connect(), db.connect());
    run(&mut a, "CREATE TABLE stock(day int, label text, n int, live bool) PARTITION BY RANGE(day)");
    run(&mut a, "CREATE TABLE early PARTITION OF stock FOR VALUES FROM (0) TO (10)");
    run(&mut a, "CREATE UNIQUE INDEX by_day ON stock(day, lower(label)) INCLUDE(n) WHERE live");
    run(&mut a, "CREATE TABLE late(day int, label text, n int, live bool)");
    run(&mut a, "CREATE INDEX own_key ON late(upper(label))");
    run(&mut a, "CREATE UNIQUE INDEX kept ON late(day, lower(label)) INCLUDE(n) WHERE live");
    run(&mut a, "INSERT INTO late VALUES(12,'Tea',1,false)");
    run(&mut a, "ALTER TABLE stock ATTACH PARTITION late FOR VALUES FROM (10) TO (20)");
    run(&mut a, "BEGIN; INSERT INTO late VALUES(12,'Tea',2,true)");
    run(&mut b, "INSERT INTO stock VALUES(2,'Tea',3,true)");
    let add = "INSERT INTO stock VALUES(12,'tea',4,true) ON CONFLICT (lower(label),day)
               WHERE live DO UPDATE SET n=excluded.n";
    assert_eq!(waits(&mut b, add, || drop(run(&mut a, "COMMIT"))), Ok("INSERT 0 1".into()));
    assert!(error(&mut a, "UPDATE stock SET day=12 WHERE n=3").starts_with("23505 "));
    run(&mut a, "UPDATE stock SET day=13 WHERE n=3");
    let check = |c: &mut Connection| {
        let query = "SELECT n FROM stock WHERE lower(label)='tea' AND day=12 AND live";
        let plan = rows(c, &format!("EXPLAIN {query}"));
        assert!(plan.contains("Index Scan using kept "), "{plan}");
        assert_eq!(rows(c, query), "4");
        assert_eq!(rows(c, "SELECT n FROM late WHERE upper(label)='TEA' ORDER BY n"), "1\n3\n4");
        assert_eq!(rows(c, "SELECT count(*) FROM early"), "0");
        assert!(error(c, "UPDATE late SET live=true WHERE n=1").starts_with("23505 "));
    };
    check(&mut a);
    run(&mut a, "BEGIN; UPDATE late SET n=n WHERE n=3");
    assert_eq!(waits(&mut b, "REINDEX INDEX by_day", || drop(run(&mut a, "COMMIT"))), Ok("REINDEX".into()));
    check(&mut b);
    run(&mut a, "REINDEX INDEX kept");
    run(&mut a, "VACUUM");
    let again = reopened(&db);
    let mut c = again.connect();
    check(&mut c);
    run(&mut c, "DROP INDEX by_day; UPDATE late SET live=true WHERE n=1");
    assert_eq!(rows(&mut c, "SELECT n FROM late WHERE upper(label)='TEA' AND live ORDER BY n"), "1\n3\n4");
    assert_eq!(rows(&mut c, "SELECT indexname FROM pg_indexes WHERE tablename='late'"), "own_key");
}

#[test]
fn decimal_indexes_compare_values_and_keep_the_written_scale() {
    let db = fresh();
    let mut a = db.connect();
    run(&mut a, "CREATE TABLE stock (id int PRIMARY KEY, price numeric, amounts numeric[], label text)");
    run(&mut a, "INSERT INTO stock VALUES (1,1.00,'{2.0,NULL}','A'),(2,1.0,'{2.00,NULL}','B'),(3,NULL,NULL,'C')");
    run(&mut a, "CREATE INDEX same_row ON stock (id, amounts, price)");
    run(&mut a, "CREATE INDEX price_key ON stock (price)");
    run(&mut a, "CREATE INDEX labelled ON stock (lower(label))");
    run(&mut a, "CREATE INDEX amounts_key ON stock (amounts)");
    let check = |a: &mut Connection| {
        for (index, condition, ids) in [
            ("same_row", "price=1 AND amounts='{2,NULL}' AND id=2", "2"),
            ("price_key", "price=1.000", "1\n2"),
            ("amounts_key", "'{2,NULL}'=amounts", "1\n2"),
            ("labelled", "lower(label)='a'", "1"),
        ] {
            let query = format!("SELECT id FROM stock WHERE {condition}");
            let plan = rows(a, &format!("EXPLAIN {query}"));
            assert!(plan.contains(&format!("Index Scan using {index} ")), "{plan}");
            assert_eq!(rows(a, &format!("{query} ORDER BY id")), ids);
        }
        assert_eq!(rows(a, "SELECT price FROM stock ORDER BY id LIMIT 2"), "1.00\n1.0");
        assert_eq!(rows(a, "SELECT amounts FROM stock WHERE price=1 ORDER BY id"), "{2.0,NULL}\n{2.00,NULL}");
    };
    check(&mut a);
    let mut b = db.connect();
    run(&mut b, "BEGIN; UPDATE stock SET price=7, amounts='{7.50}' WHERE id=1; DELETE FROM stock WHERE id=2");
    assert_eq!(rows(&mut b, "SELECT id FROM stock WHERE amounts='{7.5}'"), "1");
    assert_eq!(rows(&mut b, "SELECT id FROM stock WHERE price=1"), "");
    check(&mut a);
    run(&mut b, "ROLLBACK");
    check(&mut a);
    run(&mut a, "VACUUM");
    let db = Database::on(Memory(db.log_bytes().unwrap())).unwrap();
    let mut a = db.connect();
    check(&mut a);
    run(&mut a, "ALTER TABLE stock ADD COLUMN note text");
    check(&mut a);
    run(&mut a, "DROP INDEX same_row, price_key");
    run(&mut a, "UPDATE stock SET amounts='{8.000}' WHERE id=2");
    let db = Database::on(Memory(db.log_bytes().unwrap())).unwrap();
    let mut a = db.connect();
    assert_eq!(rows(&mut a, "SELECT id FROM stock WHERE amounts='{8}'"), "2");
    assert_eq!(rows(&mut a, "SELECT id FROM stock WHERE lower(label)='b'"), "2");
    run(&mut a, "DROP INDEX amounts_key");
    run(&mut a, "VACUUM");
    assert!(Database::on(Memory(db.log_bytes().unwrap())).is_ok());
}

#[test]
fn unique_decimal_keys_survive_waits_rollback_and_recovery() {
    let db = fresh();
    let (mut a, mut b) = (db.connect(), db.connect());
    run(&mut a, "CREATE TABLE amounts (id int, a numeric PRIMARY KEY, parts numeric[])");
    run(&mut a, "CREATE UNIQUE INDEX one_parts ON amounts (parts) NULLS NOT DISTINCT");
    run(&mut a, "BEGIN; INSERT INTO amounts VALUES (1, 1.00, '{1.20,NULL}')");
    run(&mut b, "SET lock_timeout = '10ms'");
    assert!(error(&mut b, "INSERT INTO amounts VALUES (2, 1.0, NULL)").starts_with("55P03"));
    run(&mut a, "ROLLBACK");
    run(&mut b, "INSERT INTO amounts VALUES (2, 1.0, NULL), (3, 3.0, '{1.20,NULL}')");
    run(&mut a, "BEGIN; SAVEPOINT s; UPDATE amounts SET a = 4.0 WHERE id = 2; ROLLBACK TO s; COMMIT");
    let check = |a: &mut Connection| {
        for statement in [
            "INSERT INTO amounts VALUES (5,1.000,'{}')",
            "UPDATE amounts SET a=1.00 WHERE id=3",
            "INSERT INTO amounts VALUES (5,2.00,'{1.2,NULL}')",
            "INSERT INTO amounts VALUES (5,2.00,NULL)",
        ] {
            assert!(error(a, statement).starts_with("23505"));
        }
        assert_eq!(rows(a, "SELECT a,parts FROM amounts ORDER BY id"), "1.0|\n3.0|{1.20,NULL}");
    };
    check(&mut a);
    run(&mut a, "VACUUM");
    let db = reopened(&db);
    let mut a = db.connect();
    check(&mut a);
    run(&mut a, "DROP INDEX one_parts; INSERT INTO amounts VALUES (4, 4, NULL)");
    assert!(error(&mut a, "INSERT INTO amounts VALUES (5, 4.00, NULL)").starts_with("23505"));
}

#[test]
fn deferred_foreign_keys_recheck_rows_and_restore_savepoints() {
    let db = fresh();
    let (mut a, mut b) = (db.connect(), db.connect());
    run(&mut a, "CREATE TABLE parent (id numeric PRIMARY KEY)");
    run(
        &mut a,
        "CREATE TABLE child (id int PRIMARY KEY, p numeric CONSTRAINT parent_exists REFERENCES parent DEFERRABLE INITIALLY DEFERRED)",
    );
    run(
        &mut a,
        "BEGIN; INSERT INTO child VALUES (1, 1.0); SAVEPOINT s; INSERT INTO parent VALUES (1.00); SET CONSTRAINTS ALL IMMEDIATE; ROLLBACK TO s",
    );
    assert!(error(&mut a, "COMMIT").starts_with("23503"));
    assert_eq!(rows(&mut b, "SELECT count(*) FROM child"), "0");
    run(&mut a, "BEGIN; INSERT INTO child VALUES (1,1.0)");
    run(&mut b, "INSERT INTO parent VALUES (1.00)");
    run(&mut a, "COMMIT");
    run(&mut a, "BEGIN; DELETE FROM parent; INSERT INTO parent VALUES (1.0000); COMMIT");
    run(&mut a, "BEGIN; DELETE FROM parent; SAVEPOINT s");
    assert!(error(&mut a, "SET CONSTRAINTS parent_exists IMMEDIATE").starts_with("23503"));
    run(&mut a, "ROLLBACK TO s; DELETE FROM child; COMMIT");
    run(&mut a, "BEGIN; INSERT INTO parent VALUES (2); INSERT INTO child VALUES (2,3)");
    drop(a);
    assert_eq!(rows(&mut b, "SELECT count(*) FROM parent"), "0");
    run(&mut b, "VACUUM");
    let db = reopened(&db);
    let mut a = db.connect();
    assert!(error(&mut a, "INSERT INTO child VALUES (2,3)").starts_with("23503"));
    run(&mut a, "BEGIN; INSERT INTO child VALUES (2,2); INSERT INTO parent VALUES (2.0); COMMIT");
    let db = reopened(&db);
    assert_eq!(rows(&mut db.connect(), "SELECT p FROM child"), "2");
}

#[test]
fn role_grants_survive_restart_and_revoke_invalidates_prepared_reads() {
    let db = fresh();
    let mut a = db.connect();
    run(&mut a, "CREATE ROLE reader; CREATE TABLE invoices (id int); INSERT INTO invoices VALUES (1)");
    run(&mut a, "GRANT SELECT ON invoices TO reader; ALTER TABLE invoices RENAME TO bills");
    run(&mut a, "CREATE TABLE notes (id int); CREATE SEQUENCE ids");
    assert!(error(&mut a, "DROP ROLE reader").starts_with("2BP01"));
    run(&mut a, "VACUUM");
    let db = reopened(&db);
    let (mut a, mut b) = (db.connect(), db.connect());
    run(&mut b, "PREPARE read_bills AS SELECT * FROM bills; SET ROLE reader");
    assert_eq!(rows(&mut b, "EXECUTE read_bills"), "1");
    for sql in [
        "SELECT * FROM notes",
        "WITH n AS (SELECT * FROM notes) SELECT * FROM n",
        "SELECT (SELECT id FROM notes)",
        "SELECT * FROM bills FOR KEY SHARE",
        "WITH n AS (DELETE FROM bills RETURNING id) SELECT * FROM n",
        "UPDATE bills SET id=2",
        "SELECT nextval('ids')",
        "CREATE ROLE unexpected",
        "DROP TABLE bills",
        "GRANT SELECT ON notes TO reader",
    ] {
        assert!(error(&mut b, sql).starts_with("42501"), "{sql}");
    }
    run(&mut a, "REVOKE SELECT ON bills FROM reader");
    assert!(error(&mut b, "EXECUTE read_bills").starts_with("42501"));
    run(&mut b, "RESET ROLE");
    assert_eq!(rows(&mut b, "EXECUTE read_bills"), "1");
    run(&mut a, "DROP ROLE reader");
    let db = reopened(&db);
    assert!(error(&mut db.connect(), "SET ROLE reader").starts_with("22023"));
}

#[test]
fn a_filtered_unique_index_survives_recovery_and_stays_out_of_unfiltered_reads() {
    let db = fresh();
    let mut c = db.connect();
    run(
        &mut c,
        "CREATE TABLE mail(id int PRIMARY KEY, addr text, archived int);
        CREATE UNIQUE INDEX live ON mail(addr) WHERE archived IS NULL;
        INSERT INTO mail VALUES(1,'a',NULL),(2,'a',1);",
    );
    run(&mut c, "VACUUM");
    let next = Database::on(Memory(db.log_bytes().unwrap())).unwrap();
    let mut c = next.connect();
    let q = "SELECT id FROM mail WHERE addr='a' AND archived IS NULL";
    assert!(rows(&mut c, &format!("EXPLAIN {q}")).contains("Index Scan using live"));
    assert_eq!(rows(&mut c, q), "1");
    assert_eq!(rows(&mut c, "SELECT count(*) FROM mail WHERE addr='a'"), "2");
    assert!(error(&mut c, "UPDATE mail SET archived=NULL WHERE id=2").starts_with("23505 "));
    run(&mut c, "BEGIN; UPDATE mail SET archived=2 WHERE id=1; UPDATE mail SET archived=NULL WHERE id=2");
    assert_eq!(rows(&mut c, q), "2");
    run(&mut c, "ROLLBACK");
    assert_eq!(rows(&mut c, q), "1");
}

#[test]
fn enum_columns_follow_label_identity_across_rollback_and_compaction() {
    let db = fresh();
    let mut me = db.connect();
    // A gap in the catalog forces VACUUM to renumber both types.
    run(&mut me, "CREATE TABLE gone(n int); DROP TABLE gone");
    run(&mut me, "CREATE SCHEMA stock; CREATE TYPE stock.phase AS ENUM ('z','a')");
    run(&mut me, "CREATE TYPE phase AS ENUM ('a','z')");
    run(&mut me, "SET search_path = stock, public; CREATE TABLE public.job (p phase PRIMARY KEY, q public.phase)");
    run(&mut me, "RESET search_path; CREATE TABLE log (p stock.phase DEFAULT 'z'::stock.phase)");
    run(&mut me, "INSERT INTO job VALUES ('z','z'), ('a','a'); INSERT INTO log DEFAULT VALUES");
    run(&mut me, "BEGIN; SAVEPOINT s; ALTER TYPE stock.phase ADD VALUE 'b' BEFORE 'a'");
    run(&mut me, "ALTER TYPE stock.phase RENAME VALUE 'z' TO 'started'; ROLLBACK TO s; COMMIT");
    assert_eq!(rows(&mut me, "SELECT p,q FROM job ORDER BY p"), "z|z\na|a");
    run(&mut me, "ALTER TYPE stock.phase ADD VALUE 'b' BEFORE 'a'");
    run(&mut me, "INSERT INTO job VALUES ('b', NULL)");
    run(&mut me, "ALTER TYPE stock.phase RENAME VALUE 'z' TO 'started'");
    run(&mut me, "ALTER SCHEMA stock RENAME TO inventory");
    for compact in [false, true] {
        if compact {
            run(&mut me, "VACUUM");
        }
        let copy = reopened(&db);
        let mut other = copy.connect();
        assert_eq!(rows(&mut other, "SELECT p,q FROM job ORDER BY p"), "started|z\nb|\na|a");
        assert_eq!(rows(&mut other, "SELECT p FROM job WHERE p='a'"), "a");
        assert_eq!(rows(&mut other, "SELECT p,pg_typeof(p) FROM log"), "started|inventory.phase");
        assert_eq!(rows(&mut other, "INSERT INTO log DEFAULT VALUES RETURNING p"), "started");
        assert!(error(&mut other, "INSERT INTO job VALUES ('a','z')").starts_with("23505 "));
        assert!(error(&mut other, "DROP TYPE inventory.phase").starts_with("2BP01 "));
        assert!(error(&mut other, "DROP SCHEMA inventory CASCADE").starts_with("0A000 "));
    }
}

#[test]
fn an_enum_rewrite_refuses_to_leave_old_labels_in_stored_expressions() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TYPE phase AS ENUM ('z','a'); CREATE TABLE job(p phase)");
    run(&mut me, "INSERT INTO job VALUES ('a'); CREATE TABLE checked(p phase CHECK (p <> 'z'))");
    assert!(error(&mut me, "ALTER TYPE phase RENAME VALUE 'a' TO 'b'").starts_with("0A000 "));
    assert_eq!(rows(&mut me, "SELECT p FROM job WHERE p='a'"), "a");
    run(&mut me, "DROP TABLE checked; CREATE MATERIALIZED VIEW current_job AS SELECT p FROM job");
    assert!(error(&mut me, "ALTER TYPE phase ADD VALUE 'm' BEFORE 'a'").starts_with("0A000 "));
    assert_eq!(rows(&mut me, "SELECT p FROM current_job WHERE p='a'"), "a");
}

#[test]
fn an_enum_rank_must_agree_with_its_label_after_restart() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TYPE phase AS ENUM ('z','a'); CREATE TABLE job(p phase)");
    let number = rows(&mut me, "SELECT number FROM lemma_schema WHERE name = 'job'").parse().unwrap();
    let (mut engine, _) = Db::recover(&db.log_bytes().unwrap());
    let xid = engine.begin(false);
    let wrong = Value::Text(vec![0, 0, 0, 0, b'a']);
    assert!(matches!(engine.insert(xid, number, vec![wrong]), Outcome::Row(_)));
    assert_eq!(engine.commit(xid), Outcome::Done);
    assert!(Database::on(Memory(engine.log().to_vec())).is_err_and(|e| e.code == "XX001"));
}

#[test]
fn an_older_transaction_cannot_write_an_obsolete_enum_rank() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TYPE phase AS ENUM ('z','a'); CREATE TABLE job(p phase)");
    let mut other = db.connect();
    run(&mut other, "BEGIN ISOLATION LEVEL REPEATABLE READ; SELECT 'a'::phase");
    run(&mut me, "ALTER TYPE phase ADD VALUE 'b' BEFORE 'a'");
    assert!(error(&mut other, "INSERT INTO job VALUES ('a')").starts_with("40001 "));
    run(&mut other, "ROLLBACK");
    assert_eq!(rows(&mut other, "INSERT INTO job VALUES ('a') RETURNING p>'b'"), "t");
}

#[test]
fn bit_columns_keep_width_defaults_and_indexes_on_reopen() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE masks (k varbit(5) PRIMARY KEY, b bit(4) DEFAULT X'a', v bit(2)[])");
    run(&mut me, "INSERT INTO masks VALUES (B'011',DEFAULT,ARRAY[B'01',B'11']),(B'01',X'7',NULL)");
    run(&mut me, "BEGIN; UPDATE masks SET b = ~b; ROLLBACK");
    for compact in [false, true] {
        if compact {
            run(&mut me, "VACUUM");
        }
        let copy = reopened(&db);
        let mut other = copy.connect();
        assert_eq!(rows(&mut other, "SELECT * FROM masks ORDER BY k"), "01|0111|\n011|1010|{01,11}");
        assert_eq!(rows(&mut other, "INSERT INTO masks(k) VALUES (B'11') RETURNING b"), "1010");
        assert!(error(&mut other, "INSERT INTO masks(k) VALUES ('01')").starts_with("23505 "));
        assert!(error(&mut other, "INSERT INTO masks(k) VALUES ('111111')").starts_with("22001 "));
        assert!(error(&mut other, "UPDATE masks SET b = B'111'").starts_with("22026 "));
        assert_eq!(rows(&mut other, "SELECT b FROM masks WHERE k=B'011'"), "1010");
    }
}

#[test]
fn zoned_clocks_keep_offsets_precision_and_index_order_on_reopen() {
    let db = fresh();
    let mut me = db.connect();
    run(
        &mut me,
        "SET TIME ZONE 'UTC'; CREATE TABLE ticks (t time(2) with time zone PRIMARY KEY, d timetz DEFAULT '13:00')",
    );
    run(&mut me, "INSERT INTO ticks(t) VALUES ('11:00-01'),('12:00+00'),('13:00+01'),('23:59:59.996+04:30')");
    run(&mut me, "BEGIN; UPDATE ticks SET t = t + interval '1 hour'; ROLLBACK");
    for compact in [false, true] {
        if compact {
            run(&mut me, "VACUUM");
        }
        let copy = reopened(&db);
        let mut other = copy.connect();
        run(&mut other, "SET TIME ZONE INTERVAL '-04:00' HOUR TO MINUTE");
        assert_eq!(
            rows(&mut other, "SELECT t FROM ticks ORDER BY t"),
            "13:00:00+01\n12:00:00+00\n11:00:00-01\n24:00:00+04:30"
        );
        assert_eq!(rows(&mut other, "SELECT d FROM ticks WHERE t='13:00+01'"), "13:00:00+00");
        assert_eq!(rows(&mut other, "INSERT INTO ticks(t) VALUES ('08:00') RETURNING t,d"), "08:00:00-04|13:00:00+00");
        assert!(error(&mut other, "INSERT INTO ticks(t) VALUES ('11:00:00.004-01')").starts_with("23505 "));
        assert!(error(&mut other, "SELECT '01:00+00'::timetz AT TIME ZONE INTERVAL '16 hours'").starts_with("0A000 "));
    }
}

#[test]
fn list_partitions_lock_the_default_and_reject_an_old_write_snapshot() {
    let db = fresh();
    let (mut a, mut b) = (db.connect(), db.connect());
    run(&mut a, "CREATE TABLE items(k text, n int, UNIQUE(k,n)) PARTITION BY LIST(k)");
    run(&mut a, "CREATE TABLE rest PARTITION OF items DEFAULT");
    run(&mut a, "BEGIN; INSERT INTO rest VALUES ('x',1)");
    let add = "CREATE TABLE chosen PARTITION OF items FOR VALUES IN ('x',NULL)";
    let failed = waits(&mut b, add, || drop(run(&mut a, "COMMIT"))).unwrap_err();
    assert!(failed.starts_with("23514 "), "{failed}");
    run(&mut a, "DELETE FROM items");
    run(&mut a, "BEGIN ISOLATION LEVEL REPEATABLE READ");
    assert_eq!(rows(&mut a, "SELECT count(*) FROM items"), "0");
    run(&mut b, add);
    assert!(error(&mut a, "INSERT INTO items VALUES ('x',2)").starts_with("40001 "));
    run(&mut a, "ROLLBACK");
    run(&mut a, "BEGIN ISOLATION LEVEL REPEATABLE READ");
    assert_eq!(rows(&mut a, "SELECT count(*) FROM rest"), "0");
    run(&mut b, "CREATE TABLE another PARTITION OF items FOR VALUES IN ('y')");
    assert!(error(&mut a, "INSERT INTO rest VALUES ('y',2)").starts_with("40001 "));
    run(&mut a, "ROLLBACK");
    run(&mut a, "INSERT INTO items VALUES('y',2), ('x',3), ('z',4),(NULL,5)");
    assert_eq!(rows(&mut a, "SELECT n FROM rest"), "4");
    assert_eq!(rows(&mut a, "SELECT n FROM chosen ORDER BY n"), "3\n5");
}

#[test]
fn list_partitions_preserve_membership_and_indexes_across_restart() {
    let db = fresh();
    let mut a = db.connect();
    run(&mut a, "CREATE SCHEMA bins; CREATE TABLE bins.items(k varchar(8), n int, UNIQUE(k,n)) PARTITION BY LIST(k)");
    run(&mut a, "CREATE TABLE bins.rest PARTITION OF bins.items DEFAULT");
    run(&mut a, "CREATE TABLE bins.chosen PARTITION OF bins.items FOR VALUES IN ('a''b',NULL)");
    run(&mut a, "INSERT INTO bins.items VALUES('a''b',1), (NULL,2), ('rest',3)");
    run(&mut a, "VACUUM");
    let again = reopened(&db);
    let mut a = again.connect();
    assert_eq!(rows(&mut a, "SELECT n FROM bins.chosen ORDER BY n"), "1\n2");
    assert_eq!(rows(&mut a, "SELECT n FROM bins.rest"), "3");
    assert!(error(&mut a, "INSERT INTO bins.items VALUES('a''b',1)").starts_with("23505 "));
    assert!(error(&mut a, "INSERT INTO bins.rest VALUES(NULL,4)").starts_with("23514 "));
    run(&mut a, "ALTER TABLE bins.items DETACH PARTITION bins.chosen");
    let detached = reopened(&again);
    let mut a = detached.connect();
    assert_eq!(rows(&mut a, "SELECT n FROM bins.items"), "3");
    assert_eq!(rows(&mut a, "SELECT n FROM bins.chosen ORDER BY n"), "1\n2");
    assert!(error(&mut a, "INSERT INTO bins.chosen VALUES('a''b',1)").starts_with("23505 "));
    run(&mut a, "ALTER TABLE bins.items ATTACH PARTITION bins.chosen FOR VALUES IN ('a''b',NULL)");
    assert_eq!(rows(&mut a, "SELECT count(*) FROM bins.items"), "3");
}

#[test]
fn standalone_types_keep_their_identity_and_do_not_replace_table_rows() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE SCHEMA stock; CREATE TABLE inventory(q int); CREATE TYPE stock.sku AS (id int,descr text)");
    let id = rows(&mut me, "SELECT 'stock.sku'::regtype::oid");
    run(&mut me, "BEGIN; ALTER TYPE stock.sku ADD ATTRIBUTE cost numeric(5,2); ROLLBACK");
    assert_eq!(rows(&mut me, "SELECT (ROW(4,'nuts')::stock.sku).descr"), "nuts");
    run(&mut me, "ALTER SCHEMA stock RENAME TO store; ALTER TYPE store.sku RENAME TO item");
    run(
        &mut me,
        "ALTER TYPE store.item RENAME ATTRIBUTE descr TO label; ALTER TYPE store.item ADD ATTRIBUTE cost numeric(5,2)",
    );
    assert_eq!(rows(&mut me, "SELECT 'store.item'::regtype::oid"), id);
    run(&mut me, "ALTER TYPE store.item ALTER ATTRIBUTE id TYPE bigint");
    for compact in [false, true] {
        if compact {
            run(&mut me, "VACUUM");
        }
        let copy = reopened(&db);
        let mut other = copy.connect();
        assert_eq!(rows(&mut other, "SELECT ((4,'x',2.456)::store.item).cost"), "2.46");
        assert_eq!(rows(&mut other, "SELECT pg_typeof(((4,'x',1)::store.item).id)"), "bigint");
        assert_eq!(
            rows(&mut other, "SELECT relkind FROM pg_class WHERE relname IN ('inventory','item') ORDER BY relname"),
            "r\nc"
        );
        assert!(error(&mut other, "DROP SCHEMA store").starts_with("2BP01 "));
        run(&mut other, "DROP SCHEMA store CASCADE");
        assert_eq!(rows(&mut other, "SELECT to_regtype('store.item') IS NULL"), "t");
        run(&mut other, "INSERT INTO inventory VALUES (1)");
    }
}

#[test]
fn unsupported_composite_dependencies_fail_before_publication() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TYPE pair AS (x int,y text)");
    for stmt in [
        "CREATE TABLE t(p pair PRIMARY KEY)",
        "CREATE TABLE t(p pair DEFAULT '(1,x)')",
        "CREATE VIEW v AS SELECT ROW(1,'y')::pair AS p",
        "CREATE TYPE nested AS (p pair)",
        "ALTER TYPE pair ADD ATTRIBUTE another pair",
        "SELECT ARRAY[ROW(1,'x')::pair] = ARRAY[ROW(1,'x')::pair]",
        "ALTER TYPE pair DROP ATTRIBUTE y",
    ] {
        assert!(error(&mut me, stmt).starts_with("0A000 "), "{stmt}");
    }
    assert_eq!(rows(&mut me, "SELECT (ROW(4,'x')::pair).x"), "4");
    run(&mut me, "DROP TYPE pair; CREATE TABLE t(i int)");
    let copy = reopened(&db);
    assert_eq!(rows(&mut copy.connect(), "SELECT to_regtype('pair') IS NULL"), "t");
}

#[test]
fn hash_partitions_preserve_mixed_moduli_and_check_membership_after_restart() {
    let db = fresh();
    let mut a = db.connect();
    run(&mut a, "CREATE SCHEMA bins; CREATE TABLE bins.items(k integer PRIMARY KEY) PARTITION BY HASH(k)");
    run(&mut a, "CREATE TABLE bins.low PARTITION OF bins.items FOR VALUES WITH(modulus 2,remainder 0)");
    run(&mut a, "CREATE TABLE bins.high PARTITION OF bins.items FOR VALUES WITH(modulus 4,remainder 3)");
    run(&mut a, "INSERT INTO bins.items VALUES (1),(-10)");
    run(&mut a, "VACUUM");
    let again = reopened(&db);
    let mut a = again.connect();
    assert_eq!(rows(&mut a, "SELECT k FROM bins.low"), "1");
    assert_eq!(rows(&mut a, "SELECT k FROM bins.high"), "-10");
    assert!(error(&mut a, "INSERT INTO bins.low VALUES (4)").starts_with("23514 "));
    assert!(error(&mut a, "INSERT INTO bins.items VALUES (3)").starts_with("23514 "));
    assert!(error(&mut a, "INSERT INTO bins.items VALUES (1)").starts_with("23505 "));
    run(&mut a, "CREATE TABLE bins.mid PARTITION OF bins.items FOR VALUES WITH(remainder 1,modulus 4)");
    run(&mut a, "INSERT INTO bins.items VALUES (3)");
    assert_eq!(rows(&mut a, "SELECT k FROM bins.mid"), "3");
    run(&mut a, "UPDATE bins.items SET k=4 WHERE k=1");
    assert_eq!(rows(&mut a, "SELECT k FROM bins.high ORDER BY k"), "-10\n4");
}

#[test]
fn array_writes_check_bounds_before_extending_and_rollback_on_error() {
    let db = fresh();
    let mut c = db.connect();
    run(&mut c, "CREATE TABLE marks(id int PRIMARY KEY, scores int[])");
    run(&mut c, "INSERT INTO marks VALUES(1,'{1,2}'),(2,'{{3,4},{5,6}}')");
    assert!(error(&mut c, "UPDATE marks SET scores[2147483647]=1 WHERE id=1").starts_with("54000 "));
    assert!(error(&mut c, "UPDATE marks SET scores[-2147483648:2147483647]='{1}'").starts_with("54000 "));
    assert!(error(&mut c, "UPDATE marks SET scores[4]=1").starts_with("2202E "));
    assert_eq!(rows(&mut c, "SELECT scores FROM marks WHERE id=1"), "{1,2}");
    run(&mut c, "UPDATE marks SET scores[-1:0]='{4,5}' WHERE id=1");
    assert_eq!(rows(&mut c, "SELECT scores FROM marks WHERE id=1"), "[-1:2]={4,5,1,2}");
}

#[test]
fn composite_columns_keep_fields_across_rollback_rename_and_compaction() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE gap(v int); DROP TABLE gap");
    run(&mut me, "CREATE SCHEMA stock; CREATE TYPE stock.item AS (qty int, cost numeric(5,2), masks bit(2)[])");
    run(&mut me, "CREATE TYPE item AS (description text)");
    run(&mut me, "CREATE TABLE parts(id int PRIMARY KEY, product stock.item, label item)");
    run(&mut me, "INSERT INTO parts VALUES (1,ROW(2,1.235,ARRAY[B'01',B'11']),ROW('first')),(2,NULL,NULL)");
    run(&mut me, "BEGIN; SAVEPOINT s; ALTER TYPE stock.item RENAME TO old_item");
    run(&mut me, "UPDATE parts SET product.cost=5.67 WHERE id=1; ALTER TABLE parts DROP COLUMN label");
    run(&mut me, "DROP TYPE item; ROLLBACK TO s; COMMIT");
    run(&mut me, "ALTER SCHEMA stock RENAME TO supplies; ALTER TYPE supplies.item RENAME TO product");
    run(&mut me, "UPDATE parts SET product.qty=5 WHERE id=2");
    for compact in [false, true] {
        if compact {
            run(&mut me, "VACUUM");
        }
        let copy = reopened(&db);
        let mut other = copy.connect();
        let query = "SELECT id,pg_typeof(product),(product).qty,(product).cost,(product).masks,(label).description FROM parts ORDER BY id";
        assert_eq!(rows(&mut other, query), "1|supplies.product|2|1.24|{01,11}|first\n2|supplies.product|5|||");
        assert!(error(&mut other, "DROP SCHEMA supplies CASCADE").starts_with("0A000 "));
        assert!(error(&mut other, "DROP TYPE supplies.product").starts_with("2BP01 "));
        for stmt in [
            "ALTER TYPE supplies.product ADD ATTRIBUTE note text",
            "ALTER TYPE supplies.product ALTER ATTRIBUTE cost TYPE numeric(6,2)",
            "ALTER TYPE supplies.product RENAME ATTRIBUTE qty TO amount",
            "CREATE INDEX by_product ON parts(product)",
            "UPDATE parts SET product.qty=1, product.cost=2",
            "UPDATE parts SET product.qty.qty=1",
        ] {
            assert!(error(&mut other, stmt).starts_with("0A000 "), "{stmt}");
        }
        assert!(error(&mut other, "UPDATE parts SET product = label").starts_with("42804 "));
        assert!(error(&mut other, "UPDATE parts SET product.cost = id*600").starts_with("22003 "));
        assert_eq!(rows(&mut other, query), "1|supplies.product|2|1.24|{01,11}|first\n2|supplies.product|5|||");
        run(&mut other, "ALTER TABLE parts DROP COLUMN product; ALTER TYPE supplies.product ADD ATTRIBUTE note text");
        run(&mut other, "DROP TYPE supplies.product; DROP SCHEMA supplies");
        assert_eq!(rows(&mut other, "SELECT (label).description FROM parts WHERE id=1"), "first");
    }
}

#[test]
fn stored_composite_records_must_match_their_layout() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TYPE sample AS (i integer); CREATE TABLE samples (s sample)");
    let number = rows(&mut me, "SELECT number FROM lemma_schema WHERE name='samples'").parse().unwrap();
    for words in [vec![0i32], vec![1, 25, 4, 42], vec![1, 23, 4], vec![1, 23, 0], vec![1, 23, 4, 42, 0]] {
        let (mut engine, _) = Db::recover(&db.log_bytes().unwrap());
        let xid = engine.begin(false);
        let wrong = Value::Text(words.into_iter().flat_map(i32::to_be_bytes).collect());
        assert!(matches!(engine.insert(xid, number, vec![wrong]), Outcome::Row(_)));
        assert_eq!(engine.commit(xid), Outcome::Done);
        assert!(Database::on(Memory(engine.log().to_vec())).is_err_and(|e| e.code == "XX001"));
    }
}

#[test]
fn partition_catalog_follows_transactional_attachment_and_restart() {
    let db = fresh();
    let mut a = db.connect();
    run(&mut a, "CREATE SCHEMA bins; CREATE TABLE bins.items(k int PRIMARY KEY) PARTITION BY LIST(k)");
    run(&mut a, "CREATE TABLE rest PARTITION OF bins.items DEFAULT");
    run(&mut a, "CREATE TABLE bins.selected PARTITION OF bins.items FOR VALUES IN (1,2)");
    let indexes = "SELECT relid::text FROM pg_partition_tree('bins.items_pkey') ORDER BY level,relid::text";
    let parents = "SELECT pg_partition_ancestors('bins.selected')::text";
    let predicate = "SELECT pg_get_partition_constraintdef('rest'::regclass)";
    let all = "bins.items_pkey\nbins.selected_pkey\nrest_pkey";
    assert_eq!(rows(&mut a, indexes), all);
    assert_eq!(rows(&mut a, parents), "bins.selected\nbins.items");
    run(&mut a, "BEGIN; ALTER TABLE bins.items DETACH PARTITION bins.selected");
    assert_eq!(rows(&mut a, indexes), "bins.items_pkey\nrest_pkey");
    assert_eq!(rows(&mut a, parents), "");
    assert_eq!(rows(&mut a, "SELECT pg_get_partition_constraintdef('rest'::regclass) IS NULL"), "t");
    run(&mut a, "ROLLBACK");
    assert_eq!(rows(&mut a, indexes), all);
    let again = reopened(&db);
    let mut a = again.connect();
    assert_eq!(rows(&mut a, indexes), all);
    assert_eq!(rows(&mut a, parents), "bins.selected\nbins.items");
    assert_eq!(rows(&mut a, predicate), "(NOT ((k IS NOT NULL) AND (k = ANY (ARRAY[1, 2]))))");
}

#[test]
fn composite_comparisons_keep_null_fields_and_scalar_order_on_reopen() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TABLE gap(n int); DROP TABLE gap");
    run(&mut me, "CREATE TYPE item AS (n int, label text, amount numeric)");
    run(&mut me, "CREATE TABLE stock(id integer PRIMARY KEY, entry item)");
    run(
        &mut me,
        "INSERT INTO stock VALUES (1,NULL),(2,(NULL,NULL,NULL)),(3,(-1,'z',3)),(4,(2,'z',1)),(5,(2,'aa',2)),(6,(2,'aa',2.0)),(7,(2,'aa',NULL))",
    );
    run(&mut me, "ALTER TYPE item RENAME TO product");
    for compact in [false, true] {
        if compact {
            run(&mut me, "VACUUM");
        }
        let copy = reopened(&db);
        let mut other = copy.connect();
        assert_eq!(rows(&mut other, "SELECT array_agg(id ORDER BY entry,id) FROM stock"), "{3,5,6,7,4,2,1}");
        assert_eq!(rows(&mut other, "SELECT count(DISTINCT entry),count(entry) FROM stock"), "5|6");
        assert_eq!(rows(&mut other, "SELECT id FROM stock WHERE entry = '(2,aa,2.00)'::product ORDER BY id"), "5\n6");
        assert_eq!(rows(&mut other, "SELECT id FROM stock WHERE entry='(,,)'::product"), "2");
        assert_eq!(rows(&mut other, "SELECT id FROM stock WHERE entry IS NOT DISTINCT FROM NULL"), "1");
        assert_eq!(rows(&mut other, "SELECT id FROM stock WHERE entry IS NULL ORDER BY id"), "1\n2");
        assert_eq!(
            rows(&mut other, "SELECT id FROM stock WHERE entry > '(2,aa,3)'::product ORDER BY entry"),
            "7\n4\n2"
        );
        assert_eq!(rows(&mut other, "SELECT count(*) FROM stock a JOIN stock b ON a.entry=b.entry"), "8");
    }
}

#[test]
fn composite_comparisons_require_compatible_fields() {
    let db = fresh();
    let mut me = db.connect();
    run(&mut me, "CREATE TYPE pair AS (n int, label text); CREATE TYPE swapped AS (label text,n int)");
    run(&mut me, "CREATE TYPE payload AS (doc json); CREATE TABLE events(p payload)");
    run(&mut me, "INSERT INTO events VALUES (ROW('{}'))");
    for stmt in [
        "SELECT (1,'a')::pair = ('a',1)::swapped",
        "SELECT ROW(1,'a')::pair = '(1,a)'",
        "SELECT p FROM events ORDER BY p",
        "SELECT p=p FROM events",
        "SELECT count(DISTINCT p) FROM events",
        "SELECT p FROM events GROUP BY p",
        "SELECT dense_rank() OVER (ORDER BY p) FROM events",
        "SELECT ROW(1,'a')::pair = ANY(ARRAY[ROW(1,'a')::pair])",
    ] {
        assert!(error(&mut me, stmt).starts_with("0A000 "), "{stmt}");
    }
    assert_eq!(rows(&mut me, "SELECT (p).doc FROM events"), "{}");
}

#[test]
fn json_paths_survive_restart_and_refuse_unsupported_expressions() {
    let db = fresh();
    let mut a = db.connect();
    run(&mut a, "CREATE TABLE docs(doc jsonb, path jsonpath)");
    run(&mut a, r#"INSERT INTO docs VALUES ('{"a":[1,2.00]}','$.a[last]')"#);
    run(&mut a, "VACUUM");
    let again = reopened(&db);
    let mut a = again.connect();
    assert_eq!(
        rows(&mut a, "SELECT path, doc @? path, jsonb_path_query_first(doc,path) FROM docs"),
        r#"$."a"[last]|t|2.00"#
    );
    for path in ["$[*] ? (@.x == 1)", "$.**.x", "$.keyvalue()", "$.datetime()", "$[1 + 2]", "$variable", "$.x == 3"] {
        let sql = format!("SELECT doc @? '{path}' FROM docs");
        assert!(error(&mut a, &sql).starts_with("0A000 "), "{sql}");
    }
    assert!(error(&mut a, "CREATE INDEX path_idx ON docs(path)").starts_with("42704 "));
}

#[test]
fn cursor_snapshots_are_private_and_hold_only_committed_rows() {
    let db = fresh();
    let (mut a, mut b) = (db.connect(), db.connect());
    run(&mut a, "CREATE TABLE pages (id int PRIMARY KEY); INSERT INTO pages VALUES(1),(2),(3)");
    assert_eq!(
        run(&mut a, "BEGIN; DECLARE page SCROLL CURSOR WITH HOLD FOR SELECT id FROM pages ORDER BY id"),
        "DECLARE CURSOR"
    );
    assert_eq!(error(&mut b, "FETCH page"), r#"34000 cursor "page" does not exist"#);
    run(&mut b, "UPDATE pages SET id=4 WHERE id=2");
    assert_eq!(run(&mut a, "MOVE 1 FROM page"), "MOVE 1");
    assert_eq!(run(&mut a, "MOVE 0 FROM page"), "MOVE 1");
    assert_eq!(rows(&mut a, "FETCH NEXT page"), "2");
    run(&mut a, "COMMIT");
    assert_eq!(rows(&mut a, "FETCH ALL page"), "3");
    assert_eq!(run(&mut a, "MOVE BACKWARD ALL page"), "MOVE 3");
    assert_eq!(run(&mut a, "MOVE BACKWARD ALL page"), "MOVE 0");
    assert_eq!(rows(&mut a, "FETCH 1 page"), "1");
    run(&mut a, "BEGIN; DECLARE pending CURSOR WITH HOLD FOR SELECT id FROM pages; ROLLBACK");
    assert_eq!(rows(&mut a, "SELECT name FROM pg_cursors"), "page");
    assert_eq!(run(&mut a, "CLOSE page"), "CLOSE CURSOR");
    assert_eq!(rows(&mut b, "SELECT * FROM pages ORDER BY id"), "1\n3\n4");
}

#[test]
fn prepared_cursor_fetch_checks_shape_before_moving() {
    let mut c = Database::memory().connect();
    run(&mut c, "BEGIN");
    let open = c.prepare("DECLARE page CURSOR FOR SELECT $1::int AS id", &[]).unwrap();
    assert!(open.columns.is_none());
    assert_eq!(open.params, [Type::Int4]);
    c.execute_and_sync(&open, &[Value::Int(42)]).unwrap();
    let fetch = c.prepare("FETCH NEXT FROM page", &[]).unwrap();
    assert_eq!(fetch.columns.as_ref().unwrap()[0].kind, Type::Int4);
    assert_eq!(table(&c.execute_and_sync(&fetch, &[]).unwrap()), "42");
    run(&mut c, "CLOSE page; DECLARE page CURSOR FOR SELECT 'raw'::text AS id; SAVEPOINT before_fetch");
    let err = c.execute_and_sync(&fetch, &[]).err().unwrap();
    assert_eq!(err.code, "0A000");
    assert_eq!(rows(&mut c, "ROLLBACK TO before_fetch; FETCH page"), "raw");
    run(&mut c, "COMMIT");
    assert_eq!(c.execute_and_sync(&fetch, &[]).err().unwrap().code, "34000");
}

#[test]
fn a_cursor_does_not_run_a_volatile_expression_early() {
    let mut c = Database::memory().connect();
    run(&mut c, "CREATE SEQUENCE ticket; CREATE TABLE stream(id int)");
    for sql in [
        "DECLARE p CURSOR FOR SELECT nextval('ticket')",
        "DECLARE p CURSOR FOR SELECT (SELECT nextval('ticket'))",
        "DECLARE p CURSOR FOR SELECT set_config('search_path','private',false)",
        "DECLARE p CURSOR FOR SELECT pg_notify('test','early')",
        "DECLARE p CURSOR FOR SELECT * FROM stream FOR UPDATE",
        "DECLARE p BINARY CURSOR FOR SELECT 1",
    ] {
        run(&mut c, "BEGIN");
        assert!(error(&mut c, sql).starts_with("0A000 "), "{sql}");
        run(&mut c, "ROLLBACK");
    }
    assert_eq!(rows(&mut c, "SELECT nextval('ticket')"), "1");
}

#[test]
fn merge_counts_changes_and_rolls_back_the_whole_statement() {
    let db = fresh();
    let mut c = db.connect();
    run(&mut c, "CREATE TABLE counts (id int PRIMARY KEY, n int CHECK (n>0)); INSERT INTO counts VALUES (1,1),(2,2)");
    let merge = |values: &str| {
        format!(
            "MERGE INTO counts AS c USING (VALUES {values}) AS s(k,v) ON c.id=s.k
        WHEN MATCHED AND v=0 THEN DO NOTHING WHEN MATCHED THEN UPDATE SET n=c.n+v
        WHEN NOT MATCHED THEN INSERT (id,n) VALUES (s.k,s.v)"
        )
    };
    assert_eq!(run(&mut c, &merge("(1,0),(2,4),(3,5)")), "MERGE 2");
    assert_eq!(run(&mut c, &merge("(1,0)")), "MERGE 0");
    assert!(error(&mut c, &merge("(2,3),(4,-1)")).starts_with("23514 "));
    assert!(error(&mut c, &merge("(4,1),(2,7),(2,8)")).starts_with("21000 "));
    assert!(error(&mut c, &merge("(5,1),(5,2)")).starts_with("23505 "));
    run(&mut c, "BEGIN READ ONLY");
    assert!(error(&mut c, &merge("(2,4)")).starts_with("25006 "));
    run(&mut c, "ROLLBACK");
    let again = reopened(&db);
    let mut c = again.connect();
    assert_eq!(rows(&mut c, "SELECT * FROM counts ORDER BY id"), "1|1\n2|6\n3|5");
}

#[test]
fn path_ranges_and_methods_keep_their_order_across_restart() {
    let db = fresh();
    let mut a = db.connect();
    run(&mut a, "CREATE TABLE paths (id int, path jsonpath)");
    run(&mut a, "INSERT INTO paths VALUES(1,'$[last,0 to last - 1,1].abs()'),(2,'$.size()'),(3,'$[*].type()')");
    run(&mut a, "VACUUM");
    let restored = reopened(&db);
    let mut a = restored.connect();
    assert_eq!(
        rows(&mut a, "SELECT jsonb_path_query_array('[1.20,-3,5]',path) FROM paths ORDER BY id"),
        "[5, 1.20, 3, 3]\n[3]\n[\"number\", \"number\", \"number\"]"
    );
    assert_eq!(rows(&mut a, "SELECT jsonb_path_query_array('[2,1]','$[-2147483648 to 2147483647]')"), "[2, 1]");
    let path = String::from("$") + &"[0,0]".repeat(11);
    let very_wide = format!("SELECT jsonb_path_query_array(to_jsonb(repeat('a',65536)),'{path}')");
    assert!(error(&mut a, &very_wide).starts_with("54000 "));
}

#[test]
fn window_totals_survive_savepoints_and_a_reopened_view() {
    let db = fresh();
    let mut me = db.connect();
    run(
        &mut me,
        "CREATE TABLE sensors(k int PRIMARY KEY, v int, ok bool);
       INSERT INTO sensors VALUES (1,1,true),(2,NULL,NULL),(3,5,false),(4,3,true);
       CREATE VIEW totals AS SELECT k, bit_xor(v) OVER w AS mask, every(ok) OVER w AS good,
          var_pop(v) OVER w AS spread, stddev_pop(v::float8) OVER w AS dev
       FROM sensors WINDOW w AS (ORDER BY k ROWS 2 PRECEDING)",
    );
    let select = "SELECT k,mask,good,spread::int,dev::int FROM totals ORDER BY k";
    let expected = "1|1|t|0|0\n2|1|t|0|0\n3|4|f|4|2\n4|6|f|1|1";
    assert_eq!(rows(&mut me, select), expected);
    run(&mut me, "BEGIN; SAVEPOINT original; UPDATE sensors SET v=NULL WHERE k=1");
    assert_eq!(rows(&mut me, "SELECT count(mask) FROM totals"), "2");
    assert!(error(&mut me, "SELECT bit_xor(v) OVER () FROM (VALUES (B'1'), (B'11')) t(v)").starts_with("22026 "));
    run(&mut me, "ROLLBACK TO original; COMMIT");
    assert_eq!(rows(&mut me, select), expected);
    assert_eq!(rows(&mut reopened(&db).connect(), select), expected);
    run(&mut me, "VACUUM");
    let mut again = reopened(&db).connect();
    assert_eq!(rows(&mut again, select), expected);
    let statement =
        again.prepare("SELECT bit_and(v) OVER (ORDER BY k ROWS $1 PRECEDING) FROM sensors ORDER BY k", &[]).unwrap();
    assert_eq!(table(&again.execute_and_sync(&statement, &[Value::Int(1)]).unwrap()), "1\n1\n5\n1");
}

#[test]
fn window_totals_extend_large_partitions_and_skip_long_gaps() {
    let mut me = Database::memory().connect();
    run(
        &mut me,
        "CREATE TABLE readings(i int, v int);
       INSERT INTO readings SELECT x, CASE WHEN x IN (1,30000) THEN x END FROM generate_series(1,30000) x",
    );
    let sql = "SELECT count(prev),count(follow),count(second),max(total),max(deviation),bool_and(positive)
       FROM (SELECT lag(v) IGNORE NULLS OVER w AS prev,lead(v) IGNORE NULLS OVER w AS follow,
           nth_value(v,2) IGNORE NULLS OVER w AS second,bit_or(i) OVER w AS total,
           var_pop(i::float8) OVER w AS deviation,every(i>0) OVER w AS positive
           FROM readings WINDOW w AS (ORDER BY i)) q";
    assert_eq!(rows(&mut me, sql), "29999|29999|1|32767|74999999.91666667|t");
}
