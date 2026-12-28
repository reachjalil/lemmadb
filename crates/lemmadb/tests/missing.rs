//! What proofs/claims.json lists as missing is refused by its name, and never done nearly right. What is too
//! large is refused as well.
//!
//! Once something here works, this test fails, and the claim has to change with it.

use lemmadb::Database;

const MISSING: &str = "
CREATE TABLE n (a numeric PRIMARY KEY)
CREATE TABLE n (a int, b decimal, UNIQUE (a, b))
CREATE INDEX ON exact (b, a)
SELECT '0x1F'::numeric
SELECT * FROM generate_series(1.5, 3)
SELECT 1::money
CREATE TABLE n (a bpchar UNIQUE)
CREATE TABLE n (a bit(3))
CREATE TABLE n (a regclass)
CREATE TABLE n (a interval PRIMARY KEY)
CREATE TABLE n (a interval day to second)
CREATE TABLE n (a interval(3))
CREATE TABLE n (a timetz)
CREATE TABLE n (a time with time zone)
CREATE TABLE n (a timestamp(7))
SELECT * FROM current_timestamp(3)
SELECT * FROM generate_series(now(), now(), '1 day', 'UTC')
SELECT to_timestamp('2026', 'YYYY')
SELECT make_date(year => 2026, month => 1, day => 2)
SELECT make_timestamptz(2026, 1, 2, 3, 4, 5, 'UTC')
CREATE TABLE n (a jsonb PRIMARY KEY)
CREATE TABLE n (a int, b jsonb, UNIQUE (a, b))
CREATE INDEX ON docs USING gin (j)
CREATE INDEX ON docs ((j ->> 'a'))
SELECT '{}'::jsonb @? '$.a'
SELECT * FROM docs WHERE j @@ '$.a == 1'
SELECT '$.a'::jsonpath
SELECT * FROM json_table('[1]'::jsonb, '$[*]' COLUMNS (a int PATH '$'))
SELECT j IS JSON FROM docs
UPDATE docs SET j['a'] = '1'
CREATE TABLE n (a numeric[] UNIQUE)
CREATE TYPE mood AS ENUM ('fine')
BEGIN ISOLATION LEVEL SERIALIZABLE
SELECT * FROM t JOIN u USING (a) FOR UPDATE
SELECT * FROM v FOR UPDATE
SELECT * FROM (SELECT * FROM t) q FOR UPDATE
SELECT * FROM t WHERE EXISTS (SELECT 1) FOR UPDATE
SELECT * FROM (SELECT * FROM t FOR UPDATE) q
SELECT * FROM t FOR UPDATE FOR UPDATE
SELECT * FROM t FOR UPDATE OF t, t
LOCK TABLE t
CREATE TABLE n (a int REFERENCES u (a) DEFERRABLE)
CREATE TABLE n (a int REFERENCES u MATCH FULL)
CREATE TABLE n (a int REFERENCES u MATCH PARTIAL)
CREATE TABLE n (a int, FOREIGN KEY (a) REFERENCES u (a) NOT VALID)
CREATE TABLE n (a int CHECK (a > 0) NOT ENFORCED)
CREATE TABLE n (a int, CHECK (a > 0) NOT VALID)
CREATE TABLE n (a boolean DEFAULT 1 IS DISTINCT FROM 2)
CREATE TABLE n (LIKE t INCLUDING ALL)
CREATE TABLE n (a int) WITH (autovacuum_enabled = off)
CREATE TABLE n (a int) WITH (fillfactor = 70, autovacuum_enabled = off)
CREATE TABLE n AS EXECUTE p
CREATE TEMP TABLE n (a int)
SELECT 1 AS a INTO n
EXPLAIN CREATE TABLE n AS SELECT 1
ALTER TABLE t ADD CONSTRAINT f FOREIGN KEY (a) REFERENCES u (a) NOT VALID
ALTER TABLE t ADD COLUMN b int REFERENCES u DEFERRABLE
ALTER TABLE t ADD CHECK (a > 0) NOT VALID
ALTER TABLE t ADD NOT NULL a
ALTER TABLE t VALIDATE CONSTRAINT c
ALTER TABLE t ALTER COLUMN a ADD GENERATED ALWAYS AS IDENTITY (OWNED BY t.a)
ALTER TABLE t ALTER COLUMN a SET STATISTICS 100
ALTER TABLE u_pkey ADD COLUMN b int
ALTER TABLE t ENABLE ROW LEVEL SECURITY
ALTER INDEX u_pkey SET (fillfactor = 70)
ALTER SEQUENCE s SET SCHEMA u
CREATE TEMP SEQUENCE n
SELECT DISTINCT nextval('s')
SELECT DISTINCT ON (a) nextval('s') FROM t
SELECT nextval('s') FROM t ORDER BY a
SELECT 1 FROM t WHERE a < nextval('s')
SELECT max(nextval('s')) FROM t
SELECT nextval('s') UNION SELECT 1
SELECT * FROM (SELECT nextval('s')) AS x
VALUES (nextval('s'))
UPDATE t SET a = 1 WHERE a = setval('s', 1)
UPDATE t SET a = nextval('s') WHERE a = currval('s')
INSERT INTO t VALUES (1) RETURNING nextval('s')
SELECT nextval(n) FROM (SELECT 's' AS n) AS x
SELECT pg_advisory_lock(1, 2)
SELECT pg_try_advisory_xact_lock(1, 2)
SELECT a FROM t WHERE pg_try_advisory_lock(a)
SELECT pg_advisory_lock(a) FROM t ORDER BY a
SELECT DISTINCT pg_try_advisory_lock(a) FROM t
SELECT count(pg_try_advisory_lock(a)) FROM t
SELECT (SELECT pg_try_advisory_lock(1))
SELECT pg_advisory_unlock(1) UNION SELECT true
SELECT * FROM pg_advisory_lock(1)
VALUES (pg_try_advisory_lock(1))
INSERT INTO t SELECT 1 WHERE pg_try_advisory_lock(1)
INSERT INTO t SELECT length(pg_advisory_lock(1)::text)
INSERT INTO t VALUES (1) RETURNING pg_try_advisory_lock(a)
CREATE TABLE n AS SELECT pg_try_advisory_lock(1)
SELECT pg_advisory_lock(1), pg_try_advisory_lock(1)
SELECT pg_advisory_lock(1), clock_timestamp()
SELECT pg_advisory_lock(1), set_config('lock_timeout', '1s', false)
SELECT pg_typeof(pg_try_advisory_lock(1))
CREATE VIEW n AS SELECT pg_try_advisory_lock(1)
CREATE TEMP VIEW n AS SELECT 1
CREATE MATERIALIZED VIEW n AS SELECT 1
CREATE RECURSIVE VIEW n (a) AS SELECT 1
CREATE VIEW n WITH (security_barrier = true) AS SELECT 1
CREATE VIEW n AS SELECT a FROM t WITH CHECK OPTION
CREATE VIEW n AS SELECT last_value FROM s
CREATE VIEW n AS SELECT nextval('s')
CREATE VIEW n AS SELECT 't'::regclass
CREATE VIEW n AS SELECT to_jsonb(t) FROM t
CREATE VIEW n AS SELECT (SELECT public.t.a FROM docs AS t) FROM t
CREATE VIEW n AS SELECT public.t.* FROM t WHERE EXISTS (SELECT 1 FROM docs AS t)
CREATE VIEW n AS SELECT (SELECT json_agg(x) FROM t AS x)
ALTER VIEW v SET (security_barrier = true)
ALTER VIEW v ALTER COLUMN a SET DEFAULT 1
ALTER TABLE v ADD COLUMN b int
INSERT INTO v VALUES (1)
UPDATE v SET a = 1
DELETE FROM v
CREATE DATABASE d
ALTER DATABASE d OWNER TO me
ALTER DATABASE d SET work_mem = '64MB'
ALTER DATABASE d SET timezone = 'Europe/Oslo'
CREATE SCHEMA s
CREATE SCHEMA IF NOT EXISTS s
CREATE SCHEMA public AUTHORIZATION u
CREATE SCHEMA public CREATE TABLE n (a int)
DROP SCHEMA IF EXISTS n, information_schema
CREATE EXTENSION IF NOT EXISTS pgcrypto
DROP EXTENSION plpgsql
SELECT * FROM pg_stat_activity
CREATE FUNCTION f() RETURNS int LANGUAGE sql AS 'SELECT 1'
CREATE TRIGGER g BEFORE INSERT ON t EXECUTE FUNCTION f()
CREATE USER u
GRANT SELECT ON t TO u
CREATE INDEX ON t (lower(a))
CREATE INDEX ON t (a) WHERE a > 1
SELECT * FROM t, LATERAL (SELECT t.*) AS s
SELECT (SELECT max(t.a)) FROM t
SELECT (SELECT 1 FROM u WHERE u.a = count(t.a)) FROM t
UPDATE t SET a = (SELECT 1 FROM u WHERE u.a = t.a AND gen_random_uuid() IS NULL)
INSERT INTO u VALUES (1) RETURNING (SELECT old.a)
SELECT * FROM t WHERE 'a' LIKE ANY ('{a}')
SELECT * FROM t WHERE 'a' LIKE ANY (SELECT 'b')
UPDATE t SET a[1] = 5
INSERT INTO t (a[1]) VALUES (5)
WITH s AS (DELETE FROM t RETURNING a) SELECT * FROM s
WITH RECURSIVE s AS (SELECT * FROM v), v AS (SELECT 1) SELECT * FROM s
WITH RECURSIVE s AS (SELECT 1 AS n UNION ALL (WITH v AS (SELECT n FROM s) SELECT n + 1 FROM v)) SELECT * FROM s
SELECT (WITH s AS (SELECT t.a) SELECT a FROM s) FROM t
SELECT row_number() OVER (ORDER BY a GROUPS CURRENT ROW) FROM t
SELECT rank() OVER (ORDER BY a ROWS CURRENT ROW EXCLUDE TIES) FROM t
SELECT count(*) FROM t GROUP BY ()
SELECT t.ctid FROM t
SELECT count(*), generate_series(1, 2) FROM t
SELECT generate_series(1, generate_series(1, 2))
SELECT generate_series(1, (random() * 3)::int) FROM t
SELECT jsonb_each('{}')
INSERT INTO t VALUES (generate_series(1, 2))
SELECT information_schema._pg_expandarray('{a}'::text[])
SELECT information_schema._pg_expandarray('{1}'::smallint[]) IS NULL
SELECT DISTINCT information_schema._pg_expandarray('{1}'::smallint[])
SELECT to_json(information_schema._pg_expandarray('{1}'::smallint[]))
SELECT (information_schema._pg_expandarray('{1}'::smallint[])).*
SELECT (a).b FROM t
SELECT width_bucket(5, '{1,3}'::int[])
SELECT width_bucket(5, '{1,3}')
INSERT INTO t (a.b) VALUES (1)
SELECT 1 OPERATOR(mine.+) 2
SELECT * FROM extensions.f(1)
SELECT substring('abc' SIMILAR '_' ESCAPE '#')
SELECT substring('abc' FROM '2' FOR '3')
SELECT random(1, 2.5)
SELECT CASE random(1, 2) WHEN 1 THEN 'yes' WHEN 2 THEN 'no' END
SELECT nullif(random(), 1)
SELECT json_object('a': 1)
SELECT json('1')
SELECT json_value(j, '$.a') FROM docs
SELECT json_arrayagg(a) FROM t
SELECT json_object_agg(DISTINCT a, a) FROM t
SELECT json_agg(DISTINCT t) FROM t
SELECT to_json(t.*) FROM t
SELECT array_to_json('{1}'::int[], true)
SELECT to_json(e) FROM t LEFT JOIN exact e ON e.b = t.a
INSERT INTO u VALUES (1) ON CONFLICT ((a)) DO NOTHING
INSERT INTO u VALUES (1) ON CONFLICT (a int4_ops) DO NOTHING
UPDATE t SET a = 1 RETURNING old.a, new.a
UPDATE t SET a = 1 RETURNING old
DELETE FROM t RETURNING WITH (old AS o) o.a
SELECT * FROM pg_stats
SELECT * FROM pg_catalog.pg_stats
SELECT * FROM information_schema.domains
COPY t FROM STDIN BINARY
LISTEN news
";

