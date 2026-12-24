#!/bin/bash
# cost/run.sh OUT VERSION...: builds the program for each version, counts instructions with callgrind and takes times in turns.
set -euo pipefail
out=$1; shift
here=$(cd "$(dirname "$0")" && pwd)
mkdir -p "$out"
build() {
  git worktree add -q "$RUNNER_TEMP/$1" "$1"
  mkdir -p "$RUNNER_TEMP/$1/benchmarks/cost"
  cp -R "$here/Cargo.toml" "$here/src" "$RUNNER_TEMP/$1/benchmarks/cost/"
  (cd "$RUNNER_TEMP/$1/benchmarks/cost" && CARGO_TARGET_DIR="$RUNNER_TEMP/$1/target" cargo build --release --quiet)
  cp "$RUNNER_TEMP/$1/target/release/cost" "$out/cost-$1"
}
git worktree prune
for version in "$@"; do
  while [ "$(jobs -rp | wc -l)" -ge 4 ]; do sleep 1; done
  build "$version" &
done
wait
kinds="read first-ten insert transfer read-in-transaction read-as-text join-group scan select-1"
for kind in $kinds; do
  count=200; case $kind in join-group) count=20;; scan) count=3;; esac
  for version in "$@"; do
    while [ "$(jobs -rp | wc -l)" -ge 4 ]; do sleep 0.2; done
    (valgrind --tool=callgrind --toggle-collect=counted --callgrind-out-file="$out/$version-$kind.callgrind" "$out/cost-$version" $kind $count > /dev/null 2> "$out/$version-$kind.txt"
     all=$(awk '/Collected/ {print $4}' "$out/$version-$kind.txt")
     echo "$kind $version $((all / (count + 20)))" >> "$out/instructions.txt") &
  done
done
wait
for round in 1 2 3 4 5 6 7 8 9; do
  for kind in $kinds; do
    count=60000; case $kind in first-ten) count=30000;; insert|transfer) count=20000;; join-group) count=1500;; scan) count=60;; esac
    for version in $TIMED; do
      echo "$kind $version $("$out/cost-$version" $kind $count)" >> "$out/times.txt"
    done
  done
done
