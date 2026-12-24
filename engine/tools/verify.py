#!/usr/bin/env python3
"""Check the whole engine with the Rattle compiler, on x86-64 Linux with AVX2.

usage: verify.py --rattle CHECKOUT --out NEW_DIR [--only STEP...] [--crates CRATE...]
       verify.py --prepare-only

CHECKOUT is the pinned anthropics/rattle clone with its compiler built. Each step
goes on after a failure, so one run says all that is wrong:

  code      compile every crate without its proofs, and link the shell
  behavior  the shell against the same statements from rustc, and against PostgreSQL 18
  goals     try each crate's proofs, and collect every open goal in OUT/goals/CRATE.txt
  proof     build the crates that had no open goal. Only this step proves anything. Then build the
            program that links them all, and run it on a few inputs
  faults    plant each fault of faults.json. The function that has it must get a new open goal,
            or the written answer to one of its goals must fail. One with "only": "tests" is left
            out: it only makes the code slow, and no contract speaks of time

OUT/summary.md says what happened. OUT/program.json is about that program, and OUT/lemma_restart is the program
itself. --prepare-only stages the crates and plants every fault in a copy, without Rattle, to check this script and
the fault lists.
"""
import argparse
import hashlib
import json
import os
import platform
import random
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

PIN = "3237c1496bb7566637d2bacf51c67d8c984d4e56"
ENGINE = Path(__file__).resolve().parent.parent
CRATES = ["lemma_row", "lemma_key", "lemma_mvcc", "lemma_lock", "lemma_index", "lemma_wal", "lemma_exec", "lemma_core",
          "lemma_file"]
STEPS = ["code", "behavior", "goals", "proof", "faults"]
SHELL = "lemma_shell"
# Rattle's authors say to rely on a contract only from a program with a verdict of its own. This one links every crate.
PROGRAM = "lemma_restart"
STAGED = "lemma_engine"
# With one of these a build would prove less than its contracts say. The shell alone may use `proved`.
SHORTCUTS = {
    ".rt": r"panics_only_if|total_if|#!?\[partial\]|dialect\(|unsafe extern|unsafe \{",
    ".antt": r"\baxiom\b|\bpostulate\b|\bunproved\b|-by_hand\b|native-extension",
    ".bazel": r"\b(proved|unproved|unproved_tests|proves_on_build|axioms|logic)\b",
}
OPEN = re.compile(r"error: `([^`]+)` has goals that its tactic doesn't prove")
GOAL = re.compile(r"(?m)^    goal ([^\s:,]+)")
# An unlabelled loop's goals begin with loop-VAR, and a labelled one's with its label.
CONTRACT = re.compile(r"returns\b|\S+-(init|preserved)\b")


def stage(folder):
    """Copies the crates into the compiler's own Bazel module, and counts the sources that it searched."""
    searched = 0
    for crate in CRATES + [SHELL, PROGRAM]:
        shutil.copytree(ENGINE / crate, folder / crate, ignore=shutil.ignore_patterns("tests"))
        build = folder / crate / "BUILD.bazel"
        build.write_text(build.read_text().replace("@rattle//", "//").replace("//engine/", f"//{folder.name}/"))
        for path in sorted((folder / crate).rglob("*")):
            if crate == SHELL or path.suffix not in SHORTCUTS:
                continue
            searched += 1
            if found := re.search(SHORTCUTS[path.suffix], path.read_text()):
                raise SystemExit(f"{path.relative_to(folder)} has `{found[0]}`, which lets a build prove less")
    return searched


def plant(folder, crate, fault):
    path = folder / crate / fault["file"]
    text = path.read_text()
    if text.count(fault["old"]) != 1 or fault["old"] == fault["new"]:
        raise SystemExit(f"{crate}: the text of fault {fault['name']!r} is there {text.count(fault['old'])} times")
    path.write_text(text.replace(fault["old"], fault["new"]))
    return path, text


def faults_of(crate):
    path = ENGINE / crate / "faults.json"
    return [it for it in json.loads(path.read_text()) if it.get("only") != "tests"] if path.exists() else []


def open_goals(log):
    """Each open goal as (function, goal). The line and the text after it change with any edit."""
    found = []
    for block in re.split(r"(?m)^(?=error\b)", log)[1:]:
        function = OPEN.match(block)
        found += [(function[1], goal) for goal in GOAL.findall(block)] if function else []
    return found


