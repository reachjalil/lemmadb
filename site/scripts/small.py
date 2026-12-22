#!/usr/bin/env python3
"""How small and how quick the engine is on its own, and how many commits share a flush, for the notes on the
site. macOS or Linux with GNU time.

usage: small.py SHELL        SHELL is what `engine/tools/shell.sh SHELL --fast` built
It writes site/src/data/small.json.
"""
import json
import platform
import re
import subprocess
import sys
import time
from datetime import date
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
shell = sys.argv[1]
LIFE = "table 2\nindex 0 u 0\nbegin rr\ninsert 1 0 i1 i70\ncommit 1\ncrash\nbegin rr\nscan 2 0\n"


def timed(command, text):
    times = []
    for _ in range(300):
        start = time.perf_counter()
        out = subprocess.run(command, input=text, capture_output=True, text=True, check=True).stdout
        times.append((time.perf_counter() - start) * 1000)
    times.sort()
    return out, {"median": round(times[150], 2), "p95": round(times[285], 2), "p99": round(times[297], 2)}


def memory(rows):
    text = f"table 1\nbegin rr\nfill 1 0 {rows}\ncommit 1\n"
    mac = platform.system() == "Darwin"
    run = subprocess.run(["/usr/bin/time", "-l" if mac else "-v", shell], input=text, capture_output=True, text=True, check=True)
    assert f"filled {rows}\n" in run.stdout, run.stdout
    if mac:
        return int(re.search(r"(\d+)\s+maximum resident", run.stderr).group(1))
    return int(re.search(r"Maximum resident.*?(\d+)", run.stderr).group(1)) * 1024


def commits():
    """How many commits a second 1, 8 and 64 sessions get, on a simulated disk that takes 5 ms"""
    run = ["cargo", "run", "--quiet", "--release", "--example", "share"]
    out = subprocess.run(run, cwd=ROOT, capture_output=True, text=True, check=True).stdout
    return {sessions: int(count) for sessions, count in re.findall(r"(\d+) +(\d+)", out)}


out, life = timed([shell], LIFE)
assert out.endswith("rows 1,i1,i70\n"), out
made = {
    "date": date.today().isoformat(),
    "commit": subprocess.run(["git", "rev-parse", "--short", "HEAD"], cwd=ROOT, capture_output=True, text=True).stdout.strip(),
    "machine": f"{platform.system()} {platform.machine()}, busy with other work",
    "life_ms": life,
    "program_that_does_nothing_ms": timed(["/usr/bin/true"], "")[1],
    "resident_bytes": {str(n): memory(n) for n in (0, 1000, 100_000)},
    "commits_per_second_by_sessions": commits(),
}
(ROOT / "site/src/data/small.json").write_text(json.dumps(made, indent=2) + "\n")
print(json.dumps(made, indent=2))
