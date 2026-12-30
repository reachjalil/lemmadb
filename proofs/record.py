#!/usr/bin/env python3
"""Run the checks that this project quotes, and keep what each of them said.

usage: record.py [CHECK...] [--out FOLDER] [--logs FOLDER]      all checks that this machine can run, by default
       record.py --list

Each check writes FOLDER/CHECK.json, by default in proofs/results: the command, the commit, date,
machine and versions, what was counted, the seconds and the outcome. A check that can't run here
writes nothing. table.py then says that there is no result, or that the one there is out of date.

ANTT is the proof checker, ANTT_CORE the program that runs its second kernel, on Linux only, RATTLE a
checkout of the pinned Rattle repository, and PG_BIN the folder of PostgreSQL 19's programs. The checks
of the engine's code need rustc, and all of them Python.

`rattle`, `rattle-again` and `rattle-faults` ask the Rattle compiler, on x86-64 Linux with AVX2, where that checkout has it:
engine/tools/setup-compiler.sh gets both. `rattle` is the only check that can make anything proved-code,
and it keeps the verdict on each crate and on lemma_restart, the program that links them all. --logs keeps all that the
compiler printed too.

`corpus` fetches SQL statements that somebody else chose, and runs their script. It keeps each miss.
`power-blocks` mounts file systems as root, on Linux. It keeps what became of each flush of the program that it left out.
"""
import argparse
import hashlib
import json
import os
import platform
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
from collections import Counter
from pathlib import Path
from typing import Callable, NamedTuple

ROOT = Path(__file__).resolve().parent.parent
RESULTS = ROOT / "proofs/results"
# Three need the Rattle compiler, one runs a program that isn't ours, one needs root, and AnTT's second kernel runs on Linux
# only. So they run only if they are named.
ON_REQUEST = ("rattle", "rattle-again", "rattle-faults", "corpus", "power-blocks",
              *(["theorems-again"] if platform.system() != "Linux" else []))
# What a check says if nothing went wrong. One that only counts has nothing to pass.
FINE = ("passed", "counted")
CRATES = "lemma_row lemma_key lemma_mvcc lemma_lock lemma_index lemma_wal lemma_exec lemma_core"
# The checker's own arithmetic. No proof covers it, so nothing else may be added without a word.
NATIVE = {"nat", "char", "string"}
SPECS = ["engine/*/specs/**/*.antt", "engine/*/tests/types.antt"]
CRATE = ["engine/lemma_*/**/*.antt", "engine/lemma_*/**/*.rt", "engine/lemma_*/**/*.bazel"]
# What the tests read of the engine. None of them runs lemma_restart.
CODE = [*(f"engine/{it}/src/*.rt" for it in [*CRATES.split(), "lemma_shell"]), "engine/tools/strip.py"]
CONTRACTS = [f"engine/{it}/{files}" for it in CRATES.split() for files in ("specs/**/*.antt", "tests/types.antt")]
BUGS = [f"engine/{it}/faults.json" for it in CRATES.split()]
# The database around the engine, and what the tests of its SQL have in common
PROGRAM = ["Cargo.*", ".cargo/config.toml", "crates/lemmadb/Cargo.toml",
           "crates/lemmadb/src/**/*", "crates/lemmadb-core/src/**/*.rs"]
SERVERS = ["tests/servers.py", "tests/client.py"]


class Check(NamedTuple):
    asks: str  # the question, for the table
    commands: list  # run at the top of the repository, with {tmp} for a new folder
    count: Callable  # what they printed, and that folder, to numbers. It raises Wrong
    reads: list  # the files that the answer depends on
    uses: tuple  # the programs whose version matters
    keep: Callable = lambda out, tmp: {}  # what else to write into the result


class Wrong(Exception):
    """The commands succeeded, but didn't say what they have to say."""


def find(pattern, text):
    found = re.findall(pattern, text, re.M)
    if not found:
        raise Wrong(f"nothing in the output is like {pattern!r}")
    return found


def number(pattern, text):
    return int(find(pattern, text)[-1].replace(",", ""))


