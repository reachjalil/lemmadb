#!/usr/bin/env python3
"""Ask LemmaDB 3,919 SQL statements that somebody else chose, and write down each one that it missed.

usage: corpus.py [NAME ...] [--program PATH]
       corpus.py [--live] [--out FILE] [--compare OLD] [--program PATH]

Use --live for the primary score against a fresh PostgreSQL 19, in file order.
The original invocation still scores against the saved PostgreSQL 17.11 transcripts for proofs/record.py.
Both keep the separate diagnostic pass that skips refusals.

The authors of rattleDB, another database in Rattle, keep these statements with the answers of PostgreSQL 17.11, and a
script that compares a server with them (https://github.com/Dampish0/rattledb, Apache-2.0). This fetches both as they
were at one commit, checks each file against corpus.sums, and lets their script ask a LemmaDB of its own. So it needs
the network, and it runs a program that isn't ours. Nothing of theirs is kept here, except the first words of each
statement that was missed.

A statement passes if the answer is the same: the names and types of the columns, the rows, the notices, the tag, and
of an error its text and its place too. Their script leaves out hints and most details of errors. What LemmaDB refuses
is a miss, and so is what it does otherwise on purpose.

The statements of a file share one session and its tables, and one that LemmaDB refuses makes later ones go wrong. So
they are asked a second time, side by side with a PostgreSQL 19 that doesn't get what LemmaDB refuses. What still has
another answer then, details of errors included, is a real difference.

NAME is one of their files, such as float8. It shows each miss there with both answers. Without a name all files are
asked, and the counts are shown.
--out writes the result to a file. record.py keeps the last one as proofs/results/corpus.json.
--compare fails if a statement that passed in OLD no longer does, or if there is a real difference that OLD doesn't
have. A statement can have passed only because an earlier one was refused, so corpus.lost names those that may be worse,
and says why. It fails too if one that is named there isn't worse, since that line would hide the next one.

The exit status is 75 if the statements couldn't be fetched, which says nothing about LemmaDB. If their repository says
that they aren't there any more, it is 1, since trying again later doesn't help then.
"""
import argparse
import gzip
import hashlib
import io
import json
import os
import subprocess
import sys
import tarfile
import tempfile
import textwrap
import time
import urllib.request
from collections import Counter
from http.client import HTTPException
from itertools import groupby, islice
from pathlib import Path

from answers import text
from servers import LemmaDB, Postgres, lemmadb_program

HERE = Path(__file__).resolve().parent
COMMIT = "29d4534f16ab879559067fb2c8a058ff01ed16e8"
ARCHIVE = f"https://codeload.github.com/Dampish0/rattledb/tar.gz/{COMMIT}"
STATEMENTS = 3919
# Their script's word for each outcome, and what it means. `unsupported` is 0A000 from LemmaDB, or a syntax error where
# PostgreSQL has none. `fail` has the same SQLSTATE, or no error on both sides. It is also a lost connection, and a
# statement that took longer than five seconds.
KINDS = {"pass": "passed", "unsupported": "unsupported", "error": "with another SQLSTATE", "fail": "with another output"}


def download():
    """Everything in their repository at that commit, as one archive"""
    for pause in (5, 20, 60, None):
        try:
            with urllib.request.urlopen(ARCHIVE, timeout=60) as answer:
                return gzip.decompress(answer.read())
        except (OSError, EOFError, HTTPException) as error:
            if pause is None:
                print(f"Nothing was asked, since {ARCHIVE} can't be fetched: {error}")
                sys.exit(1 if getattr(error, "code", None) in (404, 410) else 75)
            time.sleep(pause)


def unpack(archive, sums, folder):
    """Puts the files that corpus.sums names into the folder, if each of them is still the same."""
    with tarfile.open(fileobj=io.BytesIO(archive), mode="r:") as files:
        # In the archive, all of them are in one folder.
        members = {it.name.partition("/")[2]: it for it in files if it.isfile()}
        for line in sums.splitlines():
            wanted, name = line.split()
            data = files.extractfile(members[name]).read() if name in members else b""
            if hashlib.sha256(data).hexdigest() != wanted:
                sys.exit(f"{name} isn't the file that corpus.sums names, so it isn't used")
            (folder / name).parent.mkdir(parents=True, exist_ok=True)
            (folder / name).write_bytes(data)