def broken_answers(log, folder):
    """The answers in proofs/ that no longer hold. Each is named FUNCTION-GOAL, after the goal it proves."""
    found = []
    for file, line in re.findall(rf"(?m)^ *--> {STAGED}/(\S+/proofs/\S+\.antt):(\d+):", log):
        names = [re.match(r"pub ([^\s{]+)", text) for text in (folder / file).read_text().splitlines()[:int(line)]]
        found += [names[-1][1]] if (names := [name for name in names if name]) else []
    return found


def function_of(text, fault):
    """The function that a fault is in. One in a constant names a function that uses it."""
    if "function" in fault:
        return fault["function"]
    before = text[:text.index("\n", text.index(fault["old"])) + 1]
    if re.search(r"(?m)^(?:pub )?const \w+:.*\n\Z", before):
        return None
    names = re.findall(r"(?m)^ *(?:pub )?(?:const )?fn (\w+)", before)
    return names[-1] if names else None


def judge(status, before, after, function, broken=()):
    """What a trial says about a fault in `function`, given the goals that were open without it."""
    here = lambda goals: {goal for name, goal in goals if re.split(r"::|\.|-", name)[-1] == function}
    new = here(after) - here(before)
    if status and any(CONTRACT.match(goal) for goal in new):
        return "refused by its contract", new
    # A goal with an answer isn't open. With the fault, its answer no longer holds.
    answers = {found[1] for name in broken if (found := re.search(rf"(?:^|-){function}-(.+)", name))}
    if status and any(CONTRACT.match(goal) for goal in answers):
        return "refused by the proof of its contract", answers
    if status and new:
        return "refused by another goal", new
    if here(before):
        return "can't tell, since its function has open goals without the fault", here(before)
    elsewhere = {f"{name} {goal}" for name, goal in set(after) - set(before)}
    if status and elsewhere:
        return "only another function objects", elsewhere
    return ("no new goal" if status else "ACCEPTED"), set()


def check_judge():
    def log(function, *goals):
        return (f"error: `{function}` has goals that its tactic doesn't prove\n"
                + "".join(f"    goal {goal}\n" for goal in goals) + "  answer each goal in proofs/\n --> a.rt:7:1\n")

    old = open_goals(log("Index::get", "returns, line 2 : ⟦a ≡ b⟧"))
    assert old == [("Index::get", "returns")]
    moved = open_goals(log("Index::get", "returns, line 3 : ⟦a ≡ c⟧"))
    for status, before, after, function, said in [
            (1, old, moved, "get", "can't tell"), (1, old, moved, "put", "no new goal"), (0, [], [], "put", "ACCEPTED"),
            (1, old, moved + open_goals(log("put", "loop-i-preserved, line 9 : x")), "put", "refused by its contract"),
            (1, [], open_goals(log("put", "add-overflow, line 9 : x")), "put", "refused by another goal"),
            (1, [], open_goals(log("cut", "returns")), "put", "only another function")]:
        assert judge(status, before, after, function)[0].startswith(said), (function, said)
    assert judge(1, [], open_goals(log("impl-Index-put", "returns")), "put")[0] == "refused by its contract"
    for broken, said in [("put-returns-clause-paged", "refused by the proof"), ("cut-returns", "no new goal")]:
        assert judge(1, [], [], "put", [broken])[0].startswith(said), broken
    text = "const A: u8 = 1;\nfn a()\n{\n  x\n}\npub const fn b()\n    ensures { y }\n"
    assert [function_of(text, {"old": old}) for old in ("= 1", "x\n", "{ y")] == [None, "a", "b"]


def prepare_only():
    check_judge()
    with tempfile.TemporaryDirectory(prefix="lemma-stage.") as name:
        folder = Path(name) / STAGED
        folder.mkdir()
        print(f"{stage(folder)} source files have no word that lets a build prove less")
        for crate in CRATES + [PROGRAM]:
            for fault in faults_of(crate):
                path, text = plant(folder, crate, fault)
                function = function_of(text, fault)
                if not function or not re.search(rf"\bfn {function}\b", text):
                    raise SystemExit(f"{crate}: fault {fault['name']!r} needs a \"function\" that uses it")
                path.write_text(text)
            print(f"{crate:13} {len(faults_of(crate)):3} faults can be planted")
        left = [p for p in folder.rglob("BUILD.bazel") if "@rattle" in p.read_text() or "//engine/" in p.read_text()]
        if left:
            raise SystemExit(f"labels left in {left}")
    print("Staged. No Rattle build ran.")