def theorems(_, tmp):
    """The checker's own report. A result from its cache, an axiom or a hole would count for nothing."""
    report = json.loads((tmp / "report.json").read_text())
    modules, trust = report["modules"], report["trust"]
    # lemmas.sh adds a file for each crate that only names the others.
    ours = [it for it in modules if it["library"] == "Rattle" and it["name"].count(".") > 1]
    counts = {
        "files": len(ours),
        "declarations": sum(it["counts"]["admitted"] for it in ours),
        "library files": sum(it["library"] != "Rattle" for it in modules),
        "library declarations": sum(it["counts"]["admitted"] for it in modules if it["library"] != "Rattle"),
        "axioms": len(trust["assumed"]) + sum(it["counts"]["axioms"] for it in modules),
        "holes": sum(it["holes"]["goals"] for it in modules),
        "taken from a cache": sum(not it["kernel_checked"] or it["came"] != "elaborated" for it in modules),
        "files left out": report["sums"]["files_that_are_no_modules"],
    }
    if report["verdict"] != "accepted" or any(it["verdict"] != "accepted" for it in modules):
        raise Wrong(f"the checker's verdict is {report['verdict']}")
    if any(counts[it] for it in ("axioms", "holes", "taken from a cache", "files left out")):
        raise Wrong(f"something was left open: {counts}")
    if len(ours) != digest(SPECS)["files"]:
        raise Wrong(f"{len(ours)} files were checked, and there are {digest(SPECS)['files']}")
    if set(trust["native_extensions"]) - NATIVE or trust["native_warnings"]:
        raise Wrong(f"the checker computed with {trust['native_extensions']}, {trust['native_warnings']}")
    counts["declarations by crate"] = {
        crate: sum(it["counts"]["admitted"] for it in ours if it["name"].split(".")[1] == crate) for crate in CRATES.split()}
    return counts


def again(_, tmp):
    """What the second kernel said about the finished proofs of the first check. It has to have read each of its files."""
    theorems("", tmp)
    files, said = len(json.loads((tmp / "report.json").read_text())["modules"]), (tmp / "again.txt").read_text()
    whole = f": {files} modules checked; not checked: 0 files with statements alone, 0 second files with the same items;"
    if whole not in said or not said.endswith("\npassed\n"):
        raise Wrong(f"the second kernel didn't pass {files} files: {said[-500:]}")
    return {"files": files, "items": number(r"^checked: (\d+) items$", said)}


def verdicts(out, tmp):
    """What the compiler said about each crate and the program. verify.py asks it for a proof only if no goal is open."""
    goals = json.loads((tmp / "rattle/goals.json").read_text())
    accepted = re.findall(r"^- (\w+): PROVED ", out, re.M)
    # A crate without a list of goals stopped before the compiler came to them.
    crates = {it: {"accepted": it in accepted, "open_goals": None if goals.get(it) is None else len(goals[it])}
              for it in CRATES.split()}
    program = json.loads((tmp / "rattle/program.json").read_text())
    outcome = ("not every crate accepted" if not all(it["accepted"] for it in crates.values())
               else "passed" if program["accepted"] else "no verdict on the program")
    return {"outcome": outcome, "crates": crates, "program": program,
            "log": (tmp / "rattle/summary.md").read_text().splitlines()}


def rattle(out, tmp):
    said = verdicts(out, tmp)
    crates = said["crates"].values()
    return {"crates accepted": sum(it["accepted"] for it in crates), "open goals": sum(it["open_goals"] or 0 for it in crates),
            "whole program with a verdict": int(said["program"]["accepted"])}


def refused(_, tmp):
    """How the compiler refused each planted bug. It counts only if the function that has the bug can't be proved."""
    said = json.loads((tmp / "rattle/faults.json").read_text())
    if missed := [name for name, it in said.items() if not it["verdict"].startswith("refused")]:
        raise Wrong(f"{len(missed)} planted bugs weren't refused: {', '.join(missed)}")
    planted = sum(it.get("only") != "tests" for path in ROOT.glob("engine/lemma_*/faults.json") for it in json.loads(path.read_text()))
    if len(said) != planted:
        raise Wrong(f"{len(said)} of {planted} bugs were planted")
    return {"planted": planted, **Counter(it["verdict"] for it in said.values())}


