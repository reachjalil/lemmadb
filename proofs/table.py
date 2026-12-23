#!/usr/bin/env python3
"""Write proofs/README.md and proofs/statements.json from claims.json, results/ and the sources.

usage: table.py             writes both
       table.py --check     writes nothing, and fails if something doesn't fit

It doesn't fit if a named theorem isn't in its file, if a named result or test isn't there, if a result
didn't pass or is about other sources than those here, or if one of the two files is out of date. So no
number and no statement in them is typed by hand, or grows old without a word.

A claim is proved-code only if it names its "crates", and the Rattle compiler accepted each of them. If it names a
"program" too, that needs the compiler's verdict on it as a whole.
"""
import json
import re
import sys
from functools import cache
from pathlib import Path

from record import CHECKS, FINE, RESULTS, ROOT, digest, recorded_command

PROOFS = ROOT / "proofs"
AREAS = ["rows", "keys", "visibility", "isolation", "locks", "waiting", "indexes", "operators", "queries",
         "log", "recovery", "cleaning", "sql", "storage", "protocol"]
LABELS = {
    "proved-code": "The Rattle compiler accepted the function against its contract, with no goal left open. So for every input that "
                   "the contract allows it ends, doesn't panic and gives what the contract says, unless memory or stack runs out. "
                   "This is about the engine's source, and not about what `rustc` makes of it.",
    "proved-design": "Rattle's proof checker, AnTT, accepted a theorem about the definitions that the contracts name. "
                     "It says something about the design, and not that the code follows it.",
    "tested": "Compared with PostgreSQL, random tests, planted bugs or crash tests.",
    "trusted": "Taken as given: Rattle and its checker, rustc and Rust's library, the Rust around the engine, the operating system, "
               "the processor and the disk.",
    "missing": "Not supported yet.",
}


# ---- Statements, as they stand in the source

@cache
def source(file):
    """The lines of a proof file, and the same lines without comments."""
    text = (ROOT / file).read_text()
    if "{-" in text:
        raise SystemExit(f"{file} has a block comment, and a theorem in it would look like a proved one here. Use -- instead")
    lines = text.split("\n")
    return lines, [re.sub(r"(^| )--.*", "", line).rstrip() for line in lines]


def indent(line):
    return len(line) - len(line.lstrip(" "))


def statement(file, name):
    """A theorem's own text, its place, the comment above it, and the parameters that it stands under."""
    lines, code = source(file)
    begins = re.compile(rf" *(?:pub )?{re.escape(name)}(?= :|$)")
    starts = [at for at, line in enumerate(code[:-1])
              if begins.match(line) and (" :" in line or code[at + 1].lstrip().startswith(":"))]
    if len(starts) != 1:
        raise SystemExit(f"{file} has {len(starts)} theorems named {name}")
    start = starts[0]
    depth = indent(lines[start])
    top, end = start, start + 1
    while end < len(lines) and lines[end].strip() and indent(lines[end]) > depth:
        end += 1
    while re.match(r" *-- ", lines[top - 1]) and indent(lines[top - 1]) == depth:
        top -= 1
    # A theorem in a module has the parameters of every module around it. In a record it would be an assumption.
    under = []
    for at in range(start - 1, -1, -1):
        if depth and code[at] and indent(code[at]) < depth:
            if not re.match(" *(?:pub )?mod ", code[at]):
                raise SystemExit(f"{file} line {start + 1}: {name} is a part of a record, a type or a proof, and no theorem")
            depth = indent(code[at])
            last = next(it for it in range(at, start) if code[it].endswith("where"))
            under.insert(0, "\n".join(lines[at:last + 1]))
    return {"name": name, "file": file, "line": start + 1, "statement": "\n".join(lines[start:end]),
            "comment": " ".join(it.strip().removeprefix("-- ") for it in lines[top:start]), "under": under}


# ---- What has to fit

def fresh(name, results):
    return name in results and not mismatch(name, results[name])


def mismatch(name, result):
    if result.get("check") != name:
        return f"{name}.json contains a result for {result.get('check')}"
    if result.get("command") != recorded_command(CHECKS[name]):
        return f"{name} ran a different command. Run proofs/record.py {name}"
    if result["reads"] != digest(CHECKS[name].reads):
        return f"{name} is about other sources than those here. Run proofs/record.py {name}"


def accepted(results):
    """The crates that the Rattle compiler accepted with no goal left open, as they are here."""
    crates = results["rattle"]["crates"] if fresh("rattle", results) else {}
    return [name for name, it in crates.items() if it["accepted"] and it["open_goals"] == 0]


def verified(results):
    """The program that links the crates and has the compiler's verdict as a whole, as it is here"""
    program = results["rattle"].get("program", {}) if fresh("rattle", results) else {}
    return program if program.get("accepted") and program["links"] == accepted(results) else None


