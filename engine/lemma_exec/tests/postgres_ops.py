#!/usr/bin/env python3
"""Compare the query operators with PostgreSQL 18 on random queries.

usage: postgres_ops.py [--seed N] [--rounds N]

It starts a throwaway cluster on a unix socket in a temporary folder, and
always stops and deletes it. PG_BIN names the folder of another PostgreSQL.
"""
import argparse
import os
import random
import shutil
import signal
import subprocess
import sys
import tempfile
from collections import Counter
from pathlib import Path

ENGINE = Path(__file__).resolve().parent.parent.parent
PG = Path(os.environ.get("PG_BIN", "/opt/homebrew/opt/postgresql@18/bin"))
COLUMNS = ["id", "a", "b", "c", "d"]
TYPES = ["bigint", "bigint", 'text COLLATE "C"', "boolean", "bigint"]
OPERATORS = ["=", "<>", "<", "<=", ">", ">="]
LEAST, MOST = -(2**63), 2**63 - 1


# On macOS the server refuses to start without a valid locale in LC_ALL.
SETTINGS = {**os.environ, "LC_ALL": "C", "PGCLIENTENCODING": "UTF8"}


def run(*command, **more):
    command = [str(word) for word in command]
    return subprocess.run(command, check=True, capture_output=True, encoding="utf-8", env=SETTINGS, **more)


def build(folder):
    """The operators as a program, from the same statements that host.sh tests."""
    run(sys.executable, "-I", ENGINE / "tools/strip.py", folder / "src", ENGINE / "lemma_row", ENGINE / "lemma_exec")
    flags = ["--edition", "2024", "-C", "opt-level=2", "-C", "overflow-checks=on", "-C", "debug-assertions=on",
             "-A", "warnings", "-L", folder]
    row = ["--extern", f"lemma_row={folder}/liblemma_row.rlib"]
    run("rustc", *flags, "--crate-type", "rlib", "--crate-name", "lemma_row", "-o", folder / "liblemma_row.rlib",
        folder / "src/lemma_row/lib.rs")
    run("rustc", *flags, *row, "--crate-type", "rlib", "--crate-name", "lemma_exec", "-o", folder / "liblemma_exec.rlib",
        folder / "src/lemma_exec/lib.rs")
    run("rustc", *flags, *row, "--extern", f"lemma_exec={folder}/liblemma_exec.rlib", "-o", folder / "ops",
        ENGINE / "lemma_exec/tests/ops.rs")
    return folder / "ops"


def word(value):
    if value is None:
        return "n"
    if isinstance(value, bool):
        return f"b{int(value)}"
    if isinstance(value, int):
        return f"i{value}"
    return "t" + value.encode().hex()


def literal(value, kind):
    if value is None:
        return f"NULL::{kind}"
    if isinstance(value, bool):
        return str(value).lower()
    if isinstance(value, int):
        return f"('{value}'::bigint)"
    return "'" + value.replace("'", "''") + "'"


class Queries:
    def __init__(self, seed):
        self.random = random.Random(seed)
        self.tables = {}
        self.sql = []
        self.ours = []
        self.kinds = []

    def value(self, column, nulls=0.25):
        r = self.random
        if r.random() < nulls:
            return None
        if column == 1:
            return r.randint(-3, 3)
        if column == 2:
            return r.choice(["", "a", "A", "ab", "b", "é", "Z z", "it's", "~", "ａ"])
        if column == 3:
            return r.random() < 0.5
        return r.choice([LEAST, LEAST + 1, -1, 0, 1, MOST - 1, MOST, r.randint(LEAST, MOST)])

    def add_table(self, size):
        name = f"t{len(self.tables)}"
        nulls = self.random.choice([0, 0.2, 0.6, 1])
        rows = [[n] + [self.value(c, nulls) for c in (1, 2, 3, 4)] for n in range(size)]
        self.tables[name] = rows
        columns = ", ".join(f"{c} {t}" for c, t in zip(COLUMNS, TYPES))
        self.sql.append(f"CREATE TABLE {name} ({columns});")
        for row in rows:
            cells = ", ".join(literal(v, t) for v, t in zip(row, TYPES))
            self.sql.append(f"INSERT INTO {name} VALUES ({cells});")
        self.ours.append(f"table {name} -")
        self.ours += ["row " + " ".join(map(word, row)) for row in rows]

    def predicate(self, depth):
        r = self.random
        if depth == 0 or r.random() < 0.25:
            column = r.randint(1, 4)
            if r.random() < 0.15:
                return f"({COLUMNS[column]} IS NULL)", f"isnull {column}"
            op, value = r.randrange(6), self.value(column, 0.1)
            return (f"({COLUMNS[column]} {OPERATORS[op]} {literal(value, TYPES[column])})",
                    f"cmp {column} {op} {word(value)}")
        p, q = self.predicate(depth - 1), self.predicate(depth - 1)
        way = r.randrange(3)
        if way == 2:
            return f"(NOT {p[0]})", f"not {p[1]}"
        return f"({p[0]} {['AND', 'OR'][way]} {q[0]})", f"{['and', 'or'][way]} {p[1]} {q[1]}"

    def ask(self, kind, sql, ours):
        self.kinds.append((kind, sql))
        self.sql += [sql + ";", r"\echo ."]
        self.ours.append(ours)

    def add_query(self):
        r = self.random
        name, other = r.choice(list(self.tables)), r.choice(list(self.tables))
        shown = "||'|'||".join(f"shown({c})" for c in COLUMNS)
        column = r.randint(1, 4)
        c = COLUMNS[column]
        kind = r.choice(["where", "order", "top", "join", "agg"])
        if kind == "where":
            sql, ours = self.predicate(r.randint(0, 4))
            self.ask(kind, f"SELECT {shown} FROM {name} WHERE {sql} ORDER BY id", f"where {name} {ours}")
        elif kind in ("order", "top"):
            way = r.choice(["asc", "desc"])
            size = len(self.tables[name])
            k = r.choice([0, 1, 2, 10, r.randint(0, size + 2)])
            limit = f" LIMIT {k}" if kind == "top" else ""
            # The default place of NULLs, and `id` for the order in which the rows came.
            self.ask(kind, f"SELECT {shown} FROM {name} ORDER BY {c} {way}, id{limit}",
                     f"{kind} {name} {column} {way}" + (f" {k}" if kind == "top" else ""))
        elif kind == "join":
            d = r.choice([i for i in range(5) if TYPES[i] == TYPES[column]])
            both = "||'|'||".join(f"shown({t}.{c})" for t in "lr" for c in COLUMNS)
            self.ask(kind, f"SELECT {both} FROM {name} l JOIN {other} r ON l.{c} = r.{COLUMNS[d]} ORDER BY l.id, r.id",
                     f"join {name} {other} {column} {d}")
        else:
            ends = f"min({c}), max({c})" if column != 3 else "bool_and(c), bool_or(c)"
            total = f"sum({c})" if column in (1, 4) else "NULL::numeric"
            low, high = [f"shown({end})" for end in ends.split(", ")]
            self.ask(kind, f"SELECT shown(count({c}))||'|'||CASE WHEN {total} NOT BETWEEN {LEAST} AND {MOST} THEN 'over' "
                     f"ELSE coalesce('i'||{total}, 'n') END||'|'||{low}||'|'||{high} FROM {name}", f"agg {name} {column}")


