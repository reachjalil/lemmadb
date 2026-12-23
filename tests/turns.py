#!/usr/bin/env python3
"""Open one database from two sides in turn, and see that each side finds all that the other one has confirmed.

usage: turns.py COMMAND COMMAND, where both open the same new folder, such as on a Mac and in a container on it:

    python3 tests/turns.py "target/release/lemmadb $HOME/turns" \\
        "docker run --rm --user 0 --volume $HOME/turns:/data lemmadb-server /data"

For a second after one side has written, the other one can see the file in part as it was before. `./check` and GitHub
don't run this, since it needs two systems that share a folder.
"""
import random
import re
import shlex
import subprocess
import sys

WORK = ["INSERT INTO t VALUES (1)", "INSERT INTO t SELECT 1 FROM generate_series(1, 3000)",
        "VACUUM; INSERT INTO t VALUES (1)", "INSERT INTO t VALUES (1); VACUUM"]


def main():
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    chance, rows = random.Random(1), 0
    for turn in range(100):
        side = shlex.split(sys.argv[1 + turn % 2])
        sql = "SELECT count(*) FROM t; " + chance.choice(WORK) if turn else "CREATE TABLE t (n int)"
        done = subprocess.run([*side, "-c", sql], capture_output=True, text=True)
        found = re.search(r"^ +(\d+)$", done.stdout, re.M)
        if done.returncode or turn and (done.stderr or int(found[1]) != rows):
            sys.exit(f"{done.stdout}{done.stderr}\nThat was turn {turn + 1}, `{sql}`, after {rows} confirmed rows.")
        rows += sum(int(count) for count in re.findall(r"^INSERT 0 (\d+)$", done.stdout, re.M))
    print(f"In 100 turns each side found all that was confirmed, which was {rows} rows in the end.")


if __name__ == "__main__":
    main()