#[test]
fn what_is_missing_is_refused_by_its_name() {
    let mut me = Database::memory().connect();
    me.run("CREATE TABLE t (a int); CREATE TABLE u (a int PRIMARY KEY); CREATE TABLE exact (a numeric, b int)")
        .unwrap();
    me.run("CREATE SEQUENCE s; CREATE TABLE docs (j jsonb); CREATE VIEW v AS SELECT a FROM t").unwrap();
    for sql in MISSING.trim().lines() {
        let Err(error) = me.run(sql) else { panic!("{sql} is taken now, so proofs/claims.json has to say so") };
        assert_eq!(error.code, "0A000", "{sql}: {error}");
        assert!(error.message.ends_with(" is not supported by LemmaDB yet"), "{sql}: {error}");
        assert!(error.at.is_some(), "{sql}: {error} doesn't say where");
    }
}

/// A name that PostgreSQL has isn't the same as a typo.
#[test]
fn a_missing_function_is_refused_by_its_name() {
    let mut me = Database::memory().connect();
    let calls = ["crc32('a')", "to_char(now(), 'YYYY')", "any_value(1)", "any_value(DISTINCT 1)", "factorial(5)"];
    for call in calls.into_iter().chain(["jsonb_path_query('{}', '$.a')", "pg_advisory_lock_shared(1)"]) {
        let error = me.run(&format!("SELECT {call}")).err().unwrap_or_else(|| panic!("{call} is taken now"));
        let name = call.split('(').next().unwrap();
        assert_eq!(error.to_string(), format!("ERROR 0A000: the function {name} is not supported by LemmaDB yet"));
    }
    let error = me.run("SELECT extract(julian FROM now())").err().unwrap();
    assert_eq!(error.to_string(), "ERROR 0A000: the unit \"julian\" is not supported by LemmaDB yet");
    let error = me.run("SELECT date_trunk('day', now())").err().unwrap();
    assert_eq!(error.code, "42883", "{error}");
}

