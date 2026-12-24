"""Which parts of the program take how many bytes: python3 measure/parts.py PROGRAM"""
import collections
import re
import subprocess
import sys

program = sys.argv[1]
print(subprocess.run(["size", "-A", "-d", program], capture_output=True, text=True).stdout)
listed = subprocess.run(["nm", "-S", "-C", "--defined-only", program], capture_output=True, text=True).stdout
sizes = collections.Counter()
for line in listed.splitlines():
    it = line.split(" ", 3)
    if len(it) == 4 and it[2] in "tTrRdDbBvVwW":
        kind = "code" if it[2] in "tTwW" else "data"
        sizes[kind, re.sub(r"::h[0-9a-f]{16}$", "", it[3])] += int(it[1], 16)
for kind in ("code", "data"):
    of = {name: size for (which, name), size in sizes.items() if which == kind}
    print(f"\n{kind}: {sum(of.values())} bytes in {len(of)} names")
    parts = collections.Counter()
    for name, size in of.items():
        inner = re.search(r"lemma\w+(?:::[a-z_0-9]+){0,2}", name)
        parts[inner[0] if inner else re.sub(r"[<&(]", "", name).split("::")[0][:30]] += size
    for name, size in parts.most_common(40):
        print(f"{size:9} {name}")
    print()
    for name, size in collections.Counter(of).most_common(90 if kind == "code" else 25):
        print(f"{size:9} {name[:170]}")
