"""What each version costs: python3 show.py FOLDER, where each machine has a folder with instructions.txt and times.txt."""
import collections, pathlib, statistics, sys
root = pathlib.Path(sys.argv[1])
order = []
count = {}
times = collections.defaultdict(list)
for file in sorted(root.glob('*/instructions.txt')):
    for line in file.read_text().splitlines():
        kind, version, number = line.split()
        count[kind, version] = int(number)
for file in sorted(root.glob('*/versions.txt')):
    order = file.read_text().split()
for file in sorted(root.glob('*/times.txt')):
    per = collections.defaultdict(list)
    for line in file.read_text().splitlines():
        kind, version, number = line.split()
        per[kind, version].append(int(number))
    for key, all in per.items():
        times[key].append(statistics.median(all))
kinds = list(dict.fromkeys(kind for kind, _ in count))
wanted = ['read', 'first-ten', 'insert', 'transfer', 'read-in-transaction', 'read-as-text', 'join-group', 'scan', 'select-1']
kinds = [kind for kind in wanted if kind in kinds]
print('instructions for one piece')
print(f"{'':9}" + ''.join(f'{kind[:12]:>13}' for kind in kinds))
for version in order:
    print(f'{version:9}' + ''.join(f"{count.get((kind, version), 0):13,}" for kind in kinds))
print('nanoseconds for one piece, the median of each machine')
for version in order:
    if (kinds[0], version) in times:
        print(f'{version:9}' + ''.join(f"{'/'.join(str(round(t)) for t in times[kind, version]):>13}" for kind in kinds))
