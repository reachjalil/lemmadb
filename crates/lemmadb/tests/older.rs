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

/// What both logs of 0.3.0 have
const ROWS_OF_0_3: &[(&str, &str)] = &[
    (
        "SELECT * FROM event WHERE id < 6 ORDER BY id",
        "1|-178000000 years -11 mons -2147483648 days -00:00:00.000001|00:00:00|23:59:59.9|-infinity|infinity|null| { \"b\" : 1, \"a\": [ ] , \"b\":2 } \n\
         2|infinity|24:00:00|24:00:00|294276-12-31 23:59:59.999|4714-11-24 00:00:00+00 BC|{\"a\": [\"x\", null, true, {\"é\": -1000000000000000000000000000000}], \"b\": 2}|\"\\u00e9\"\n\
         3|NULL|NULL|NULL|NULL|NULL|NULL|NULL\n\
         4|infinity|12:34:56.789012|12:34:56.8|2026-12-23 12:34:56.79|2026-12-23 03:34:57+00|[[], {}, \"\", 0]|true\n\
         5|NULL|NULL|NULL|NULL|NULL|{\"after\": true}|NULL",
    ),
    (
        "SELECT * FROM list WHERE id < 5 ORDER BY id",
        "1|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}\n\
         2|[0:1]={\"a, b\",NULL}|[-1:0][5:6]={{1,-2},{NULL,4}}|{1.01,9999.99}|{\"a \",\"é \"}|{infinity,\"0044-03-15 BC\"}|{\"2026-03-29 01:00:00+00\"}|{\"{\\\"a\\\": 1}\",\"\\\"{\\\"\"}|{f}|{NaN,-Infinity,0.1}|{a0eebc99-9c0b-4ef8-bb6d-6bb9bd380a11}|{\"\\\\x00ff\",\"\\\\x\"}|{\"1 mon\",-00:00:01}\n\
         3|{x,y}|{{1,2},{3,4}}|NULL|NULL|NULL|NULL|NULL|{t,NULL}|NULL|NULL|NULL|NULL\n\
         4|NULL|{{1,2},{3,4}}|NULL|NULL|NULL|NULL|NULL|{t,NULL}|NULL|NULL|NULL|NULL",
    ),
    (
        "SELECT * FROM visitor WHERE id < 130 ORDER BY id",
        "10|100|Ada|40\n\
         5|110|guest 10|41\n\
         100|120|Bo|42\n\
         95|127|guest 95|43",
    ),
    (
        "SELECT * FROM rule WHERE id < 2",
        "1|AFTER|1-'x'|{\"a\": 1, \"b\": [1, 2]}|{a,b}|2026-02-28 12:00:00+00|2026-02-28|09:15:00|0cc175b9c0f1b6a831c399e269772661",
    ),
    (
        "SELECT * FROM place ORDER BY id",
        "1|Tokyo|Japan|14000000\n\
         2|Osaka|Japan|2700000\n\
         3|Oslo|Norway|700000\n\
         4|Atlantis|NULL|NULL",
    ),
    (
        "SELECT * FROM per_country ORDER BY country",
        "Japan|{Osaka,Tokyo}|16700000\n\
         Norway|{Oslo}|700000",
    ),
    ("SELECT * FROM new_name", "2|x"),
    (
        "SELECT seqstart, seqincrement, seqmin, seqmax, seqcycle FROM pg_sequence WHERE seqrelid IN ('large'::regclass, 'tickets'::regclass) ORDER BY seqstart",
        "-9223372036854775808|1|-9223372036854775808|9223372036854775807|f\n\
         10|-5|1|100|t",
    ),
    ("SELECT * FROM late", "134"),
    ("SELECT count(*), sum(n), min(n), max(n) FROM plain", "134|13467|1|200"),
    ("SELECT n FROM plain WHERE m = '{10,x}'", "10"),
    ("SELECT id FROM event WHERE starts = '24:00'", "2"),
    ("SELECT id FROM event WHERE exact = '2026-12-23 12:34:56.79'", "4"),
    ("SELECT id FROM list WHERE words = '{x,y}'", "3"),
    (
        "SELECT id, body -> 'a' -> 3 ->> 'é', said::text FROM event WHERE id = 2",
        "2|-1000000000000000000000000000000|\"\\u00e9\"",
    ),
    (
        "SELECT pg_get_serial_sequence('visitor', 'name'), pg_get_serial_sequence('visitor', 'id'), pg_get_serial_sequence('list', 'id')",
        "public.ours|public.visitor_id_seq|public.list_id_seq",
    ),
    (
        "EXPLAIN (COSTS OFF) SELECT 1 FROM plain WHERE m = '{10,x}'",
        "Index Scan using plain_m on plain\n  Index Cond: (m = '{10,x}')",
    ),
    (
        "EXPLAIN (COSTS OFF) SELECT 1 FROM event WHERE starts = '24:00'",
        "Index Scan using event_starts_key on event\n  Index Cond: (starts = '24:00')",
    ),
];

