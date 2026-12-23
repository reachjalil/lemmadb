//! Logs that earlier releases have written. Each later version has to open them, and to find what was stored.
//!
//! `logs/VERSION.sql` has what the program of that release was told. It wrote both logs of its version. In
//! `VERSION.log` each commit only ever came behind the others, since its program wasn't told to VACUUM. In
//! `VERSION-vacuum.log` everything up to that statement was written anew in one piece, and the rest came behind it.
//!
//! What has to come out is what that program itself said, and PostgreSQL 18 too.

use lemmadb::{Connection, Database, Error};
use std::fs;
use std::path::Path;

/// Rows as `psql --tuples-only --no-align` prints them, or the tag of a statement without any, or its error
fn said(me: &mut Connection, sql: &str) -> String {
    let answers = match me.run(sql) {
        Ok(answers) => answers,
        Err(Error { code, message, .. }) => return format!("{code} {message}"),
    };
    let answer = answers.last().expect("a statement");
    let Some(columns) = &answer.columns else {
        return answer.tag.clone();
    };
    let cell = |row, at| answer.text(row, at).unwrap_or_else(|| "NULL".into());
    let row = |row| (0..columns.len()).map(|at| cell(row, at)).collect::<Vec<_>>().join("|");
    (0..answer.rows.len()).map(row).collect::<Vec<_>>().join("\n")
}

/// Asks a database each question, and compares what it says.
#[track_caller]
fn ask(db: &Database, questions: &[(&str, &str)]) {
    let mut me = db.connect();
    for (sql, expected) in questions {
        assert_eq!(said(&mut me, sql), *expected, "{sql}");
    }
}

/// What both logs of 0.1.0 have
const ROWS: &[(&str, &str)] = &[
    (
        "SELECT * FROM every_type WHERE id < 6 ORDER BY id",
        "1|t|-32768|-2147483648|-9223372036854775808|NaN||äöü€😀|\\x|00000000-0000-0000-0000-000000000000|-infinity|-infinity|-infinity\n\
         2|f|32767|2147483647|9223372036854775807|-Infinity|two\nlines and a 'quote'|five5|\\x00ff0001|ffffffff-ffff-ffff-ffff-ffffffffffff|infinity|infinity|infinity\n\
         3|NULL|NULL|NULL|NULL|NULL|NULL|NULL|NULL|NULL|NULL|NULL|NULL\n\
         4|t|0|0|0|1e-300|zero||\\x00|a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11|2000-02-29|1999-12-31 23:59:59.999999|2026-03-28 23:30:00.5+00",
    ),
    ("SELECT id, words = repeat('long ', 1000) FROM every_type WHERE id > 5", "6|t"),
    (
        "SELECT * FROM city WHERE id < 10 ORDER BY id",
        "1|Tokyo|Japan|14000001|0.375|2000-02-01\n2|Osaka|Japan|2700001|0.375|2000-02-01\n5|Roma|Italy|NULL|NULL|0001-01-01\n\
         6|Lima|Peru|10|0.25|2000-02-01\n8|Oslo|Norway|NULL|0.25|2000-02-01",
    ),
    (r#"SELECT * FROM "Odd ""name""" WHERE "a b" <> 3 ORDER BY 1"#, "1|x|t\n2|y|t\n10|ü|t"),
    ("SELECT count(*), sum(n), min(n), max(n) FROM plain", "134|10727|-200|190"),
    ("SELECT * FROM gone", "again|1"),
    (
        "EXPLAIN (COSTS OFF) SELECT 1 FROM city WHERE people = 10",
        "Index Scan using city_people on city\n  Index Cond: (people = 10)",
    ),
    ("SELECT id FROM city WHERE people = 10", "6"),
];

/// What is new after that: defaults, the next numbers, and what the constraints refuse
const NEWS: &[(&str, &str)] = &[
    ("INSERT INTO city (name) VALUES ('Nara') RETURNING *", "10|Nara|Japan|NULL|0.25|2000-02-01"),
    (r#"INSERT INTO "Odd ""name""" DEFAULT VALUES RETURNING *"#, "3|ü|t"),
    (
        "INSERT INTO city (name, country) VALUES ('Lima', 'Peru')",
        "23505 duplicate key value violates unique constraint \"city_country_name_key\"",
    ),
    (
        "INSERT INTO city (name, country) VALUES ('Lima', 'Ohio')",
        "23505 duplicate key value violates unique constraint \"city_opened\"",
    ),
    (
        "INSERT INTO city (name, people) VALUES ('Kobe', -1)",
        "23514 new row for relation \"city\" violates check constraint \"city_people_check\"",
    ),
    (
        "INSERT INTO city (name, share) VALUES ('Kobe', 0.1)",
        "23514 new row for relation \"city\" violates check constraint \"a_part\"",
    ),
    (
        "INSERT INTO city (people) VALUES (1)",
        "23502 null value in column \"name\" of relation \"city\" violates not-null constraint",
    ),
    ("INSERT INTO city (id, name) VALUES (99, 'Kobe')", "428C9 cannot insert a non-DEFAULT value into column \"id\""),
    (
        "INSERT INTO every_type (id) VALUES (1)",
        "23505 duplicate key value violates unique constraint \"every_type_pkey\"",
    ),
    ("UPDATE every_type SET short = 'sixsix' WHERE id = 1", "22001 value too long for type character varying(5)"),
];

#[test]
fn every_release_can_open_the_logs_of_0_1_0() {
    for log in ["0.1.0", "0.1.0-vacuum"] {
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("older-{log}"));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir(&folder).unwrap();
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/logs/{log}.log"));
        fs::copy(from, folder.join("log")).unwrap();
        let db = Database::open(&folder).unwrap();
        ask(&db, ROWS);
        ask(&db, NEWS);
        // What this version adds to such a file has to be there too, and it has to write the file anew.
        drop(db);
        let db = Database::open(&folder).unwrap();
        ask(&db, ROWS);
        ask(&db, &[("VACUUM", "VACUUM")]);
        ask(&db, ROWS);
        drop(db);
        let db = Database::open(&folder).unwrap();
        ask(&db, ROWS);
        ask(&db, &[("SELECT name FROM city WHERE id > 8", "Nara")]);
    }
}
