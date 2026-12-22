#!/usr/bin/env python3
"""Run one random workload in the engine and in PostgreSQL, and compare every answer.

usage: postgres.py SHELL [--steps N] [--rounds N] [--seed N] [--bin DIR]

DIR, or else PG_BIN, is the folder of PostgreSQL's programs.

SHELL is the built `shell` program, from Rattle or from engine/tools/shell.sh. Several
sessions insert, update, delete, read, commit and roll back at once. Each round
has two crashes: PostgreSQL is stopped with `immediate`, and the engine keeps
only its log. Both then have to give the same rows. After the first crash the
work goes on with the same tables and indexes, for a third of the steps.

PostgreSQL waits for a lock, and the engine says who is in the way. So each write
runs under a short lock_timeout inside a savepoint, and a timeout means "blocked".
"""
import argparse
import collections
import os
import random
import shutil
import subprocess
import tempfile
from pathlib import Path

END = "~~end~~"
os.environ["LC_ALL"] = "C"  # Without a locale, PostgreSQL refuses to start on a Mac.
TYPES = {"i": "bigint", "x": 'text COLLATE "C"', "t": "boolean"}


class Engine:
    def __init__(self, shell):
        self.process = subprocess.Popen([shell], stdin=subprocess.PIPE, stdout=subprocess.PIPE, encoding="utf-8")

    def ask(self, *words):
        self.process.stdin.write(" ".join(map(str, words)) + "\n")
        self.process.stdin.flush()
        line = self.process.stdout.readline()
        if not line:
            raise SystemExit(f"the engine died at {words}, status {self.process.wait()}")
        return line.strip()


class Session:
    """One psql, so one connection and one transaction."""

    def __init__(self, binaries, folder):
        self.process = subprocess.Popen(
            [binaries / "psql", "-XqAt", "-h", folder, "-d", "postgres", "-U", "postgres",
             "-v", "VERBOSITY=sqlstate", "-F", ","],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, encoding="utf-8")
        self.ask("SET client_min_messages = error; SET lock_timeout = '25ms'; SET TIME ZONE 'UTC'")

    def ask(self, sql):
        self.process.stdin.write(f"{sql};\n\\echo {END}\n")
        self.process.stdin.flush()
        lines = []
        while True:
            line = self.process.stdout.readline()
            if not line:
                raise SystemExit(f"psql ended at: {sql}")
            line = line.rstrip("\n")
            if line == END:
                break
            lines.append(line)
        errors = [line.split()[-1] for line in lines if line.startswith("ERROR:")]
        return (errors[0], []) if errors else (None, lines)

    def close(self):
        self.process.stdin.close()
        self.process.wait()


def literal(value):
    kind, rest = value[0], value[1:]
    if kind == "n":
        return "NULL"
    if kind == "i":
        return f"'{rest}'::bigint"
    if kind == "x":
        return f"convert_from('\\x{rest}', 'UTF8')"
    return "true" if kind == "t" else "false"


def shown(kind, column):
    """PostgreSQL's value in the engine's notation."""
    form = {"i": f"'i' || {column}", "x": f"'x' || encode(convert_to({column}, 'UTF8'), 'hex')",
            "t": f"CASE {column} WHEN true THEN 't' WHEN false THEN 'f' END"}[kind]
    return f"coalesce({form}, 'n')"


