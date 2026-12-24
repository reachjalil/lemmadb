#!/usr/bin/env python3
"""Measure LemmaDB beside PostgreSQL 18 and SQLite, each as durable as LemmaDB always is.

usage: run.py [--rounds N] [--seconds N] [--rows N] [--only DATABASE] [--machine NAME] [--out FILE]
              [--bin FOLDER] [--program PATH] [--also NAME=PATH]

The databases take turns, so that no two of them work at the same time. All results go to one file in
benchmarks/results. README.md says what each number means, and what can't be compared.

It needs Rust, a C compiler for SQLite, and PostgreSQL 18 with pgbench. --bin names the folder of
PostgreSQL's programs. Without --program it builds LemmaDB first. --also names another build of LemmaDB, whose
server does the same work in the same rounds.
"""
import argparse
import collections
import contextlib
import datetime
import json
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import machine

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent
sys.path.insert(0, str(ROOT / "tests"))
from servers import ENVIRONMENT, LemmaDB, Postgres, lemmadb_program, postgres_program  # noqa: E402

WORK = ["insert", "read", "transfer", "first-ten"]
CLIENTS = [1, 16]
REPEATS = 5
DURABLE = {"fsync": "on", "synchronous_commit": "on"}
SQLITE = {"journal_mode": "WAL", "synchronous": "FULL"}
if machine.IS_MAC:
    DURABLE["wal_sync_method"] = "fsync_writethrough"
    SQLITE["fullfsync"] = "on"
else:
    # Compiled with this, SQLite calls fdatasync as the other two do. Otherwise it calls fsync, which can take longer.
    SQLITE["HAVE_FDATASYNC"] = "1"


def tables(rows, number="serial"):
    """The statements that make the tables, with this many accounts."""
    yield "CREATE TABLE account (id integer PRIMARY KEY, owner text NOT NULL, balance integer NOT NULL)"
    yield "CREATE INDEX account_owner ON account (owner)"
    yield f"CREATE TABLE event (id {number} PRIMARY KEY, account integer NOT NULL, note text NOT NULL)"
    for first in range(1, rows + 1, 1000):
        # The owners' names are in another order than the ids.
        some = (f"({n}, '{n * 2654435761 % 2**32:08x}', 1000)" for n in range(first, min(first + 1000, rows + 1)))
        yield f"INSERT INTO account VALUES {', '.join(some)}"


# ---- How long the pieces took

def step(time):
    """Times are counted in steps of at most 1/64 of the time. The steps of the library's program are the same."""
    return 1 << max(time.bit_length() - 7, 0)


def percentile(times, share):
    """The time that this share of the pieces kept to: the middle of its step."""
    left = share * sum(times.values())
    for shortest in sorted(times):
        left -= times[shortest]
        if left <= 0:
            return shortest + (step(shortest) - 1) / 2


def summary(runs):
    """One result from the runs of all rounds."""
    times = collections.Counter()
    for run in runs:
        times.update(dict(run["times"]))
    each = {"us": 1, "ns": 1000}[runs[0]["unit"]]
    speeds = [run["per_second"] for run in runs]
    return {
        **{key: runs[0][key] for key in ("database", "through", "work", "clients")},
        "per_second": round(statistics.mean(speeds), 1), "per_second_by_round": [round(speed, 1) for speed in speeds],
        "median_us": round(percentile(times, 0.5) / each, 2), "p95_us": round(percentile(times, 0.95) / each, 2),
        "p99_us": round(percentile(times, 0.99) / each, 2), "count": sum(times.values()),
        "failures": sum(run["failures"] for run in runs), "unit": runs[0]["unit"], "times": sorted(times.items()),
    }


# ---- The databases