def reread(out, _):
    """What the second kernel said about the compiler's proofs. The verdict may rest on no axiom, and on all eight crates."""
    crates = {name for name in CRATES.split() if f"/{name}/{name}.theorem.cache" in out}
    rests, axioms = find(r"^-- it rests on (\d+) other items; .*; axioms: (.*)$", out)[-1]
    if axioms != "none" or len(crates) != len(CRATES.split()) or not out.endswith("\npassed\n"):
        raise Wrong(f"it read the proofs about {len(crates)} crates, with the axioms {axioms}: {out[-300:]}")
    return {"files": sum(map(int, find(r'^"[^"]+": (\d+) modules? checked; not checked: 0 files with statements alone,', out))),
            "items": number(r"^checked: (\d+) items$", out), "items that the verdict rests on": int(rests)}


def sources(out, _):
    return {"files": number(r"^(\d+) source files have no word", out)}


def generated(out, _):
    return {"files": number(r"^(\d+) generated files match", out)}


def host(out, _):
    found = find(r"^test result: ok\. (\d+) passed; 0 failed; (\d+) ignored", out)
    if len(found) != len(CRATES.split()):
        raise Wrong(f"{len(found)} crates gave a result")
    passed, slow = (sum(int(it[i]) for it in found) for i in (0, 1))
    return {"crates": len(found), "tests": passed, "left out as slow": slow}


def histories(out, _):
    count, moves = find(r"^(\d+) histories of up to (\d+) moves keep the index unique", out)[0]
    return {"histories": int(count), "moves": int(moves)}


def faults(out, _):
    planted, said = find(r"^(\d+) faults planted: (.*)", out)[0]
    kinds = {kind: int(n) for n, kind in re.findall(r"(\d+) ([^,]+)", said)}
    crash, endless = "caught by a crash", "caught by a test that never ends"
    counts = {"planted": int(planted), "caught": sum(kinds.values()), crash: kinds.get(crash, 0), endless: kinds.get(endless, 0)}
    if set(kinds) - {"caught", crash, endless} or counts["planted"] != counts["caught"]:
        raise Wrong(f"not every planted bug was caught: {said}")
    return counts


def agree(out, _):
    kinds = find(r"^ *\d+ (\w+)", out)
    return {"calls": number(r"^(\d+) calls agree", out), "functions": len(set(kinds))}


def postgres(out, _):
    return {
        "answers": number(r"^(\d+) answers match", out),
        "after a crash": number(r"^(\d+) of them came after a crash", out),
        "through an index after a crash": number(r"after a crash, (\d+) of those", out),
        "blocked or refused": sum(int(n) for n, _ in find(r"^ *(\d+) \w[\w ]*: (blocked|conflict|duplicate|deadlock)$", out)),
    }


def operators(out, _):
    queries, rows, differ = find(r": (\d+) queries \(.*\), (\d+) rows, (\d+) differ$", out)[0]
    if differ != "0":
        raise Wrong(f"{differ} queries differ")
    return {"queries": int(queries), "rows": int(rows)}


def locks(out, _):
    return {"pairs of modes": number(r"agrees with host.rs on all (\d+) pairs", out)}


def tests(out, _):
    return {"tests": sum(map(int, find(r"^test result: ok\. (\d+) passed; 0 failed", out)))}


def scripts(out, _):
    """differences.sql isn't counted. It has what LemmaDB does otherwise on purpose, beside PostgreSQL's answers."""
    find(r"^all \d+ scripts give the same", out)
    return {"scripts": len(find(r"^same +(?!differences$)(\w+)$", out))}


