#!/usr/bin/env python3
"""Count the lines of LemmaDB, and draw docs/parts.svg for the README.

--check says if the picture is out of date, or a number in the README that comes from here or from proofs/results.
--counts prints the numbers for the site.
"""
import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "benchmarks"))
from machine import code_lines  # noqa: E402

PARTS = json.loads((ROOT / "site/src/data/parts.json").read_text())


def lines(folder, ending):
    return code_lines((ROOT / folder).rglob(f"*.{ending}"))


def planted(part, others):
    """The planted bugs of a part, without those that are only for the `others`."""
    return sum(it.get("only") != others for it in json.loads((ROOT / f"engine/lemma_{part}/faults.json").read_text()))


# The picture and the site count the bugs that a test has to notice. The compiler gets nearly the same ones.
rows = [(p, what, lines(f"engine/lemma_{p}/src", "rt"), lines(f"engine/lemma_{p}/specs", "antt"), planted(p, "proof"))
        for p, what in PARTS]
code, proof, bugs = (sum(r[i] for r in rows) for i in (2, 3, 4))
refused = sum(planted(p, "tests") for p, _ in PARTS)
# Loop invariants and answers for the compiler. Only it can check them, so they are a number of their own.
answers = sum(lines(f"engine/lemma_{p}/proofs", "antt") for p, _ in PARTS)
around = lines("crates/lemmadb/src", "rs")
# The one-file model and the proof that connects it to the batch decisions.
specs = ROOT / "engine/lemma_core/specs"
model = code_lines([*specs.rglob("Disk*.antt"), specs / "Lemmas/Batch.antt"])
if "--counts" in sys.argv:
    names = ("name", "what", "rattle", "proof", "bugs")
    print(json.dumps({"parts": [dict(zip(names, r)) for r in rows], "around": around, "model": model}))
    sys.exit()
most = max(r[3] for r in rows)
WIDE, STEP, TOP = 300, 30, 62
out = [f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 860 {TOP + STEP * len(rows) + 44}" role="img" '
       f'aria-label="{code:,} lines of Rattle, {proof:,} lines of definitions and proofs and {bugs} planted bugs, by part of the engine">',
       "<style>text{font:14px ui-sans-serif,system-ui,sans-serif;fill:#15191d}.s{fill:#56616b}.b{font-weight:600}"
       ".n{text-anchor:end;font-variant-numeric:tabular-nums}rect{fill:#0a6b4b}line{stroke:#d6dce1}"
       "@media(prefers-color-scheme:dark){text{fill:#e4e9ed}.s{fill:#98a4af}rect{fill:#5fcfa4}line{stroke:#2b333b}}</style>",
       '<text class="b" y="22">Part of the engine</text><text class="b n" x="390" y="22">Rattle, lines</text>'
       '<text class="b" x="420" y="22">Definitions and proofs, lines</text><text class="b n" x="860" y="22">Planted bugs</text>'
       '<line x1="0" x2="860" y1="36" y2="36"/>']
for i, (part, what, c, p, b) in enumerate(rows):
    y = TOP + STEP * i
    w = max(2, WIDE * p / most)
    out.append(f'<text class="b" y="{y}">{part}</text><text class="s" x="58" y="{y}">{what}</text>'
               f'<text class="n" x="390" y="{y}">{c:,}</text><rect x="420" y="{y - 11}" width="{w:.1f}" height="13" rx="2"/>'
               f'<text x="{428 + w:.1f}" y="{y}">{p:,}</text><text class="n" x="860" y="{y}">{b}</text>')
y = TOP + STEP * len(rows)
out.append(f'<line x1="0" x2="860" y1="{y - 18}" y2="{y - 18}"/><text class="b" y="{y + 8}">All</text>'
           f'<text class="b n" x="390" y="{y + 8}">{code:,}</text><text class="b" x="420" y="{y + 8}">{proof:,}</text>'
           f'<text class="b n" x="860" y="{y + 8}">{bugs}</text></svg>\n')
made, target = "\n".join(out), ROOT / "docs/parts.svg"
readme = (ROOT / "README.md").read_text()
passed = json.loads((ROOT / "proofs/results/corpus.json").read_text())["counts"]["passed"]
for number in (f"{code:,} lines of Rattle", f"{proof:,} lines of definitions and proofs", f"Another {answers:,} lines",
               f"{model:,} lines are about a small model",
               f"refused all {refused}", f"LemmaDB to {passed:,} by ours"):
    if number not in readme:
        sys.exit(f"README.md should say: {number}")
# The Rust around the engine changes with nearly every commit, so its number may be a tenth off.
about = re.search(r"about ([\d,]+) lines, and no proof", readme)
if not about or abs(int(about[1].replace(",", "")) - around) > around / 10:
    sys.exit(f"README.md should say: about {round(around, -2):,} lines, and no proof")
if "--check" in sys.argv:
    sys.exit(0 if target.read_text() == made else "docs/parts.svg is out of date: run site/scripts/parts.py")
target.write_text(made)
print(code, proof, bugs, answers, around)
