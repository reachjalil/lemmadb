#!/usr/bin/env python3
"""Run Jepsen's list-append test against a throwaway LemmaDB, or against PostgreSQL 19 as the reference.

Needs Java 21 and Leiningen. The server listens on this machine only and is gone at the end.
"""
import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(ROOT / "benchmarks"))
from machine import describe, said  # noqa: E402
from servers import LemmaDB, Postgres, lemmadb_program, postgres_program  # noqa: E402

LEVELS = ["read-committed", "repeatable-read"]
# How a transaction adds to a list that may not be there yet. A refused INSERT ends it, since it sets no savepoints.
WRITES = {"upsert": "on-conflict", "insert": "update-insert-update"}


def classpath():
    """Leiningen says it once, and again when project.clj changes."""
    project, saved = HERE / "project.clj", HERE / "target/classpath"
    if not saved.is_file() or saved.stat().st_mtime < project.stat().st_mtime:
        done = subprocess.run([os.environ.get("LEIN", "lein"), "classpath"], cwd=HERE, check=True,
                              stdout=subprocess.PIPE, text=True)
        saved.parent.mkdir(exist_ok=True)
        saved.write_text(done.stdout.strip().splitlines()[-1])
    return saved.read_text()


def with_mistake(name, folder):
    """A LemmaDB with one of the engine's planted bugs in it, to see whether the test notices"""
    copy = Path(folder) / "lemmadb"
    shutil.copytree(ROOT, copy, ignore=shutil.ignore_patterns("target", ".git", ".local", "node_modules", "site"))
    for faults in copy.glob("engine/*/faults.json"):
        for fault in json.loads(faults.read_text()):
            if fault["name"] == name:
                source = faults.parent / fault["file"]
                text = source.read_text()
                assert text.count(fault["old"]) == 1, name
                source.write_text(text.replace(fault["old"], fault["new"]))
                subprocess.run([sys.executable, copy / "engine/tools/generate.py"], check=True)
                words = ["cargo", "build", "--release", "--quiet", "--package", "lemmadb"]
                subprocess.run([*words, "--target-dir", copy / "target"], cwd=copy, check=True)
                return copy / "target/release/lemmadb"
    sys.exit(f"No faults.json in engine/ has a bug with the name {name!r}.")


def check_serializable(server):
    """Two writers read the same total and update different accounts. Only one may commit."""
    a, b = server.connect(), server.connect()
    try:
        a.rows("CREATE TABLE balances (id int PRIMARY KEY, n int)")
        a.rows("INSERT INTO balances VALUES (1,100),(2,100)")
        for i, client in enumerate((a, b), 1):
            client.rows("BEGIN ISOLATION LEVEL SERIALIZABLE")
            if client.rows("SELECT sum(n) FROM balances") != [("200",)]:
                return False
            client.rows(f"UPDATE balances SET n = n - 150 WHERE id = {i}")
        a.rows("COMMIT")
        return b.ask("COMMIT")[-1].outcome == "40001" and a.rows("SELECT sum(n) FROM balances") == [("50",)]
    finally:
        a.close()
        b.close()


def judge(server, label, level, write, options):
    """One run on a new database, and what came of it"""
    words = ["java", "-Xmx8g", "-Djava.awt.headless=true", "-cp", classpath(), "clojure.main", "-m", "lemmadb.jepsen",
             "test", "--port", str(server.port), "--label", f"{label} {write}", "--isolation", level,
             "--no-savepoints", "--upsert-types", WRITES[write], "--time-limit", str(options.seconds),
             "--rate", str(options.rate), "--concurrency", str(options.clients), "--key-count", str(options.keys),
             "--max-writes-per-key", "32", "--mop-delay", str(options.pause)]
    if options.expect:
        words += ["--expect", options.expect]
    options.out.mkdir(parents=True, exist_ok=True)
    summary = options.out / f"{label}-{level}-{write}.json"
    summary.unlink(missing_ok=True)
    words += ["--summary-file", str(summary)]
    with (options.out / f"{label}-{level}-{write}.log").open("w") as log:
        code = subprocess.run(words, cwd=options.out, stdout=log, stderr=subprocess.STDOUT).returncode
    found = json.loads(summary.read_text()) if summary.is_file() else {"valid": f"broke down ({code})"}
    print(f"{label} {level} {write}: " + {True: "valid", False: "INVALID"}.get(found["valid"], str(found["valid"])),
          f"  answers {found.get('answers')}  errors {found.get('errors')}", flush=True)
    return {"isolation": level, "writes": write, **found}


