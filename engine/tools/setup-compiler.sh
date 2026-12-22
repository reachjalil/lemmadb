#!/usr/bin/env bash
# Get the Rattle compiler, which proves that the engine's code keeps its contracts. x86-64 Linux with AVX2.
#
#   engine/tools/setup-compiler.sh          makes .local/rattle, or does nothing if it is there
#   engine/tools/setup-compiler.sh --key    prints what the compiler is made from, to name a cache by
#
# It fetches one commit of Rattle into .local/rattle, and puts a compiler that was built from it into
# rattle/build/ there. Rattle's authors publish the source and no program, and building one takes four to
# six hours. So this gets our own build, from the releases of this repository, and compares its checksum.
# If you'd rather trust your own, name its file in RATTLE_COMPILER. Then run:
#
#   RATTLE=.local/rattle python3 proofs/record.py rattle
set -euo pipefail
repository=https://github.com/anthropics/rattle
commit=3237c1496bb7566637d2bacf51c67d8c984d4e56
file=rattle-${commit:0:8}-x86_64-linux.gz
download=https://github.com/reachjalil/lemmadb/releases/download/rattle-${commit:0:8}/$file
packed=840869f8e0b934f27a92718322a522f12064a90b2dde0890818e7da097a5ff91
unpacked=f33002fbf311d44a0c1d4df229dbcbed5bdb06e401a992fb12f615fdc35747e0
root=$(cd "$(dirname "$0")/../.." && pwd)
source=$root/.local/rattle

missing() { echo "setup-compiler.sh needs $1. $2" >&2; exit 2; }

if [[ ${1:-} == --key ]]; then echo "rattle-${commit:0:12}-${unpacked:0:12}"; exit; fi
[[ $# == 0 ]] || { sed -n '2,13s/^# \{0,1\}//p' "$0" >&2; exit 2; }
if [[ $(uname -sm) != "Linux x86_64" ]] || ! grep -qw avx2 /proc/cpuinfo; then
  missing "x86-64 Linux with AVX2" "The Rattle compiler runs on nothing else."
fi
for it in git curl gzip sha256sum; do command -v "$it" >/dev/null || missing "$it" "Get it from your system's packages."; done
command -v bazel >/dev/null || missing "Bazelisk, installed as bazel" "Get it from https://bazel.build/install/bazelisk."
# Inside a git hook these name this repository, and the commands below would then change it.
# shellcheck disable=SC2046
unset $(git rev-parse --local-env-vars)

if [[ $(cat "$source/.git/complete" 2>/dev/null) != "$commit" ]]; then
  echo "Fetching Rattle at ${commit:0:12} into .local/rattle"
  git init --quiet "$source"
  git -C "$source" config remote.origin.url "$repository"
  git -C "$source" fetch --quiet --depth 1 origin "$commit"
  git -C "$source" -c advice.detachedHead=false checkout --quiet --force "$commit"
  echo "$commit" > "$source/.git/complete"
fi

compiler=$source/rattle/build/rattle
mkdir -p "$source/rattle/build"
if [[ -n ${RATTLE_COMPILER:-} ]]; then
  install -m 755 "$RATTLE_COMPILER" "$compiler"
elif ! sha256sum --check --status <<<"$unpacked  $compiler" 2>/dev/null; then
  echo "Fetching the compiler, 46 MB"
  curl --fail --silent --show-error --location --retry 3 --output "$compiler.gz" "$download"
  sha256sum --check --quiet <<<"$packed  $compiler.gz"
  gzip --decompress --stdout "$compiler.gz" > "$compiler.new"
  sha256sum --check --quiet <<<"$unpacked  $compiler.new"
  chmod 755 "$compiler.new"
  mv "$compiler.new" "$compiler"
  rm "$compiler.gz"
fi
echo "The compiler is ready: RATTLE=.local/rattle"