def random_sql(out, _):
    kinds = [(int(n), what, outcome) for n, what, outcome in find(r"^ *(\d+) (\w+) (\w+)$", out)]
    return {
        "answers": number(r"^(\d+) answers are the same", out),
        "errors": sum(n for n, _, outcome in kinds if outcome not in ("fine", "waits")),
        "waits": sum(n for n, _, outcome in kinds if outcome == "waits"),
        "crashes": sum(n for n, what, _ in kinds if what == "crash"),
    }


def cuts(out, _):
    """On how many disks all was there, how many flushes were left out, and for how many of them a disk showed that"""
    disks = find(r"^[\w-]+, \w+: 0 of (\d+) disks are wrong$", out)
    wrong = find(r"^[\w-]+, without .*: (\d+) of \d+ disks are wrong$", out)
    return {"disks": sum(map(int, disks)), "flushes left out": len(wrong), "of them noticed": sum(it != "0" for it in wrong)}


def left_out(out, _):
    """How many disks of each file system were wrong when a flush was left out, once for each time that there was one"""
    flushes = {}
    for kind, flush, wrong in find(r"^([\w-]+), without (.*): (\d+ of \d+) disks are wrong$", out):
        flushes.setdefault(flush, {}).setdefault(kind, []).append(wrong)
    return {"wrong disks without": {
        flush: "; ".join(f"{kind}: {', '.join(by_kind[kind])}" for kind in sorted(by_kind)) for flush, by_kind in flushes.items()}}


def corpus(_, tmp):
    return json.loads((tmp / "corpus.json").read_text())["counts"]


def misses(_, tmp):
    return {**json.loads((tmp / "corpus.json").read_text()), "outcome": "counted"}


