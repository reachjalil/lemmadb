"""Two versions of LemmaDB in turns on one machine: python3 paired.py BEFORE AFTER PAIRS
Both servers run all the time, and only one of them has work. In each pair the two do the same for two seconds, one right
after the other, and who goes first changes. So what the machine or its disk does for a while hits both."""
import json, random, statistics, sys
from pathlib import Path
from types import SimpleNamespace
sys.path.insert(0, str(Path(__file__).resolve().parent / "benchmarks"))
import run

names, pairs = ("before", "after"), int(sys.argv[3])
args = SimpleNamespace(rows=100_000, seconds=2, bin="/usr/lib/postgresql/18/bin")
serve = lambda program: run.Served(lambda: run.LemmaDB(Path(program).resolve()), args)
speeds, failures = {}, 0
with serve(sys.argv[1]) as before, serve(sys.argv[2]) as after:
    sides = dict(zip(names, (before, after)))
    for side in sides.values():
        side.fill()
    for number in range(pairs):
        for clients in (1, 16):
            for work in ("insert", "transfer", "read", "first-ten"):
                if clients == 1 and work in ("read", "first-ten") and number % 2:
                    continue
                pair = {}
                for name in names if number % 2 else reversed(names):
                    one = sides[name].run(work, clients)
                    pair[name] = one["per_second"]
                    failures += one["failures"]
                speeds.setdefault((clients, work), []).append(pair)
chance = random.Random(1)
print(f"{'':14}{'pairs':>6}{'before':>9}{'after':>9}   after/before, and where 95% of 2000 random samples of these pairs lie")
for (clients, work), all_ in speeds.items():
    ratios = [pair["after"] / pair["before"] for pair in all_]
    of = sorted(statistics.median(chance.choices(ratios, k=len(ratios))) for _ in range(2000))
    middle = [statistics.median(pair[name] for pair in all_) for name in names]
    print(f"{work:10}{clients:4}{len(ratios):6}{middle[0]:9.0f}{middle[1]:9.0f}   {statistics.median(ratios):.3f}   {of[50]:.3f} to {of[1949]:.3f}")
print("failures", failures)
Path("out").mkdir(exist_ok=True)
Path("out/pairs.json").write_text(json.dumps([[*key, value] for key, value in speeds.items()]))
