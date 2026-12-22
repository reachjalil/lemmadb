#!/usr/bin/env python3
"""Plant each fault in a copy of the engine and check that a host test fails.

usage: faults.py CRATE...

A fault that survives means that the tests are too weak. The same list is
planted for the Rattle compiler by verify.py, where a proof has to refuse it.
"""
import json
import shutil
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ENGINE = Path(__file__).resolve().parent.parent


def plant(crate, fault):
    with tempfile.TemporaryDirectory(prefix="lemma-fault.") as folder:
        copy = Path(folder) / "engine"
        shutil.copytree(ENGINE, copy)
        target = copy / crate / fault["file"]
        text = target.read_text()
        if text.count(fault["old"]) != 1:
            return fault["name"], f"BAD: old text occurs {text.count(fault['old'])} times"
        target.write_text(text.replace(fault["old"], fault["new"]))
        try:
            run = subprocess.run([copy / "tools/host.sh", crate], capture_output=True, text=True, timeout=240)
        except subprocess.TimeoutExpired:
            return fault["name"], "caught (ran forever)"
        if run.returncode == 0:
            return fault["name"], "SURVIVED"
        if "error[" in run.stderr or "error:" in run.stderr and "test result" not in run.stdout:
            return fault["name"], "BAD: does not compile: " + run.stderr[:300]
        return fault["name"], "caught"


def main():
    if len(sys.argv) < 2:
        raise SystemExit(__doc__)
    failed = False
    for crate in sys.argv[1:]:
        faults = json.loads((ENGINE / crate / "faults.json").read_text())
        with ThreadPoolExecutor(3) as pool:
            for name, result in pool.map(lambda fault: plant(crate, fault), faults):
                print(f"{crate:9} {name:40} {result}")
                failed |= not result.startswith("caught")
    raise SystemExit(failed)


if __name__ == "__main__":
    main()