CHECKS = {
    "rattle": Check(
        "Does the Rattle compiler accept each crate of the engine against its contracts, and a whole program that links them?",
        ["python3 engine/tools/verify.py --rattle {rattle} --out {tmp}/rattle --only goals proof"], rattle,
        CRATE, ("compiler", "rattle"), verdicts),
    "rattle-faults": Check(
        "Does the Rattle compiler refuse each bug that is planted in the engine or in that program?",
        ["python3 engine/tools/verify.py --rattle {rattle} --out {tmp}/rattle --only faults"], refused,
        [*CRATE, "engine/lemma_*/faults.json"], ("compiler", "rattle")),
    "rattle-again": Check(
        "Does AnTT's second kernel accept all that the compiler has proved about that program, from Rattle's logic up?",
        ["python3 engine/tools/recheck.py --rattle {rattle} --out {tmp}/rattle"], reread,
        CRATE, ("compiler", "antt-core", "rattle")),
    "theorems": Check(
        "Does the proof checker accept every definition and theorem, from nothing and with no gap?",
        ["engine/tools/lemmas.sh --report {tmp}/report.json"], theorems, SPECS, ("antt", "rattle")),
    "theorems-again": Check(
        "Does AnTT's second kernel accept all of that too, with the libraries that it uses?",
        ["engine/tools/lemmas.sh --report {tmp}/report.json --again {tmp}/again.txt"], again, SPECS, ("antt", "antt-core", "rattle")),
    "sources": Check(
        "Is every source of the proofs and of the engine free of the words that let a proof leave something out?",
        ["python3 engine/tools/verify.py --prepare-only"], sources,
        [*CRATE, "engine/*/faults.json"], ("python",)),
    "generated": Check(
        "Is crates/lemmadb-core the code of engine/ without its contracts, and with one constant changed for 32-bit machines?",
        ["python3 engine/tools/generate.py --check"], generated,
        [*CODE, "engine/tools/generate.py", "crates/lemmadb-core/src/lemma_*/*.rs", "rustfmt.toml"], ("rustfmt", "python")),
    "host": Check(
        "Does the engine's code pass its tests, with overflow checks on?",
        [f"engine/tools/host.sh {CRATES}"], host, [*CODE, "engine/*/tests/host.rs"], ("rustc",)),
    "histories": Check(
        "Does a unique index hold in every short history of two transactions?",
        ["env LEMMA_MOVES=6 LEMMA_HOST_ARGS='--ignored --nocapture longer' engine/tools/host.sh lemma_core"], histories,
        [*CODE, "engine/lemma_core/tests/host.rs"], ("rustc",)),
    "faults": Check(
        "Do the tests notice each bug that was planted in the code?",
        [f"python3 engine/tools/faults.py {CRATES}"], faults,
        [*CODE, "engine/*/tests/host.rs", *BUGS], ("rustc", "python")),
    "agree": Check(
        "Do the contracts say what the engine does, on random histories?",
        ["python3 engine/tools/agree.py --rounds 16 --steps 120"], agree,
        [*CODE, *CONTRACTS, "engine/lemma_core/tests/agree.rs", "engine/tools/agree.py"], ("rustc", "antt", "rattle", "python")),
    "agree-parts": Check(
        "Do the contracts of the smaller crates say what their code does, on random calls?",
        ["python3 engine/tools/agree.py --parts --rounds 12 --steps 250"], agree,
        [*CODE, *CONTRACTS, "engine/tools/agree_parts.rs", "engine/tools/agree.py"], ("rustc", "antt", "rattle", "python")),
    "postgres": Check(
        "Does the engine answer as PostgreSQL does, with several transactions at once and after crashes?",
        ["engine/tools/shell.sh {tmp}/shell",
         "python3 engine/lemma_core/tests/postgres.py {tmp}/shell --rounds 20 --steps 500"], postgres,
        [*CODE, "engine/lemma_core/tests/postgres.py"], ("rustc", "postgresql", "python")),
    "postgres-operators": Check(
        "Do WHERE, ORDER BY, LIMIT, joins and aggregates give PostgreSQL's rows?",
        ["python3 engine/lemma_exec/tests/postgres_ops.py --rounds 3000"], operators,
        [*CODE, "engine/lemma_exec/tests/postgres_ops.py", "engine/lemma_exec/tests/ops.rs"], ("rustc", "postgresql", "python")),
    "postgres-locks": Check(
        "Do the same table locks conflict as in PostgreSQL?",
        ["engine/lemma_lock/tests/postgres_locks.sh"], locks,
        ["engine/lemma_lock/src/*.rt", "engine/lemma_lock/tests/*"], ("postgresql",)),
    "tests": Check(
        "Does the Rust around the engine pass its tests?",
        ["cargo test --workspace"], tests,
        ["Cargo.*", ".cargo/config.toml", "crates/**/*.toml", "crates/**/*.rs", "crates/**/*.txt", "crates/lemmadb/tests/logs/*"], ("rustc",)),
    "crashes": Check(
        "Does a program that is killed 250 times in each of two tests keep every commit that it acknowledged?",
        ["env LEMMADB_ROUNDS=250 cargo test --release --package lemmadb --test crash"], tests,
        [*PROGRAM, "crates/lemmadb/tests/crash.rs"], ("rustc",)),
    "power-blocks": Check(
        "Is all that a client was told still there after a power cut under ext4, XFS and Btrfs?",
        ["cargo build --release --package lemmadb", "sudo python3 -B tests/power_blocks.py target/release/lemmadb"], cuts,
        [*PROGRAM, *SERVERS, "tests/power*.py", "tests/leave_out.c"], ("rustc", "linux", "python"), left_out),
    "sql-scripts": Check(
        "Does psql show the same for each script of SQL, with LemmaDB and with PostgreSQL?",
        # First PostgreSQL has to give the answers again that are kept beside the scripts.
        ["cp -R tests/sql tests/differences.sql tests/compare.py tests/servers.py tests/client.py {tmp}",
         "python3 {tmp}/compare.py --postgres", "diff -r tests/sql {tmp}/sql",
         "diff tests/differences.postgresql.out {tmp}/differences.postgresql.out",
         "python3 tests/compare.py"], scripts,
        [*PROGRAM, *SERVERS, "tests/compare.py", "tests/sql/*", "tests/differences.*"], ("rustc", "postgresql", "python")),
    "sql-random": Check(
        "Do random statements get PostgreSQL's answers, with crashes and with several sessions at once?",
        ["python3 tests/random_sql.py --seed 1 --rounds 400 --seconds 3600"], random_sql,
        [*PROGRAM, *SERVERS, "tests/answers.py", "tests/random_*.py"], ("rustc", "postgresql", "python")),
    "corpus": Check(
        "How many of the SQL statements that the authors of rattleDB chose get the answer of PostgreSQL 17.11?",
        ["python3 tests/corpus.py --out {tmp}/corpus.json"], corpus,
        [*PROGRAM, *SERVERS, "tests/answers.py", "tests/corpus.py", "tests/corpus.sums"], ("rustc", "postgresql", "python"),
        misses),
    "protocol": Check(
        "Does PostgreSQL pass the tests of LemmaDB's protocol too?",
        ["python3 tests/with_postgres.py cargo test --package lemmadb --test wire -- --skip lemmadb"], tests,
        [*SERVERS, "tests/with_postgres.py", "crates/lemmadb/tests/wire.rs"], ("rustc", "postgresql", "python")),
}


