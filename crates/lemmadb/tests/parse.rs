//! What SQL says, how it is printed again, and which error comes at which place.
//!
//! The errors, their places and the names that nobody gave are what PostgreSQL 18 answers to the same text.

use lemmadb::sql::ast::*;
use lemmadb::sql::parse::parse;
use lemmadb::sql::types::Math;
use lemmadb::{Database, Error, Type};
use std::collections::HashSet;
use std::thread;
use std::time::{Duration, Instant};

#[track_caller]
fn one(sql: &str) -> Statement {
    let mut all = parse(sql).unwrap_or_else(|error| panic!("{sql}\n{error} at {:?}", error.at));
    assert_eq!(all.len(), 1, "{sql}");
    all.remove(0).1
}

#[track_caller]
fn expr(sql: &str) -> Expr {
    let Statement::Select(mut select) = one(&format!("SELECT {sql}")) else { panic!("{sql} is no expression") };
    match (select.items.pop(), select.items.len()) {
        (Some(Item::Expr(expr, None)), 0) => expr,
        other => panic!("{sql} is no expression but {other:?}"),
    }
}

#[track_caller]
fn error(sql: &str) -> Error {
    match parse(sql) {
        Ok(all) => panic!("{sql}\nis no error: {all:?}"),
        Err(error) => error,
    }
}

#[test]
fn windows_print_as_the_same_query() {
    for sql in [
        "SELECT row_number() OVER () + 1",
        "SELECT sum(a) FILTER (WHERE a > 0) OVER w FROM t WINDOW w AS (ORDER BY a ROWS 2 PRECEDING)",
        "SELECT lag(b) OVER (w RANGE BETWEEN CURRENT ROW AND 1 FOLLOWING) FROM t WINDOW w AS (ORDER BY a)",
        "SELECT rank() OVER (PARTITION BY a, b ORDER BY c DESC NULLS LAST, d ASC NULLS FIRST) FROM t",
    ] {
        let statement = one(sql);
        assert_eq!(statement, one(&statement.to_string()));
    }
}

#[test]
fn one_statement_has_many_spellings() {
    let same = [
        ("BEGIN WORK", "begin"),
        ("BEGIN ISOLATION LEVEL READ UNCOMMITTED, READ WRITE", "BEGIN ISOLATION LEVEL READ UNCOMMITTED READ WRITE"),
        ("SET SESSION TRANSACTION READ ONLY", "SET TRANSACTION READ ONLY"),
        ("SET LOCAL TRANSACTION READ ONLY", "SET TRANSACTION READ ONLY"),
        ("END TRANSACTION AND NO CHAIN", "COMMIT"),
        ("ABORT WORK", "ROLLBACK"),
        ("ROLLBACK WORK TO a", "ROLLBACK TO SAVEPOINT a"),
        ("ROLLBACK TO savepoint", "ROLLBACK TRANSACTION TO SAVEPOINT savepoint"),
        ("RELEASE \"savepoint\"", "RELEASE SAVEPOINT savepoint"),
        ("SET TIME ZONE 'UTC'", "SET timezone TO 'UTC'"),
        ("SET SESSION a.b = +1, x, 'Y', -2.5", "SET \"a.b\" = '1', 'x', 'Y', '-2.5'"),
        ("SET TIME ZONE LOCAL", "SET timezone = DEFAULT"),
        ("SET TIME ZONE INTERVAL '-00:00' HOUR TO MINUTE", "SET timezone = '<+00>-00'"),
        ("SET TIME ZONE INTERVAL '-01:30' HOUR TO MINUTE", "SET timezone = '<-01:30>+01:30'"),
        ("SET TIME ZONE INTERVAL '-1' HOUR", "SET timezone = '<-01>+01'"),
        (
            "SELECT -a::int AT TIME ZONE b || c AT LOCAL",
            "SELECT pg_catalog.timezone(b, -(a::int)) || pg_catalog.timezone(c)",
        ),
        ("SELECT a AT TIME ZONE b AT TIME ZONE c", "SELECT pg_catalog.timezone(c, pg_catalog.timezone(b, a))"),
        ("DEALLOCATE PREPARE s", "DEALLOCATE s"),
        ("DEALLOCATE PREPARE ALL", "DEALLOCATE ALL"),
        ("PREPARE transaction (int4) AS SELECT 1", "PREPARE TRANSACTION (integer) AS SELECT 1"),
        ("SHOW TRANSACTION ISOLATION LEVEL", "SHOW transaction_isolation"),
        ("SHOW SESSION AUTHORIZATION", "SHOW session_authorization"),
        ("RESET SESSION AUTHORIZATION", "RESET session_authorization"),
        ("SET SESSION AUTHORIZATION DEFAULT", "SET session_authorization TO DEFAULT"),
        ("SET SESSION SESSION AUTHORIZATION 'A'", "SET session_authorization = 'A'"),
        ("SET SESSION ROLE A", "SET ROLE = 'a'"),
        ("SET LOCAL ROLE A", "SET LOCAL \"role\" = 'a'"),
        ("SET LOCAL TIME ZONE LOCAL", "SET LOCAL timezone TO DEFAULT"),
        ("SET LOCAL NAMES 'UTF8'", "SET LOCAL client_encoding TO 'UTF8'"),
        ("SET LOCAL SESSION AUTHORIZATION DEFAULT", "SET LOCAL session_authorization = DEFAULT"),
        ("SET LOCAL Session.a = 1", "SET LOCAL \"session.a\" TO '1'"),
        ("SET SESSION local.a = 1", "SET local.a = 1"),
        ("VACUUM FULL t, public.u", "VACUUM t, \"public\".u"),
        ("EXPLAIN (COSTS OFF) SELECT 1", "EXPLAIN SELECT 1"),
        ("DROP TABLE public.a, b RESTRICT", "DROP TABLE public.a, b"),
        ("CREATE TABLE \"public\".t (a pg_catalog.int4)", "CREATE TABLE public.t (a int)"),
        ("SELECT pg_catalog.int4 '1' FROM t", "SELECT '1'::int FROM t"),
        ("CREATE INDEX i ON t USING btree (a ASC NULLS LAST)", "CREATE INDEX i ON t (a)"),
        ("CREATE TABLE t (a timetz(3))", "CREATE TABLE t (a time(3) with time zone)"),
        ("CREATE TABLE t (a serial4 NOT NULL)", "CREATE TABLE t (a serial)"),
        ("CREATE UNLOGGED SEQUENCE s INCREMENT 2 START +5", "CREATE SEQUENCE s INCREMENT BY 2 START WITH 5"),
        ("ALTER SEQUENCE s RESTART 5", "ALTER SEQUENCE s RESTART WITH 5"),
        ("SELECT nextval('s'::regclass)", "SELECT nextval('s')"),
        ("CREATE TABLE t (a varchar(5) NULL)", "CREATE TABLE t (a pg_catalog.varchar(0x5))"),
        ("INSERT INTO t (SELECT a FROM u)", "INSERT INTO t SELECT ALL a FROM u"),
        ("DELETE FROM t x", "DELETE FROM t AS x"),
        ("SELECT 1 one, 2 \"Two\"", "SELECT 1 AS one, 2 AS \"Two\""),
        ("SELECT t.\"*\"", "SELECT (t.\"*\")"),
        ("SELECT ARRAY[[1, 2], [3, 4]], array[[]]", "SELECT ARRAY[ARRAY[1, 2], ARRAY[3, 4]], ARRAY[ARRAY[]]"),
        ("SELECT a [1] [ : ], (a)[1:]", "SELECT a[1][:], a[1:]"),
        ("SELECT ARRAY((SELECT 1)), ((SELECT 1))[1]", "SELECT ARRAY(SELECT 1), (SELECT 1)[1]"),
        ("SELECT (a).b, (f(a)).\"B\", a[1].b", "SELECT ((a)).b, (f(a)).\"B\", (a[1]).b"),
        ("SELECT a \"(\" FROM t \"(\"", "SELECT a AS \"(\" FROM t AS \"(\""),
        ("SELECT * FROM t, u INNER JOIN v ON true", "SELECT * FROM t, u JOIN v ON true"),
        ("SELECT * FROM t LEFT OUTER JOIN u ON true", "SELECT * FROM t LEFT JOIN u ON true"),
        ("SELECT * FROM t NATURAL FULL OUTER JOIN u", "SELECT * FROM t NATURAL FULL JOIN u"),
        ("SELECT * FROM t JOIN u LEFT JOIN v ON a ON b", "SELECT * FROM t JOIN (u LEFT JOIN v ON a) ON b"),
        ("SELECT * FROM t JOIN u CROSS JOIN v ON a", "SELECT * FROM t JOIN (u CROSS JOIN v) ON a"),
        ("SELECT * FROM (((t JOIN u ON a))) JOIN v ON b", "SELECT * FROM t JOIN u ON a JOIN v ON b"),
        ("SELECT * FROM t, LATERAL f(a), LATERAL ((SELECT a)) b", "SELECT * FROM t, f(a), LATERAL (SELECT a) AS b"),
        ("SELECT 1 FETCH FIRST ROW ONLY", "SELECT 1 LIMIT 1"),
        ("SELECT 1 OFFSET 5 ROWS FETCH NEXT 2 ROWS ONLY", "SELECT 1 LIMIT 2 OFFSET 5"),
        ("SELECT 1 LIMIT ALL", "SELECT 1"),
        ("((SELECT 1))", "SELECT 1"),
        ("SELECT ((SELECT 1)), EXISTS ((SELECT 1))", "SELECT (SELECT 1), EXISTS (SELECT 1)"),
        ("SELECT a IN ((SELECT 1))", "SELECT a IN (SELECT 1)"),
        ("SELECT a = SOME (SELECT 1), a <= ALL ((SELECT 1))", "SELECT a = ANY ((SELECT 1)), a <= ALL (SELECT 1)"),
        ("SELECT a = SOME (b), a <> ALL ((('{1}')))", "SELECT a = ANY ((b)), a <> ALL ('{1}')"),
        ("(SELECT 1) ORDER BY 1 LIMIT 1", "SELECT 1 ORDER BY 1 LIMIT 1"),
        ("SELECT * FROM t x (a, b), ((SELECT 1))", "SELECT * FROM t AS x (a, b), (SELECT 1)"),
        ("SELECT 1 UNION SELECT 2 LIMIT 1", "((SELECT 1) UNION DISTINCT (SELECT 2)) LIMIT 1"),
        // Only the last one without ALL has to look for rows that are equal.
        ("SELECT 1 UNION ALL SELECT 2 UNION SELECT 3", "SELECT 1 UNION SELECT 2 UNION SELECT 3"),
        ("SELECT 1 UNION SELECT 2 UNION ALL SELECT 3", "(SELECT 1 UNION SELECT 2) UNION ALL SELECT 3"),
        (
            "SELECT 1 INTERSECT ALL SELECT 2 INTERSECT SELECT 3",
            "SELECT 1 INTERSECT SELECT 2 INTERSECT DISTINCT SELECT 3",
        ),
        ("SELECT 1 EXCEPT ALL SELECT 2 EXCEPT SELECT 3", "(SELECT 1 EXCEPT ALL SELECT 2) EXCEPT SELECT 3"),
        ("SELECT 1 EXCEPT SELECT 2 UNION SELECT 3", "(SELECT 1 EXCEPT SELECT 2) UNION SELECT 3"),
        ("SELECT 1 UNION SELECT 2 INTERSECT SELECT 3", "SELECT 1 UNION (SELECT 2 INTERSECT SELECT 3)"),
        ("(VALUES (1), (2))", "VALUES (1), (2)"),
        ("INSERT INTO t (VALUES (1), (DEFAULT))", "INSERT INTO t VALUES (1), (DEFAULT)"),
        ("INSERT INTO t VALUES (1) UNION SELECT 2 LIMIT 1", "INSERT INTO t (VALUES (1) UNION SELECT 2 LIMIT 1)"),
        ("SELECT ((SELECT 1) UNION SELECT 2) + 1", "SELECT (SELECT 1 UNION SELECT 2) + 1"),
        ("SELECT a IN ((SELECT 1) UNION SELECT 2)", "SELECT a IN (SELECT 1 UNION SELECT 2)"),
        ("SELECT * FROM (((SELECT 1)) UNION SELECT 2) AS x", "SELECT * FROM (SELECT 1 UNION SELECT 2) AS x"),
        ("CREATE INDEX i ON t USING btree (((n % 4)))", "CREATE INDEX i ON t ((n % 4))"),
        ("SELECT/* a /* comment */ in */1--and one more", "SELECT 1"),
    ];
    for (spelling, plain) in same {
        assert_eq!(one(spelling), one(plain), "{spelling}");
    }
}

