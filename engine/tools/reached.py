#!/usr/bin/env python3
"""Does engine/lemma_restart reach every function of the engine? The compiler's verdict on that program covers no other.

usage: reached.py [INPUTS]

rustc knows, since it warns of dead code. So this compiles the engine and the program as one crate, without contracts and with
overflow checks. Then it runs that on INPUTS random inputs, 200 by default. It works on any machine, and proves nothing.
"""
import json
import random
import subprocess
import sys
import tempfile
from collections import Counter
from pathlib import Path

import generate
import strip

# Only tests use these, `sizes_of` for `Index::pages`. engine/DESIGN.md names the public ones.
LEFT_OUT = ["crc32c_by_bits", "filter", "pages", "sizes_of"]
# What Rattle's library has and Rust's hasn't: a read by the number of a file, and a `main` that gives a number
AROUND = """mod io {
    pub fn read(_file: u32, buffer: &mut [u8]) -> Result<usize, std::io::Error> {
        std::io::Read::read(&mut std::io::stdin(), buffer)
    }
}
fn main() -> std::process::ExitCode {
    program::main().into()
}
"""


def source():
    """The program as a module beside the engine's"""
    text = strip.strip((generate.ENGINE / "lemma_restart/src/main.rt").read_text())
    text = generate.NAMES.sub(r"crate::\1::", text).replace("use std::io;", "use crate::io;")
    engine = "".join(f'#[path = "{generate.TARGET / it}/mod.rs"]\nmod {it};\n' for it in generate.CRATES)
    return AROUND + engine + "mod program {\n" + text.replace("fn main()", "pub fn main()") + "}\n"


def unreached(warnings):
    """The names that rustc's warnings of dead code point to. Their text leaves the names out if there are many. A field that
    nobody reads is no function: the program makes the calls for a file and doesn't look at them."""
    dead = [it for it in warnings if (it["code"] or {}).get("code") == "dead_code" and "never read" not in it["message"]]
    spans = [span for it in dead for span in it["spans"] if span["is_primary"]]
    return Counter(span["text"][0]["text"][span["column_start"] - 1:span["column_end"] - 1] for span in spans)


def compiled(folder):
    """The program, and what it never reaches"""
    file, program = folder / "main.rs", folder / "restart"
    file.write_text(source())
    built = subprocess.run(["rustc", "--edition", "2024", "-C", "opt-level=2", "-C", "overflow-checks=on", "--error-format=json",
                            "-o", program, file], capture_output=True, text=True)
    said = [json.loads(line) for line in built.stderr.splitlines()]
    if built.returncode:
        raise SystemExit("".join(it["rendered"] for it in said if it["level"] == "error"))
    return program, unreached(said)


def main():
    count = int(sys.argv[1]) if sys.argv[1:] else 200
    with tempfile.TemporaryDirectory(prefix="lemma-reached.") as folder:
        program, left = compiled(Path(folder))
        if new := left - Counter(LEFT_OUT):
            raise SystemExit(f"It never reaches {', '.join(new)}. Call this in engine/lemma_restart, or name it here and in engine/DESIGN.md.")
        if gone := Counter(LEFT_OUT) - left:
            raise SystemExit(f"It reaches {', '.join(gone)} by now. Take this out of the list here, and out of engine/DESIGN.md.")
        chance = random.Random(1)
        for size in (chance.randrange(3000) for _ in range(count)):
            if status := subprocess.run([program], input=chance.randbytes(size)).returncode:
                raise SystemExit(f"It ended with status {status} on {size} bytes")
    print(f"lemma_restart reaches all but {left.total()} functions, and ends with status 0 on {count} random inputs")


if __name__ == "__main__":
    main()