def output(*words, **more):
    return subprocess.run([str(it) for it in words], capture_output=True, text=True, check=True, **more).stdout.strip()


def programs():
    """Where the proof checker, Rattle and PostgreSQL are, for this script and all that it runs."""
    found = dict(os.environ)
    found.setdefault("ANTT", str(ROOT / ".local/bin/checker"))
    found.setdefault("ANTT_CORE", str(ROOT / ".local/bin/antt-core"))
    found.setdefault("RATTLE", str(ROOT / ".local/rattle-src"))
    folders = ["/opt/homebrew/opt/postgresql@19/bin", "/usr/lib/postgresql/19/bin"]
    found.setdefault("PG_BIN", next((it for it in folders if Path(it, "postgres").exists()), folders[-1]))
    return found


def version(name, env):
    if name == "python":
        return platform.python_version()
    if name == "linux":
        if platform.system() != "Linux":
            raise OSError("this check needs Linux")
        return platform.release()
    if name == "antt":
        return output(env["ANTT"], "--version")
    if name == "antt-core":  # It doesn't tell its version.
        return "sha256 " + hashlib.sha256(Path(env["ANTT_CORE"]).read_bytes()).hexdigest()
    if name == "compiler":
        if (platform.system(), platform.machine()) != ("Linux", "x86_64"):
            raise OSError("the Rattle compiler runs on x86-64 Linux")
        return "sha256 " + hashlib.sha256(Path(env["RATTLE"], "rattle/build/rattle").read_bytes()).hexdigest()
    if name == "rattle":
        git = ["git", "--no-optional-locks", "-C", env["RATTLE"]]
        changed = output(*git, "status", "--porcelain").split()[1::2]
        return output(*git, "rev-parse", "HEAD") + (f", with changes in {' '.join(changed)}" if changed else "")
    if name == "postgresql":
        return output(Path(env["PG_BIN"], "postgres"), "--version").split()[2]
    return output(name, "--version", cwd=ROOT).split()[1]


def machine():
    """The kind of machine, and nothing that names this one."""
    if platform.system() == "Darwin":
        chip, cores, memory = output("sysctl", "-n", "machdep.cpu.brand_string", "hw.ncpu", "hw.memsize").splitlines()
        system = "macOS " + platform.mac_ver()[0]
    else:
        about = Path("/proc/cpuinfo").read_text()
        chip = (re.findall(r"model name\s*: (.*)", about) or [platform.machine()])[0]
        cores, memory = os.cpu_count(), os.sysconf("SC_PAGE_SIZE") * os.sysconf("SC_PHYS_PAGES")
        system = "Linux"
    return f"{chip}, {cores} cores, {int(memory) / 2**30:.0f} GiB, {system} {platform.machine()}"


def commit(reads):
    """The commit that is checked, which has to have these files as they are. A copy without git says it in a file."""
    if (mark := ROOT / ".source-commit").is_file():
        return mark.read_text().strip()
    if changed := output("git", "status", "--porcelain", "--", *(f":(glob){it}" for it in reads), cwd=ROOT):
        raise SystemExit(f"Commit these first, since the check reads them:\n{changed}")
    return output("git", "rev-parse", "HEAD", cwd=ROOT)


