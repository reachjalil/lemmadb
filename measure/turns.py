"""The benchmark with several commits taking turns on one machine: turns.py TURNS BASE COMMIT..."""
import json, pathlib, statistics, subprocess, sys
root = pathlib.Path(__file__).resolve().parent.parent
turns, commits = int(sys.argv[1]), sys.argv[2:]
found, flushes = {}, []
for commit in commits:
    subprocess.run(["git", "worktree", "add", "-q", root / "target/turns" / commit, commit], cwd=root, check=True)
for turn in range(turns):
    first = turn % len(commits)
    for commit in commits[first:] + commits[:first]:
        tree, out = root / "target/turns" / commit, root / f"target/turns/{commit}-{turn}.json"
        command = ["python3", "benchmarks/run.py", "--bin", "/usr/lib/postgresql/18/bin", "--rounds", "2", "--only", "LemmaDB", "--out", out]
        subprocess.run(command, cwd=tree, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        result = json.loads(out.read_text())
        flushes.append(round(statistics.median(result["flush_us"])))
        for it in result["once"]:
            found.setdefault((it["through"], "memory, MB", ""), {}).setdefault(commit, []).append(it["memory_filled_bytes"] / 1e6)
        for it in result["speed"]:
            assert not it["failures"], it
            found.setdefault((it["through"], it["work"], it["clients"]), {}).setdefault(commit, []).append(it["per_second_by_round"])
print("==", result["machine"]["processor"], "- a flush alone took, in us:", flushes)
print("== middle [least, most] a second of", commits[0][:7], "- the others against it: by the middle, and by the middle of the turns' own ratios")
for key, by in found.items():
    flat = {commit: [n for it in all for n in (it if isinstance(it, list) else [it])] for commit, all in by.items()}
    base = flat[commits[0]]
    line = f"== {key[0]:8}{key[1]:12}{key[2]:3}{statistics.median(base):11.1f} [{min(base):.0f}, {max(base):.0f}]".ljust(56)
    mean = lambda it: statistics.mean(it) if isinstance(it, list) else it
    for commit in commits[1:]:
        ratios = [mean(a) / mean(b) for a, b in zip(by[commit], by[commits[0]])]
        line += f" {commit[:7]} {100 * (statistics.median(flat[commit]) / statistics.median(base) - 1):+6.1f}% {100 * (statistics.median(ratios) - 1):+6.1f}%"
    print(line)