def ask(folder, port, names):
    """What their script says of each statement. Its exit status only says whether any was missed."""
    log = folder / "log"
    log.unlink(missing_ok=True)
    words = [sys.executable, "-B", folder / "tests/regress/run.py", "--check", "--server", f"127.0.0.1:{port}"]
    # It has no use for whatever else is in our environment.
    done = subprocess.run([*words, "--jsonl", log, *names], cwd=folder, env={"PATH": os.environ["PATH"]},
                          capture_output=True, text=True)
    rows = [json.loads(line) for line in open(log)] if log.exists() else []
    if done.returncode not in (0, 1) or not rows or not names and len(rows) != STATEMENTS:
        sys.exit(f"their script ended after {len(rows)} statements:\n{(done.stdout + done.stderr)[-2000:]}")
    # Their JSON log omits the bytes sent through COPY. Supply them again on the diagnostic pass.
    for name, group in groupby(rows, key=lambda row: row["file"]):
        lines = (folder / "tests/regress/sql" / name).read_text(encoding="utf8").splitlines()
        previous = 0
        for row in group:
            start = row["line"] - 1
            for line in lines[previous:start]:
                if line.startswith("-- stdin "):
                    row["stdin"] = json.loads(line[9:])
            previous = start + len(row["sql"].splitlines())
    return rows


def live_rows(ours, postgres):
    """The runner omits the full transcript only when it exactly matches the pinned answer."""
    result = []
    if len(ours) != len(postgres):
        sys.exit("The two servers did not run the same number of statements.")
    for row, ref in zip(ours, postgres):
        if any(row[key] != ref[key] for key in ("file", "statement", "line", "sql")):
            sys.exit("The two servers ran different statements.")
        if ref["actual"].startswith("connection failure"):
            sys.exit(f"PostgreSQL lost its connection at {ref['file']}:{ref['line']}")
        got, want = row["sqlstate"], ref["sqlstate"]
        if row["actual"].startswith("connection failure"):
            status = "fail"
        elif row["status"] == "pass" or ref["status"] == "pass":
            status = "pass" if row["status"] == ref["status"] else None
        else:
            status = "pass" if row["differences"] == ref["differences"] else None
        if status is None:
            if got == "0A000" or (got == "42601" and not want):
                status = "unsupported"
            else:
                status = "error" if got != want else "fail"
        result.append(dict(row, status=status, expected_state=want))
    return result


def reference(folder, names):
    """Run the whole input, including statements that only PostgreSQL accepts, in the runner's database."""
    with Postgres() as server:
        client = server.connect()
        version = client.rows("SHOW server_version")[0][0].split()[0]
        client.rows("CREATE ROLE rattledb LOGIN")
        client.rows("CREATE DATABASE rattledb OWNER rattledb")
        client.close()
        return version, ask(folder, server.port, names)


def answer_of(client, sql, stdin=None):
    """The SQLSTATE of what a server says or None, and all of it but the hints, which their script leaves out too"""
    answers = client.ask(sql, stdin=stdin)
    errors = [answer.error for answer in answers if answer.error]
    for it in errors + client.notices:
        it.pop("H", None)
    notices = [f"{it['S']} {it['C']} {it['M']}" for it in client.notices]
    if client.stdout:
        notices.append(f"COPY {bytes(client.stdout)!r}")
    return (errors[-1]["C"] if errors else None), "\n".join([*notices, text(answers)])


def answer_undone(client, sql, stdin=None):
    """The same, and nothing of the statement stays there."""
    client.ask("BEGIN")
    said = answer_of(client, sql, stdin)
    client.ask("ROLLBACK")
    # VACUUM and some others can't run in a transaction.
    return answer_of(client, sql, stdin) if said[0] == "25001" else said