def run_all(label, start, options):
    results = []
    for level in options.levels:
        for write in options.writes:
            with start() as server:
                results.append(judge(server, label, level, write, options))
    return results


def record(results, version, options):
    """Writes the results with all that somebody needs to repeat them."""
    changed = said("git", "status", "--porcelain", "--untracked-files=no", cwd=ROOT)
    java = subprocess.run(["java", "-version"], capture_output=True, text=True).stderr.splitlines()[0]
    project = (HERE / "project.clj").read_text()
    settings = {name: getattr(options, name) for name in ("seconds", "rate", "clients", "keys", "pause")}
    value = {
        "server": version,
        "commit": said("git", "rev-parse", "HEAD", cwd=ROOT) + (" with changes" if changed else ""),
        "date": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "run": os.environ.get("RUN_URL"),
        "machine": describe(options.machine),
        "versions": {"java": java, "test": dict(re.findall(r'\[([^\s\["]+) "([^"]+)"\]', project))},
        "settings": settings, "mistake": options.mistake, "expect": options.expect, "results": results,
    }
    options.record.parent.mkdir(parents=True, exist_ok=True)
    options.record.write_text(json.dumps(value, indent=1) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--postgres", action="store_true", help="test PostgreSQL 19 instead")
    parser.add_argument("--program", help="a built lemmadb, instead of building it")
    parser.add_argument("--bin", help="the folder with PostgreSQL's programs")
    parser.add_argument("--levels", nargs="+", choices=LEVELS, default=LEVELS)
    parser.add_argument("--writes", nargs="+", choices=list(WRITES), default=list(WRITES))
    parser.add_argument("--seconds", type=int, default=60, help="how long clients send transactions in each run")
    parser.add_argument("--rate", type=int, default=200, help="transactions per second over all clients")
    parser.add_argument("--clients", type=int, default=16)
    parser.add_argument("--keys", type=int, default=6, help="lists in use at a time")
    parser.add_argument("--pause", type=int, default=20, help="longest wait between two statements, in ms")
    parser.add_argument("--mistake", metavar="NAME",
                        help="plant this bug from a faults.json of the engine, and succeed only if a run notices it")
    parser.add_argument("--expect", help="another model for Elle, to see that it can fail")
    parser.add_argument("--record", type=Path, metavar="FILE", help="write the results to this file, as JSON")
    parser.add_argument("--machine", default="this machine", help="the machine's name in that file")
    parser.add_argument("--out", type=Path, default=HERE / "target/runs")
    options = parser.parse_args()
    options.out = options.out.resolve()
    with tempfile.TemporaryDirectory(prefix="lemmadb-") as folder:
        if options.postgres:
            # With its data flushed, as in LemmaDB
            label, start = "postgresql", lambda: Postgres(options.bin, quick=False)
            version = said(postgres_program("postgres", options.bin), "--version")
        else:
            program = with_mistake(options.mistake, folder) if options.mistake else lemmadb_program(options.program)
            label, start = "lemmadb", lambda: LemmaDB(program)
            version = said(program, "--version")
        results = run_all(label, start, options)
        good = all(it["valid"] is True for it in results)
        if options.mistake:
            good = any(it["valid"] is False for it in results)
            print("The mistake was " + ("noticed" if good else "NOT NOTICED"))
        elif not options.postgres:
            with start() as server:
                retried = check_serializable(server)
            print("SERIALIZABLE write skew was " + ("prevented" if retried else "NOT PREVENTED"))
            good = good and retried
    if options.record:
        record(results, version, options)
    print("Histories and results are in", options.out)
    if good:
        return 0
    return 1 if any(it["valid"] is False for it in results) else 2


if __name__ == "__main__":
    sys.exit(main())
