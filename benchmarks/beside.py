#!/usr/bin/env python3
"""Measure small commits beside reads, for LemmaDB and PostgreSQL 18.

usage: beside.py [--rounds N] [--seconds N] [--rows N] [--bin FOLDER] [--program [NAME=]PATH]...

A write changes one account. A long read goes through all of them, and one by key takes one. For each load this prints
how many of both the clients did in a second, and how many milliseconds one took: half of them at most the first time,
95 of 100 the second one, and all the third. Several programs of LemmaDB can take turns, for a comparison before and
after a change.
"""
import argparse
import re
import subprocess
import tempfile
from pathlib import Path

from run import DURABLE, ENVIRONMENT, HERE, LemmaDB, Postgres, Served, lemmadb_program

WRITE = """\\set id random(1, :rows)
UPDATE account SET balance = balance + 1 WHERE id = :id;
"""
LONG = "SELECT balance, count(*) FROM account GROUP BY balance ORDER BY balance LIMIT 10;\n"
READS = {"long": LONG, "by key": (HERE / "scripts/read.sql").read_text()}
# How many clients write, and how many read what
LOADS = [(1, 0, "long"), (0, 1, "long"), (1, 1, "long"), (16, 1, "long"), (1, 4, "long"),
         (16, 0, "by key"), (0, 16, "by key"), (1, 16, "by key"), (16, 16, "by key")]


def begin(served, name, script, clients, folder, args):
    """Starts clients that all do the same without a pause."""
    (folder / name).write_text(script)
    # There are so many reads by key that a list of all would keep the disk busy.
    some = ["--sampling-rate", "0.02"] if script == READS["by key"] else []
    words = [served.pgbench, "-n", "-M", "prepared", "-f", folder / name, "-D", f"rows={args.rows}", "-c", clients,
             "-j", min(clients, 4), "-T", args.seconds, "-l", *some, "--log-prefix", folder / f"{name}-log",
             "-h", "127.0.0.1", "-p", served.server.port, "-U", "postgres", "postgres"]
    return subprocess.Popen([str(word) for word in words], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
                            env=ENVIRONMENT)


def load(served, writers, readers, what, args):
    """For the writes and for the reads: how many there were in a second, and how many milliseconds some of them took"""
    with tempfile.TemporaryDirectory() as name:
        folder, found = Path(name), []
        kinds = [("write", WRITE, writers), ("read", READS[what], readers)]
        runs = [(kind, begin(served, kind, script, count, folder, args)) for kind, script, count in kinds if count]
        for kind, run in runs:
            said, _ = run.communicate()
            assert run.returncode == 0, said
            times = [int(line.split()[2]) / 1000 for log in folder.glob(f"{kind}-log*") for line in log.open()]
            found.append((kind, float(re.search(r"^tps = ([\d.]+)", said, re.M)[1]), times))
        return found


def told(runs):
    """What there is to say about these runs of one kind"""
    if not runs:
        return " " * 41
    times = sorted(time for _, some in runs for time in some)
    at = [times[(len(times) - 1) * part // 100] for part in (50, 95, 100)]
    return f"{sum(speed for speed, _ in runs) / len(runs):9.0f}/s" + "".join(f"{time:10.2f}" for time in at)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--seconds", type=int, default=5, help="for each load in each round")
    parser.add_argument("--rows", type=int, default=100_000)
    parser.add_argument("--bin", help="the folder of PostgreSQL's programs")
    parser.add_argument("--program", action="append", default=[], help="a lemmadb program. Without one it is built")
    args = parser.parse_args()
    programs = [word.rpartition("=")[::2] for word in args.program] or [("", lemmadb_program())]
    makes = {name or "LemmaDB": lambda path=path: LemmaDB(Path(path).resolve()) for name, path in programs}
    makes["PostgreSQL"] = lambda: Postgres(args.bin, quick=False, **DURABLE)
    found, names = {}, list(makes)
    for number in range(args.rounds):
        first = number % len(names)
        for name in names[first:] + names[:first]:
            with Served(makes[name], args) as served:
                served.fill()
                for work in LOADS:
                    for kind, *run in load(served, *work, args):
                        found.setdefault((work, name, kind), []).append(run)
    titles = "".join(f"{kind:>11}{'half':>10}{'95%':>10}{'all':>10}" for kind in ("writes", "reads"))
    print(f"{'':24}{titles}")
    for work in LOADS:
        print(f"{work[0]} write, {work[1]} read {work[2]}")
        for name in names:
            print(f"  {name:22}" + "".join(told(found.get((work, name, kind))) for kind in ("write", "read")))


if __name__ == "__main__":
    main()
