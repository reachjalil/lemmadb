//! The deepest expressions that the parser takes are answered or refused, and soon. One statement that never
//! ends would stop every session, and one that needs too much stack would end the program.

use lemmadb::Database;
use std::sync::mpsc::channel;
use std::thread;
use std::time::Duration;

/// What stands before, inside and behind a nest of expressions
const NESTS: [(&str, &str, &str); 16] = [
    ("NOT ", "b", ""),
    ("- ", "a", ""),
    ("~ ", "a", ""),
    ("", "a", " + a"),
    ("", "a", " IS NULL"),
    ("", "a", "::int"),
    ("(b AND ", "b", ")"),
    ("b IN (", "b", ")"),
    ("abs(", "a", ")"),
    ("coalesce(NULL, ", "a", ")"),
    ("c[", "a", "]"),
    ("nullif(", "a", ", 5)"),
    ("(", "b", " BETWEEN false AND true)"),
    ("CASE ", "b", " WHEN true THEN true WHEN false THEN false END"),
    ("CASE WHEN b THEN 1 ELSE ", "a", " END"),
    ("CASE WHEN ", "b", " THEN true WHEN b THEN b END"),
];

fn run(depth: usize) -> Vec<(String, String)> {
    let db = Database::memory();
    let mut session = db.connect();
    let table = "CREATE TABLE t (a int, b boolean, c int[]); INSERT INTO t VALUES (1, true, '{1}'), (NULL, NULL, NULL)";
    session.run(table).unwrap();
    let mut errors = Vec::new();
    for (at, (before, inner, behind)) in NESTS.iter().enumerate() {
        let deep = before.repeat(depth) + inner + &behind.repeat(depth);
        for sql in [
            format!("SELECT {deep}, a FROM t WHERE ({deep}) IS NOT NULL ORDER BY {deep}"),
            format!("EXPLAIN SELECT {deep} FROM t"),
            format!(
                "CREATE TABLE t{at} (a int, b boolean, c int[], CHECK (({deep}) IS NULL OR true)); \
                 INSERT INTO t{at} DEFAULT VALUES"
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
fn within_a_minute<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    let (tell, told) = channel();
    thread::Builder::new().stack_size(16 << 20).spawn(move || tell.send(work())).unwrap();
    told.recv_timeout(Duration::from_secs(60)).expect("a deep statement never ends, or it broke its thread")
}

#[test]
fn deep_expressions_are_answered_or_refused_soon() {
    assert_eq!(within_a_minute(|| run(8)), []);
    let refused = within_a_minute(|| run(197));
    for (nest, error) in &refused {
        assert_eq!(error, "54001 expression is too complex", "{nest}");
    }
    let nests: Vec<&str> = refused.iter().map(|(nest, _)| &nest[..]).collect();
    assert_eq!(nests.len(), 9, "only what copies its operand, once in each of three statements: {nests:?}");
}

/// Whoever compares each part of a list with all others needs hours for the longest list that a client can send.
#[test]
fn long_lists_are_read_soon() {
    let list = |kind: &str| (0..100_000).map(|at| format!("c{at}{kind}")).collect::<Vec<_>>().join(", ");
    let (names, columns) = (list(""), list(" int"));
    let lists = [
        (format!("DROP TABLE IF EXISTS {names}"), "DROP TABLE"),
        (format!("CREATE TABLE key (a int, UNIQUE ({names}))"), "column \"c0\" named in key does not exist"),
        (format!("CREATE INDEX ON t ({names})"), "cannot use more than 32 columns in an index"),
        (format!("CREATE TABLE wide ({columns}, PRIMARY KEY ({names}))"), "tables can have at most 1600 columns"),
        (format!("SELECT a FROM t WHERE {}", vec!["(a = 1 OR a = 2) AND a < 9"; 50_000].join(" AND ")), "SELECT 1"),
        (format!("SET {} = 1", vec!["a"; 2_000_000].join(".")), "a session can't keep more than 1 MiB in settings"),
    ];
    for (sql, expected) in lists {
        let answer = within_a_minute(move || {
            let mut session = Database::memory().connect();
            session.run("CREATE TABLE t (a int); INSERT INTO t VALUES (1), (3)").unwrap();
            session.run(&sql).map_or_else(|error| error.message, |answers| answers[0].tag.clone())
        });
        assert!(answer.starts_with(expected), "{}", &answer[..answer.len().min(100)]);
    }
}

/// The parser takes fewer of these, since each is a query with a stack of its own.
#[test]
fn deep_subqueries_are_answered() {
    let answers = within_a_minute(|| {
        let mut session = Database::memory().connect();
        session.run("CREATE TABLE t (a int PRIMARY KEY); INSERT INTO t VALUES (1), (2), (3)").unwrap();
        let nests = [
            (8, "(SELECT a FROM t WHERE a = 1 + (SELECT count(*) FROM t WHERE a < ", "))"),
            (6, "(SELECT max(a) FROM t WHERE a IN (SELECT a FROM t WHERE EXISTS (SELECT 1 FROM t WHERE a = ", ")))"),
            (8, "(SELECT max(a) FROM (SELECT a FROM t WHERE a = ", ") AS x)"),
            (17, "((SELECT 1) UNION SELECT ", ")"),
            (9, "(WITH x AS (SELECT a FROM t WHERE a = ", ") SELECT a FROM x)"),
            (6, "(SELECT max(a) FROM ((SELECT a FROM t) UNION SELECT 1 + ", ") AS x)"),
            // Each of these asks for a row of the one around it, so they all run at once.
            (
                7,
                "(SELECT max(y.a) FROM t AS y WHERE y.a = x.a AND y.a >= (SELECT x.a FROM t AS x WHERE x.a = y.a AND 0 < ",
                "))",
            ),
        ];
        nests.map(|(count, before, behind)| {
            let deep = before.repeat(count) + "1" + &behind.repeat(count);
            session.run(&format!("EXPLAIN SELECT {deep} FROM t AS x")).unwrap();
            session.run(&format!("SELECT {deep} FROM t AS x WHERE a = 2")).unwrap()[0].text(0, 0)
        })
    });
    assert_eq!(answers, ["1", "3", "1", "1", "1", "8", "2"].map(|answer| Some(answer.to_string())));
}

/// Joins stand in each other by parentheses, and also without them if one has to be made before the next.
#[test]
fn deep_joins_are_answered_or_refused() {
    type Nest = fn(usize) -> String;
    let nests: [(usize, Nest); 4] = [
        (98, |n| "(".repeat(n) + "t" + &" LEFT JOIN t AS u USING (a)) AS t".repeat(n)),
        (40, |n| {
            let left: String = (0..n).map(|at| format!("(t AS t{at} LEFT JOIN ")).collect();
            left + "t" + &" USING (a))".repeat(n)
        }),
        (101, |n| "t".to_string() + &(0..n).map(|at| format!(" RIGHT JOIN t AS t{at} USING (a)")).collect::<String>()),
        (100, |n| "t".to_string() + &(0..n).map(|at| format!(" FULL JOIN t AS t{at} USING (a)")).collect::<String>()),
    ];
    for (deepest, nest) in nests {
        for n in [deepest, deepest + 1, 1000] {
            let sql = format!("SELECT count(*) FROM (SELECT 1) AS x, {}", nest(n));
            let answer = within_a_minute(move || {
                let mut session = Database::memory().connect();
                session.run("CREATE TABLE t (a int PRIMARY KEY); INSERT INTO t VALUES (1), (2), (3)").unwrap();
                session.run(&sql).map_or_else(|error| error.message, |answers| answers[0].text(0, 0).unwrap())
            });
            assert_eq!(answer, if n == deepest { "3" } else { "stack depth limit exceeded" }, "{n} of {}", nest(1));
        }
    }
}

/// A view can read another one, and each of them can be deep.
#[test]
fn views_of_views_are_answered_or_refused() {
    let answer = |count: usize, before: &'static str, behind: &'static str| {
        within_a_minute(move || {
            let mut session = Database::memory().connect();
            session.run("CREATE VIEW v0 AS SELECT 1 AS a").unwrap();
            let make = |n: usize| format!("CREATE VIEW v{n} AS SELECT {before}v{}{behind}", n - 1);
            // What can still be made can be too deep to be read.
            let read = format!("SELECT a FROM v{count}");
            let answers = (1..=count).map(make).chain([read]).try_fold(Vec::new(), |_, sql| session.run(&sql));
            answers.map_or_else(
                |error| format!("{} {}", error.code, error.message),
                |answers| answers[0].text(0, 0).unwrap(),
            )
        })
    };
    assert_eq!(answer(12, "a + 1 AS a FROM ", ""), "13");
    assert_eq!(answer(5, "(SELECT max(a) FROM ", " WHERE a > 0) + 1 AS a"), "6");
    assert_eq!(answer(5000, "a + 1 AS a FROM ", ""), "54001 stack depth limit exceeded");
    assert_eq!(answer(5000, "(SELECT max(a) FROM ", ") + 1 AS a"), "54001 stack depth limit exceeded");
    let refused = answer(1000, "x.a FROM (SELECT 1) AS y, v0 AS z, ", " AS x");
    assert_eq!(refused, "54001 stack depth limit exceeded");
}

/// Two of the same view in each view make twice as many of the one before, and soon too many.
#[test]
fn a_statement_does_not_read_views_without_end() {
    let refused = within_a_minute(|| {
        let mut session = Database::memory().connect();
        session.run("CREATE VIEW v0 AS SELECT 1 AS a").unwrap();
        (1..).find_map(|n: i32| {
            let before = n - 1;
            session.run(&format!("CREATE VIEW v{n} AS SELECT x.a FROM v{before} AS x, v{before} AS y")).err()
        })
    });
    let message = "a statement that reads more than 10000 views is not supported by LemmaDB yet";
    assert_eq!(refused.map(|error| (error.code, error.message)), Some(("0A000", message.to_string())));
}

/// Each query of a WITH can need the rows of the one before, and then all of them wait at once.
#[test]
fn a_long_with_is_answered_or_refused() {
    let answer = |count: usize, before: &str, behind: &str| {
        let mut sql = "WITH x0 AS (SELECT 1 AS a)".to_string();
        for n in 1..=count {
            sql += &format!(", x{n} AS (SELECT {before}(SELECT max(a) FROM x{} WHERE a <= y.a){behind} AS a", n - 1);
            sql += " FROM (SELECT 1000000 AS a) AS y)";
        }
        sql += &format!(" SELECT a FROM x{count}");
        within_a_minute(move || match Database::memory().connect().run(&sql) {
            Ok(answers) => answers[0].text(0, 0).unwrap(),
            Err(error) => format!("{} {}", error.code, error.message),
        })
    };
    let (before, behind) = ("(1 + ".repeat(160), ")".repeat(160));
    assert_eq!(answer(40, "1 + ", ""), "41");
    assert_eq!(answer(1, &before, &behind), "161");
    for refused in [answer(5000, "", ""), answer(200, &before, &behind)] {
        assert_eq!(refused, "54001 stack depth limit exceeded");
    }
}
