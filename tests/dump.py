#!/usr/bin/env python3
"""Dump a running LemmaDB and restore it into both servers."""

import argparse
import difflib
import random
import subprocess
import tempfile
from pathlib import Path

from dumps import QUESTIONS, TABLES, run
from random_statements import Writer
from servers import LemmaDB, Postgres, lemmadb_program, postgres_program

EXTRA = """
CREATE TABLE old (id int PRIMARY KEY, label text);
INSERT INTO old VALUES (7, 'seven');
CREATE TABLE child_of_old (id int PRIMARY KEY, parent int REFERENCES old(id) ON UPDATE CASCADE);
INSERT INTO child_of_old VALUES (1, 7);
CREATE VIEW earlier AS SELECT * FROM old;
CREATE VIEW later AS SELECT * FROM old;
CREATE VIEW by_key AS SELECT old.*, count(*) AS copies FROM old GROUP BY old.id;
CREATE OR REPLACE VIEW earlier AS SELECT * FROM later;
ALTER TABLE old ADD COLUMN other int;
CREATE TABLE more (other int);
INSERT INTO more VALUES (4);
CREATE VIEW names AS SELECT label FROM old, more;
ALTER TABLE more ADD COLUMN label text;
CREATE SEQUENCE pending START 301;
SELECT setval('pending', 401, false);
CREATE TABLE ids (id int GENERATED ALWAYS AS IDENTITY (START WITH 100));
INSERT INTO ids DEFAULT VALUES;
ALTER TABLE ids RENAME COLUMN id TO n;
SELECT setval('ids_id_seq', 1234);
CREATE TABLE ahead (n integer DEFAULT nextval('ids_id_seq'));
"""
ASK = """
SELECT * FROM child_of_old;
SELECT conname, confupdtype FROM pg_constraint WHERE conrelid='child_of_old'::regclass AND contype='f';
SELECT * FROM earlier;
SELECT * FROM later;
SELECT * FROM by_key;
SELECT * FROM names;
SELECT * FROM ids;
INSERT INTO ids DEFAULT VALUES RETURNING n;
SELECT nextval('pending');
INSERT INTO ahead DEFAULT VALUES RETURNING n;
SELECT indexname FROM pg_indexes WHERE schemaname = 'public' ORDER BY indexname;
"""


def dump(program, folder, ok=True):
    done = subprocess.run([program, "dump", folder], capture_output=True, text=True)
    assert done.returncode == (0 if ok else 1), (done.returncode, done.stderr)
    if ok:
        assert done.stdout.endswith("-- End of LemmaDB dump.\n"), done.stdout[-200:]
    else:
        assert not done.stdout, done.stdout[-200:]
    return done.stdout, done.stderr


def load(psql, server, sql):
    said, ok = run(psql, server, "-X", "-q", "-v", "ON_ERROR_STOP=1", sql=sql)
    if not ok:
        raise AssertionError(f"{server.name}: {said}")


def same(before, after):
    if before != after:
        raise AssertionError("".join(difflib.unified_diff(before.splitlines(True), after.splitlines(True)))[:3000])


def round_trip(program, args):
    psql, pg_dump = (postgres_program(name, args.bin) for name in ("psql", "pg_dump"))
    writer = Writer(random.Random(461))
    extra = "".join(writer.create_table().sql + ";\n" for _ in range(8))
    extra += """
    INSERT INTO t0 VALUES (1, 1.50, 3.125, '{3.0,2}');
    INSERT INTO t3 (b) VALUES ('2000-01-01');
    INSERT INTO t5 VALUES (5, '{1,2}', NULL, '12:34:56.7');
    """
    with LemmaDB(program) as source, LemmaDB(program) as copy, Postgres(args.bin) as pg:
        load(psql, source, TABLES + EXTRA + extra + 'CREATE DATABASE "Outside";')
        log = source.data / "log"
        before = log.read_bytes()
        sql, warnings = dump(program, source.data)
        assert "Outside" in warnings
        assert before == log.read_bytes()
        for target in (copy, pg):
            load(psql, target, "SET timezone = '+03'; SET DateStyle = 'ISO, DMY'; SET search_path = pg_catalog;\n" + sql)
        same(sql, dump(program, copy.data)[0])
        exported, ok = run(pg_dump, pg, "--inserts", "--no-owner", "--no-privileges")
        assert ok, exported
        with LemmaDB(program) as back:
            load(psql, back, exported)
            ask = ASK + "".join(f"SELECT * FROM t{i} ORDER BY a;\n" for i in range(8)) + QUESTIONS

            def answers(server):
                lines = run(psql, server, "-X", "-a", sql=ask)[0].splitlines(True)
                return "".join(line for line in lines if "Long ago" not in line)

            expected = answers(source)
            for target in (copy, pg, back):
                same(expected, answers(target))


def damaged(program):
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder)
        dump(program, root / "absent", False)
        assert not (root / "absent").exists()
        subprocess.run([program, root, "-c", "CREATE TABLE t (i int); INSERT INTO t VALUES (1); VACUUM;"], check=True)
        log = root / "log"
        before = log.read_bytes()
        sql = dump(program, root)[0]
        log.write_bytes(before.rstrip(b'\0')[:-1] + b'LM')
        same(sql, dump(program, root)[0])
        corrupt = bytearray(before)
        corrupt[len(before.rstrip(b'\0')) - 2] ^= 128
        for bad in [corrupt, before[:24], b'LemmaDB9' + before[8:]]:
            log.write_bytes(bad)
            dump(program, root, False)
            assert log.read_bytes() == bad


def large(program, binaries):
    with tempfile.TemporaryDirectory() as folder:
        home = Path(folder)
        original, copy = home / "a", home / "b"
        create = "CREATE TABLE payload (n int, body text);\n"
        create += "".join(f"INSERT INTO payload VALUES ({n}, repeat('x', 524288));\n" for n in range(129))
        subprocess.run([program, original], text=True, input=create, stdout=subprocess.DEVNULL, check=True)
        sql = home / "copy.sql"
        with sql.open("w+b") as out:
            subprocess.run([program, "dump", original], stdout=out, check=True)
            assert out.tell() > 64 << 20
            out.seek(0)
            subprocess.run([program, copy], stdin=out, stdout=subprocess.DEVNULL, check=True)
        query = "SELECT count(*), sum(length(body)) FROM payload"
        rows = subprocess.check_output([program, copy, "-c", query], text=True)
        assert "67633152" in rows and "129" in rows
        with Postgres(binaries) as pg:
            psql = postgres_program("psql", binaries)
            said, ok = run(psql, pg, "-X", "-q", "-v", "ON_ERROR_STOP=1", "-f", str(sql))
            assert ok, said
            assert run(psql, pg, "-X", "-At", sql=query) == ("129|67633152\n", True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--program")
    parser.add_argument("--bin")
    parser.add_argument("--large", action="store_true", help="also restore a table larger than 64 MiB")
    options = parser.parse_args()
    binary = lemmadb_program(options.program)
    damaged(binary)
    round_trip(binary, options)
    if options.large:
        large(binary, options.bin)
    print("Both databases read the dump and the second dump matches byte for byte")
