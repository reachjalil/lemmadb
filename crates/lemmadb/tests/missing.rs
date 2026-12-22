//! What proofs/claims.json lists as missing is refused by its name, and never done nearly right.
//!
//! Once something here works, this test fails, and the claim has to change with it.

use lemmadb::Database;

const MISSING: &str = "
SELECT 1::numeric
SELECT 0.1
SELECT avg(a) FROM t
SELECT 1::real
CREATE TABLE n (a char(3))
CREATE TABLE n (a interval)
CREATE TABLE n (a time)
CREATE TABLE n (a json)
CREATE TABLE n (a jsonb)
CREATE TABLE n (a int[])
CREATE TYPE mood AS ENUM ('fine')
BEGIN ISOLATION LEVEL SERIALIZABLE
SAVEPOINT s
SELECT * FROM t FOR UPDATE
LOCK TABLE t
CREATE TABLE n (a int REFERENCES u (a))
CREATE TABLE n (a int, FOREIGN KEY (a) REFERENCES u (a))
ALTER TABLE t ADD COLUMN b int
TRUNCATE t
CREATE VIEW v AS SELECT 1
CREATE SCHEMA s
CREATE SEQUENCE s
CREATE FUNCTION f() RETURNS int LANGUAGE sql AS 'SELECT 1'
CREATE TRIGGER g BEFORE INSERT ON t EXECUTE FUNCTION f()
CREATE USER u
GRANT SELECT ON t TO u
CREATE INDEX ON t (lower(a))
CREATE INDEX ON t (a) WHERE a > 1
SELECT (SELECT 1)
SELECT * FROM (SELECT 1) AS s
SELECT * FROM t WHERE a IN (SELECT 1)
WITH s AS (SELECT 1) SELECT * FROM s
SELECT 1 UNION SELECT 2
SELECT * FROM t RIGHT JOIN u ON true
SELECT * FROM t FULL JOIN u ON true
SELECT row_number() OVER () FROM t
SELECT * FROM pg_catalog.pg_class
SELECT * FROM information_schema.tables
COPY t FROM STDIN
LISTEN news
";

#[test]
fn what_is_missing_is_refused_by_its_name() {
    let mut me = Database::memory().connect();
    me.run("CREATE TABLE t (a int); CREATE TABLE u (a int PRIMARY KEY)").unwrap();
    for sql in MISSING.trim().lines() {
        let Err(error) = me.run(sql) else { panic!("{sql} is taken now, so proofs/claims.json has to say so") };
        assert_eq!(error.code, "0A000", "{sql}: {error}");
        assert!(error.message.ends_with(" is not supported by LemmaDB yet"), "{sql}: {error}");
        assert!(error.at.is_some(), "{sql}: {error} doesn't say where");
    }
}