#[test]
fn each_statement_has_its_place() {
    let all = parse(" ;BEGIN;; SELECT 1 ;COMMIT").unwrap();
    assert_eq!(all.iter().map(|(at, _)| *at).collect::<Vec<_>>(), [2, 10, 20]);
    assert!(parse(" ; -- nothing").unwrap().is_empty());
}

/// Both say the same, and the second one has all its parentheses.
#[test]
fn operators_bind_as_in_postgresql() {
    let same = [
        ("a OR b AND NOT c = d", "a OR (b AND (NOT (c = d)))"),
        ("NOT a IS NULL", "NOT (a IS NULL)"),
        ("a = b IS NULL", "(a = b) IS NULL"),
        ("a < b IS NOT TRUE", "(a < b) IS NOT TRUE"),
        ("a LIKE b = c", "(a LIKE b) = c"),
        ("a = b LIKE c || d", "a = (b LIKE (c || d))"),
        ("a LIKE b || c ESCAPE d || e = f", "(a LIKE (b || c) ESCAPE (d || e)) = f"),
        ("a NOT LIKE b ESCAPE c AND d", "(a NOT LIKE pg_catalog.like_escape(b, c)) AND d"),
        ("a BETWEEN b AND c AND d", "(a BETWEEN b AND c) AND d"),
        ("a BETWEEN b = c AND d + e", "a BETWEEN (b = c) AND (d + e)"),
        ("a + b IN (1) = c", "((a + b) IN (1)) = c"),
        ("a IS DISTINCT FROM b = c", "a IS DISTINCT FROM (b = c)"),
        ("a || b + c", "a || (b + c)"),
        ("a - b - c", "(a - b) - c"),
        ("a + b * c / d % e", "a + (((b * c) / d) % e)"),
        ("- a * b", "(- a) * b"),
        ("- a::int", "- (a::int)"),
        ("a & b + c = d", "(a & (b + c)) = d"),
        ("a | b & c || d # e", "(((a | b) & c) || d) # e"),
        ("a << b >> c IS NULL", "((a << b) >> c) IS NULL"),
        ("|/ a + b", "|/ (a + b)"),
        ("||/ a * b", "||/ (a * b)"),
        ("@ -a + b", "@ ((-a) + b)"),
        ("OPERATOR(pg_catalog.|/) a + b", "OPERATOR(pg_catalog.|/) (a + b)"),
        ("~ a + b & c", "(~ (a + b)) & c"),
        ("- ~ a + b * ~ c - d", "- (~ (a + (b * (~ (c - d)))))"),
        ("a * - b ^ c ^ d::int", "a * (((- b) ^ c) ^ (d::int))"),
        ("a::text::int", "(a::text)::int"),
        ("a AND b AND c", "(a AND b) AND c"),
        ("a AND b AND c AND d", "(a AND b) AND (c AND d)"),
        ("a OR b OR c OR d OR e", "((a OR b) OR (c OR d)) OR e"),
        ("a ISNULL = b", "(a IS NULL) = b"),
        ("CAST(a + b AS int8)", "(a + b)::bigint"),
        ("date 'x' + double precision '1'", "('x'::date) + ('1'::float8)"),
        ("- 5::int", "- (5::int)"),
        ("a <> b", "a != b"),
        ("a=-1 AND b<-c*-2", "(a = (-1)) AND (b < ((- c) * (-2)))"),
        ("a+/* b */-1--c", "a + (-1)"),
    ];
    for (short, long) in same {
        assert_eq!(expr(short), expr(long), "{short}");
    }
    assert_ne!(expr("a AND (b AND c)"), expr("a AND b AND c"));
}

#[test]
fn an_expression_has_the_place_of_its_operator() {
    let at = |sql| expr(sql).at - "SELECT ".len();
    assert_eq!([at("a + b * c"), at("a OR b"), at("a::int"), at("a NOT IN (1)"), at("a IS NULL")], [2, 2, 1, 2, 2]);
    assert_eq!(
        [at(" (a)"), at(" t.a"), at(" f(1)"), at(" -a"), at(" CAST(a AS int)"), at(" date 'x'")],
        [2, 1, 1, 1, 1, 1]
    );
    // A chain of three terms is the first two and the third.
    assert_eq!(at("a AND b AND c"), 8);
}

#[test]
fn literals() {
    let int = |sql| match expr(sql).node {
        Node::Int(number) => number,
        other => panic!("{sql} is {other:?}"),
    };
    assert_eq!([int("1_000"), int("0x_fF"), int("0o17"), int("0b1_01"), int("-0x10")], [1000, 255, 15, 5, -16]);
    assert_eq!([int("9223372036854775807"), int("-9223372036854775808")], [i64::MAX, i64::MIN]);
    assert_eq!([int("- -5"), int("-(5)"), int("+5")], [5, -5, 5]);
    for (sql, digits) in
        [("9223372036854775808", "9223372036854775808"), ("-1_0.5e+1_0", "-10.5e+10"), (".5", ".5"), ("5.", "5.")]
    {
        assert_eq!(expr(sql).node, Node::Decimal(digits.to_string()), "{sql}");
    }
    let texts = [
        ("'it''s'", "it's"),
        (r"'a\n'", r"a\n"),
        ("'a' -- and\n 'b'", "ab"),
        (r"E'\'\\\n\t\x41\101\u00e9\U0001F600\q'", "'\\\n\tAA\u{e9}\u{1f600}q"),
        (r"e'\xc3\xa9'", "\u{e9}"),
        ("$$a'b$$", "a'b"),
        ("$x$a$$b$y$x$", "a$$b$y"),
    ];
    for (sql, text) in texts {
        assert_eq!(expr(sql).node, Node::Text(text.to_string()), "{sql}");
    }
    assert_eq!(expr("$12").node, Node::Param(12));
}

#[test]
fn names() {
    let name = |sql: &str| match expr(sql).node {
        Node::Column(None, name) => name.text,
        other => panic!("{sql} is {other:?}"),
    };
    assert_eq!(
        [name("Ab_1$"), name("\"A \"\"b\""), name("ÄÖ"), name("\"select\"")],
        ["ab_1$", "A \"b", "ÄÖ", "select"]
    );
    // PostgreSQL keeps 63 bytes, and no half of a character.
    assert_eq!(name(&"x".repeat(70)), "x".repeat(63));
    assert_eq!(name(&format!("\"{}\"", "ä".repeat(40))), "ä".repeat(31));
}

