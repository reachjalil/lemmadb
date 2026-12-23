#!/usr/bin/env python3
"""Plant each fault in a copy of the engine and check that a host test fails.

usage: faults.py [--part K/N] CRATE...

--part 2/9 plants the second of every nine faults, for a quick look or to share the work.
A fault that survives means that the tests are too weak. The same list is
planted for the Rattle compiler by verify.py, where a proof has to refuse it.
One with "only": "proof" shows in no answer that a test could get, so it isn't
planted here.
"""
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

ENGINE = Path(__file__).resolve().parent.parent


def test(engine, crate, seconds):
    """What the crate's host tests say about the engine in this folder."""
    # A test that never ends is a grandchild, so the whole group has to be stopped.
    run = subprocess.Popen([engine / "tools/host.sh", crate], stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                           text=True, start_new_session=True)
    try:
        out, err = run.communicate(timeout=seconds)
    except subprocess.TimeoutExpired:
        os.killpg(run.pid, signal.SIGKILL)
        run.communicate()
        return "caught by a test that never ends"
    if run.returncode == 0:
        return "SURVIVED"
    if "test result: FAILED" in out:
        return "caught"
    # host.sh names the crate once it has compiled. A stack overflow ends the tests without a result.
    return "caught by a crash" if f"== {crate}\n" in out else "BAD: does not compile: " + err[:300]


def plant(crate, fault, seconds):
    with tempfile.TemporaryDirectory(prefix="lemma-fault.") as folder:
        copy = Path(folder) / "engine"
        shutil.copytree(ENGINE, copy)
        target = copy / crate / fault["file"]
        text = target.read_text()
        if text.count(fault["old"]) != 1:
            return fault["name"], f"BAD: old text occurs {text.count(fault['old'])} times"
        target.write_text(text.replace(fault["old"], fault["new"]))
        return fault["name"], test(copy, crate, seconds)


def main():
    crates, part, parts = sys.argv[1:], 1, 1
    if crates[:1] == ["--part"]:
        part, parts = map(int, crates[1].split("/"))
        crates = crates[2:]
    if not crates:
        raise SystemExit(__doc__)
    results, before = Counter(), 0
    for crate in crates:
        every = json.loads((ENGINE / crate / "faults.json").read_text())
        faults = [it for it in every if it.get("only") != "proof"]
        if len(faults) < len(every):
            print(f"{crate:12} leaves {len(every) - len(faults)} to the proofs, since no test could see them")
        mine = faults[(part - 1 - before) % parts::parts]
        before += len(faults)
        # Without this a crate that is broken anyway would seem to catch everything.
        start = time.monotonic()
        clean = test(ENGINE, crate, 3600)
        if clean != "SURVIVED":
            raise SystemExit(f"{crate} fails its tests without a fault: {clean}")
        # Ten times as long as without a fault, so that a busy machine isn't taken for an endless loop.
        seconds = max(240, 10 * (time.monotonic() - start))
        with ThreadPoolExecutor(3) as pool:
            for name, result in pool.map(lambda fault: plant(crate, fault, seconds), mine):
                print(f"{crate:12} {name:40} {result}", flush=True)
                results[result.split(":")[0]] += 1
    print(f"{results.total()} faults planted:", ", ".join(f"{n} {result}" for result, n in sorted(results.items())))
    raise SystemExit(any(not result.startswith("caught") for result in results))


if __name__ == "__main__":
    main()
