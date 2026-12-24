"""Only on the branch try-blocks: runs tests/power_blocks.py with changes for experiments.

ONLY=1        leaves out no flush, so only the histories are played
ROUNDS=N      plays the histories so many times
KINDS=name:mkfs:mount,...    other file systems, with _ for a blank
OTHERS=1      somebody else has the file system stored now and then
"""
import os
import re
import sys
from pathlib import Path

path = Path(__file__).with_name("power_blocks.py")
source = path.read_text()


def put(old, new):
    global source
    assert source.count(old) == 1, (old, source.count(old))
    source = source.replace(old, new)


put("def play(disk,", """TOLD = {}


def told(history, before, n, event, bad):
    # Of the commits that a client was told of, how many are missing on the disk with only what was flushed right then
    if before != n and isinstance(event, Said) and event.is_told and re.search("COMMIT|INSERT|DATABASE", event.sql):
        counts = TOLD.setdefault(history, [0, 0])
        counts[0] += 1
        counts[1] += bool(bad)


def play(disk,""")
put("        goes_on = chance.randrange(len(events))\n", "        goes_on, before = chance.randrange(len(events)), None\n")
put("            seen, bad, again = start(on_it, can_be)\n",
    "            seen, bad, again = start(on_it, can_be)\n            told(history, before, n, events[n][1], bad)\n            before = n\n")
put("""disks are wrong", flush=True)
            failed +=""", """disks are wrong, {len(again)} of them after one more cut. Of {TOLD.pop(history, None)} "
                  "commits that were told so many were missing right after", flush=True)
            failed +=""")
put("            print(f\"{kind}, {history}: {len(wrong)}", "            again = [it for it in wrong if 'one more cut' in it]\n            print(f\"{kind}, {history}: {len(wrong)}")
put("bad, tried = bad or start(*second)[1], tried + 1", "bad, tried = bad or (it := start(*second)[1]) and f'after one more cut {it}', tried + 1")
if "ONLY" in os.environ:
    put("in enumerate(flushes, 1):", "in enumerate(flushes[:0], 1):")
put("        for history in HISTORIES:\n", f"        for history in [*HISTORIES] * {os.environ.get('ROUNDS', 1)}:\n")
if "OTHERS" in os.environ:
    put("as server:\n            part(server, found, chance)\n",
        "as server, others_flush(disk.folder, leave_out):\n            part(server, found, chance)\n")
    put("def notes(name):", '''@contextmanager
def others_flush(folder, leave_out):
    """Somebody else has the file system stored now and then, as any program can."""
    over = threading.Event()

    def flush():
        while not over.wait(random.random() / 100):
            run(["sync", "-f", folder])

    thread = threading.Thread(target=flush)
    if not leave_out:
        thread.start()
    try:
        yield
    finally:
        over.set()
        if not leave_out:
            thread.join()


def notes(name):''')
put("import random\n", "import random\nimport re\n")
if "KINDS" in os.environ:
    kinds = [it.split(":") for it in os.environ["KINDS"].replace("_", " ").split(",")]
    put("NUMBERS = count(1)\n", f"KINDS = { {name: (make, mount) for name, make, mount in kinds}!r}\nNUMBERS = count(1)\n")
new = path.with_name("blocks_changed.py")
new.write_text(source)
os.execv(sys.executable, [sys.executable, "-B", new, *sys.argv[1:]])
