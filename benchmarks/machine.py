"""What is known about this machine, and what a program takes of it."""
import contextlib
import fcntl
import json
import os
import platform
import re
import subprocess
import sys
import tempfile
import time
from pathlib import Path

IS_MAC = sys.platform == "darwin"


def said(*words, **more):
    """What a command prints."""
    return subprocess.run(words, check=True, capture_output=True, text=True, **more).stdout.strip()


def describe(name):
    if IS_MAC:
        processor = said("sysctl", "-n", "machdep.cpu.brand_string")
    else:
        found = re.search(r"model name\s*: (.*)", Path("/proc/cpuinfo").read_text())
        processor = found[1] if found else platform.machine()
    return {
        "name": name, "system": platform.platform(), "processor": processor, "cores": os.cpu_count(),
        "memory_bytes": os.sysconf("SC_PHYS_PAGES") * os.sysconf("SC_PAGE_SIZE"),
    }


def flush(file):
    """Returns once the file is on the disk. A Mac's fsync leaves it in the disk's own memory."""
    if IS_MAC:
        fcntl.fcntl(file, fcntl.F_FULLFSYNC)
    else:
        os.fdatasync(file)


def flush_times(folder, length, count=200):
    """How many microseconds it takes to write 100 bytes to a file and flush them, with no database at all.

    With a length of 0 the file grows each time. Otherwise it has that length already, and what is written stays inside.
    """
    times = []
    with tempfile.TemporaryFile(dir=folder, buffering=0) as file:
        file.write(bytes(length))
        flush(file)
        file.seek(0)
        for _ in range(count):
            start = time.perf_counter()
            file.write(b"\n" * 100)
            flush(file)
            times.append((time.perf_counter() - start) * 1e6)
    return times


def memory(pid):
    """The bytes of memory that a process and its children take. What they share counts once."""
    parents = [line.split() for line in said("ps", "-ax", "-o", "pid=", "-o", "ppid=").splitlines()]
    pids = [str(pid)] + [child for child, parent in parents if parent == str(pid)]
    if IS_MAC:
        with tempfile.TemporaryDirectory() as folder:
            said("footprint", "-j", f"{folder}/out", *(word for one in pids for word in ("-p", one)))
            return json.loads(Path(folder, "out").read_text())["total footprint"]
    total = 0
    for one in pids:
        with contextlib.suppress(OSError):  # One of them can have ended by now.
            # Each process has its share here of what it shares with others.
            shares = re.findall(r"^Pss:\s+(\d+) kB", Path(f"/proc/{one}/smaps_rollup").read_text(), re.M)
            total += sum(int(share) * 1024 for share in shares)
    return total


def program_size(path):
    """Bytes of a program without what only a debugger reads."""
    with tempfile.TemporaryDirectory() as folder:
        said("strip", "-o", f"{folder}/program", str(path))
        return os.path.getsize(f"{folder}/program")


# What isn't code in a file, by the ending of its name: comments, and lines that only name other files
RUST = r"^\s*/\*(?s:.*?)\*/|^\s*//.*|^\s*(?:pub(?:\(\w+\))? )?(?:use [^;]*|mod \w+);"
NO_CODE = {
    ".rs": RUST, ".rt": RUST,
    ".antt": r"^\s*--.*|^(?:pub )?(?:from |use |mod \w+$).*(?:\n +.*)*",
    ".c": r"/\*(?s:.*?)\*/|^\s*//.*|^\s*#\s*include.*",
}


def code_lines(files):
    """Lines with code in them. Comments, empty lines, imports and tests don't count."""
    count = 0
    for file in map(Path, files):
        if file.name == "tests.rs":
            continue
        text = re.split(r"#\[cfg\((all\()?test", file.read_text(errors="replace"))[0]
        text = re.sub(NO_CODE[file.suffix], "", text, flags=re.M)
        count += sum(1 for line in text.splitlines() if line.strip())
    return count