/// A commit is one record of the log, which holds 64 MiB. Here three rows of 24 MiB are too much for one, and the
/// statement with the third one hears of it.
#[test]
fn a_transaction_that_is_too_large_leaves_nothing() {
    let mut me = Database::memory().connect();
    let text = "x".repeat(6 << 20);
    me.run(&format!("CREATE TABLE t (s text); INSERT INTO t VALUES ('{text}')")).unwrap();
    me.run("UPDATE t SET s = s || s || s || s").unwrap();
    let error = me.run("BEGIN; INSERT INTO t SELECT s FROM t; INSERT INTO t SELECT s FROM t").err().unwrap();
    assert_eq!(
        (error.code, error.message.as_str()),
        ("54000", "a transaction can't write more than 64 MiB in LemmaDB")
    );
    assert_eq!(me.run("COMMIT").unwrap()[0].tag, "ROLLBACK");
    // Nothing of it is there, and the session goes on.
    let answers =
        me.run("SELECT s FROM t WHERE length(s) = 25165824; SELECT s FROM t; INSERT INTO t VALUES ('')").unwrap();
    assert_eq!(Vec::from_iter(answers.iter().map(|done| done.tag.as_str())), ["SELECT 1", "SELECT 1", "INSERT 0 1"]);
}

/// So the rows of a larger table can't all be written again at once. What doesn't need that goes on.
#[test]
fn a_table_that_is_too_large_keeps_its_columns() {
    let mut me = Database::memory().connect();
    me.run("CREATE TABLE t (id serial, s text)").unwrap();
    for _ in 0..3 {
        me.run("INSERT INTO t (s) SELECT repeat('x', 25165824)").unwrap();
    }
    for sql in [
        "ALTER TABLE t ADD COLUMN n int",
        "ALTER TABLE t DROP COLUMN id",
        "ALTER TABLE t ALTER s TYPE text USING s || 'y'",
        "BEGIN; ALTER TABLE t ADD PRIMARY KEY (id)",
        "BEGIN; CREATE INDEX ON t (id)",
    ] {
        let error = me.run(sql).err().unwrap_or_else(|| panic!("{sql} ran"));
        let told = "This writes all rows of \"t\" again.";
        assert_eq!((error.code, error.detail.as_deref()), ("54000", Some(told)), "{sql}: {error}");
        me.run("ROLLBACK; SELECT id, s FROM t WHERE length(s) > 9").unwrap();
    }
    me.run("ALTER TABLE t ADD PRIMARY KEY (id), ADD CHECK (length(s) > 9), ALTER s SET NOT NULL").unwrap();
    me.run("ALTER TABLE t RENAME s TO long; ALTER TABLE t ALTER id TYPE bigint").unwrap();
    me.run("CREATE INDEX i ON t (id)").unwrap();
    assert_eq!(me.run("BEGIN; DROP INDEX i").err().unwrap().code, "54000");
    me.run("ROLLBACK").unwrap();
    me.run("DROP INDEX i").unwrap();
    assert_eq!(me.run("INSERT INTO t (long) VALUES ('')").err().unwrap().code, "23514");
    assert_eq!(me.run("SELECT id FROM t WHERE length(long) = 25165824").unwrap()[0].tag, "SELECT 3");
}

