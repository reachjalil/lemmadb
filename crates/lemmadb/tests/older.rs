//! Logs that earlier releases have written. Each later version has to open them, and to find what was stored.
//!
//! `logs/VERSION.sql` has what the program of that release was told. It wrote both logs of its version. In
//! `VERSION.log` each commit only ever came behind the others, since its program wasn't told to VACUUM. In
//! `VERSION-vacuum.log` everything up to that statement was written anew in one piece, and the rest came behind it.
//!
//! What has to come out is what that program itself said. PostgreSQL 18 says the same, apart from its plans.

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
    ("SELECT pg_get_serial_sequence('city', 'id'), currval('city_id_seq')", "public.city_id_seq|15"),
    ("ALTER SEQUENCE city_id_seq INCREMENT BY 5", "ALTER SEQUENCE"),
    ("SELECT nextval('city_id_seq')", "20"),
];

/// What both logs of 0.2.0 have
const ROWS_OF_0_2: &[(&str, &str)] = &[
    (
        "SELECT * FROM price WHERE id <> 5 ORDER BY id",
        "1|NaN|-9999999999.99|-99900|-0.00999|NaN|   | |\n\
         2|-Infinity|9999999999.99|99900|0.00999|-Infinity|äöü|€|no end  \n\
         3|NULL|NULL|NULL|NULL|NULL|NULL|NULL|NULL\n\
         4|123456789012345678901234567890.12345678900|0.10|100|0.00001|0.1|a  |b|c",
    ),
    ("SELECT exact = '1e-300', money, hundreds, rough, code FROM price WHERE id = 5", "t|0.40|0|1.7014117e+38|zz "),
    (
        "SELECT * FROM rule WHERE id < 4 ORDER BY id",
        "1|13|was 256|1.4142135623730950|2.35|3|0.5|ä |2026-03-05|0.10000000149011612\n\
         2|3|was 256|1.5|1.01|9|0.5|ä |2026-03-05|0.699999988079071\n\
         3|13|256|1.4142135623730950|7.70|3|0.5|ä |2026-03-05|0.1",
    ),
    (
        "SELECT * FROM town WHERE id < 5 ORDER BY id",
        "1|Tokyo|1.300|7|NULL\n\
         2|Osaka|1.301|7|NULL\n\
         3|Kyoto|1.300|7|NULL\n\
         4|Nara|0.050|7|deer",
    ),
    ("SELECT count(*), sum(n), max(n), sum(m) FROM plain", "135|11727|1000|3370.6"),
    ("SELECT * FROM emptied WHERE id < 2", "1|e   "),
    (
        "SELECT * FROM copied ORDER BY id",
        "2|9999999999.99|äöü|-Infinity\n\
         4|0.10|a  |0.1\n\
         5|0.20|b  |3.4028235e+38\n\
         6|0.30|c  |1e-45",
    ),
    ("SELECT * FROM quick", "1"),
    ("SELECT id FROM price WHERE money = 0.1", "4"),
    ("SELECT id FROM price WHERE code = 'a'", "4"),
    ("SELECT id FROM price WHERE rough = 0.1::real", "4"),
    ("SELECT n, m FROM plain WHERE n = 10", "10|2.5"),
    (
        "EXPLAIN (COSTS OFF) SELECT 1 FROM plain WHERE n = 10",
        "Index Scan using plain_by_n on plain\n  Index Cond: (n = 10)",
    ),
    (
        "EXPLAIN (COSTS OFF) SELECT 1 FROM price WHERE code = 'a'",
        "Index Scan using price_code_key on price\n  Index Cond: (code = 'a')",
    ),
];