def differences(rows, lemmadb, postgres):
    """The statements to which PostgreSQL 19 says something else than LemmaDB. It isn't asked what LemmaDB refuses, so
    both have the same tables, and what only follows from a refusal isn't among them."""
    found = []
    for _, them in groupby(rows, key=lambda row: row["file"]):
        ours, theirs = lemmadb.connect(), postgres.connect()
        for row in them:
            code, answer = answer_of(ours, row["sql"], row.get("stdin"))
            if code != "0A000":
                # If only LemmaDB fails to do it, it may not stay in PostgreSQL either. For that it is asked in a transaction,
                # but not if there being none is the error.
                how = answer_undone if code not in (None, "25P01") and theirs.status == "I" else answer_of
                their_code, their_answer = how(theirs, row["sql"], row.get("stdin"))
                if (answer, ours.status) != (their_answer, theirs.status):
                    found.append({**row, "sqlstate": code, "expected_state": their_code})
            if ours.status == "E" and theirs.status == "T":
                theirs.ask("SELECT 1/0")
        ours.close()
        theirs.close()
    return found


def ranges(places):
    """[1, 2, 3, 7] as the text 1-3 7"""
    parts = []
    for number in places:
        if parts and parts[-1][1] == number - 1:
            parts[-1][1] = number
        else:
            parts.append([number, number])
    return " ".join(f"{first}-{last}" if first < last else str(first) for first, last in parts)


def numbers(text):
    """The other way round"""
    pairs = [part.partition("-") for part in text.split()]
    return [number for first, _, last in pairs for number in range(int(first), int(last or first) + 1)]


def in_short(row):
    """A miss in one line"""
    ours = "none" if row["actual"].startswith("connection failure") else row["sqlstate"] or "ok"
    words = " ".join(row["sql"].split())
    words = words if len(words) <= 60 else words[:59] + "…"
    return f"{row['statement']} {row['line']} {ours} {row['expected_state'] or 'ok'} {words}"


def counts(rows):
    count = Counter(KINDS[row["status"]] for row in rows)
    return {"statements": len(rows), **{kind: count[kind] for kind in KINDS.values()}}


def summed_up(rows, others):
    """How many statements came out how, of each file which passed and which didn't, and the real differences"""
    files = {}
    for row in rows:
        files.setdefault(row["file"].removesuffix(".sql"), []).append(row)
    return {
        "counts": {**counts(rows), "real differences": len(others)},
        "corpus": {
            "commit": f"https://github.com/Dampish0/rattledb/tree/{COMMIT}/tests/regress/sql",
            "missed": "the statement's number and line, LemmaDB's SQLSTATE, PostgreSQL's, and the first words. "
                      "ok is no error, and none is no answer. LemmaDB's 0A000 is a refusal by name, and a statement "
                      "after one can go wrong only because of it",
            "differences": "where PostgreSQL 19 says something else even if it isn't asked what LemmaDB refuses",
        },
        "differences": [f"{row['file'].removesuffix('.sql')} {in_short(row)}" for row in others],
        "files": {name: {**counts(them), "which passed": ranges(it["statement"] for it in them if it["status"] == "pass"),
                         "missed": [in_short(it) for it in them if it["status"] != "pass"]}
                  for name, them in files.items()},
    }


def table(result):
    """The counts as Markdown, which GitHub shows in the summary of a job"""
    kinds, areas = ["statements", *KINDS.values()], {}
    for name, file in result["files"].items():
        areas.setdefault(name.split("/")[0], Counter()).update({kind: file[kind] for kind in kinds})
    lines = [["", *kinds], ["---", *["--:"] * len(kinds)]]
    lines += [[name, *(f"{it[kind]:,}" for kind in kinds)] for name, it in [*areas.items(), ("**all**", result["counts"])]]
    shown = "\n".join(f"| {' | '.join(line)} |" for line in lines)
    return f"{shown}\n\nIf PostgreSQL 19 isn't asked what LemmaDB refuses, {len(result['differences'])} answers differ."


def lost(old, new):
    """The statements that passed and no longer do, such as `types/int4 31`, each with what is said of it now"""
    found = {}
    for name, file in old["files"].items():
        passed = numbers(new["files"][name]["which passed"])
        missed = {int(line.split()[0]): line for line in new["files"][name]["missed"]}
        found |= {f"{name} {it}": f"{name} {missed.get(it, it)}" for it in numbers(file["which passed"]) if it not in passed}
    return found


