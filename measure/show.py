"""The medians of all rounds beside each other: python3 measure/show.py FOLDER"""
import collections, json, pathlib, statistics, sys
found, memory, names = collections.defaultdict(list), collections.defaultdict(list), []
for file in sorted(pathlib.Path(sys.argv[1]).glob("*.json")):
    name = file.stem.rpartition("-")[0]
    names += [name] * (name not in names)
    report = json.loads(file.read_text())
    for one in report["speed"]:
        if one["through"] == "server":
            found[one["clients"], one["work"], name].append((one["per_second"], one["median_us"], one["p95_us"]))
    for one in report["once"]:
        if one["through"] == "server":
            memory[name].append(one["memory_filled_bytes"] / 2**20)
print(f"{'':22}" + "".join(f"{name:>22}" for name in names))
for clients, work in sorted({key[:2] for key in found}):
    line = ""
    for name in names:
        runs = found[clients, work, name]
        line += f"{statistics.median(run[0] for run in runs):10.0f}/s{statistics.median(run[1] for run in runs):7.0f} us"
    print(f"{clients:3} {work:18}{line}")
print(f"{'MiB when filled':22}" + "".join(f"{statistics.median(memory[name]):22.1f}" for name in names))