const NEWS_OF_0_2: &[(&str, &str)] = &[
    ("INSERT INTO town (name) VALUES ('Kobe') RETURNING *", "5|Kobe|0.050|7|NULL"),
    ("INSERT INTO town (name) VALUES ('Nara')", "23505 duplicate key value violates unique constraint \"one_name\""),
    (
        "INSERT INTO town (id, name) VALUES (1, 'Lima')",
        "23505 duplicate key value violates unique constraint \"town_pkey\"",
    ),
    (
        "INSERT INTO town (name, extent) VALUES ('Lima', 2)",
        "23514 new row for relation \"town\" violates check constraint \"odd\"",
    ),
    (
        "INSERT INTO town (name, note) VALUES ('Lima', '')",
        "23514 new row for relation \"town\" violates check constraint \"town_note_check\"",
    ),
    (
        "INSERT INTO town (name) VALUES (NULL)",
        "23502 null value in column \"name\" of relation \"town\" violates not-null constraint",
    ),
    ("INSERT INTO rule DEFAULT VALUES RETURNING *", "4|13|256|1.4142135623730950|2.35|3|0.5|ä |2026-03-05|0.1"),
    (
        "INSERT INTO rule (power) VALUES (40)",
        "23514 new row for relation \"rule\" violates check constraint \"rule_power_check\"",
    ),
    (
        "INSERT INTO rule (part) VALUES (7.77)",
        "23514 new row for relation \"rule\" violates check constraint \"rule_part_check\"",
    ),
    ("INSERT INTO rule (part) VALUES (-0.5) RETURNING part", "-0.50"),
    (
        "INSERT INTO rule (whole) VALUES (1000)",
        "23514 new row for relation \"rule\" violates check constraint \"rule_whole_check\"",
    ),
    (
        "INSERT INTO rule (sign) VALUES ('x')",
        "23514 new row for relation \"rule\" violates check constraint \"rule_sign_check\"",
    ),
    (
        "INSERT INTO rule (day) VALUES ('1999-12-31')",
        "23514 new row for relation \"rule\" violates check constraint \"rule_day_check\"",
    ),
    ("INSERT INTO rule (half) VALUES (2.6) RETURNING half", "2.6"),
    (
        "INSERT INTO price (id, money) VALUES (7, 0.40)",
        "23505 duplicate key value violates unique constraint \"price_money_key\"",
    ),
    (
        "INSERT INTO price (id, rough) VALUES (7, 0.1)",
        "23505 duplicate key value violates unique constraint \"price_rough_key\"",
    ),
    (
        "INSERT INTO price (id, code) VALUES (7, 'a')",
        "23505 duplicate key value violates unique constraint \"price_code_key\"",
    ),
    ("INSERT INTO price (id, hundreds) VALUES (7, 99950)", "22003 numeric field overflow"),
    ("INSERT INTO price (id, tiny) VALUES (7, 0.01)", "22003 numeric field overflow"),
    ("INSERT INTO price (id, code) VALUES (7, 'four')", "22001 value too long for type character(3)"),
    ("INSERT INTO emptied (word) VALUES ('f') RETURNING *", "2|f   "),
    ("UPDATE town SET area = area * 2 WHERE name = 'Kobe' RETURNING area", "0.100"),
];

/// Opens both logs of a version, and looks at them before and after this version has added something to them and has
/// written them anew. `last` asks for what was added.
fn opens(version: &str, rows: &[(&str, &str)], news: &[(&str, &str)], last: (&str, &str)) {
    for log in [version.to_string(), format!("{version}-vacuum")] {
        let folder = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("older-{log}"));
        let _ = fs::remove_dir_all(&folder);
        fs::create_dir(&folder).unwrap();
        let from = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/logs/{log}.log"));
        fs::copy(from, folder.join("log")).unwrap();
        let db = Database::open(&folder).unwrap();
        ask(&db, rows);
        ask(&db, news);
        // What this version adds to such a file has to be there too, and it has to write the file anew.
        drop(db);
        let db = Database::open(&folder).unwrap();
        ask(&db, rows);
        ask(&db, &[("VACUUM", "VACUUM")]);
        ask(&db, rows);
        drop(db);
        let db = Database::open(&folder).unwrap();
        ask(&db, rows);
        ask(&db, &[last]);
    }
}

#[test]
fn every_release_can_open_the_logs_of_0_1_0() {
    opens("0.1.0", ROWS, NEWS, ("SELECT name FROM city WHERE id > 8", "Nara"));
}

#[test]
fn every_release_can_open_the_logs_of_0_2_0() {
    opens("0.2.0", ROWS_OF_0_2, NEWS_OF_0_2, ("SELECT name FROM town WHERE id > 4", "Kobe"));
}