def problems(claims, results):
    ids = [claim["id"] for claim in claims]
    yield from (f"two claims are named {it}" for it in sorted({it for it in ids if ids.count(it) > 1}))
    for claim in claims:
        name, label = claim["id"], claim["label"]
        if claim["area"] not in AREAS or label not in LABELS:
            yield f"{name} has an area or a label that isn't in the lists"
        if label == "proved-code" and not (claim.get("crates") and set(claim["crates"]) <= set(accepted(results))):
            yield (f"{name} says proved-code, and the Rattle compiler hasn't accepted that code as it is here. "
                   "Run proofs/record.py rattle, or ask for it in the pull request")
        if "program" in claim and claim["program"] != (verified(results) or {}).get("name"):
            yield f"{name} is about the program {claim['program']}, and the Rattle compiler has given it no verdict as it is here"
        if label == "proved-design" and not claim["theorems"]:
            yield f"{name} names no theorem"
        if label == "tested" and not claim["tests"]:
            yield f"{name} names no test"
        if any(not re.fullmatch(r"engine/\w+/specs/.*\.antt", it["file"]) for it in claim["theorems"]):
            yield f"{name} names a file that the proof checker doesn't see"
    named = {it for claim in claims for it in claim["tests"]} | {"theorems", "sources"}
    for it in sorted(named - set(results)):
        if not (ROOT / it).is_file():
            yield f"there is no result or test {it}"
    for name, result in results.items():
        if name not in CHECKS:
            yield f"record.py has no check for the result {name}"
            continue
        if reason := mismatch(name, result):
            yield reason
        # The compiler can accept some crates before the others. The page says which.
        if result["outcome"] not in FINE and not (name == "rattle" and accepted(results)):
            yield f"{name} {result['outcome']}"


# ---- The page

def checks(results):
    yield "| Check | Question | Counted | Outcome |"
    yield "|---|---|---|---|"
    for name, check in CHECKS.items():
        if it := results.get(name):
            counted = ", ".join(f"{n:,} {what}" for what, n in it["counts"].items() if isinstance(n, int))
            outcome = f"{it['outcome']} at `{it['commit'][:7]}`, {it['date'][:10]}"
            if "run" in it:
                outcome = f"[{outcome}]({it['run']})"
            yield f"| [{name}](results/{name}.json) | {check.asks} | {counted} | {outcome} |"
        else:
            yield f"| {name} | {check.asks} | | **no result** |"


def rests_on(claim, lines, results):
    theorems = [f"[{it['name']}](../{it['file']}#L{lines[it['file'], it['name']]})" for it in claim["theorems"]]
    tests = [f"[{it}](results/{it}.json)" if it in results else f"{it} (**no result**)" if it in CHECKS
             else f"[{Path(it).name}](../{it})" for it in claim["tests"]]
    code = [f"[{it}](results/rattle.json)" for it in claim.get("crates", [])]
    program = [f"[{claim['program']}](../engine/{claim['program']}/src/main.rt)"] if "program" in claim else []
    kinds = {"Accepted by the compiler": code, "Verdict on the program": program, "Theorems": theorems, "Tests": tests}
    return "<br>".join(f"{kind}: {', '.join(them)}" for kind, them in kinds.items() if them)


def area(name, claims, lines, results):
    yield from ("", f"## {'SQL' if name == 'sql' else name.capitalize()}", "")
    if claims:
        yield from ("| Claim, and what exactly it means | | Rests on |", "|---|---|---|")
    else:
        yield "Nothing is claimed yet."
    for it in claims:
        yield f"| **{it['says']}**<br>{it['means']} | {it['label']} | {rests_on(it, lines, results)} |"


def whole(program):
    if not program:
        return ""
    return (f"\n\nIt has also given its verdict on a whole program with all of them in it, [{program['name']}]"
            f"(../engine/{program['name']}/src/main.rt).\nThis is the contract of its `main`, and "
            f"[one of the claims](#recovery) says what that means:\n\n```rattle\n{program['contract']}\n```")


def compiler(results):
    if code := accepted(results):
        every = len(results["rattle"]["crates"])
        which = f"all {every} crates of the engine" if len(code) == every else f"{len(code)} of the {every} crates of the engine"
        return (f"The Rattle compiler has accepted the code of {which}: {', '.join(code)}.\n"
                "[Its record](results/rattle.json) has the command, the compiler's checksum and our script's summary. It is about the source in\n"
                "`engine/`, and any change there makes it old. The first two [gaps](#known-gaps) say what it doesn't cover."
                + (f"\nThe compiler ran on [GitHub's machine]({run}), which keeps all that it printed for 90 days."
                   if (run := results["rattle"].get("run")) else "")
                + whole(verified(results)))
    return ("Nothing is proved-code, because no Rattle compiler has accepted the engine as it is here. It runs only on\n"
            "x86-64 Linux with AVX2, where `python3 proofs/record.py rattle` would ask it.")