def compare(old, new, accepted):
    """Says what has changed, and gives how many statements are worse without a reason, or have one and aren't worse."""
    if old["corpus"]["commit"] != new["corpus"]["commit"]:
        sys.exit("The record is about other statements. Make a new one with proofs/record.py corpus")
    if old["corpus"].get("reference", "17.11").split(".")[0] != new["corpus"].get("reference", "17.11").split(".")[0]:
        sys.exit("The reference changed. Use --live only with a live PostgreSQL 19 record.")
    lines = [line.split(maxsplit=2) for line in accepted.splitlines() if line.strip() and not line.startswith("#")]
    reasons = {" ".join(line[:2]): line[2].strip() for line in lines if len(line) == 3}
    gone = lost(old, new)
    print(f"\n{len(lost(new, old))} statements pass that didn't in the record, and {len(gone)} no longer do.\n")
    before, now = ({" ".join(line.split()[:2]): line for line in it["differences"]} for it in (old, new))
    # Each line has the error codes too, so an error that becomes a wrong answer is another line.
    worse = {place: f"DIFFERS: {line}" for place, line in now.items() if line != before.get(place)}
    worse |= {place: f"LOST: {line}" for place, line in gone.items()}
    for place, line in worse.items():
        print(f"- {place}: {reasons[place]}" if place in reasons else f"- {line}")
    for place in sorted(reasons.keys() - worse.keys()):
        print(f"- NOT WORSE: {place}")
    return len(worse.keys() ^ reasons.keys())


def show(row, folder, ref, version):
    """A miss with both answers. Their script only gives the beginning of PostgreSQL's."""
    recorded = (folder / "tests/regress/sql" / row["file"]).with_suffix(".out").read_text(encoding="utf8")
    block = recorded.partition(f"=== #{row['statement']} (line {row['line']})\n")[2].partition("\n=== #")[0]
    saved = block.partition("\n--\n")[2].rstrip()

    def transcript(answer):
        return saved if answer is None or answer["status"] == "pass" else "\n".join(answer["differences"])

    answers = {f"PostgreSQL {version}": transcript(ref), "LemmaDB": transcript(row)}
    print(f"\n{row['file']}:{row['line']}\n{row['sql']}")
    for name, answer in answers.items():
        print(f"  {name}\n{textwrap.indent(answer, '    ')}")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("names", nargs="*", metavar="NAME")
    parser.add_argument("--program", help="the lemmadb program, which is built if this is left out")
    parser.add_argument("--out", type=Path, metavar="FILE")
    parser.add_argument("--live", action="store_true", help="score against a fresh PostgreSQL 19")
    parser.add_argument("--compare", type=Path, metavar="OLD")
    args = parser.parse_args()
    if args.names and (args.out or args.compare):
        parser.error("--out and --compare are about all files")
    with tempfile.TemporaryDirectory(prefix="lemmadb-corpus.") as folder:
        unpack(download(), (HERE / "corpus.sums").read_text(), Path(folder))
        program = lemmadb_program(args.program)
        with LemmaDB(program) as server:
            rows = ask(Path(folder), server.port, args.names)
        with LemmaDB(program) as ours, Postgres() as theirs:
            others = differences(rows, ours, theirs)
        version, refs = "17.11", None
        scored = rows
        if args.live:
            version, refs = reference(Path(folder), args.names)
            scored = live_rows(rows, refs)
        if args.names or (args.live and args.compare):
            # Show the actual answers on the machine that ran the comparison.
            # Keep a full run's job summary short even after a large regression.
            misses = (i for i, row in enumerate(scored) if row["status"] != "pass")
            for i in misses if args.names else islice(misses, 10):
                show(rows[i], Path(folder), refs[i] if refs else None, version)
    result = summed_up(scored, others)
    result["corpus"]["reference"] = version
    passed = result["counts"]["passed"]
    print(f"\n### PostgreSQL {version} — {passed:,} of {len(scored):,} ({passed / len(scored):.2%})\n\n{table(result)}")
    for line in result["differences"] if args.names else []:
        print(f"- {line}")
    if args.out:
        args.out.write_text(json.dumps(result, indent=2, ensure_ascii=False) + "\n")
    if args.compare:
        accepted = (HERE / "corpus.lost").read_text() if not args.live else ""
        if compare(json.loads(args.compare.read_text()), result, accepted):
            if args.live:
                sys.exit("Check every LOST or DIFFERS line against PostgreSQL 19.")
            sys.exit("Repair what is LOST or DIFFERS, or say in tests/corpus.lost why it is right. Take what is NOT WORSE out of "
                     "that file.")


if __name__ == "__main__":
    main()
