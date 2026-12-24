"""Only on the branch try-blocks: runs tests/power_blocks.py with changes for experiments.

ONLY=1        leaves out no flush, so only the histories are played
ROUNDS=N      plays the histories so many times
KINDS=name:mkfs:mount,...    other file systems, with + for a blank and / for a comma
OTHERS=1      somebody else has the file system stored now and then
SHOW=N        so many wrong disks of each history at the end
"""
import os
import sys
from pathlib import Path

path = Path(__file__).with_name("power_blocks.py")
source = path.read_text()


def put(old, new):
    global source
    assert source.count(old) == 1, (old, source.count(old))
    source = source.replace(old, new)


put("partial(start, disk, program, history)", "partial(or_unmounted, disk, program, history)")
put("def play(disk,", """TOLD = {}


def or_unmounted(*about):
    # A file system that breaks its own promise can be so damaged that Linux doesn't mount it
    try:
        return start(*about)
    except subprocess.CalledProcessError as error:
        return {}, f"no mount: {error}", []


def told(history, before, n, event, bad):
    # Of the commits that a client was told of, how many are missing on the disk with only what was flushed right then
    if before != n and isinstance(event, Said) and event.is_told and event.sql.startswith(("BEGIN", "INSERT")):
        counts = TOLD.setdefault(history, [0, 0])
        counts[0] += 1
        counts[1] += bool(bad)


def play(disk,""")
put("        goes_on = chance.randrange(len(events))\n", "        goes_on, before = chance.randrange(len(events)), None\n")
put("            seen, bad, again = look_at(on_it, can_be)\n",
    "            seen, bad, again = look_at(on_it, can_be)\n            told(history, before, n, events[n][1], bad)\n            before = n\n")
put("            print(f\"{kind}, {history}: {len(wrong)} of {tried} disks are wrong\", flush=True)\n",
    "            again = sum('one more cut' in it for it in wrong)\n"
    "            query = sum(' in a query' in it for it in wrong)\n"
    "            print(f\"{kind}, {history}: {len(wrong)} of {tried} disks are wrong, {again} of them after one more cut, {query} after a query. \"\n"
    "                  f\"Of {TOLD.pop(history, None)} commits that were told so many were missing right after\", flush=True)\n")
put("bad, tried = bad or look_at(*second)[1], tried + 1", "bad, tried = bad or (it := look_at(*second)[1]) and f'after one more cut {it}', tried + 1")
put("for it in wrong[:5]]", f"for it in wrong[:{os.environ.get('SHOW', 5)}]]")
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
if "KINDS" in os.environ:
    kinds = [it.split(":") for it in os.environ["KINDS"].replace("+", " ").split(",")]
    kinds = [[word.replace("/", ",") for word in it] for it in kinds]
    put("NUMBERS = count(1)\n", f"KINDS = { {name: (make, mount) for name, make, mount in kinds}!r}\nNUMBERS = count(1)\n")
new = path.with_name("blocks_changed.py")
new.write_text(source)
os.execv(sys.executable, [sys.executable, "-B", new, *sys.argv[1:]])