/// What PostgreSQL calls a key or a check without a name, and which columns can't be NULL. The parser leaves that to
/// whoever knows which names there are.
#[test]
fn keys_and_checks_get_names() {
    let long = "x".repeat(60);
    let tables = [
        ("t (a int PRIMARY KEY)", "a!", "t_pkey(a)", ""),
        ("t (a int, b int, UNIQUE (a, b), PRIMARY KEY (b, a))", "a! b!", "t_pkey(b,a) t_a_b_key(a,b)", ""),
        ("t (a int UNIQUE CONSTRAINT k PRIMARY KEY)", "a!", "k(a)", ""),
        ("t (a int CONSTRAINT k UNIQUE PRIMARY KEY)", "a!", "k(a)", ""),
        ("t (a int, a_b int UNIQUE, b int, UNIQUE (a, b))", "a a_b b", "t_a_b_key(a_b) t_a_b_key1(a,b)", ""),
        ("t (a int CHECK (a > 0) CHECK (a < 9 AND a <> 5))", "a", "", "t_a_check t_a_check1"),
        ("t (a int, b int CHECK (a < b), CHECK (true))", "a b", "", "t_check t_check1"),
        ("t (a serial CONSTRAINT n NOT NULL, b int CONSTRAINT c CHECK (b > 0))", "a! b", "", "c"),
    ];
    for (table, columns, keys, checks) in tables {
        let create = made(table);
        let join = |parts: Vec<String>| parts.join(" ");
        let flag = |column: &ColumnDef| if column.not_null { "!" } else { "" };
        let list = |key: &Key| key.columns.iter().map(|name| &name.text[..]).collect::<Vec<_>>().join(",");
        assert_eq!(join(create.columns.iter().map(|c| c.name.text.clone() + flag(c)).collect()), columns, "{table}");
        assert_eq!(
            join(create.keys.iter().map(|k| format!("{}({})", k.name.text, list(k))).collect()),
            keys,
            "{table}"
        );
        assert_eq!(join(create.checks.iter().map(|c| c.name.text.clone()).collect()), checks, "{table}");
    }
    assert_eq!(made(&format!("{long} (ab int UNIQUE)")).keys[0].name.text, format!("{}_ab_key", "x".repeat(56)));
}

/// Whoever runs a query has to know before it begins whether it only reads.
#[test]
fn a_query_says_whether_a_sequence_counts_for_it() {
    let counts = |sql: &str| match one(sql) {
        Statement::Select(select) => select.counts,
        Statement::Insert(Insert { rows: Rows::Select(select), .. }) => select.counts,
        Statement::Explain(query) => matches!(*query, Statement::Select(select) if select.counts),
        other => panic!("{other} has no query"),
    };
    for sql in ["SELECT nextval('s')", "SELECT 1 + setval('s', 1)", "(SELECT a FROM (SELECT NextVal('s') AS a) AS x)"] {
        assert!(counts(sql) && counts(&format!("INSERT INTO t {sql}")) && counts(&format!("EXPLAIN {sql}")), "{sql}");
    }
    assert!(!counts("SELECT currval('s'), lastval(), nextval, \"Nextval\"('s'), 'nextval(1)'"));
    // What one statement does says nothing about the next one.
    let both = parse("SELECT nextval('s'); SELECT 1").unwrap();
    assert!(matches!(&both[1].1, Statement::Select(select) if !select.counts));
}

/// The table that a new database has after CREATE TABLE
fn made(table: &str) -> CreateTable {
    let mut me = Database::memory().connect();
    me.run(&format!("CREATE TABLE {table}")).unwrap();
    me.tables().unwrap().remove(0).0
}

