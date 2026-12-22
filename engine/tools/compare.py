#!/usr/bin/env python3
"""Give two shells the same random commands, compare every answer, and time bulk work.

usage: compare.py FIRST SECOND [--commands N] [--rows N] [--seed N]

FIRST is the shell that Rattle compiled and SECOND the same statements from rustc
(engine/tools/shell.sh). The times say how the two compilers' code compares on one machine.
Run it with nothing else busy, and quote the machine with the numbers.
"""
import argparse
import random
import statistics
import subprocess
import sys
import time

VALUES = ["n", "f", "t", "i0", "i1", "i-1", "i9223372036854775807", "i-9223372036854775808", "x", "x61", "x6162", "x00ff"]


def commands(count, seed):
    """Plausible commands. Ids rise by one for each `begin`, so no answer is needed to go on."""
    pick = random.Random(seed)
    lines = ["table 2", "table 1", "index 0 p 0", "index 1 u 0"]
    following, open_ids, widths = 1, [], [2, 1]
    for _ in range(count):
        if len(open_ids) < 4 and pick.random() < 0.3 or not open_ids:
            lines.append(f"begin {pick.choice(['rr', 'rc'])}")
            open_ids.append(following)
            following += 1
            continue
        xid, table = pick.choice(open_ids), pick.randrange(2)
        row = " ".join(pick.choice(VALUES) for _ in range(widths[table]))
        kind = pick.choices(["insert", "update", "delete", "scan", "find", "query", "commit", "abort", "vacuum", "crash"],
                            [30, 20, 8, 8, 8, 12, 12, 4, 2, 1])[0]
        if kind == "insert":
            lines.append(f"insert {xid} {table} {row}")
        elif kind == "update":
            lines.append(f"update {xid} {table} {pick.randrange(1, 40)} {row}")
        elif kind == "delete":
            lines.append(f"delete {xid} {table} {pick.randrange(1, 40)}")
        elif kind == "scan":
            lines.append(f"scan {xid} {table}")
        elif kind == "find":
            lines.append(f"find {xid} {table} 0 {pick.choice(VALUES)}")
        elif kind == "query":
            one, other = (f"cmp {pick.randrange(widths[table])} {pick.randrange(7)} {pick.choice(VALUES)}" for _ in "12")
            rule = pick.choice([one, f"and {one} {other}", f"or {one} {other}", f"not {one}", "isnull 0"])
            order = f"{pick.randrange(widths[table])} {pick.choice(['asc', 'desc'])} {pick.choice([1, 3, 50])}"
            lines.append(f"{pick.choice(['query', 'query', 'explain'])} {xid} {table} {order} {rule}")
        elif kind in ("commit", "abort"):
            lines.append(f"{kind} {xid}")
            open_ids.remove(xid)
        elif kind == "vacuum":
            lines.append("vacuum")
        else:
            # Only id 1 is in use after a crash, for all that was committed before.
            lines.append("crash")
            following, open_ids = 2, []
    return lines


def answers(shell, lines):
    done = subprocess.run([shell], input="\n".join(lines) + "\n", text=True, stdout=subprocess.PIPE, check=True)
    return done.stdout.splitlines()


def bulk(shell, rows):
    """Nanoseconds for each row, or for each query, measured from outside."""
    process = subprocess.Popen([shell], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1)
    times = {}

    def ask(line, name=None, expect=None, again=1, each=rows):
        start = time.perf_counter()
        for _ in range(again):
            process.stdin.write(line + "\n")
            process.stdin.flush()
            answer = process.stdout.readline().strip()
        if name:
            times[name] = (time.perf_counter() - start) / again / each * 1e9
        if expect and not answer.startswith(expect):
            raise SystemExit(f"{shell}: {line} gave {answer!r}, not {expect!r}")

    ask("table 1")
    ask("index 0 p 0")
    ask("begin rr")
    ask(f"fill 1 0 {rows}", "insert with one index, each row", f"filled {rows}")
    ask("commit 1", "commit in one frame, each row", "done")
    ask("begin rr")
    ask(f"probe 2 0 0 {rows}", "index lookup, each", "found ")
    # The index gives the ascending order. The descending one has to read and sort the whole table.
    ask("query 2 0 0 asc 10 cmp 0 5 i5", "ORDER BY LIMIT 10, early stop, each", "rows ", 100, 1)
    ask("query 2 0 0 desc 10 cmp 0 5 i5", "ORDER BY LIMIT 10, whole table, each", "rows ", 5, 1)
    ask("crash", "recovery, each row", "recovered ")
    process.stdin.close()
    process.wait()
    return times


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("first")
    parser.add_argument("second")
    parser.add_argument("--commands", type=int, default=20000)
    parser.add_argument("--rows", type=int, default=20000)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--repeat", type=int, default=5)
    options = parser.parse_args()
    lines = commands(options.commands, options.seed)
    first, second = answers(options.first, lines), answers(options.second, lines)
    if len(first) != len(lines):
        raise SystemExit(f"{options.first} answered {len(first)} of {len(lines)} commands")
    for i, (a, b) in enumerate(zip(first, second)):
        if a != b:
            raise SystemExit(f"command {i} `{lines[i]}`: {a!r} against {b!r}")
    kinds = {}
    for answer in first:
        kinds[answer.split(" ")[0]] = kinds.get(answer.split(" ")[0], 0) + 1
    print(f"{len(lines)} answers are the same:", ", ".join(f"{n} {kind}" for kind, n in sorted(kinds.items())))
    runs = [[bulk(shell, options.rows) for _ in range(options.repeat)] for shell in (options.first, options.second)]
    print(f"{'median ns with ' + str(options.rows) + ' rows':42} {'first':>10} {'second':>10} {'ratio':>6}")
    for name in runs[0][0]:
        a, b = (statistics.median(run[name] for run in shell) for shell in runs)
        print(f"{name:42} {a:10.0f} {b:10.0f} {a / b:6.2f}")


if __name__ == "__main__":
    main()
