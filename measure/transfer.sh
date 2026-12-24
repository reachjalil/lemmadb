#!/bin/bash
# measure/transfer.sh OUT VERSION...: where the time of a transfer goes, with the C library of Linux and with musl
set -euo pipefail
out=$1; shift
mkdir -p "$out"
build() {
  git worktree add -q "$RUNNER_TEMP/$1" "$1"
  mkdir -p "$RUNNER_TEMP/$1/benchmarks/cost"
  cp -R benchmarks/cost/Cargo.toml benchmarks/cost/src "$RUNNER_TEMP/$1/benchmarks/cost/"
  for libc in gnu musl; do
    target=x86_64-unknown-linux-$libc
    (cd "$RUNNER_TEMP/$1/benchmarks/cost" && CARGO_TARGET_DIR="$RUNNER_TEMP/$1/target" cargo build --release --quiet --target $target)
    cp "$RUNNER_TEMP/$1/target/$target/release/cost" "$out/cost-$1-$libc"
  done
}
for version in "$@"; do build "$version" & sleep 2; done
wait
for libc in gnu musl; do
  for version in "$@"; do
    it="$out/cost-$version-$libc"
    echo "$libc $version $(/usr/bin/time -f '%F major, %R minor page faults, %S s in the system, %U s in the program, %M KB' "$it" transfer 40000 2>&1 | tr '\n' ' ')" | tee -a "$out/faults.txt"
    strace -c -f -o "$out/calls-$version-$libc.txt" "$it" transfer 5000 > /dev/null
    echo "== $libc $version"; head -12 "$out/calls-$version-$libc.txt"
  done
done
for round in 1 2 3 4 5 6 7 8 9; do
  for kind in transfer update begin-commit insert read; do
    count=20000; case $kind in read|begin-commit) count=60000;; esac
    for libc in gnu musl; do
      for version in "$@"; do
        echo "$kind $libc $version $("$out/cost-$version-$libc" $kind $count)" >> "$out/times.txt"
      done
    done
  done
  for version in "$@"; do
    echo "transfer gnu-without-trim $version $(MALLOC_TRIM_THRESHOLD_=1000000000 MALLOC_MMAP_THRESHOLD_=1000000000 "$out/cost-$version-gnu" transfer 20000)" >> "$out/times.txt"
  done
done
python3 - "$out/times.txt" <<'P'
import collections, statistics, sys
all = collections.defaultdict(list)
for line in open(sys.argv[1]):
    kind, libc, version, time = line.split()
    all[kind, libc, version].append(int(time))
for (kind, libc, version), times in all.items():
    print(f"{kind:14}{libc:18}{version:10}{statistics.median(times):9.0f}   {min(times)} to {max(times)}")
P