def page(said, lines, results):
    claims = said["claims"]
    count = {label: sum(it["label"] == label for it in claims) for label in LABELS}
    elsewhere = " and ".join(sorted({it["machine"] for it in results.values() if "run" not in it}))
    minutes = sum(it["seconds"] for it in results.values()) / 60
    text = [
        "<!-- Written by proofs/table.py from claims.json and results/. Change those, and run it again. -->",
        "", "# What is known about LemmaDB, and how", "",
        "LemmaDB is a research preview. This is the list of what the project claims about itself: each claim in a",
        "sentence, the exact condition for it, and what it rests on.",
        "", "## Five words", "", "| Word | Meaning | Claims |", "|---|---|---|",
        *(f"| {label} | {meaning} | {count[label]} |" for label, meaning in LABELS.items()),
        "", compiler(results),
        "", "## What was run", "", *checks(results),
        "", "Each outcome is about the commit beside it. `python3 proofs/table.py --check` says which sources have changed",
        "since then. An outcome with a link comes from GitHub's machines, and leads to the run there. GitHub keeps what the check",
        "printed for 90 days, and shows it to those who sign in.",
        "The commits have had new ids since 23 December 2026, and the table has the new ones. A run from before shows the older id.",
        *([f"The others come from {elsewhere}."] if elsewhere else []),
        "A declaration is a definition or a theorem.",
    ]
    if proof := results.get("theorems"):
        text += [
            f"The proof checker came from [Rattle](https://github.com/anthropics/rattle) at {proof['versions']['rattle'][:12]}, and",
            "started with an empty cache, so that it took nothing on trust from an earlier run. It works out numbers,",
            "characters and strings by itself, which no proof covers.",
        ]
        if fresh("theorems-again", results):
            text += ["AnTT has a second kernel, in a program of its own. That has read each finished proof again, and accepted it."]
        if "Linux x86_64" not in proof["machine"]:
            text += [
                "Its authors have tested it well on x86-64 Linux only, and this run used a different machine. On GitHub an",
                "x86-64 Linux machine reads every theorem after each [change to the engine](../.github/workflows/engine.yml).",
            ]
    if "rattle" in results and "run" not in results["rattle"]:
        text += ["", "Bazel runs the Rattle compiler, and keeps what it has proved for as long as the sources stay the same. So the",
                 "time in the record of `rattle` can be that of a second run."]
    for name in AREAS:
        text += area(name, [it for it in claims if it["area"] == name], lines, results)
    return "\n".join([
        *text, "", "## Known gaps", "", *(f"- {gap}" for gap in said["gaps"]),
        "", "## Check it all", "", "```sh",
        "engine/tools/setup-checker.sh && python3 proofs/record.py && python3 proofs/table.py", "```", "",
        "The first part gets Rattle's proof checker and builds it, once. `record.py` runs every check above but the first",
        f"three and `corpus`, and `table.py` writes this page from the results. All checks above took {minutes:.0f} minutes in",
        "total. They need Rust, Python and the programs of PostgreSQL 18 in `PG_BIN`. AnTT's second kernel runs on Linux only, and",
        "`record.py` leaves `theorems-again` out elsewhere. The first three need x86-64 Linux with AVX2 and the Rattle compiler:",
        "[docs/run.md](../docs/run.md#check-the-code) has the commands. `corpus` fetches a script that isn't ours and runs it, so",
        "it runs only if you name it.",
        "`record.py --list` says what there is, and `record.py CHECK` runs one. `./check all` asks nearly the same as",
        "`record.py` in less time, without the Rattle compiler too, and writes nothing here.", "",
        "`table.py --check` needs only Python. It fails if a claim names a theorem or a result that isn't there, if a",
        "source has changed since it was checked, or if this page says something else than the results.", "",
        "[statements.json](statements.json) has the exact statement of every theorem that is named here.", ""])


def main():
    if sys.argv[1:] not in ([], ["--check"]):
        raise SystemExit(__doc__)
    said = json.loads((PROOFS / "claims.json").read_text())
    results = {path.stem: json.loads(path.read_text()) for path in sorted(RESULTS.glob("*.json"))}
    # Only record.py says which sources a result is about. Without that it is no result.
    wrong = [f"{name}.json wasn't written by record.py" for name, it in results.items() if "reads" not in it]
    results = {name: it for name, it in results.items() if "reads" in it}
    named = {(it["file"], it["name"]): it for claim in said["claims"] for it in claim["theorems"]}
    theorems = [statement(*it) for it in named]
    lines = {(it["file"], it["name"]): it["line"] for it in theorems}
    files = {
        "README.md": page(said, lines, results),
        "statements.json": json.dumps({"theorems": theorems}, indent=2, ensure_ascii=False) + "\n",
    }
    wrong += problems(said["claims"], results)
    for name, text in files.items():
        path = PROOFS / name
        if not sys.argv[1:]:
            path.write_text(text)
        elif not path.is_file() or path.read_text() != text:
            wrong.append(f"proofs/{name} is out of date. Run proofs/table.py")
    print(*wrong, f"{len(said['claims'])} claims, {len(theorems)} theorems, {len(results)} results, {len(wrong)} problems", sep="\n")
    raise SystemExit(1 if wrong and sys.argv[1:] else 0)


if __name__ == "__main__":
    main()
