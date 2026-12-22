//! The deepest expressions that the parser takes are answered or refused, and soon. One statement that never
//! ends would stop every session, and one that needs too much stack would end the program.

use lemmadb::Database;
use std::sync::mpsc::channel;
use std::thread;
use std::time::Duration;

/// What stands before, inside and behind a nest of expressions
const NESTS: [(&str, &str, &str); 14] = [
    ("NOT ", "b", ""),
    ("- ", "a", ""),
    ("", "a", " + a"),
    ("", "a", " IS NULL"),
    ("", "a", "::int"),
    ("(b AND ", "b", ")"),
    ("b IN (", "b", ")"),
    ("abs(", "a", ")"),
    ("coalesce(NULL, ", "a", ")"),
    ("nullif(", "a", ", 5)"),
    ("(", "b", " BETWEEN false AND true)"),
    ("CASE ", "b", " WHEN true THEN true WHEN false THEN false END"),
    ("CASE WHEN b THEN 1 ELSE ", "a", " END"),
    ("CASE WHEN ", "b", " THEN true WHEN b THEN b END"),
];

fn run(depth: usize) -> Vec<(String, String)> {
    let db = Database::memory();
    let mut session = db.connect();
    session.run("CREATE TABLE t (a int, b boolean); INSERT INTO t VALUES (1, true), (NULL, NULL)").unwrap();
    let mut errors = Vec::new();
    for (at, (before, inner, behind)) in NESTS.iter().enumerate() {
        let deep = before.repeat(depth) + inner + &behind.repeat(depth);
        for sql in [
            format!("SELECT {deep}, a FROM t WHERE ({deep}) IS NOT NULL ORDER BY {deep}"),
            format!("EXPLAIN SELECT {deep} FROM t"),
            format!(
                "CREATE TABLE t{at} (a int, b boolean, CHECK (({deep}) IS NULL OR true)); INSERT INTO t{at} DEFAULT VALUES"
            ),
        ] {
            if let Err(error) = session.run(&sql) {
                errors.push((format!("{before}{inner}{behind}"), format!("{} {}", error.code, error.message)));
            }
        }
    }
    errors
}

/// On a thread with the stack that a client gets, and not for longer than this takes on a busy machine
fn within_a_minute(depth: usize) -> Vec<(String, String)> {
    let (tell, told) = channel();
    thread::Builder::new().stack_size(16 << 20).spawn(move || tell.send(run(depth))).unwrap();
    told.recv_timeout(Duration::from_secs(60)).expect("a deep statement never ends, or it broke its thread")
}

#[test]
fn deep_expressions_are_answered_or_refused_soon() {
    assert_eq!(within_a_minute(8), []);
    let refused = within_a_minute(197);
    for (nest, error) in &refused {
        assert_eq!(error, "54001 expression is too complex", "{nest}");
    }
    let nests: Vec<&str> = refused.iter().map(|(nest, _)| &nest[..]).collect();
    assert_eq!(nests.len(), 9, "only what copies its operand, once in each of three statements: {nests:?}");
}