def digest(reads):
    """One hash for all files that a check depends on, so that an old result is known as such."""
    paths = sorted({path for glob in reads for path in ROOT.glob(glob) if path.is_file()})
    every = hashlib.sha256()
    for path in paths:
        every.update(f"{path.relative_to(ROOT)} {hashlib.sha256(path.read_bytes()).hexdigest()}\n".encode())
    return {"files": len(paths), "sha256": every.hexdigest()}


def recorded_command(check):
    """Use the same placeholders when writing and checking a result."""
    return " && ".join(it.format(tmp="/tmp", rattle="$RATTLE") for it in check.commands)


def run(name, check, env, logs=None):
    """Runs one check and gives its result, whether it passed or not."""
    versions = {it: version(it, env) for it in check.uses}
    result = {
        "check": name,
        "asks": check.asks,
        "command": recorded_command(check),
        "commit": commit(check.reads),
        "date": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "machine": machine(),
        "versions": versions,
    }
    if "GITHUB_RUN_ID" in env:  # Everybody can see there how it ended, and whoever signs in what it printed.
        result["run"] = "{GITHUB_SERVER_URL}/{GITHUB_REPOSITORY}/actions/runs/{GITHUB_RUN_ID}".format(**env)
    counts, more, problem, start = {}, {}, None, time.monotonic()
    with tempfile.TemporaryDirectory(prefix="lemma-record.") as tmp:
        said = ""
        for command in check.commands:
            words = [it.format(tmp=tmp, rattle=env["RATTLE"]) for it in shlex.split(command)]
            done = subprocess.run(words, cwd=ROOT, env=env, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
            said += done.stdout
            if done.returncode:
                problem = f"{words[0]} ended with status {done.returncode}"
                break
        seconds = time.monotonic() - start
        if logs and (Path(tmp) / "rattle/logs").is_dir():
            shutil.copytree(Path(tmp) / "rattle/logs", logs / name, dirs_exist_ok=True)
        try:
            if not problem:
                counts, more = check.count(said, Path(tmp)), check.keep(said, Path(tmp))
        except Wrong as error:
            problem = str(error)
    if problem:
        print(said[-4000:])
    return {**result, "counts": counts, "seconds": round(seconds, 1),
            "outcome": f"failed: {problem}" if problem else "passed", **more, "reads": digest(check.reads)}


def needs_newer_python(name, version_info):
    """The fault tally uses Counter.total() and the SQL client uses union types."""
    return version_info < (3, 10) and name in ("faults", "protocol", "sql-scripts", "sql-random", "corpus", "power-blocks")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("checks", nargs="*", metavar="CHECK")
    parser.add_argument("--list", action="store_true")
    parser.add_argument("--out", type=Path, default=RESULTS)
    parser.add_argument("--logs", type=Path)
    options = parser.parse_args()
    if options.list:
        for name, check in CHECKS.items():
            print(f"{name:20} {check.asks}")
        return
    if unknown := set(options.checks) - set(CHECKS):
        parser.error(f"no such check: {', '.join(sorted(unknown))}")
    env, failed = programs(), False
    options.out.mkdir(parents=True, exist_ok=True)
    for name in options.checks or [it for it in CHECKS if it not in ON_REQUEST]:
        if needs_newer_python(name, sys.version_info):
            print(f"{name}: not run, needs Python 3.10 or later")
            failed = True
            continue
        try:
            result = run(name, CHECKS[name], env, options.logs)
        except (OSError, subprocess.CalledProcessError) as error:
            print(f"{name}: not run, since a program that it needs isn't here: {error}")
            failed = True
            continue
        (options.out / f"{name}.json").write_text(json.dumps(result, indent=2, ensure_ascii=False) + "\n")
        print(f"{name}: {result['outcome']} in {result['seconds']} s, {result['counts']}", flush=True)
        failed |= result["outcome"] not in FINE
    raise SystemExit(failed)


if __name__ == "__main__":
    main()