class Run:
    def __init__(self, tool, out, jobs):
        self.tool, self.out, self.jobs = tool, out, jobs
        self.folder = tool / STAGED
        self.lines = []

    def say(self, text):
        print(text, flush=True)
        self.lines.append(text)
        (self.out / "summary.md").write_text("\n".join(self.lines) + "\n")

    def command(self, name, *words, cwd=None):
        log = self.out / "logs" / f"{name}.log"
        start = time.monotonic()
        with log.open("w") as stream:
            code = subprocess.run([str(w) for w in words], cwd=cwd or self.tool, stdout=stream,
                                  stderr=subprocess.STDOUT).returncode
        return code, log.read_text(errors="replace"), time.monotonic() - start

    def bazel(self, name, verb, *words):
        return self.command(name, "bazel", verb, f"--jobs={self.jobs}", "--color=no", "--curses=no", *words)

    def binaries(self):
        return Path(subprocess.check_output(["bazel", "info", "bazel-bin"], cwd=self.tool, text=True,
                                            stderr=subprocess.DEVNULL).strip())

    def trial(self, name, crate):
        """The compiler's own quick check. It names every open goal, and gives no verdict."""
        code, log, seconds = self.bazel(name, "run", f"//{STAGED}/{crate}:{crate}.dev")
        return code, log, seconds, open_goals(log)


def first_error(log):
    lines = [line for line in log.splitlines() if re.match(r"\s*(error|ERROR)", line)]
    return (lines or log.splitlines()[-1:] or ["no output"])[0].strip()[:200]


def code(run):
    run.say("\n## Code, compiled without proofs\n")
    for crate in CRATES:
        status, log, seconds = run.bazel(f"code-{crate}", "build", "--output_groups=code", f"//{STAGED}/{crate}")
        run.say(f"- {crate}: {'compiles' if status == 0 else 'REFUSED: ' + first_error(log)} ({seconds:.0f} s)")
    status, log, seconds = run.bazel("code-shell", "build", f"//{STAGED}/{SHELL}:shell")
    run.say(f"- shell: {'links' if status == 0 else 'REFUSED: ' + first_error(log)} ({seconds:.0f} s)")
    if status == 0:
        shutil.copy2(run.binaries() / STAGED / SHELL / "shell", run.out / "shell-rattle")


def behavior(run):
    run.say("\n## Behavior. These are tests, and no proof\n")
    shell = run.out / "shell-rattle"
    if not shell.exists():
        run.say("- Not run: there is no shell from the step `code`.")
        return
    for name, words in (("shell-rust", []), ("shell-rust-fast", ["--fast"])):
        status, log, _ = run.command(name, ENGINE / "tools/shell.sh", run.out / name, *words)
        if status:
            run.say(f"- {name}: rustc failed: {first_error(log)}")
            return
    status, log, _ = run.command("compare", sys.executable, ENGINE / "tools/compare.py", shell,
                                 run.out / "shell-rust-fast", "--rows", "100000")
    run.say(f"- Rattle's code against rustc's, {'the same answers' if status == 0 else 'DIFFERENT'}:\n\n```\n{log.strip()}\n```\n")
    postgres = Path(os.environ.get("PG_BIN", "/usr/lib/postgresql/18/bin"))
    if not (postgres / "initdb").exists():
        run.say("- PostgreSQL was not compared: set PG_BIN to a folder of PostgreSQL 18 programs.")
        return
    status, log, _ = run.command("postgres", sys.executable, ENGINE / "lemma_core/tests/postgres.py", shell,
                                 "--bin", postgres, "--rounds", "20", "--steps", "500")
    run.say(f"- PostgreSQL: {'' if status == 0 else 'DIFFERENT: '}{log.strip().splitlines()[-1]}")


def goals(run, crates):
    run.say("\n## Open goals. A trial, and no verdict\n")
    (run.out / "goals").mkdir(exist_ok=True)
    found = {}
    for crate in crates:
        status, log, seconds, names = run.trial(f"goals-{crate}", crate)
        kept = [line for line in log.splitlines() if not re.match(r"(INFO|Loading|Analyzing|\[)", line)]
        (run.out / "goals" / f"{crate}.txt").write_text("\n".join(kept) + "\n")
        found[crate] = names if status else []
        if status and not names:
            run.say(f"- {crate}: stopped before its goals: {first_error(log)} ({seconds:.0f} s)")
            found[crate] = None
        else:
            functions = len({function for function, _ in found[crate]})
            said = f"{len(found[crate])} open in {functions} functions" if functions else "none"
            run.say(f"- {crate}: {said} ({seconds:.0f} s)")
    (run.out / "goals.json").write_text(json.dumps(found, indent=1))
    return found


