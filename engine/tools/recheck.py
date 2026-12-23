#!/usr/bin/env python3
"""Have AnTT's second kernel read all that the Rattle compiler has proved about the whole program, on x86-64 Linux.

usage: recheck.py --rattle CHECKOUT --out NEW_DIR

CHECKOUT is the one that verify.py takes. ANTT_CORE is the program that runs the kernel, .local/bin/antt-core by
default. engine/tools/setup-checker.sh makes it.

The compiler keeps its finished proofs in files, beside what it builds. So this builds the program once more and gives
the kernel each of these files: Rattle's logic, what is proved about each crate of its library and of the engine, and the
verdict on the program. OUT/logs/kernel.log has what the kernel said. It passes only if no proof is refused and none is
missing, and its last lines name the axioms that the verdict rests on. That takes eight minutes and 6 GB of memory.

The statement of the verdict has to name the contract of `main`, and proofs/Guarantee.antt of the program has that in the
words of the logic. What nobody looks at here is the code in that statement. That it is the code of this program, and that
the program does what the verdict is about, is the compiler's word.
"""
import argparse
import os
import shutil
import subprocess
from pathlib import Path

import verify

# As in Rattle's bootstrap/recheck: enough for the largest proofs, and the two axioms that AnTT's library offers.
OPTIONS = ("--kernel proved -j 4 --step-limit 400000000000 --memory-limit 64GiB --arena-nodes 4000000000 --process-memory 14GiB "
           "--allow-native-ext nat,char,string --allow-axioms Prim.Axiom.lem,Prim.Axiom.ac --hashes --show Program.theorem").split()


def proofs(run):
    """The folders with finished proofs, each behind those that it builds on. Rattle's own scripts know which and in what order."""
    order = 'source bootstrap/steps.sh; crates "$1"'
    crates = subprocess.check_output(["bash", "-euc", order, "-", f"{verify.STAGED}/{verify.PROGRAM}"], cwd=run.tool, text=True).split()
    made = run.binaries()
    folders = [made / "bazel/checked_linux_logic"]
    for crate in crates:
        folder, name = made / crate.split(":")[0], crate.split(":")[-1].split("/")[-1]
        # Of the library, the verdict checks the types of just the part that the program uses. The whole would be a second version.
        typing = [] if crate.startswith("library/") else ["typing"]
        folders += [folder / f"{name}.{step}.cache" for step in ("contracts", "theorem", *typing, "verdict")]
    return [it for it in folders if it.is_dir()]


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--rattle", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    options = parser.parse_args()
    kernel = Path(os.environ.get("ANTT_CORE", verify.ENGINE.parent / ".local/bin/antt-core")).resolve()
    if not kernel.is_file():
        raise SystemExit(f"There is no {kernel}. On Linux, engine/tools/setup-checker.sh makes it.")
    (options.out / "logs").mkdir(parents=True)
    run = verify.Run(options.rattle.resolve() / "rattle", options.out.resolve(), jobs=2)
    shutil.rmtree(run.folder, ignore_errors=True)
    run.folder.mkdir()
    try:
        verify.stage(run.folder)
        program = f"//{verify.STAGED}/{verify.PROGRAM}"
        # Without this option Bazel can leave the proofs in its cache, and only say that they are fine.
        status, log, seconds = run.bazel("build", "build", "--remote_download_outputs=all", program)
        if status:
            raise SystemExit(f"The compiler refused the program: {verify.first_error(log)}")
        print(f"The compiler has proved {program} ({seconds:.0f} s)", flush=True)
        folders = proofs(run)
        with (run.out / "logs/kernel.log").open("w") as said:
            status = subprocess.run([kernel, *OPTIONS, *folders], stdout=said, stderr=subprocess.STDOUT).returncode
    finally:
        shutil.rmtree(run.folder, ignore_errors=True)
    said = (run.out / "logs/kernel.log").read_text().replace(f"{run.binaries()}/", "")
    # With each hash it names something that the statement of the verdict mentions.
    if not status and f'"Rattle-{verify.PROGRAM}-contracts.main-guarantee"' not in said:
        raise SystemExit("The verdict isn't about the contract of `main`.")
    print("\n".join(line for line in said.splitlines() if not line.startswith("-- content hash of ")))
    raise SystemExit(status)


if __name__ == "__main__":
    main()