class Round:
    def __init__(self, args, seed, folder):
        self.args, self.rng, self.folder = args, random.Random(seed), folder
        self.counts = args.counts
        self.engine = Engine(args.shell)
        self.admin = Session(args.bin, folder)
        self.tables = []
        self.xids = {}
        self.failed = set()
        for t in range(2):
            kinds = [self.rng.choice("ixt" if c else "ix") for c in range(self.rng.randint(1, 3))]
            self.tables.append({"kinds": kinds, "indexes": [], "last": 0})
            self.expect("create table", self.engine.ask("table", len(kinds)), f"table {t}")
            columns = ", ".join(f"c{i} {TYPES[kind]}" for i, kind in enumerate(kinds))
            self.admin.ask(f"DROP TABLE IF EXISTS t{t}")
            self.must(self.admin, f"CREATE TABLE t{t} (rid bigint, {columns}) WITH (autovacuum_enabled = off)")

    def must(self, session, sql):
        error, rows = session.ask(sql)
        if error:
            raise SystemExit(f"PostgreSQL refused {sql}: {error}")
        return rows

    def expect(self, what, engine, postgres):
        self.counts[what + ": " + " ".join(w for w in engine.split()[:1])] += 1
        if engine != postgres:
            raise SystemExit(f"DIFFERENT {what}\n  engine:     {engine}\n  PostgreSQL: {postgres}")

    def value(self, kind):
        if self.rng.random() < 0.12:
            return "n"
        if kind == "i":
            return "i" + str(self.rng.choice([0, 1, 2, 3, -1, -2, 2**63 - 1, -2**63]))
        if kind == "x":
            return "x" + self.rng.choice(["", "a", "ab", "b", "a ", "\u00e9", "A"]).encode().hex()
        return self.rng.choice("tf")

    def rows(self, session, table, where=""):
        kinds = self.tables[table]["kinds"]
        columns = " || ',' || ".join(shown(kind, f"c{i}") for i, kind in enumerate(kinds))
        rows = self.must(session, f"SELECT rid || ',' || {columns} FROM t{table} {where} ORDER BY rid")
        return " ".join(["rows"] + rows)

    def condition(self, kinds, depth):
        """One condition, as the shell's words and as SQL."""
        kind = self.rng.random()
        c = self.rng.randrange(len(kinds))
        if depth == 0 or kind < 0.45:
            if self.rng.random() < 0.15:
                return ["isnull", c], f"c{c} IS NULL"
            op = self.rng.choice([0, 0, 0, 1, 2, 3, 4, 5])
            value = self.value(kinds[c])
            return ["cmp", c, op, value], f"c{c} {['=', '<>', '<', '<=', '>', '>='][op]} {literal(value)}"
        left, right = self.condition(kinds, depth - 1), self.condition(kinds, depth - 1)
        if kind < 0.8:
            return ["and", *left[0], *right[0]], f"({left[1]} AND {right[1]})"
        if kind < 0.92:
            return ["or", *left[0], *right[0]], f"({left[1]} OR {right[1]})"
        return ["not", *left[0]], f"(NOT {left[1]})"

    def query(self, xid, session, table):
        kinds = self.tables[table]["kinds"]
        words, where = self.condition(kinds, 2)
        c, desc, limit = self.rng.randrange(len(kinds)), self.rng.random() < 0.5, self.rng.choice([1, 2, 5, 1000])
        ask = [xid, table, c, "desc" if desc else "asc", limit, *words]
        way = self.engine.ask("explain", *ask).split()[0]
        engine = self.engine.ask("query", *ask)
        columns = " || ',' || ".join(shown(kind, f"c{i}") for i, kind in enumerate(kinds))
        # Rows that tie have no order in SQL. The engine keeps the order of their ids.
        rows = self.must(session, f"SELECT ',' || {columns} FROM t{table} WHERE {where}"
                         f" ORDER BY c{c} {'DESC' if desc else 'ASC'}, rid LIMIT {limit}")
        self.expect(f"query by {way}", engine, " ".join(["rows"] + rows))

    def write(self, slot, what, table, words, sql):
        """`sql` has the new row's id in place of {id}."""
        xid, session = self.xids[slot]
        engine = self.engine.ask(*words)
        if xid in self.failed:
            self.expect(what + " when failed", engine, "no transaction")
            return
        row = engine.split()[1] if engine.startswith("row ") else self.tables[table]["last"] + 1
        self.must(session, f"LOCK TABLE t{table} IN ROW EXCLUSIVE MODE")
        self.must(session, "SAVEPOINT s")
        error, rows = session.ask(sql.replace("{id}", str(row)))
        if error == "55P03":
            self.must(session, "ROLLBACK TO s")
            # Only the engine can tell that a wait would never end, since nobody waits here.
            postgres = "deadlock" if engine == "deadlock" else "blocked"
            if engine == "deadlock":
                self.failed.add(xid)
                self.must(session, "ROLLBACK")
        elif error:
            postgres = {"23505": "duplicate", "40001": "conflict"}.get(error, error)
            self.failed.add(xid)
            # Without our savepoint, the error would have ended the transaction and freed its locks.
            self.must(session, "ROLLBACK")
        else:
            self.must(session, "RELEASE s")
            postgres = "missing" if not rows else f"row {rows[0]}" if what == "insert" else "done"
        self.expect(what, "blocked" if engine.startswith("blocked") else engine, postgres)
        if engine.startswith("row "):
            self.tables[table]["last"] = int(row)

    def step(self):
        rng = self.rng
        slot, table = rng.randrange(3), rng.randrange(2)
        about = self.tables[table]
        kinds = about["kinds"]
        if slot not in self.xids:
            level = rng.choice(["rr", "rc"])
            xid = int(self.engine.ask("begin", level).split()[1])
            session = Session(self.args.bin, self.folder)
            name = "REPEATABLE READ" if level == "rr" else "READ COMMITTED"
            self.must(session, f"BEGIN ISOLATION LEVEL {name}")
            self.must(session, "SELECT 1")
            self.xids[slot] = (xid, session)
            return
        xid, session = self.xids[slot]
        choice = rng.random()
        rid = rng.randint(1, min(about["last"], 5) + 1)
        row = [self.value(kind) for kind in kinds]
        if choice < 0.25:
            values = ", ".join(map(literal, row))
            self.write(slot, "insert", table, ["insert", xid, table, *row],
                       f"INSERT INTO t{table} VALUES ({{id}}, {values}) RETURNING rid")
        elif choice < 0.45:
            sets = ", ".join(f"c{i} = {literal(v)}" for i, v in enumerate(row))
            self.write(slot, "update", table, ["update", xid, table, rid, *row],
                       f"UPDATE t{table} SET {sets} WHERE rid = {rid} RETURNING rid")
        elif choice < 0.52:
            self.write(slot, "delete", table, ["delete", xid, table, rid],
                       f"DELETE FROM t{table} WHERE rid = {rid} RETURNING rid")
        elif choice < 0.78:
            if xid in self.failed:
                self.expect("read when failed", self.engine.ask("scan", xid, table), "no transaction")
                return
            self.expect("scan", self.engine.ask("scan", xid, table), self.rows(session, table))
            for i, columns in enumerate(about["indexes"]):
                key = [self.value(kinds[c]) for c in columns]
                where = " AND ".join(f"c{c} = {literal(v)}" for c, v in zip(columns, key))
                self.expect("index scan", self.engine.ask("find", xid, table, i, *key),
                            self.rows(session, table, "WHERE " + where))
            for _ in range(3):
                self.query(xid, session, table)
        elif choice < 0.93:
            keep = rng.random() < 0.8
            engine = self.engine.ask("commit" if keep else "abort", xid)
            self.must(session, "COMMIT" if keep else "ROLLBACK")
            self.expect("commit" if keep else "abort", engine,
                        "rolled back" if keep and xid in self.failed else "done")
            session.close()
            del self.xids[slot]
        elif choice < 0.945:
            self.engine.ask("vacuum")
            self.must(self.admin, f"VACUUM t{table}")
        elif len(about["indexes"]) < 2:
            columns = rng.sample(range(len(kinds)), rng.randint(1, min(2, len(kinds))))
            unique = rng.random() < 0.6
            engine = self.engine.ask("index", table, "u" if unique else "p", *columns)
            names = ", ".join(f"c{c}" for c in columns)
            error, _ = self.admin.ask(f"CREATE {'UNIQUE' if unique else ''} INDEX ON t{table} ({names})")
            postgres = {None: "done", "55P03": "blocked", "23505": "duplicate"}.get(error, error)
            self.expect("create index", "blocked" if engine.startswith("blocked") else engine, postgres)
            if engine == "done":
                about["indexes"].append(columns)

    def crash(self, restart):
        for _, session in self.xids.values():
            session.process.kill()
            session.process.wait()
        self.admin.close()
        self.xids, self.failed = {}, set()
        self.engine.ask("crash")
        restart()
        self.admin = Session(self.args.bin, self.folder)
        xid = self.engine.ask("begin", "rr").split()[1]
        for table in range(2):
            self.expect("after a crash", self.engine.ask("scan", xid, table), self.rows(self.admin, table))
        self.engine.ask("abort", xid)

    def close(self):
        self.admin.close()
        self.engine.process.stdin.close()
        self.engine.process.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("shell", type=Path)
    parser.add_argument("--steps", type=int, default=400)
    parser.add_argument("--rounds", type=int, default=6)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--bin", type=Path, default=Path(os.environ.get("PG_BIN", "/opt/homebrew/opt/postgresql@18/bin")))
    args = parser.parse_args()
    args.shell = args.shell.resolve()
    args.counts = collections.Counter()
    folder = tempfile.mkdtemp(prefix="lemma-pg.")
    data = Path(folder) / "data"

    def control(*words):
        done = subprocess.run([args.bin / "pg_ctl", "-D", data, "-w", "-l", f"{folder}/log", *words],
                              stdout=subprocess.DEVNULL)
        if done.returncode:
            raise SystemExit("PostgreSQL did not start or stop:\n" + Path(f"{folder}/log").read_text()[-1500:])

    def start():
        control("-o", f"-c listen_addresses='' -k {folder} -c fsync=off -c max_connections=20 "
                      "-c shared_buffers=16MB -c max_wal_size=64MB", "start")

    started, after_crash = False, collections.Counter()
    try:
        subprocess.run([args.bin / "initdb", "-D", data, "-U", "postgres", "-A", "trust", "-E", "UTF8",
                        "--locale=C", "--no-sync", "--wal-segsize=1"], check=True, stdout=subprocess.DEVNULL)
        start()
        started = True

        def restart():
            control("-m", "immediate", "stop")
            start()

        for number in range(args.rounds):
            round_ = Round(args, args.seed + number, folder)
            for step in range(args.steps + args.steps // 3):
                try:
                    if step == args.steps:
                        round_.crash(restart)
                        before = collections.Counter(args.counts)
                    round_.step()
                except SystemExit as error:
                    raise SystemExit(f"seed {args.seed + number} step {step}: {error}")
            for what, count in (args.counts - before).items():
                after_crash[what] += count
            round_.crash(restart)
            round_.close()
        version = subprocess.check_output([args.bin / "postgres", "--version"], text=True).strip()
        for what, count in sorted(args.counts.items()):
            print(f"{count:7} {what}")
        indexed = sum(count for what, count in after_crash.items() if "index" in what or "early" in what or "duplicate" in what)
        print(f"{sum(after_crash.values())} of them came after a crash, {indexed} of those through an index")
        print(f"{sum(args.counts.values())} answers match {version}")
    finally:
        if started:
            subprocess.run([args.bin / "pg_ctl", "-D", data, "-w", "-m", "fast", "stop"], stdout=subprocess.DEVNULL)
        shutil.rmtree(folder, ignore_errors=True)


if __name__ == "__main__":
    main()