def proof(run, crates, found):
    run.say("\n## Proofs. A crate named here as proved has a theorem that AnTT checked\n")
    for crate in crates:
        if found.get(crate) != []:
            run.say(f"- {crate}: not tried, since goals are open")
            continue
        status, log, seconds = run.bazel(f"proof-{crate}", "build", f"//{STAGED}/{crate}")
        # A passing build prints no verdict. The first file is there only if the proofs were checked,
        # and the others only if one of them assumed an axiom.
        made = run.binaries() / STAGED / crate
        said = ("REFUSED: " + first_error(log) if status else "PROVED" if (made / f"{crate}.typing").is_file()
                else f"built, but with no {crate}.typing, so this shows no proof")
        if status == 0 and list(made.rglob("*.axioms")):
            said = "built, but it assumes an axiom"
        run.say(f"- {crate}: {said} ({seconds:.0f} s)")


def contract(text):
    """What the source of a program promises: the mark on the whole crate, and the clauses of `main`."""
    mark, main = re.search(r"(?m)^#!\[(?:total|never_panics)\]$", text), re.search(r"(?ms)^fn main\(\).*?(?=^\{)", text)
    return "\n".join(it[0].rstrip() for it in (mark, main) if it)


def inputs():
    """Nothing, one call again and again, and random calls, which are the same each time."""
    chance = random.Random(1)
    return [b"", bytes(800), *(chance.randbytes(size) for size in (1, 100, 1000, 3000, 10_000, 30_000))]


def missing_verdict(run, made):
    """Builds the program, and says what is wrong if that shows no verdict on it."""
    # Without this flag Bazel leaves out the verdict if its cache has the program that was copied from it.
    status, log, _ = run.bazel(f"proof-{PROGRAM}", "build", r"--remote_download_regex=.*\.verdict$", f"//{STAGED}/{PROGRAM}")
    if status:
        return "REFUSED: " + first_error(log)
    verdict, built = made / PROGRAM / f"{PROGRAM}.verdict", made / PROGRAM / PROGRAM
    # Bazel can leave the verdict of an earlier build there.
    if not verdict.is_file() or verdict.read_bytes() != built.read_bytes():
        return f"built, but it isn't {PROGRAM}.verdict, so this shows no proof"
    if list(made.rglob("*.axioms")):
        return "built, but it or a crate that it links assumes an axiom"


def crates_in(code):
    """The crates that have a function in a program, by the names in its symbol table. Bazel would name each crate that the
    program may use, also if `main` reaches none of it. A name in capitals is a table, which stays there for nobody."""
    return [it for it in CRATES if re.search(rb"\0%b::(?![A-Z_]+\0)" % it.encode(), code)]


def program(run, found):
    """The program that links every crate. It is run too, since one that always runs out of memory keeps any contract."""
    run.say("\n## A whole program. Its verdict is about all code that it reaches\n")
    made = run.binaries() / STAGED
    wrong = missing_verdict(run, made) if found.get(PROGRAM) == [] else "not tried, since goals are open"
    result = {"name": PROGRAM, "contract": contract((ENGINE / PROGRAM / "src/main.rt").read_text())}
    if not wrong:
        binary = Path(shutil.copy2(made / PROGRAM / f"{PROGRAM}.verdict", run.out / PROGRAM))
        code = binary.read_bytes()
        result |= {"links": crates_in(code), "bytes": len(code), "sha256": hashlib.sha256(code).hexdigest(),
                   "inputs": len(inputs()), "largest_input": max(map(len, inputs()))}
        ended = [subprocess.run([binary], input=it, timeout=600).returncode for it in inputs()]
        if any(ended):
            wrong = f"it has a verdict, and ended with the statuses {ended}"
        elif result["links"] != CRATES:
            wrong = f"it has a verdict, and has functions of {', '.join(result['links']) or 'no crate'} alone"
    run.say(f"- {PROGRAM}: {wrong or 'VERDICT'}")
    if not wrong:
        run.say(f"- It has functions of {', '.join(result['links'])}.")
        run.say(f"- It has {result['bytes']:,} bytes, with the SHA-256 {result['sha256']}.")
        run.say(f"- It ended with status 0 on {result['inputs']} inputs of up to {result['largest_input']:,} bytes.")
    (run.out / "program.json").write_text(json.dumps({**result, "accepted": not wrong}, indent=1))