#[test]
fn a_query_that_makes_too_many_rows_is_refused() {
    let mut me = Database::memory().connect();
    for from in ["generate_series(1, 10000001)", "generate_series(1, 4000) AS a, generate_series(1, 4000) AS b"] {
        let error = me.run(&format!("SELECT count(*) FROM {from}")).err().unwrap();
        assert_eq!(error.code, "54000", "{from}: {error}");
    }
}

/// It isn't only the number of rows that counts, but also how long they are.
#[test]
fn a_query_whose_rows_are_too_large_is_refused() {
    let mut me = Database::memory().connect();
    let columns: Vec<String> = (0..500).map(|at| format!("c{at} int")).collect();
    me.run(&format!("CREATE TABLE wide ({})", columns.join(", "))).unwrap();
    me.run("INSERT INTO wide DEFAULT VALUES; CREATE TABLE long (t text); CREATE TABLE named (t text PRIMARY KEY)")
        .unwrap();
    me.run(&format!("INSERT INTO long VALUES ('{}')", "x".repeat(5 << 20))).unwrap();
    for sql in [
        "SELECT count(*) FROM wide, generate_series(1, 1000000)",
        "SELECT count(*) FROM generate_series(1, 1000000) AS n LEFT JOIN wide ON true",
        "SELECT count(*) FROM long, generate_series(1, 300)",
        // Nobody makes these rows, but they are all there at once.
        &format!("SELECT count(*) FROM ({}) AS x", vec!["SELECT t FROM long"; 300].join(" UNION ALL ")),
        &format!("SELECT {}", vec!["'x' IN (SELECT t FROM long)"; 300].join(", ")),
        // These rows are short, but a join keeps what they have to equal: for each on the right, for each on the left, and
        // for each question to an index.
        "SELECT count(*) FROM long FULL JOIN generate_series(1, 300) AS n ON t = repeat('x', 5000000) || n",
        "SELECT count(*) FROM generate_series(1, 300) AS n LEFT JOIN long ON t = repeat('x', 5000000) || n",
        "SELECT count(*) FROM generate_series(1, 300) AS n LEFT JOIN named ON t = repeat('x', 5000000) || n",
        // This has no end, and it keeps the rows of all rounds.
        "WITH RECURSIVE x AS (SELECT t FROM long UNION ALL SELECT t FROM x) SELECT count(*) FROM x",
    ] {
        let error = me.run(sql).err().unwrap_or_else(|| panic!("{sql} ran"));
        assert_eq!(error.to_string(), "ERROR 54000: a query can't make rows of more than 1 GiB in LemmaDB", "{sql}");
    }
    // These texts are as long together, but each is gone before the next one is made.
    me.run("SELECT count(*) FROM generate_series(1, 300) AS n JOIN long ON octet_length(t || n) = 0").unwrap();
}