const NEWS_OF_0_3: &[(&str, &str)] = &[
    ("INSERT INTO visitor (name) VALUES ('Cy') RETURNING *", "90|134|Cy|44"),
    ("INSERT INTO visitor (name, number) VALUES ('Di', 200) RETURNING id, other", "141|45"),
    ("INSERT INTO visitor (id) VALUES (1)", "428C9 cannot insert a non-DEFAULT value into column \"id\""),
    ("SELECT nextval('tickets'), nextval('tickets'), nextval('ours'), nextval('small')", "85|80|3|46"),
    (
        "INSERT INTO rule DEFAULT VALUES RETURNING *",
        "2|AB|1-'x'|{\"a\": 1, \"b\": [1, 2]}|{a,b}|2026-02-28 12:00:00+00|2026-02-28|09:15:00|0cc175b9c0f1b6a831c399e269772661",
    ),
    ("INSERT INTO rule (word) VALUES ('XAB')", "INSERT 0 1"),
    (
        "INSERT INTO rule (word) VALUES ('X_AB')",
        "23514 new row for relation \"rule\" violates check constraint \"rule_word_check\"",
    ),
    (
        "INSERT INTO rule (part) VALUES ('never')",
        "23514 new row for relation \"rule\" violates check constraint \"rule_part_check\"",
    ),
    (
        r#"INSERT INTO rule (data) VALUES ('{"b": 1}')"#,
        "23514 new row for relation \"rule\" violates check constraint \"rule_data_check\"",
    ),
    (
        r#"INSERT INTO rule (data) VALUES ('{"a": 10}')"#,
        "23514 new row for relation \"rule\" violates check constraint \"rule_data_check\"",
    ),
    (
        "INSERT INTO rule (tags) VALUES ('{b}')",
        "23514 new row for relation \"rule\" violates check constraint \"rule_tags_check\"",
    ),
    (
        "INSERT INTO rule (until) VALUES ('2026-12-31 23:30:00+00')",
        "23514 new row for relation \"rule\" violates check constraint \"rule_until_check\"",
    ),
    (
        "INSERT INTO rule (due) VALUES ('2026-03-01')",
        "23514 new row for relation \"rule\" violates check constraint \"rule_due_check\"",
    ),
    (
        "INSERT INTO rule (sum) VALUES ('short')",
        "23514 new row for relation \"rule\" violates check constraint \"rule_sum_check\"",
    ),
    ("INSERT INTO list DEFAULT VALUES RETURNING id, counts, flags", "5|{{1,2},{3,4}}|{t,NULL}"),
    (
        "INSERT INTO list (prices) VALUES ('{1,-0.01}')",
        "23514 new row for relation \"list\" violates check constraint \"list_prices_check\"",
    ),
    ("INSERT INTO list (prices) VALUES ('{1,10000}')", "22003 numeric field overflow"),
    (
        "INSERT INTO list (words) VALUES ('{x,y}')",
        "23505 duplicate key value violates unique constraint \"list_words_key\"",
    ),
    ("INSERT INTO list (codes) VALUES ('{abc}')", "22001 value too long for type character(2)"),
    (
        "INSERT INTO event (id, starts) VALUES (6, '24:00')",
        "23505 duplicate key value violates unique constraint \"event_starts_key\"",
    ),
    (
        "INSERT INTO event (id, exact) VALUES (6, '2026-12-23 12:34:56.7902')",
        "23505 duplicate key value violates unique constraint \"event_exact_key\"",
    ),
    ("INSERT INTO plain VALUES (10, '{10,x}')", "23505 duplicate key value violates unique constraint \"plain_first\""),
    ("INSERT INTO town (name, land, people) VALUES ('Bergen', 'no', 300000) RETURNING id", "5"),
    ("SELECT cities, people FROM per_country WHERE country = 'Norway'", "{Bergen,Oslo}|1000000"),
    ("DELETE FROM town WHERE name = 'Bergen'", "DELETE 1"),
    ("DROP TABLE country", "2BP01 cannot drop table country because other objects depend on it"),
    (
        "ALTER TABLE town DROP COLUMN people",
        "2BP01 cannot drop column people of table town because other objects depend on it",
    ),
    ("DROP SEQUENCE tickets", "2BP01 cannot drop sequence tickets because other objects depend on it"),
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

#[test]
fn every_release_can_open_the_logs_of_0_3_0() {
    opens("0.3.0", ROWS_OF_0_3, NEWS_OF_0_3, ("SELECT name FROM visitor WHERE name = 'Cy'", "Cy"));
}