class Served:
    """A database with a server. pgbench works with it over the protocol, and TCP on this machine."""
    through = "server"

    def __init__(self, make, args, name=None):
        self.make, self.args = make, args
        self.server = make()
        self.name = name or self.server.name
        self.pgbench = postgres_program("pgbench", args.bin)

    def __enter__(self):
        self.server.__enter__()
        self.files = self.server.data
        self.client = self.server.connect()
        return self

    def __exit__(self, *_):
        self.server.__exit__()

    def new(self):
        """Seconds until a database that wasn't there has stored a row and read it."""
        start = time.perf_counter()
        with self.make() as server:
            client = server.connect()
            client.rows("CREATE TABLE first (id integer PRIMARY KEY)")
            client.rows("INSERT INTO first VALUES (1)")
            assert client.rows("SELECT id FROM first") == [("1",)]
            return time.perf_counter() - start

    def memory(self):
        return machine.memory(self.server.process.pid)

    def fill(self):
        for sql in tables(self.args.rows):
            self.client.rows(sql)
        self.count()

    def count(self):
        assert self.client.rows("SELECT count(*) FROM account") == [(str(self.args.rows),)]

    def kill(self):
        self.client.close()
        self.server.kill()

    def open(self):
        """Seconds until it has counted the accounts."""
        start = time.perf_counter()
        self.server.start()
        self.client = self.server.connect()
        self.count()
        return time.perf_counter() - start

    def work(self):
        """One run of each kind of work, for one client and for many."""
        self.server.start()
        client = self.server.connect()
        if isinstance(self.server, Postgres):
            client.rows("VACUUM ANALYZE")
        money = client.rows("SELECT sum(balance) FROM account")
        for clients in CLIENTS:
            for work in WORK:
                before = int(client.rows("SELECT count(*) FROM event")[0][0])
                run = self.run(work, clients)
                yield run
                stored = int(client.rows("SELECT count(*) FROM event")[0][0]) - before
                done = sum(count for _, count in run["times"]) if work == "insert" else 0
                assert stored == done, f"{self.name} has {stored} of {done} inserts"
                assert client.rows("SELECT sum(balance) FROM account") == money, "money came or went"
        client.close()
        # What comes after the last round begins with a kill.
        self.server.kill()

    def run(self, work, clients):
        with tempfile.TemporaryDirectory() as folder:
            words = [self.pgbench, "-n", "-M", "prepared", "-f", HERE / f"scripts/{work}.sql",
                     "-D", f"rows={self.args.rows}", "-c", clients, "-j", min(clients, 4), "-T", self.args.seconds,
                     "-l", "--log-prefix", f"{folder}/log",
                     "-h", "127.0.0.1", "-p", self.server.port, "-U", "postgres", "postgres"]
            done = subprocess.run([str(word) for word in words], capture_output=True, text=True, env=ENVIRONMENT)
            if done.returncode:
                sys.exit(f"pgbench failed with {self.name}:\n{done.stderr}")
            times, failures = collections.Counter(), 0
            for log in Path(folder).iterdir():
                for line in log.read_text().splitlines():
                    took = line.split()[2]
                    if took == "failed":
                        failures += 1
                        continue
                    times[int(took) // step(int(took)) * step(int(took))] += 1
        speed = float(re.search(r"^tps = ([\d.]+)", done.stdout, re.M)[1])
        return {"database": self.name, "through": self.through, "work": work, "clients": clients,
                "per_second": speed, "failures": failures, "unit": "us", "times": list(times.items())}


class Linked:
    """A database inside a small program, which benchmarks/library has."""
    through = "library"

    def __init__(self, name, program, args):
        self.name, self.program, self.args = name, program, args

    def __enter__(self):
        self.home = Path(tempfile.mkdtemp(prefix="lemmadb-"))
        self.files = self.home / "files"
        self.files.mkdir()
        self.process = self.start("/dev/null")
        return self

    def __exit__(self, *_):
        self.kill()
        shutil.rmtree(self.home, ignore_errors=True)

    def start(self, statements):
        words = [self.program, "fill", self.files / "db", statements]
        process = subprocess.Popen(words, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        if process.stdout.readline() != "filled\n":
            sys.exit(f"{self.name} could not be filled")
        return process

    def kill(self):
        self.process.kill()
        self.process.wait()

    def said(self, *words):
        return machine.said(str(self.program), *(str(word) for word in words))

    def new(self):
        with tempfile.TemporaryDirectory(prefix="lemmadb-") as folder:
            return int(self.said("new", f"{folder}/db")) / 1e9

    def memory(self):
        return machine.memory(self.process.pid)

    def fill(self):
        self.kill()
        number = "integer" if self.name == "SQLite" else "serial"
        (self.home / "statements").write_text("\n".join(tables(self.args.rows, number)))
        self.process = self.start(self.home / "statements")

    def open(self):
        took, count = self.said("open", self.files / "db").split()
        assert int(count) == self.args.rows
        return int(took) / 1e9

    def work(self):
        for line in self.said("work", self.files / "db", self.args.rows, self.args.seconds).splitlines():
            run = json.loads(line)
            if run["failures"]:
                print(f"{self.name}: {run['problem']}", file=sys.stderr)
            yield {"database": self.name, "through": self.through, **run}


# ---- The measurements

def once(database):
    """What isn't a matter of speed: the first answer, the memory, and the way back after a kill."""
    found = {"new_seconds": [database.new() for _ in range(REPEATS)], "memory_new_bytes": database.memory()}
    database.fill()
    found["memory_filled_bytes"] = database.memory()
    database.kill()
    found["open_seconds"] = open_again(database)
    return {"database": database.name, "through": database.through, **found}


def open_again(database):
    """How long a database that was killed takes to open, a few times."""
    # The files are put back each time, since the first start can leave less to do for the second.
    killed = database.files.with_name("killed")
    shutil.copytree(database.files, killed)
    times = []
    for _ in range(REPEATS):
        shutil.rmtree(database.files)
        shutil.copytree(killed, database.files)
        times.append(database.open())
        database.kill()
    shutil.rmtree(killed)
    return times


def sqlite_source():
    """The file with all of SQLite, as its package has it."""
    words = ["cargo", "metadata", "--format-version", "1", "--manifest-path", str(HERE / "library/Cargo.toml")]
    packages = {one["name"]: one for one in json.loads(machine.said(*words))["packages"]}
    return Path(packages["libsqlite3-sys"]["manifest_path"]).parent / "sqlite3/sqlite3.c"


def build_library():
    """Builds the two small programs, and gives the folder with them."""
    words = ["cargo", "build", "--release", "--quiet", "--manifest-path", str(HERE / "library/Cargo.toml")]
    flags = {"LIBSQLITE3_FLAGS": "-DHAVE_FDATASYNC=1"} if "HAVE_FDATASYNC" in SQLITE else {}
    subprocess.run(words, check=True, env={**os.environ, **flags})
    return Path(os.environ.get("CARGO_TARGET_DIR", HERE / "library/target")) / "release"


def sizes(program, library, args):
    """Bytes of the programs and lines of the sources. PostgreSQL's source doesn't come with it."""
    # Without the shell and the program in engine/, which only try the engine
    engine = [file for file in (ROOT / "engine").rglob("*.rt") if not {"lemma_shell", "lemma_restart"} & set(file.parts)]
    around = (ROOT / "crates/lemmadb/src").rglob("*.rs")
    return {
        "server_bytes": {"LemmaDB": machine.program_size(program),
                         "PostgreSQL": machine.program_size(postgres_program("postgres", args.bin))},
        "library_bytes": {"LemmaDB": machine.program_size(library / "with-lemmadb"),
                          "SQLite": machine.program_size(library / "with-sqlite")},
        "code_lines": {"LemmaDB's engine": machine.code_lines(engine), "LemmaDB around it": machine.code_lines(around),
                       "SQLite": machine.code_lines([sqlite_source()])},
    }


def versions(program, args):
    return {
        "LemmaDB": machine.said(str(program), "--version").split()[-1],
        "PostgreSQL": machine.said(str(postgres_program("postgres", args.bin)), "--version").split()[2],
        "SQLite": re.search(r'#define SQLITE_VERSION\s+"([\d.]+)"', sqlite_source().read_text())[1],
        "rustc": machine.said("rustc", "--version").split()[1],
        "python": sys.version.split()[0],
    }


def print_tables(report):
    """The results as Markdown, for the three databases or for other builds of LemmaDB."""
    print("\n| Work | Clients | Through | Database | Per second | Median | 95 % within | 99 % within |")
    print("|---|--:|---|---|--:|--:|--:|--:|")
    for one in report["speed"]:
        cells = [one["work"], str(one["clients"]), one["through"], one["database"], f"{one['per_second']:,.0f}"]
        cells += [f"{one[key]:,.1f} µs" for key in ("median_us", "p95_us", "p99_us")]
        print("|", " | ".join(cells), "|")
    print("\n| Through | Database | New | Open after a kill | And after the work | Memory when new | Memory when filled |")
    print("|---|---|--:|--:|--:|--:|--:|")
    for one in report["once"]:
        fields = ("new_seconds", "open_seconds", "open_after_work_seconds")
        times = [f"{statistics.median(one[key]) * 1000:,.1f} ms" for key in fields]
        sizes = [f"{one[key] / 2**20:,.1f} MiB" for key in ("memory_new_bytes", "memory_filled_bytes")]
        print("|", " | ".join([one["through"], one["database"], *times, *sizes]), "|")
    print()
    for what, found in report.get("sizes", {}).items():
        print(f"{what}:", ", ".join(f"{name} {size:,}" for name, size in found.items()))


def measure(databases, args):
    """Everything that is measured once, and then the rounds."""
    with contextlib.ExitStack() as opened:
        found = []
        for database in databases:
            opened.enter_context(database)
            print(f"{database.name} ({database.through})", file=sys.stderr)
            found.append(once(database))
        runs = collections.defaultdict(list)
        for number in range(args.rounds):
            for database in databases:
                print(f"round {number + 1} of {args.rounds}: {database.name} ({database.through})", file=sys.stderr)
                for run in database.work():
                    runs[run["work"], run["clients"], run["through"], run["database"]].append(run)
        for database, one in zip(databases, found):
            one["open_after_work_seconds"] = open_again(database)
    order = sorted(runs, key=lambda key: (key[2] == "library", key[1], WORK.index(key[0])))
    return found, [summary(runs[key]) for key in order]


def flush_times(length):
    """How long the disk takes alone. In some systems the temporary folder is in memory, where nothing is durable."""
    folder = tempfile.gettempdir()
    times = machine.flush_times(folder, length)
    if statistics.median(times) < 5:
        sys.exit(f"{folder} seems to be in memory, since a flush takes no time there. Name one on a disk in TMPDIR.")
    return [round(time, 1) for time in times]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--seconds", type=int, default=3, help="for each kind of work in each round")
    parser.add_argument("--rows", type=int, default=100_000)
    parser.add_argument("--only", action="append", choices=["LemmaDB", "PostgreSQL", "SQLite"])
    parser.add_argument("--machine", default=f"{sys.platform}-{os.uname().machine}", help="a name for the file")
    parser.add_argument("--out", type=Path)
    parser.add_argument("--program", help="the lemmadb program, which is built if this is left out")
    parser.add_argument("--also", action="append", default=[], metavar="NAME=PATH", help="another build of lemmadb")
    parser.add_argument("--bin", help="the folder of PostgreSQL's programs")
    args = parser.parse_args()
    now = lambda: datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds")
    # Before anything is built, since that isn't other work.
    before = os.getloadavg()
    program, library = lemmadb_program(args.program), build_library()
    databases = [
        Served(lambda: LemmaDB(program), args), Served(lambda: Postgres(args.bin, quick=False, **DURABLE), args),
        Linked("LemmaDB", library / "with-lemmadb", args), Linked("SQLite", library / "with-sqlite", args),
    ]
    databases = [one for one in databases if not args.only or one.name in args.only]
    builds = dict(also.split("=", 1) for also in args.also)
    databases += [Served(lambda path=Path(path).resolve(): LemmaDB(path), args, name) for name, path in builds.items()]
    if before[0] > os.cpu_count() / 4:
        print("This machine is busy with other work, so these results are only a rehearsal.", file=sys.stderr)
    report = {
        "about": "LemmaDB beside PostgreSQL 18 and SQLite. benchmarks/README.md says what each number means.",
        "started": now(),
        "commit": machine.said("git", "rev-parse", "HEAD", cwd=ROOT),
        "has_changes": bool(machine.said("git", "status", "--porcelain", cwd=ROOT)),
        "arguments": {"rounds": args.rounds, "seconds": args.seconds, "rows": args.rows},
        "machine": machine.describe(args.machine),
        "versions": versions(program, args),
        "settings": {"LemmaDB": "it has none", "PostgreSQL": {**DURABLE, "the rest": "as initdb leaves it"},
                     "SQLite": {**SQLITE, "the rest": "as Rust's package rusqlite builds it"}},
        "flush_us": flush_times(length=0),
        "flush_within_us": flush_times(length=1 << 20),
    }
    for what, found in zip(("once", "speed"), measure(databases, args)):
        report[what] = [one for one in found if one["database"] not in builds]
        if builds:
            report.setdefault("other_builds", {})[what] = [one for one in found if one["database"] in builds]
    report["sizes"] = sizes(program, library, args)
    if builds:
        report["other_builds"]["sizes"] = {"server_bytes": {name: machine.program_size(path) for name, path in builds.items()}}
    report["ended"] = now()
    report["load"] = {"before": before, "after": os.getloadavg()}
    out = args.out or HERE / "results" / f"{report['started'][:10]}-{args.machine}.json"
    out.parent.mkdir(exist_ok=True)
    out.write_text(json.dumps(report) + "\n")
    print_tables(report)
    if builds:
        print_tables(report["other_builds"])
    print(f"\nwrote {out}")


if __name__ == "__main__":
    main()