/// These print as they are written here.
#[test]
fn statements_print_as_sql() {
    let statements = "\
BEGIN
BEGIN ISOLATION LEVEL REPEATABLE READ
SET TRANSACTION ISOLATION LEVEL READ COMMITTED
START TRANSACTION
COMMIT
ROLLBACK
VACUUM
SET search_path = 'it''s, b'
SET search_path = 'public', '\"$user\"', ''
SET work_mem TO DEFAULT
SET LOCAL work_mem = '8MB'
SET LOCAL work_mem TO DEFAULT
SET \"shop.customer\" = '7'
RESET work_mem
RESET ALL
SHOW \"all\"
DEALLOCATE ALL
DEALLOCATE \"all\"
DISCARD ALL
DECLARE page SCROLL CURSOR WITH HOLD FOR SELECT id FROM items
DECLARE page NO SCROLL CURSOR FOR SELECT 1
FETCH ABSOLUTE -1 FROM page
FETCH RELATIVE 2 FROM page
MOVE FORWARD -2 FROM page
MOVE BACKWARD ALL FROM page
CLOSE page
CLOSE ALL
LISTEN news
NOTIFY news
NOTIFY \"Order\", 'it''s done'
UNLISTEN news
UNLISTEN *
UPDATE docs SET j['key'][1] = '42'
DROP TABLE IF EXISTS a, \"B\"
DROP INDEX i
CREATE ROLE editor LOGIN NOINHERIT
ALTER ROLE editor PASSWORD NULL
ALTER ROLE editor INHERIT NOLOGIN
GRANT SELECT (a), INSERT (b) ON TABLE t TO editor
GRANT SELECT (a) ON TABLE t TO editor WITH GRANT OPTION
REVOKE GRANT OPTION FOR UPDATE ON TABLE t FROM editor CASCADE
REVOKE USAGE, SELECT ON SEQUENCE s FROM editor
CREATE SCHEMA public
CREATE SCHEMA IF NOT EXISTS public
CREATE SCHEMA IF NOT EXISTS s
CREATE SCHEMA IF NOT EXISTS ledger AUTHORIZATION keeper
ALTER SCHEMA ledger OWNER TO manager
ALTER SCHEMA ledger RENAME TO \"New Ledger\"
GRANT USAGE ON SCHEMA shipments TO packer WITH GRANT OPTION GRANTED BY dispatcher
REVOKE GRANT OPTION FOR CREATE ON SCHEMA shipments FROM packer GRANTED BY CURRENT_ROLE CASCADE
GRANT CREATE ON SCHEMA ledger TO keeper
REVOKE ALL ON SCHEMA ledger FROM keeper
SELECT * FROM other.t
SELECT 1::other.mood
CREATE TRIGGER g BEFORE INSERT ON t FOR EACH STATEMENT EXECUTE FUNCTION f()
CREATE EXTENSION plpgsql
CREATE EXTENSION IF NOT EXISTS plpgsql
DROP SCHEMA IF EXISTS a, \"B\"
CREATE DATABASE \"a/b\"
CREATE DATABASE shop encoding = 'UTF8' connection_limit = '-1' owner = DEFAULT
DROP DATABASE shop
DROP DATABASE IF EXISTS \"Shop\" WITH (FORCE)
ALTER DATABASE shop RENAME TO \"Shop\"
ALTER DATABASE shop SET timezone = 'UTC'
DROP SEQUENCE s CASCADE
CREATE VIEW v AS SELECT a, b AS c FROM public.t AS t (a, b) WHERE public.t.a > 0
CREATE OR REPLACE VIEW public.v (\"A\", b) AS VALUES (1, 2)
DROP VIEW IF EXISTS v, public.\"V\" CASCADE
ALTER VIEW IF EXISTS v RENAME COLUMN a TO b
ALTER TABLE t DROP CONSTRAINT IF EXISTS c CASCADE
CREATE SEQUENCE IF NOT EXISTS s AS smallint INCREMENT BY -2 MINVALUE -9 NO MAXVALUE START WITH -3 CYCLE CACHE 5 OWNED BY t.a
ALTER SEQUENCE s RESTART NO CYCLE OWNED BY NONE
CREATE TABLE t (a serial, b bigserial CONSTRAINT s NOT NULL, c integer NOT NULL GENERATED ALWAYS AS IDENTITY (SEQUENCE NAME s START WITH 5))
CREATE TABLE IF NOT EXISTS t (a integer NOT NULL, b character varying(5) DEFAULT 'x', CONSTRAINT t_pkey PRIMARY KEY (a), CONSTRAINT u UNIQUE (b, a), CONSTRAINT c CHECK (a > 0))
CREATE TABLE \"a \"\"b\" (id bigint NOT NULL GENERATED ALWAYS AS IDENTITY, \"user\" timestamp with time zone DEFAULT now(), c boolean DEFAULT (NOT true))
CREATE TABLE t (a integer, CONSTRAINT fk FOREIGN KEY (a) REFERENCES u(id))
ALTER TABLE t ADD CONSTRAINT fk FOREIGN KEY (a) REFERENCES u(id) ON UPDATE CASCADE
CREATE UNIQUE INDEX IF NOT EXISTS i ON t (a, b)
CREATE VIEW visible AS SELECT n FROM t WHERE n > 1 WITH LOCAL CHECK OPTION
CREATE VIEW visible AS SELECT n FROM t WHERE n > 1 WITH CASCADED CHECK OPTION
CREATE MATERIALIZED VIEW v AS SELECT 1
CREATE MATERIALIZED VIEW v AS SELECT 1 WITH NO DATA
REFRESH MATERIALIZED VIEW v
REFRESH MATERIALIZED VIEW CONCURRENTLY v
REFRESH MATERIALIZED VIEW v WITH NO DATA
DROP MATERIALIZED VIEW v
CREATE INDEX ON t (a)
CREATE INDEX i ON t (a DESC)
CREATE INDEX i ON t (a) INCLUDE (b)
CREATE INDEX i ON t (lower(a))
CREATE INDEX i ON t (b, lower(btrim(a)), length(reverse(b)), (c % 4)) INCLUDE (d) WHERE live
INSERT INTO t VALUES (1) ON CONFLICT ((a % 17), length(btrim(b))) DO NOTHING
CREATE UNIQUE INDEX i ON t (upper(a) DESC)
CREATE UNIQUE INDEX i ON t (lower(a)) WHERE live AND gone IS NULL
CREATE UNIQUE INDEX i ON t (a, lower(b), upper(c)) INCLUDE (d) WHERE live
INSERT INTO t VALUES (1) ON CONFLICT (lower(b), a, upper(c)) WHERE live DO NOTHING
INSERT INTO t VALUES (1) ON CONFLICT (lower(a)) DO NOTHING
MERGE INTO t AS a USING s AS b ON a.id = b.id WHEN MATCHED AND b.n < 0 THEN DELETE WHEN MATCHED THEN UPDATE SET n = b.n WHEN NOT MATCHED THEN INSERT (id, n) VALUES (b.id, b.n) WHEN NOT MATCHED BY SOURCE THEN DO NOTHING RETURNING MERGE_ACTION() AS changed, a.*
INSERT INTO t (a[1], a[3:4], b[1][2]) VALUES (1, DEFAULT, 2)
CREATE TEMP TABLE n (a integer)
CREATE TABLE history (day integer) PARTITION BY RANGE (day)
CREATE TABLE cells (k integer) PARTITION BY HASH (k)
CREATE TABLE cell_one PARTITION OF cells FOR VALUES WITH (modulus 4, remainder 1)
ALTER TABLE cells ATTACH PARTITION cell_two FOR VALUES WITH (modulus 4, remainder 2)
CREATE TABLE codes (code text) PARTITION BY LIST (code)
CREATE TABLE assigned PARTITION OF codes FOR VALUES IN ('a', 'b', NULL)
CREATE TABLE remaining PARTITION OF codes DEFAULT
ALTER TABLE codes DETACH PARTITION remaining
ALTER TABLE codes ATTACH PARTITION remaining DEFAULT
CREATE TABLE earlier PARTITION OF history FOR VALUES FROM (-10) TO (0)
CREATE INDEX i ON t USING hash (a)
CREATE INDEX i ON t (a) WHERE b > -2
INSERT INTO t DEFAULT VALUES
INSERT INTO t (a, b) VALUES (1, DEFAULT), (-2, NULL) ON CONFLICT DO NOTHING RETURNING *
INSERT INTO t AS x (a) VALUES (1) ON CONFLICT (a) DO UPDATE SET a = x.a + 1 RETURNING x.a
INSERT INTO t SELECT a FROM u ON CONFLICT (a, b) DO UPDATE SET a = excluded.a, b = DEFAULT WHERE t.a < 5 RETURNING a AS \"select\", t.*
SELECT make_interval(1, mins => a + 2, \"Secs\" => 1.5)
UPDATE t AS x SET a = a + 1, b = DEFAULT WHERE x.b IS NULL RETURNING a
DELETE FROM t AS x WHERE a = $1 RETURNING *
DELETE FROM t USING u
UPDATE t SET a = 1 FROM u
WITH x AS (DELETE FROM t RETURNING *) SELECT * FROM x
SELECT a, count(*) FROM t GROUP BY ROLLUP (a)
SELECT a, count(*) FROM t GROUP BY GROUPING SETS ((a), ())
SELECT percentile_disc(0.5) WITHIN GROUP (ORDER BY a) FROM t
SELECT doc @? '$.a'::jsonpath FROM docs
SELECT * FROM json_to_record($1) AS r (a integer, \"B\" character varying(3)[]), f() AS (c numeric(5,1))
EXPLAIN SELECT DISTINCT a, count(*), sum(DISTINCT b) AS s FROM t AS x JOIN u ON x.a = u.a LEFT JOIN v ON true CROSS JOIN generate_series(1, 3) AS i WHERE a = 1 GROUP BY a, b HAVING count(*) > 1 ORDER BY a DESC NULLS LAST, 2 NULLS FIRST LIMIT 1 OFFSET 2
SELECT DISTINCT ON (a, b + 1) c FROM t ORDER BY b + 1 DESC, a, c
SELECT
SELECT FROM t
SELECT CASE WHEN a THEN 1 END, CASE a WHEN 1 THEN 'x' WHEN 2 THEN 'y' ELSE 'z' END, current_date, current_timestamp
SELECT current_catalog, current_schema, current_user, session_user
SELECT a AND b AND c AND d, a AND (b AND c), (a OR b) AND NOT c, (a AND b) IS TRUE, NOT (a = b)
SELECT a - b - c, a - (b - c), (a + b) * c, -a, -(-a), a - -5, (-5)::smallint, -5::smallint, (a || b)::text, 1.50, 5.
SELECT (a = b) = c, a = (b = c), (a < b) IS NOT NULL, a IS DISTINCT FROM b, a IS NOT DISTINCT FROM (b = c), a IS NOT FALSE
SELECT a IN (1, 2), a NOT IN (b + 1), a BETWEEN 1 AND 2, a NOT BETWEEN (b AND c) AND d, a LIKE 'x%', a NOT ILIKE b || '%'
SELECT (SELECT 1), -(SELECT a FROM t), EXISTS (SELECT), NOT EXISTS (SELECT 1), a IN (SELECT 1), a + 1 NOT IN (SELECT 1), (a IN (SELECT 1)) IN (SELECT true)
SELECT a < ANY (SELECT 1), a + 1 <> ALL (SELECT 1), (a = ANY (SELECT 1)) = true, (a < b) >= ALL (VALUES (true))
SELECT a < ANY (b), a + 1 <> ALL ('{1}'::integer[]), (a = ANY (b)) = true, a = ANY ((SELECT b)::integer[])
SELECT * FROM (SELECT 1 AS a) AS x JOIN (SELECT) ON x.a = 1, (SELECT 2) AS z (b, \"C\"), f(1) AS u (v), t AS w (d)
SELECT * FROM a RIGHT JOIN b USING (c, \"D\") AS e FULL JOIN f ON true NATURAL JOIN g NATURAL LEFT JOIN (h CROSS JOIN i)
SELECT * FROM (a JOIN b ON true) AS c (d) LEFT JOIN ((SELECT 1) AS e JOIN ((SELECT 1) UNION (SELECT 2)) AS f ON true) ON c.d = 1
SELECT * FROM a, LATERAL (SELECT b) AS c (d) LEFT JOIN LATERAL (VALUES (d)) AS e ON true
(SELECT 1 ORDER BY a LIMIT 1) UNION ((SELECT 2) UNION ALL (SELECT 3)) UNION (SELECT 4) ORDER BY 1 LIMIT 2 OFFSET 1
VALUES (1, 'a'), (2, a + 1) ORDER BY column1 LIMIT 1
SELECT a IN (VALUES (1)), (VALUES (1)) FROM (VALUES (1), (2)) AS x
((SELECT 1) EXCEPT ALL (VALUES (2))) UNION ALL ((SELECT 3) INTERSECT ALL (SELECT 4) INTERSECT ALL (SELECT 5))
SELECT \"left\", \"Up\", \"\u{e4}\", t.\"order\", \"left\"(a, 1), \"extract\"('year', a), \"select\"(a), \"exists\"(a), \"position\"(a, 'b')";
    for sql in statements.lines() {
        // Only the words of the program are written in capitals here, and `TRUE` in the tree is a flag.
        let printed = one(sql).to_string();
        let plain = |text: &str| {
            text.replace("LEVEL REPEATABLE READ", "LEVEL repeatable read")
                .replace("LEVEL READ COMMITTED", "LEVEL read committed")
                .replace("TRUE", "true")
                .replace("FALSE", "false")
        };
        assert_eq!(printed, plain(sql));
        assert_eq!(one(&printed), one(sql));
    }
}

#[test]
fn errors_have_the_text_and_the_place_of_postgresql() {
    let errors = [
        ("SELECT * FORM t", 9, "syntax error at or near \"FORM\""),
        ("SELECT * FROM t WHERE", 21, "syntax error at end of input"),
        ("SELECT 'ä', FROM t", 13, "syntax error at or near \"FROM\""),
        ("SELECT a FROM t GROUP a", 22, "syntax error at or near \"a\""),
        ("SELECT a = b = c", 13, "syntax error at or near \"=\""),
        ("SELECT a BETWEEN 1 AND 2 BETWEEN 3 AND 4", 25, "syntax error at or near \"BETWEEN\""),
        ("SELECT a IN ()", 13, "syntax error at or near \")\""),
        ("SELECT (1", 9, "syntax error at end of input"),
        ("SELECT 1 year", 9, "syntax error at or near \"year\""),
        ("SELECT 'a' 'b'", 11, "syntax error at or near \"'b'\""),
        // A text is no operator, whatever it says.
        ("SELECT 1 '+' 2", 9, "syntax error at or near \"'+'\""),
        ("SELECT true 'and' false", 12, "syntax error at or near \"'and'\""),
        ("SELECT a; FOO", 10, "syntax error at or near \"FOO\""),
        ("SELECT 1 LIMIT 1, 2", 9, "LIMIT #,# syntax is not supported"),
        ("(SELECT 1 LIMIT 1) LIMIT 1", 19, "multiple LIMIT clauses not allowed"),
        ("SELECT 1 ORDER BY 1 UNION SELECT 2", 20, "syntax error at or near \"UNION\""),
        ("SELECT 1 UNION", 14, "syntax error at end of input"),
        ("INSERT t VALUES (1)", 7, "syntax error at or near \"t\""),
        ("INSERT INTO t VALUES ()", 22, "syntax error at or near \")\""),
        (
            "INSERT INTO t VALUES (1) ON CONFLICT DO UPDATE SET a = 1",
            25,
            "ON CONFLICT DO UPDATE requires inference specification or constraint name",
        ),
        ("UPDATE t SET a", 14, "syntax error at end of input"),
        ("CREATE TABLE user (a int)", 13, "syntax error at or near \"user\""),
        ("CREATE TABLE t (a int, )", 23, "syntax error at or near \")\""),
        ("CREATE TABLE t (a int DEFAULT NOT NULL)", 30, "syntax error at or near \"NOT\""),
        (
            "CREATE TABLE t (a int NULL NOT NULL)",
            27,
            "conflicting NULL/NOT NULL declarations for column \"a\" of table \"t\"",
        ),
        (
            "CREATE TABLE t (a int DEFAULT 1 DEFAULT 2)",
            32,
            "multiple default values specified for column \"a\" of table \"t\"",
        ),
        ("BEGIN READ WRITE,", 17, "syntax error at end of input"),
        ("BEGIN READ", 10, "syntax error at end of input"),
        ("SET TRANSACTION", 15, "syntax error at end of input"),
        ("SET LOCAL", 9, "syntax error at end of input"),
        ("SET LOCAL SESSION a = 1", 18, "syntax error at or near \"a\""),
        ("SET SESSION LOCAL a = 1", 18, "syntax error at or near \"a\""),
        ("RESET LOCAL a", 12, "syntax error at or near \"a\""),
        ("SET a.user = 1", 6, "syntax error at or near \"user\""),
        ("SET SESSION CHARACTERISTICS AS READ ONLY", 31, "syntax error at or near \"READ\""),
        ("ABORT TO a", 6, "syntax error at or near \"TO\""),
        ("ROLLBACK TO", 11, "syntax error at end of input"),
        ("RELEASE a b", 10, "syntax error at or near \"b\""),
        ("\"select\" 1", 0, "syntax error at or near \"\"select\"\""),
        ("SELECT 'abc", 7, "unterminated quoted string at or near \"'abc\""),
        ("SELECT \"abc", 7, "unterminated quoted identifier at or near \"\"abc\""),
        ("SELECT \"\"", 7, "zero-length delimited identifier at or near \"\"\"\""),
        ("SELECT /* a /* b */ c", 7, "unterminated /* comment at or near \"/* a /* b */ c\""),
        ("SELECT $a$ b $c$", 7, "unterminated dollar-quoted string at or near \"$a$ b $c$\""),
        ("SELECT 12ab", 7, "trailing junk after numeric literal at or near \"12ab\""),
        ("SELECT 1..2", 8, "syntax error at or near \"..\""),
        ("SELECT 1__0", 7, "trailing junk after numeric literal at or near \"1__0\""),
        ("SELECT $1a", 7, "trailing junk after parameter at or near \"$1a\""),
        ("SELECT E'\\u0000'", 9, "invalid Unicode escape value at or near \"\\u0000\""),
        // What is wrong first counts, even if a later word can't be read.
        ("SELECT FROM FROM 'abc", 12, "syntax error at or near \"FROM\""),
    ];
    for (sql, at, message) in errors {
        let error = error(sql);
        assert_eq!((error.code, error.at, &error.message[..]), ("42601", Some(at), message), "{sql}");
    }
}

#[test]
fn some_errors_have_a_code_of_their_own() {
    // A name can be a domain. It is resolved against the transaction's catalog.
    let unknown = Database::memory().connect().run("CREATE TABLE t (a foo)").err().unwrap();
    assert_eq!(
        (unknown.code, unknown.at, unknown.message.as_str()),
        ("42704", Some(18), "type \"foo\" does not exist")
    );
    for sql in ["SELECT 1::other.mood", "SELECT 1, other.f(1)"] {
        let unknown = Database::memory().connect().run(sql).err().unwrap();
        assert_eq!(
            (unknown.code, unknown.at, unknown.message.as_str()),
            ("3F000", Some(10), "schema \"other\" does not exist"),
            "{sql}"
        );
    }
    let errors = [
        ("SELECT E'a\\u12'", "22025", Some(10), "invalid Unicode escape"),
        ("SELECT E'\\xff'", "22021", None, "invalid byte sequence for encoding \"UTF8\": 0xff"),
        ("SELECT $0", "42P02", Some(7), "there is no parameter $0"),
        ("CREATE TABLE t (a varchar(0))", "22023", Some(18), "length for type varchar must be at least 1"),
        ("CREATE TABLE t (a int(11))", "42601", Some(21), "syntax error at or near \"(\""),
        ("CREATE TABLE t (a text(9))", "42601", Some(18), "type modifier is not allowed for type \"text\""),
        (
            "CREATE TABLE t (a text GENERATED ALWAYS AS IDENTITY)",
            "22023",
            None,
            "identity column type must be smallint, integer, or bigint",
        ),
        (
            "CREATE TABLE t (a int PRIMARY KEY, b int PRIMARY KEY)",
            "42P16",
            Some(41),
            "multiple primary keys for table \"t\" are not allowed",
        ),
    ];
    for (sql, code, at, message) in errors {
        let error = error(sql);
        assert_eq!((error.code, error.at, &error.message[..]), (code, at, message), "{sql}");
    }
}

#[test]
fn what_is_missing_is_refused_by_its_name() {
    let missing = [
        ("ALTER TABLE t DISABLE TRIGGER ALL", 14, "DISABLE"),
        ("ALTER TABLE t ALTER a SET STORAGE plain", 22, "SET STORAGE"),
        ("ALTER TABLE t ADD CHECK (a > 0) NOT ENFORCED", 32, "NOT ENFORCED"),
        ("ALTER INDEX i SET (fillfactor = 70)", 14, "ALTER INDEX with anything but RENAME TO"),
        ("ALTER SEQUENCE s SET LOGGED", 17, "SET"),
        ("CREATE TABLE t (a int GENERATED ALWAYS AS IDENTITY (OWNED BY t.a))", 52, "another owner of an identity"),
        ("MERGE INTO ONLY t USING u ON true WHEN MATCHED THEN DELETE", 11, "ONLY"),
        ("WITH RECURSIVE x AS (SELECT 1) SEARCH DEPTH FIRST BY a SET b SELECT 1", 31, "SEARCH"),
        ("WITH RECURSIVE x AS (SELECT 1) CYCLE a SET b USING c SELECT 1", 31, "CYCLE"),
        ("SECURITY LABEL ON TABLE t IS 'x'", 0, "SECURITY LABEL"),
        ("ALTER VIEW v RESET (security_barrier)", 13, "ALTER VIEW with anything but RENAME and OWNER TO"),
        ("CREATE TABLE t AS EXECUTE s", 18, "CREATE TABLE AS EXECUTE"),
        ("CREATE TABLE t (a) WITH (user_catalog_table) AS SELECT 1", 19, "WITH"),
        ("EXPLAIN CREATE TABLE t AS SELECT 1", 8, "EXPLAIN CREATE"),
        ("SELECT 1 INTO t", 9, "SELECT INTO"),
        ("CREATE SCHEMA public CREATE TABLE t (a int)", 21, "CREATE SCHEMA with more than a name"),
        ("DROP ACCESS METHOD m", 5, "ACCESS METHOD"),
        ("EXPLAIN EXECUTE s", 8, "EXPLAIN EXECUTE"),
        ("PREPARE TRANSACTION 's'", 8, "PREPARE TRANSACTION"),
        ("SET SCHEMA 'public'", 4, "SCHEMA"),
        ("SET LOCAL SCHEMA 'public'", 10, "SCHEMA"),
        ("SET a.b FROM CURRENT", 8, "FROM CURRENT"),
        ("SET LOCAL SESSION CHARACTERISTICS AS TRANSACTION READ ONLY", 10, "SET LOCAL SESSION CHARACTERISTICS"),
        ("SELECT a FROM t FOR SHARE FOR UPDATE", 26, "FOR UPDATE"),
        ("SELECT EXISTS (TABLE t)", 15, "TABLE"),
        ("SELECT a LIKE ANY (b)", 14, "ANY"),
        ("SELECT a LIKE ALL (SELECT b)", 14, "ALL"),
        ("SELECT (a[1]).*", 14, "all fields of a value"),
        ("SELECT a OPERATOR(mine.=) b", 9, "OPERATOR"),
        ("SELECT 'plus'::regoper", 15, "the type regoper"),
        ("CREATE INDEX i ON t (abs(a))", 21, "an index on an expression"),
        ("CREATE INDEX i ON t (a) WHERE a IS NULL OR b", 40, "OR"),
        ("SELECT count(a.b.*)", 17, "a row as a value"),
    ];
    for (sql, at, what) in missing {
        let error = error(sql);
        let message = format!("{what} is not supported by LemmaDB yet");
        assert_eq!((error.code, error.at, error.message), ("0A000", Some(at), message), "{sql}");
    }
    assert!(parse("BEGIN ISOLATION LEVEL SERIALIZABLE").is_ok());
}

/// Everything here runs with the 2 MB of stack that a thread has, also in a build without optimization.
#[test]
fn nothing_is_too_deep_for_the_stack() {
    type Nest = fn(usize) -> String;
    let nests: [(usize, Nest); 33] = [
        (401, |n| "(".repeat(n) + "a" + &")".repeat(n)),
        (199, |n| "NOT ".repeat(n) + "a"),
        (199, |n| "- ".repeat(n) + "a"),
        (199, |n| "~ ".repeat(n) + "a"),
        (199, |n| "1".to_string() + &" + 1".repeat(n)),
        (199, |n| "a".to_string() + &" IS NULL".repeat(n)),
        (199, |n| "a AND (".repeat(n) + "a" + &")".repeat(n)),
        (199, |n| "(".repeat(n) + "a" + &" OR b)".repeat(n)),
        (199, |n| "a BETWEEN (".repeat(n) + "a" + &") AND a".repeat(n)),
        (199, |n| "a IN (".repeat(n) + "a" + &")".repeat(n)),
        (199, |n| "a LIKE (".repeat(n) + "a" + &")".repeat(n)),
        (99, |n| "a LIKE a ESCAPE (".repeat(n) + "a" + &")".repeat(n)),
        (199, |n| "CASE WHEN a THEN ".repeat(n) + "a" + &" END".repeat(n)),
        (199, |n| "CAST(".repeat(n) + "a" + &" AS int)".repeat(n)),
        (199, |n| "f(".repeat(n) + "a" + &")".repeat(n)),
        (39, |n| "f() OVER (ORDER BY ".repeat(n) + "a" + &")".repeat(n)),
        (39, |n| "f() OVER (ROWS ".repeat(n) + "a" + &" PRECEDING)".repeat(n)),
        (199, |n| "ARRAY[".repeat(n) + "a" + &"]".repeat(n)),
        (199, |n| "ARRAY".to_string() + &"[".repeat(n) + "a" + &"]".repeat(n)),
        (199, |n| "a[".repeat(n) + "a" + &"]".repeat(n)),
        (199, |n| "(".repeat(n) + "a" + &"[1:2])".repeat(n)),
        (19, |n| "ARRAY(SELECT ".repeat(n) + "a" + &")".repeat(n)),
        (19, |n| "(SELECT ".repeat(n) + "a" + &")".repeat(n)),
        (19, |n| "a IN (SELECT ".repeat(n) + "a" + &")".repeat(n)),
        (22, |n| "(SELECT * FROM ".repeat(n) + "t" + &") AS x".repeat(n - 1) + ")"),
        (18, |n| "(".to_string() + &"SELECT a UNION (".repeat(n) + "SELECT a" + &")".repeat(n) + ")"),
        (17, |n| "(".repeat(n + 1) + "SELECT a" + &" UNION SELECT a)".repeat(n) + ")"),
        (17, |n| "((SELECT a) UNION SELECT ".repeat(n) + "a" + &")".repeat(n)),
        (21, |n| "(WITH a AS ".repeat(n) + "(SELECT a)" + &" SELECT a)".repeat(n)),
        (93, |n| format!("(SELECT * FROM {}t{})", "(".repeat(n), " JOIN t ON a)".repeat(n))),
        (93, |n| format!("(SELECT * FROM {}t{})", "(".repeat(n), " JOIN t ON a) AS x".repeat(n))),
        (38, |n| format!("(SELECT * FROM {}t{})", "(t JOIN ".repeat(n), " ON a)".repeat(n))),
        (38, |n| format!("(SELECT * FROM {}t{})", "t JOIN ".repeat(n), " ON a".repeat(n))),
    ];
    for (deepest, nest) in nests {
        // What is taken once is taken again after it was printed, since the catalog does that.
        let tree = expr(&nest(deepest));
        assert_eq!(expr(&tree.to_string()), tree.clone());
        for n in [deepest + 1, 10_000] {
            let error = error(&format!("SELECT {}", nest(n)));
            assert_eq!((error.code, &error.message[..]), ("54001", "stack depth limit exceeded"), "{}", nest(1));
        }
    }
}

#[test]
fn a_chain_can_be_long() {
    let mut chain = "a = 0".to_string();
    for n in 1..10_000 {
        chain += &format!(" {} a = {n}", if n % 100 == 0 { "OR" } else { "AND" });
    }
    let tree = expr(&chain);
    assert_eq!(tree.to_string(), chain);
    assert_eq!(expr(&chain).clone(), tree);
}

/// Each sign here is an operator of its own, which the first one of them can't know without a look at all others.
#[test]
fn a_run_of_signs_is_looked_at_once() {
    let start = Instant::now();
    assert_eq!(error(&format!("SELECT 1 {} 1", "+".repeat(30_000))).code, "54001");
    assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
}

/// Makes trees at random, always the same ones for a seed.
struct Random(u64);

impl Random {
    /// A number below `end`. <https://prng.di.unimi.it/splitmix64.c>
    fn below(&mut self, end: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut bits = self.0;
        bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((bits ^ (bits >> 31)) % end as u64) as usize
    }

    fn flag(&mut self) -> bool {
        self.below(2) == 0
    }

    fn one_of<T: Clone>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())].clone()
    }

    fn maybe<T>(&mut self, make: impl FnOnce(&mut Random) -> T) -> Option<T> {
        self.flag().then(|| make(self))
    }

    /// At least `least` of them, and at most two more
    fn some<T>(&mut self, least: usize, mut make: impl FnMut(&mut Random) -> T) -> Vec<T> {
        (0..least + self.below(3)).map(|_| make(self)).collect()
    }

    fn name(&mut self) -> Name {
        let names = "a|b1|_c|id|date|value|year|text|public|set|select|left|user|all|not|is|array|extract|current_date|\
            trim|interval|A|a b|a\"b|1a|a$|\u{e4}|--|/*|'|.|*|(|)|,|;|::|=|-|[";
        let names: Vec<&str> = names.split('|').collect();
        Name::new(self.one_of(&names), 0)
    }

    /// The name of something that can be in one of these schemas, and that says so now and then
    fn name_in(&mut self, schemas: &[&str]) -> Name {
        let (name, schema) = (self.name(), Name::new(self.one_of(schemas), 0));
        if self.flag() { name } else { name.of(schema) }
    }

    fn table_name(&mut self) -> Name {
        self.name_in(&["public"])
    }

    /// What stands in front of a column
    fn owner(&mut self) -> Name {
        self.name_in(&["public", "pg_catalog", "a b"])
    }

    /// Names that all differ
    fn names(&mut self) -> Vec<Name> {
        let mut names = self.some(1, Random::name);
        names.sort_by(|one, other| one.text.cmp(&other.text));
        names.dedup();
        names
    }

    fn kind(&mut self) -> Type {
        let (short, long) = (Type::Varchar(None), Type::Varchar(Some(20)));
        let (one, any) = (Type::Char(Some(1)), Type::Char(None));
        let kind = self.one_of(&[
            Type::Bool,
            Type::Int2,
            Type::Int4,
            Type::Int8,
            Type::Float8,
            Type::Text,
            short,
            long,
            one,
            any,
            Type::Timestamptz(None),
            Type::Timestamptz(Some(3)),
        ]);
        if self.flag() { kind } else { kind.array() }
    }

    fn expr(&mut self, depth: usize) -> Expr {
        Expr { node: if depth == 0 { self.leaf() } else { self.node(depth - 1) }, at: 0 }
    }

    fn leaf(&mut self) -> Node {
        match self.below(8) {
            0 => Node::Null,
            1 => Node::Bool(self.flag()),
            2 => Node::Int(self.one_of(&[0, 1, -1, 42, i64::MAX, i64::MIN])),
            3 => Node::Decimal(self.one_of(&["1.5", "-2.50", "3.", "-.5", "1e10", "9223372036854775808"]).to_string()),
            4 => Node::Text(self.one_of(&["", "x", "it's", "a\\b", "\n", "-- no", "\u{1f600}"]).to_string()),
            5 => Node::Param(1 + self.below(65535)),
            _ => Node::Column(self.maybe(|random| Box::new(random.owner())), self.name()),
        }
    }

    fn node(&mut self, depth: usize) -> Node {
        let mut part = || Box::new(self.expr(depth));
        let (one, two, three) = (part(), part(), part());
        let (not, flag) = (self.flag(), self.flag());
        let logic = [Binary::And, Binary::Or, Binary::Equal, Binary::NotEqual, Binary::Less, Binary::LessEqual];
        let maths = [Math::Plus, Math::Minus, Math::Divide, Math::Power, Math::And, Math::Or, Math::Left];
        let others = [Binary::Concat, Binary::Contains, Binary::Within, Binary::Overlaps];
        match self.below(19) {
            0 => self.leaf(),
            1 | 2 => Node::Binary(self.one_of(&logic[..2]), one, two),
            3 | 4 => Node::Binary(self.one_of(&logic), one, two),
            5 if flag => Node::Binary(self.one_of(&others), one, two),
            5 | 6 => Node::Binary(Binary::Math(self.one_of(&maths)), one, two),
            7 => Node::Not(one),
            // A minus in front of a number is part of the number.
            8 if !matches!(one.node, Node::Int(_) | Node::Decimal(_)) => Node::Prefix(Math::Negate, one),
            8 => Node::Prefix(Math::Not, one),
            9 => Node::IsNull(one, not),
            10 => self.one_of(&[
                Node::IsBool(one.clone(), Some(flag), not),
                Node::IsBool(one.clone(), None, not),
                Node::IsDistinct(one, two, not),
            ]),
            11 => match &self.some(1, |random| random.expr(depth))[..] {
                // A list with nothing but a query in it is that query.
                [Expr { node: Node::Query(query), .. }] => Node::InQuery(one, query.clone(), not),
                all => Node::In(one, all.to_vec(), not),
            },
            12 if flag => Node::Between(one, two, three, not),
            12 => Node::Binary(Binary::Like(not, self.flag()), one, two),
            13 => {
                let arms = self.some(1, |random| Arm { test: random.expr(depth), value: random.expr(depth), at: 0 });
                Node::Case(flag.then_some(one), arms, not.then_some(two))
            }
            14 => Node::Cast(one, self.kind()),
            16 => Node::Array(self.some(0, |random| random.expr(depth))),
            17 | 18 => Node::At(
                one,
                self.some(1, |random| {
                    let mut bound = || random.maybe(|random| random.expr(depth));
                    match (bound(), bound()) {
                        (Some(at), None) => Subscript::Entry(at),
                        (first, last) => Subscript::Part(first, last),
                    }
                }),
            ),
            15 if flag && not => {
                let (filter, how) = (self.maybe(|random| random.expr(depth)), self.one_of(&logic[2..]));
                let query = Box::new(Select { filter, ..Select::around(From::Table(self.table_name()), 0) });
                let all = Box::new(Expr { node: Node::Query(query.clone()), at: 0 });
                let is_so = self.flag();
                self.one_of(&[
                    Node::Query(query.clone()),
                    Node::Exists(query.clone()),
                    Node::ArrayQuery(query.clone()),
                    Node::InQuery(one.clone(), query, is_so),
                    Node::Any(how, one.clone(), all, is_so),
                    Node::Any(how, one, two, is_so),
                ])
            }
            _ => Node::Call(self.call(depth)),
        }
    }

    fn order(&mut self, depth: usize) -> Order {
        let nulls_first = self.maybe(Random::flag);
        Order { expr: self.expr(depth), descending: self.flag(), nulls_first }
    }

    fn call(&mut self, depth: usize) -> Box<Call> {
        let args = if self.flag() { vec![] } else { self.some(1, |random| random.expr(depth)) };
        let (name, not) = (self.name_in(&["public", "pg_catalog"]), self.flag());
        let order = if args.is_empty() || self.flag() { vec![] } else { self.some(1, |random| random.order(depth)) };
        // It can't stand behind a word like `current_date`, which has no arguments.
        let filter = if args.is_empty() && !not { None } else { self.maybe(|random| random.expr(depth)) };
        // Only the last arguments can have names, and each has its own.
        let (mut names, mut seen) = (vec![], HashSet::new());
        for _ in &args {
            names.extend(self.maybe(Random::name).filter(|name| seen.insert(name.text.clone())));
        }
        let (star, distinct) = (args.is_empty() && not, !args.is_empty() && not);
        Box::new(Call { name, args, names, star, distinct, order, filter, ignore_nulls: None, over: None })
    }

    /// Some of what a sequence is told, each at most once
    fn counting(&mut self, is_identity: bool) -> Vec<Counting> {
        let number = self.one_of(&[1, -5, i64::MAX, i64::MIN]);
        let limit = self.maybe(|_| number);
        let mut all = vec![
            Counting::By(number),
            Counting::Least(limit),
            Counting::Most(limit),
            Counting::Start(number),
            Counting::Cycles(self.flag()),
            Counting::Cache(number),
            Counting::Restart(limit),
        ];
        if is_identity {
            all.push(Counting::Called(self.table_name()));
        } else {
            let owner = self.maybe(|random| (random.table_name(), random.name()));
            all.extend([Counting::As(self.kind()), Counting::Owner(owner)]);
        }
        all.split_off(self.below(all.len()))
    }

    fn table(&mut self) -> CreateTable {
        let columns = self.names().into_iter().map(|name| {
            let kind = self.kind();
            let whole = matches!(kind, Type::Int2 | Type::Int4 | Type::Int8);
            let identities = [Identity::Serial, Identity::Always, Identity::ByDefault].map(Some);
            let identity = self.one_of(&[&identities[..], &[None]].concat()).filter(|_| whole);
            let default = if identity.is_some() { None } else { self.maybe(|random| random.expr(2)) };
            let has_options = !matches!(identity, None | Some(Identity::Serial)) && self.flag();
            let options = if has_options { self.counting(true) } else { Vec::new() };
            let not_null = identity.is_some() || self.flag();
            let label = if not_null { self.maybe(Random::name) } else { None };
            ColumnDef { name, kind, generated: None, domain: None, not_null, default, identity, options, label }
        });
        let mut columns: Vec<ColumnDef> = columns.collect();
        let mut keys = Vec::new();
        if self.flag() {
            columns[0].not_null = true;
            keys.push(self.key(true, vec![columns[0].name.clone()]));
        }
        if let [_, second, ..] = &columns[..] {
            keys.push(self.key(false, vec![second.name.clone()]));
        }
        let checks =
            self.names().into_iter().map(|name| Check { name, expr: self.expr(3), not_valid: false }).collect();
        CreateTable {
            partition: None,
            name: self.name(),
            if_not_exists: self.flag(),
            columns,
            keys,
            checks,
            foreign: Vec::new(),
        }
    }

    fn key(&mut self, primary: bool, columns: Vec<Name>) -> Key {
        Key { name: self.name(), columns, primary, exclusion: false, nulls_equal: false, index: None }
    }

    /// One column of a random table with what stands behind it, or one key or check
    fn part(&mut self) -> CreateTable {
        let mut part = self.table();
        part.name = Name::new("t", 0);
        let nameless = |name: &mut Name, is: bool| name.text.truncate(if is { 0 } else { name.text.len() });
        part.keys.iter_mut().for_each(|key| nameless(&mut key.name, self.flag()));
        part.checks.iter_mut().for_each(|check| nameless(&mut check.name, self.flag()));
        part.columns.truncate(1);
        part.keys.retain(|key| key.columns[0] == part.columns[0].name);
        if self.flag() {
            return part;
        }
        // Without its column a key names its own, or an index.
        (part.if_not_exists, part.columns) = (false, Vec::new());
        match part.keys.first_mut() {
            Some(key) => {
                part.checks.clear();
                key.columns = self.some(1, Random::name);
                key.index = self.maybe(Random::name);
                key.columns.truncate(if key.index.is_some() { 0 } else { 9 });
            }
            None => part.checks.truncate(1),
        }
        part
    }

    fn action(&mut self) -> Action {
        match self.below(13) {
            0 => Action::DropColumn(self.name(), self.flag(), self.flag()),
            1 => Action::DropConstraint(self.name(), self.flag(), self.flag()),
            2 => Action::Default(self.name(), self.maybe(|random| random.expr(3))),
            3 => Action::NotNull(self.name(), self.flag()),
            4 => Action::Type(self.name(), self.kind(), self.maybe(|random| random.expr(3))),
            5 => Action::Identify(self.name(), self.identity(), self.maybe(|it| it.counting(true)).unwrap_or_default()),
            6 => Action::DropIdentity(self.name(), self.flag()),
            7 => {
                let mut options = self.counting(true);
                options.retain(|option| !matches!(option, Counting::Called(_)));
                let identity = (options.is_empty() || self.flag()).then(|| self.identity());
                Action::Tell(self.name(), identity, options)
            }
            8 => self.new_owner(),
            _ => Action::Add(self.part()),
        }
    }

    fn identity(&mut self) -> Identity {
        self.one_of(&[Identity::Always, Identity::ByDefault])
    }

    fn new_owner(&mut self) -> Action {
        Action::Owner(self.maybe(Random::name))
    }

    fn alter(&mut self) -> AlterTable {
        let renames = [
            Action::Rename(self.name()),
            Action::RenameColumn(self.name(), self.name()),
            Action::RenameConstraint(self.name(), self.name()),
        ];
        let what = self.one_of(&["table", "table", "index", "sequence", "view"]);
        let actions = match (what, self.flag()) {
            ("view", _) => vec![self.one_of(&[renames[0].clone(), renames[1].clone(), Action::Owner(None)])],
            ("sequence", true) if self.below(4) == 0 => vec![self.new_owner()],
            ("sequence", true) => vec![Action::Count(self.counting(false))],
            ("index" | "sequence", _) => vec![renames[0].clone()],
            (_, true) => vec![self.one_of(&renames)],
            (_, false) => self.some(1, Random::action),
        };
        AlterTable { what, if_exists: self.flag(), name: Name::new("t", 0), actions }
    }

    /// Most often none. Its queries are small ones, since a query with too many others in it would never end.
    fn with(&mut self) -> With {
        let count = if self.below(4) == 0 { 1 + self.below(2) } else { 0 };
        let named = |random: &mut Random| {
            let (name, columns, table) =
                (random.name(), random.some(0, Random::name), From::Table(random.table_name()));
            let (with, filter) = (random.with(), random.maybe(|random| random.expr(2)));
            Named { name, columns, query: Box::new(Select { with, filter, ..Select::around(table, 0) }) }
        };
        let queries: Vec<Named> = (0..count).map(|_| named(self)).collect();
        With { is_recursive: count > 0 && self.flag(), queries }
    }

    fn select(&mut self) -> Select {
        if self.below(4) == 0 {
            let mut parts = vec![self.select()];
            parts.extend(self.some(1, Random::select));
            let (kinds, is_all) = ([SetKind::Union, SetKind::Intersect, SetKind::Except], self.flag());
            let rows = self.some(1, |random| random.some(1, |random| random.expr(2)));
            let set = From::Set(self.one_of(&kinds), is_all, parts);
            let body = self.one_of(&[set, From::Values(rows)]);
            let (with, limit) = (self.with(), self.maybe(|random| random.expr(1)));
            return Select { with, limit, ..Select::around(body, 0) };
        }
        let from = self.some(0, |random| random.joins(0, 2)).concat();
        let first = |random: &mut Random| Order { expr: random.expr(2), descending: false, nulls_first: None };
        let (distinct, distinct_on) =
            if self.flag() { (self.flag(), Vec::new()) } else { (false, self.some(0, first)) };
        Select {
            with: self.with(),
            distinct,
            distinct_on,
            items: self.some(1, Random::item),
            from,
            filter: self.maybe(|random| random.expr(5)),
            group: self.some(0, |random| random.expr(2)),
            grouping: None,
            having: self.maybe(|random| random.expr(2)),
            windows: Vec::new(),
            order: self.some(0, |random| random.order(2)),
            with_ties: false,
            limit: self.maybe(|random| random.expr(1)),
            offset: self.maybe(|random| random.expr(1)),
            locking: None,
            counts: false,
            locks: false,
        }
    }

    /// A source, and at least so many that are joined with it. In them, so many joins in parentheses can stand in each
    /// other.
    fn joins(&mut self, least: usize, depth: usize) -> Vec<Join> {
        let mut first = self.source(depth);
        if matches!(first.from, From::Joined(_)) && first.alias.is_none() {
            // Without an alias, the first one needs no parentheses, and the parser leaves them out.
            first.alias = Some(self.name());
        }
        let mut joins = vec![Join::first(first)];
        joins.extend(self.some(least, |random| {
            let kinds = [JoinKind::Cross, JoinKind::Inner, JoinKind::Left, JoinKind::Right, JoinKind::Full];
            let kind = random.one_of(&kinds);
            let on = match random.below(4) {
                _ if kind == JoinKind::Cross => On::Nothing,
                0 => On::Natural,
                1 => On::Using(random.some(1, Random::name), random.maybe(Random::name)),
                _ => On::True(random.expr(2)),
            };
            Join { kind, source: random.source(depth), on }
        }));
        joins
    }

    fn source(&mut self, depth: usize) -> Source {
        let from = match self.below(12) {
            0..3 => From::Call(Box::new(Call { filter: None, ..*self.call(1) }), self.flag()),
            3 => {
                let columns = self.some(1, |random| (random.name(), random.kind()));
                From::Record(Box::new(Call { filter: None, ..*self.call(1) }), columns)
            }
            4 if self.flag() => From::Lateral(Box::new(self.select())),
            4 => From::Query(Box::new(self.select())),
            5 | 6 if depth > 0 => From::Joined(self.joins(1, depth - 1)),
            _ => From::Table(self.table_name()),
        };
        let alias = self.maybe(Random::name);
        let has_names = alias.is_some() && !matches!(from, From::Record(..));
        let columns = if has_names { self.some(0, Random::name) } else { Vec::new() };
        Source { from, alias, columns }
    }

    fn item(&mut self) -> Item {
        match self.below(6) {
            0 => Item::All(Name::new("*", 0)),
            1 => Item::AllOf(self.owner()),
            _ => Item::Expr(self.expr(4), self.maybe(Random::name)),
        }
    }

    fn assign(&mut self) -> Assign {
        Assign {
            column: self.name(),
            path: Vec::new(),
            field: self.maybe(Self::name),
            value: self.maybe(|random| random.expr(3)),
        }
    }

    fn insert(&mut self) -> Insert {
        let rows = match self.below(3) {
            0 => Rows::Defaults,
            1 => loop {
                let select = self.select();
                // A VALUES with nothing behind it has a form of its own here.
                if !select.is_values() || select.limit.is_some() {
                    break Rows::Select(Box::new(select));
                }
            },
            _ => Rows::Values(self.some(1, |random| random.some(1, |random| random.assign().value))),
        };
        // Nothing can stand between the columns and DEFAULT VALUES.
        let overriding = self.maybe(Random::flag).filter(|_| rows != Rows::Defaults);
        let conflict = self.maybe(|random| {
            let update = random.maybe(|random| (random.some(1, Random::assign), random.maybe(|random| random.expr(2))));
            if random.flag() {
                Conflict { predicate: vec![], constraint: Some(random.name()), columns: vec![], update }
            } else {
                Conflict {
                    predicate: vec![],
                    constraint: None,
                    columns: random.some(usize::from(update.is_some()), |random| (random.name(), None)),
                    update,
                }
            }
        });
        Insert {
            table: self.table_name(),
            alias: self.maybe(Random::name),
            columns: if rows == Rows::Defaults {
                Vec::new()
            } else {
                self.some(0, |random| InsertColumn { name: random.name(), path: Vec::new() })
            },
            overriding,
            rows,
            conflict,
            returning: self.some(0, Random::item),
        }
    }

    fn change(&mut self) -> Statement {
        let (table, alias) = (self.table_name(), self.maybe(Random::name));
        let filter = self.maybe(|random| random.expr(3));
        let returning = self.some(0, Random::item);
        let with = self.with();
        if !with.queries.is_empty() {
            let mut inner = self.change();
            while let Statement::Select(_) | Statement::With(..) = inner {
                inner = self.change();
            }
            return Statement::With(with, Box::new(inner));
        }
        match self.below(4) {
            0 => Statement::Insert(self.insert()),
            1 => Statement::Update(Update {
                table,
                alias,
                joined: None,
                set: self.some(1, Random::assign),
                filter,
                returning,
            }),
            2 => Statement::Delete(Delete { table, alias, joined: None, filter, returning }),
            _ => Statement::Select(Box::new(self.select())),
        }
    }

    /// What is done with a database
    fn database_action(&mut self) -> DatabaseAction {
        let option = |random: &mut Random| (random.name(), random.maybe(|random| random.name().text));
        let create = DatabaseAction::Create(self.some(0, option));
        let drop = DatabaseAction::Drop { if_exists: self.flag(), is_forced: self.flag() };
        let rename = DatabaseAction::RenameTo(self.name());
        self.one_of(&[create, drop, rename, DatabaseAction::SetUtc])
    }

    fn statement(&mut self) -> Statement {
        let levels = [Isolation::ReadUncommitted, Isolation::ReadCommitted, Isolation::RepeatableRead];
        let level = Mode::Isolation(self.one_of(&levels));
        let modes = [level, Mode::ReadOnly(self.flag()), Mode::Deferrable(self.flag())];
        let modes = self.some(1, |random| random.one_of(&modes));
        let (what, names) = (self.one_of(&["table", "index", "sequence", "view"]), self.some(1, Random::table_name));
        let drop = Drop { what, names, if_exists: self.flag(), cascades: self.flag() };
        let name = self.maybe(Random::name);
        let index = CreateIndex {
            key: IndexKey::Direct,
            include: Vec::new(),
            descending: false,
            if_not_exists: name.is_some() && self.flag(),
            name,
            unique: self.flag(),
            nulls_equal: false,
            table: self.table_name(),
            columns: self.some(1, Random::name),
        };
        match self.below(32) {
            0 => {
                let modes = if self.flag() { modes } else { Vec::new() };
                Statement::Begin(self.one_of(&["BEGIN", "START TRANSACTION"]), modes)
            }
            24 => Statement::Deallocate(self.maybe(Random::name)),
            25 => {
                let kinds = self.some(0, |random| random.maybe(Random::kind));
                Statement::Prepare(self.name(), kinds, Box::new(self.change()))
            }
            26 => Statement::Execute(self.name(), self.some(0, |random| random.expr(2))),
            27 => Statement::Database(self.name(), self.database_action()),
            28.. => Statement::AlterTable(self.alter()),
            1 => Statement::SetModes(modes, self.flag()),
            2 => {
                let tables = if self.flag() { self.some(1, Random::table_name) } else { Vec::new() };
                let name = self.name();
                self.one_of(&[
                    Statement::Commit,
                    Statement::Rollback,
                    Statement::Savepoint(name.clone()),
                    Statement::RollbackTo(name.clone()),
                    Statement::Release(name),
                    Statement::Vacuum(tables),
                ])
            }
            3 => {
                let truncate = Statement::Truncate(drop.names.clone(), self.flag(), self.flag(), Vec::new());
                let schemas = Drop { what: "schema", names: self.names(), ..drop.clone() };
                let create = Statement::CreateSchema(Name::new("public", 0), drop.if_exists, None);
                self.one_of(&[Statement::Drop(drop), Statement::Drop(schemas), truncate, create])
            }
            4 => Statement::CreateIndex(index),
            5 => Statement::Set(self.name(), self.maybe(|random| vec![random.name().text]), self.flag()),
            6 => Statement::Show(self.name()),
            7 => Statement::Reset(self.maybe(Random::name)),
            8 => Statement::Explain(Box::new(self.change())),
            9..13 => Statement::CreateTable(self.table()),
            13 => Statement::CreateTableAs(CreateTableAs {
                name: self.name(),
                if_not_exists: self.flag(),
                columns: self.some(0, Random::name),
                select: Box::new(self.select()),
                is_empty: self.flag(),
            }),
            14 => Statement::CreateSequence(CreateSequence {
                name: self.table_name(),
                if_not_exists: self.flag(),
                options: self.counting(false),
            }),
            15 => Statement::CreateView(CreateView {
                check: None,
                temporary: self.flag(),
                materialized: false,
                no_data: false,
                name: self.table_name(),
                replaces: self.flag(),
                columns: self.some(0, Random::name),
                select: Box::new(self.select()),
            }),
            _ => self.change(),
        }
    }
}

/// Nothing stops a parser that goes round in a circle, no time limit and no client that leaves.
#[test]
fn the_parser_ends_whatever_is_in_quotes() {
    let mut texts = Vec::new();
    for seed in 0..20 {
        let mut random = Random(seed);
        let sql = random.statement().to_string().to_lowercase();
        let words: Vec<&str> = sql.split(' ').collect();
        for _ in 0..30 {
            let (at, quote) = (random.below(words.len()), random.one_of(&["'", "\""]));
            texts.push([&words[..at], &[&format!("{quote}{}{quote}", words[at])], &words[at + 1..]].concat().join(" "));
        }
    }
    let work = thread::spawn(move || texts.iter().for_each(|sql| drop(parse(sql))));
    let start = Instant::now();
    while !work.is_finished() {
        assert!(start.elapsed() < Duration::from_secs(60));
        thread::sleep(Duration::from_millis(5));
    }
    work.join().unwrap();
}

#[test]
fn what_is_printed_reads_as_the_same_tree() {
    for seed in 0..600 {
        let statement = Random(seed).statement();
        let sql = statement.to_string();
        let again = parse(&sql).unwrap_or_else(|error| panic!("seed {seed}: {error} at {:?}\n{sql}", error.at));
        assert_eq!(again.len(), 1, "seed {seed}\n{sql}");
        assert_eq!(again[0].1, statement, "seed {seed}\n{sql}");
        assert_eq!(again[0].1.to_string(), sql, "seed {seed}");
    }
}

#[test]
fn row_locks_print_as_the_same_query() {
    for mode in ["UPDATE", "NO KEY UPDATE", "SHARE", "KEY SHARE"] {
        for of in ["", " OF \"Job\""] {
            for wait in ["", " NOWAIT", " SKIP LOCKED"] {
                let sql = format!("SELECT id FROM jobs AS \"Job\" ORDER BY id FOR {mode}{of}{wait} LIMIT 1");
                let statement = one(&sql);
                let printed = statement.to_string();
                assert!(printed.ends_with(&format!("FOR {mode}{of}{wait}")), "{printed}");
                assert_eq!(one(&printed), statement);
            }
        }
    }
}

#[test]
fn window_groups_and_exclusions_round_trip() {
    for clause in [
        "GROUPS CURRENT ROW",
        "ROWS CURRENT ROW EXCLUDE TIES",
        "RANGE CURRENT ROW EXCLUDE GROUP",
        "GROUPS BETWEEN 2 PRECEDING AND 1 FOLLOWING EXCLUDE CURRENT ROW",
        "GROUPS UNBOUNDED PRECEDING EXCLUDE NO OTHERS",
    ] {
        let statement = one(&format!("SELECT sum(a) OVER (ORDER BY b {clause}) FROM t"));
        assert_eq!(one(&statement.to_string()), statement);
    }
}