def faults(run, crates, found):
    run.say("\n## Planted faults\n")
    results = {}
    for crate in crates:
        planned = faults_of(crate)
        if found.get(crate) is None or not planned:
            run.say(f"- {crate}: not tried")
            continue
        counts = {}
        for i, fault in enumerate(planned):
            path, text = plant(run.folder, crate, fault)
            function = function_of(text, fault)
            try:
                status, log, _, after = run.trial(f"fault-{crate}-{i}", crate)
            finally:
                path.write_text(text)
            verdict, goals = judge(status, found[crate], after, function, broken_answers(log, run.folder))
            counts[verdict] = counts.get(verdict, 0) + 1
            results[f"{crate}: {fault['name']}"] = {"function": function, "verdict": verdict, "goals": sorted(goals)}
            if not verdict.startswith("refused"):
                why = ": " + first_error(log) if verdict == "no new goal" else ""
                run.say(f"  - {crate}, `{function}`, {fault['name']!r}: {verdict}{why}")
            (run.out / "faults.json").write_text(json.dumps(results, indent=1))
        run.say(f"- {crate}, {len(planned)} faults: " + ", ".join(f"{n} {what}" for what, n in sorted(counts.items())))


def host(run, repo):
    def output(*words, cwd=run.tool):
        try:
            return subprocess.check_output(words, cwd=cwd, text=True, stderr=subprocess.STDOUT).strip()
        except (OSError, subprocess.CalledProcessError) as error:
            return f"not available: {error}"

    lines = [f"toolchain {PIN}", "compiler " + hashlib.sha256((run.tool / "build/rattle").read_bytes()).hexdigest()]
    mark = ENGINE.parent / ".source-commit"
    lines.append("lemmadb " + (mark.read_text().strip() if mark.exists() else output("git", "rev-parse", "HEAD", cwd=ENGINE)))
    lines += [output(*words) for words in (["date", "-u"], ["uptime"], ["lscpu"], ["free", "-h"], ["bazel", "--version"], ["rustc", "-Vv"])]
    for path in sorted(ENGINE.rglob("*")):
        if path.is_file() and "__pycache__" not in path.parts:
            lines.append(f"{hashlib.sha256(path.read_bytes()).hexdigest()} {path.relative_to(ENGINE)}")
    (run.out / "host.txt").write_text("\n".join(lines) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--prepare-only", action="store_true")
    parser.add_argument("--rattle", type=Path)
    parser.add_argument("--out", type=Path)
    parser.add_argument("--only", nargs="+", choices=STEPS, default=STEPS)
    parser.add_argument("--crates", nargs="+", choices=CRATES + [PROGRAM], default=CRATES + [PROGRAM])
    parser.add_argument("--jobs", type=int, default=2, help="Bazel's parallel steps. Each proof takes up to 5 GB")
    options = parser.parse_args()
    if options.prepare_only:
        return prepare_only()
    if not options.rattle or not options.out:
        parser.error("give --rattle and --out, or --prepare-only")
    repo, tool = options.rattle.resolve(), options.rattle.resolve() / "rattle"
    if platform.system() != "Linux" or platform.machine() != "x86_64" or " avx2 " not in Path("/proc/cpuinfo").read_text():
        raise SystemExit("This needs x86-64 Linux with AVX2.")
    if subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=repo, text=True).strip() != PIN:
        raise SystemExit(f"Check out anthropics/rattle at {PIN}.")
    changed = subprocess.check_output(["git", "status", "--porcelain"], cwd=repo, text=True).splitlines()
    if [line for line in changed if not line.endswith(f"rattle/{STAGED}/")]:
        raise SystemExit("The Rattle checkout has changes of its own.")
    if not (tool / "build/rattle").is_file():
        raise SystemExit("Build the compiler with rattle/bootstrap.sh first.")
    options.out.mkdir(parents=True)
    (options.out / "logs").mkdir()
    run = Run(tool, options.out.resolve(), options.jobs)
    host(run, repo)
    # Only this script makes this folder. Its fixed name lets Bazel keep what hasn't changed between runs.
    shutil.rmtree(run.folder, ignore_errors=True)
    run.folder.mkdir()
    try:
        stage(run.folder)
        run.say(f"# The engine under Rattle, {time.strftime('%Y-%m-%d %H:%M UTC', time.gmtime())}")
        if "code" in options.only:
            code(run)
        if "behavior" in options.only:
            behavior(run)
        found = goals(run, options.crates) if {"goals", "proof", "faults"} & set(options.only) else {}
        if "proof" in options.only:
            proof(run, [it for it in options.crates if it != PROGRAM], found)
            if PROGRAM in options.crates:
                program(run, found)
        if "faults" in options.only:
            faults(run, options.crates, found)
    finally:
        shutil.rmtree(run.folder, ignore_errors=True)
    print(f"\nRead {run.out / 'summary.md'} first, and then goals/CRATE.txt.")


if __name__ == "__main__":
    main()