/// The operand of a CASE is compared with each WHEN, and so there is a copy of it for each.
#[test]
fn a_case_with_too_many_copies_is_refused() {
    let mut me = Database::memory().connect();
    let case = |arms: usize| {
        let arms: String = (0..arms).map(|at| format!("WHEN {at} THEN {at} ")).collect();
        format!("SELECT CASE coalesce({}) {arms}END", ["1"; 150].join(", "))
    };
    assert_eq!(me.run(&case(1000)).unwrap()[0].tag, "SELECT 1");
    assert_eq!(me.run(&case(7000)).err().unwrap().to_string(), "ERROR 54001: expression is too complex");
}

/// The first three are PostgreSQL's limits, in its words.
#[test]
fn a_statement_that_is_too_wide_is_refused() {
    let mut me = Database::memory().connect();
    me.run("CREATE TABLE t (a int); INSERT INTO t VALUES (1)").unwrap();
    let many = |part: &dyn Fn(usize) -> String| (0..1665).map(part).collect::<Vec<_>>().join(", ");
    let entries = "ERROR 54011: target lists can have at most 1664 entries";
    for (sql, wanted) in [
        (format!("SELECT {} FROM t", many(&|_| "*".to_string())), entries),
        (format!("SELECT 1 FROM t GROUP BY {}", many(&|at| format!("a + {at}"))), entries),
        (format!("SELECT 1 FROM t ORDER BY {}", many(&|at| format!("a + {at}"))), entries),
        (
            format!("SELECT 1 FROM {}", many(&|at| format!("t AS t{at}"))),
            "ERROR 0A000: a query of more than 1664 tables is not supported by LemmaDB yet",
        ),
        (
            format!("SELECT concat({}) FROM t", many(&|at| format!("sum(a + {at})"))),
            "ERROR 0A000: a query with more than 1664 aggregates is not supported by LemmaDB yet",
        ),
        (
            format!("CREATE TABLE u (a int, {})", many(&|at| format!("CHECK (a <> {at})"))),
            "ERROR 0A000: a table with more than 1600 keys and checks is not supported by LemmaDB yet",
        ),
    ] {
        assert_eq!(me.run(&sql).err().unwrap().to_string(), wanted, "{}", &sql[..60]);
    }
}
