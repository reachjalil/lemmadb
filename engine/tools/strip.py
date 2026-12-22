#!/usr/bin/env python3
"""Turn Rattle crates into Rust by removing contracts, to test behavior.

usage: strip.py OUT_DIR CRATE_DIR...   writes OUT_DIR/CRATE/*.rs

Only text that never runs is removed, so statements keep their order and
meaning. Compile the result with overflow checks on. It proves nothing.
"""
import re
import sys
from pathlib import Path

CLAUSE = re.compile(
    r"\b(?:requires|ensures|always|canceled|total_if|panics_only_if|spec)\*?"
    r"(?:[ \t\n]+[A-Za-z_]\w*)?\s*(?=\{)")
GHOST_NAMED = re.compile(r"\bghost\s+[A-Za-z_]\w*\s*[:=]\s*(?=\{)")
GHOST_BLOCK = re.compile(r"\bghost\s*(?=\{)")
MODEL = re.compile(r"\bimpl(?:<[^{>]*>)?\s+Model\s+for\s+[^{]*(?=\{)")
PROVE = re.compile(r"\bprove!\s*(?=\{)")
MARKS = re.compile(r"#!?\[(?:total(?:\([^)]*\))?|never_panics|partial|unconfined|targets\([^)]*\))\]")


def mask(text):
    """Blank out comments and literals, so braces in them don't count."""
    out = list(text)
    token = re.compile(
        r'//[^\n]*|/\*.*?\*/|b?"(?:\\.|[^"\\])*"|b?\'(?:\\(?:x[0-9a-fA-F]{2}|u\{[^}]*\}|.)|[^\'\\\n])\'', re.S)
    for hit in token.finditer(text):
        for i in range(*hit.span()):
            if out[i] != "\n":
                out[i] = " "
    return "".join(out)


def closing(masked, start):
    depth = 0
    for i in range(start, len(masked)):
        if masked[i] == "{":
            depth += 1
        elif masked[i] == "}":
            depth -= 1
            if depth == 0:
                return i + 1
    raise SystemExit(f"unbalanced brace at offset {start}")


def strip(text):
    for pattern, tail in ((MODEL, ""), (GHOST_NAMED, ",;"), (GHOST_BLOCK, ";"), (PROVE, ";"), (CLAUSE, "")):
        while True:
            masked = mask(text)
            hit = pattern.search(masked)
            if not hit:
                break
            end = closing(masked, hit.end())
            rest = re.match(r"\s*([,;])", masked[end:])
            if tail and rest and rest.group(1) in tail:
                end += rest.end()
            kept = "\n" * text[hit.start():end].count("\n")
            text = text[:hit.start()] + kept + text[end:]
    text = MARKS.sub("", text)
    text = re.sub(r"\bDrop\s*,\s*(?=[^\]]*\)\])|,\s*Drop(?=[^\]]*\)\])", "", text)
    text = re.sub(r"#\[derive\(\s*Drop\s*\)\]", "", text)
    text = re.sub(r"^\s*use (?:std|core)::marker::Model;\s*$", "", text, flags=re.M)
    left = re.search(r"[ℕℤ≡×⊎→λ↦∷]", mask(text))
    if left:
        line = text.count("\n", 0, left.start()) + 1
        raise SystemExit(f"a contract was left at line {line}")
    return text


def main():
    if len(sys.argv) < 3:
        raise SystemExit(__doc__)
    out = Path(sys.argv[1])
    for crate in map(Path, sys.argv[2:]):
        for source in sorted((crate / "src").rglob("*.rt")):
            target = out / crate.name / source.relative_to(crate / "src").with_suffix(".rs")
            target.parent.mkdir(parents=True, exist_ok=True)
            try:
                body = strip(source.read_text())
            except SystemExit as error:
                raise SystemExit(f"{source}: {error}")
            target.write_text("#![allow(warnings)]\n" * (source.name in ("lib.rt", "main.rt")) + body)


if __name__ == "__main__":
    main()