SETUP = r"""
\set ON_ERROR_STOP on
SET client_min_messages = warning;
CREATE FUNCTION shown(bigint) RETURNS text LANGUAGE sql AS $$ SELECT coalesce('i'||$1, 'n') $$;
CREATE FUNCTION shown(boolean) RETURNS text LANGUAGE sql AS $$ SELECT coalesce('b'||$1::int, 'n') $$;
CREATE FUNCTION shown(text) RETURNS text LANGUAGE sql AS $$ SELECT coalesce('t'||encode(convert_to($1, 'UTF8'), 'hex'), 'n') $$;
BEGIN;
"""


def ask_postgres(folder, text):
    data = folder / "data"
    run(PG / "initdb", "-D", data, "-U", "postgres", "-A", "trust", "-E", "UTF8", "--no-locale", "--no-sync", "--wal-segsize=1")
    options = f"-c listen_addresses='' -c unix_socket_directories='{folder}' -c fsync=off -c shared_buffers=16MB"
    try:
        run(PG / "pg_ctl", "-D", data, "-l", folder / "log", "-o", options, "-w", "start", stdin=subprocess.DEVNULL)
        version = run(PG / "psql", "-h", folder, "-U", "postgres", "-d", "postgres", "-XAtc", "SHOW server_version").stdout.strip()
        answer = run(PG / "psql", "-h", folder, "-U", "postgres", "-d", "postgres", "-XqAt", input=text).stdout
        return version, answer
    finally:
        if (data / "postmaster.pid").exists():
            subprocess.run([str(PG / "pg_ctl"), "-D", str(data), "-m", "fast", "-w", "stop"], check=False, capture_output=True)


def answers(output):
    """Each query's rows, which a line with a dot ends."""
    found, rows = [], []
    for line in output.splitlines():
        if line == ".":
            found.append(rows)
            rows = []
        else:
            rows.append(line)
    return found


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--rounds", type=int, default=600)
    wanted = parser.parse_args()
    for stop in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(stop, lambda *_: sys.exit(1))
    folder = Path(tempfile.mkdtemp(prefix="lemma-ops."))
    try:
        program = build(folder)
        queries = Queries(wanted.seed)
        for size in (0, 1, 3, 8, 9, 20, 40, 90, 150):
            queries.add_table(size)
        for _ in range(wanted.rounds):
            queries.add_query()
        ours = run(program, input="\n".join(queries.ours) + "\n").stdout
        version, theirs = ask_postgres(folder, SETUP + "\n".join(queries.sql) + "\n")
    except subprocess.CalledProcessError as error:
        log = folder / "log"
        raise SystemExit(f"{error}\n{error.stderr[-2000:]}\n{log.read_text()[-2000:] if log.exists() else ''}")
    finally:
        shutil.rmtree(folder, ignore_errors=True)
    ours, theirs = answers(ours), answers(theirs)
    if not len(ours) == len(theirs) == len(queries.kinds):
        raise SystemExit(f"{len(queries.kinds)} queries, {len(ours)} answers of ours, {len(theirs)} of PostgreSQL")
    wrong, rows = 0, 0
    for (kind, sql), mine, right in zip(queries.kinds, ours, theirs):
        rows += len(right)
        if mine != right:
            wrong += 1
            if wrong <= 5:
                print(f"DIFFERS ({kind}) {sql}\n  ours:       {mine[:5]}\n  PostgreSQL: {right[:5]}")
    counts = ", ".join(f"{n} {kind}" for kind, n in sorted(Counter(kind for kind, _ in queries.kinds).items()))
    print(f"PostgreSQL {version}: {len(queries.kinds)} queries ({counts}), {rows} rows, {wrong} differ")
    raise SystemExit(wrong > 0)


if __name__ == "__main__":
    main()
