#!/usr/bin/env python3
"""Write the engine as Rust, so that anyone can build it with cargo.

usage: generate.py            writes crates/lemmadb-core/src
       generate.py --check    writes nothing, and fails if a file there is out of date

The Rattle source in engine/ is the only source. This removes its contracts with
strip.py, turns each crate into a module, and formats the result with rustfmt. No
statement changes, apart from the constants in PORTABLE. CI runs --check, so the two
can't drift apart.
"""
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ENGINE = Path(__file__).resolve().parent.parent
TARGET = ENGINE.parent / "crates/lemmadb-core/src"
CRATES = ["lemma_row", "lemma_key", "lemma_mvcc", "lemma_lock", "lemma_index", "lemma_wal", "lemma_exec", "lemma_core",
          "lemma_file"]
# Rattle knows 64-bit machines only, and the web page runs on a 32-bit one. The value on 64 bits is the same.
PORTABLE = {
    "lemma_row/mod.rs": ("const TOO_LONG: usize = 1 << 32;",
                         "const TOO_LONG: usize = match 1usize.checked_shl(32) {\n    Some(it) => it,\n    None => usize::MAX,\n};"),
}
NAMES = re.compile(rf"(?<![\w:])({'|'.join(CRATES)})::")


def module(text, source):
    text = text.removeprefix("#![allow(warnings)]\n")
    text = NAMES.sub(r"crate::\1::", text)
    head = f"// Generated from {source} by engine/tools/generate.py. Change it there.\n\n"
    return head + text.lstrip("\n")


def generate():
    files = {}
    with tempfile.TemporaryDirectory(prefix="lemma-generate.") as folder:
        out = Path(folder)
        subprocess.run([sys.executable, "-I", ENGINE / "tools/strip.py", out, *(ENGINE / it for it in CRATES)], check=True)
        for crate in CRATES:
            for path in sorted((out / crate).glob("*.rs")):
                source = f"engine/{crate}/src/{path.stem}.rt"
                name = f"{crate}/mod.rs" if path.stem == "lib" else f"{crate}/{path.stem}.rs"
                text = module(path.read_text(), source)
                if name in PORTABLE:
                    old, new = PORTABLE[name]
                    if text.count(old) != 1:
                        raise SystemExit(f"{name} no longer has {old!r} once: look at PORTABLE")
                    text = text.replace(old, new)
                path.write_text(text)
                files[name] = path
        # rustfmt follows `mod` lines, so it gets each file by itself, through standard input.
        done = {}
        for name, path in files.items():
            run = subprocess.run(["rustfmt", "--edition", "2024"], input=path.read_text(), capture_output=True,
                                 text=True, cwd=ENGINE.parent)
            if run.returncode:
                raise SystemExit(f"rustfmt refused {name}:\n{run.stderr}")
            done[name] = run.stdout
    return done


def main():
    check = sys.argv[1:] == ["--check"]
    if sys.argv[1:] and not check:
        raise SystemExit(__doc__)
    files = generate()
    there = {str(path.relative_to(TARGET)) for crate in CRATES for path in (TARGET / crate).glob("*.rs")}
    stale = sorted(there - set(files))
    changed = [name for name, text in files.items() if not (TARGET / name).exists() or (TARGET / name).read_text() != text]
    if check:
        for name in changed + stale:
            print("out of date:", name)
        if changed or stale:
            raise SystemExit("Run engine/tools/generate.py and commit the result.")
        print(f"{len(files)} generated files match engine/")
        return
    for name in stale:
        (TARGET / name).unlink()
    for name in changed:
        (TARGET / name).parent.mkdir(parents=True, exist_ok=True)
        (TARGET / name).write_text(files[name])
    print(f"{len(files)} files, {len(changed)} written")


if __name__ == "__main__":
    main()
