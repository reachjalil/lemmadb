#!/usr/bin/env bash
# Get and build AnTT, the program that checks the theorems in engine/.
#
#   engine/tools/setup-checker.sh          makes .local/bin/checker, or does nothing if it is there
#   engine/tools/setup-checker.sh --key    prints what the checker is made from, to name a cache by
#
# It fetches one commit of Rattle into .local/rattle-src, since the proofs import its libraries, and
# builds the `antt` in it. AnTT asks for a certain nightly of Rust, which rustup then fetches. To use
# a toolchain that you have, name it in LEMMA_RUST. On Linux it also makes .local/bin/antt-core, which
# checks finished proofs once more with AnTT's second kernel. That one runs on nothing else.
set -euo pipefail
repository=https://github.com/anthropics/rattle
commit=3237c1496bb7566637d2bacf51c67d8c984d4e56
# The whole repository is 59,000 files. These are the ones that the build and the proofs read, and
# those that engine/WRITING.md sends its reader to.
folders="antt/crates antt/kernels antt/lib antt/port antt/third_party antt/tools rattle/antt
  rattle/library rattle/logic rattle/tests/programs/set rattle/third_party skills"
root=$(cd "$(dirname "$0")/../.." && pwd)
patch=$root/engine/tools/antt-mac.patch
source=$root/.local/rattle-src
checker=$root/.local/bin/checker

missing() { echo "setup-checker.sh needs $1. $2" >&2; exit 2; }
command -v git >/dev/null || missing git "Get it from https://git-scm.com."
# Inside a git hook these name this repository, and the commands below would then change it.
# shellcheck disable=SC2046
unset $(git rev-parse --local-env-vars)

programs=(antt)
if [[ $(uname -s) == Linux ]]; then programs+=(antt-core); fi
key=$(IFS=+; echo "${programs[*]}")-${commit:0:12}-$(git hash-object "$patch" | cut -c1-12)-$(uname -s)-$(uname -m)
if [[ ${1:-} == --key ]]; then echo "$key"; exit; fi
[[ $# == 0 ]] || { sed -n '2,10s/^# \{0,1\}//p' "$0" >&2; exit 2; }

if [[ $(cat "$source/.git/complete" 2>/dev/null) != "$key $folders" ]]; then
  echo "Fetching Rattle at ${commit:0:12} into .local/rattle-src"
  git init --quiet "$source"
  cd "$source"
  git config remote.origin.url "$repository"
  # shellcheck disable=SC2086
  git sparse-checkout set $folders
  git fetch --quiet --depth 1 --filter=blob:none origin "$commit"
  git checkout --quiet --force "$commit"
  if [[ $(uname -s) == Darwin ]]; then git apply "$patch"; fi
  echo "$key $folders" > .git/complete
fi

if [[ ! -x $checker || $(cat "$checker.key" 2>/dev/null) != "$key" ]]; then
  command -v cargo >/dev/null || missing "Rust" "Get it from https://rustup.rs."
  command -v cc >/dev/null || missing "a C compiler" "On a Mac: xcode-select --install. On Debian or Ubuntu: apt install gcc."
  echo "Building the checker. This took 38 minutes on a busy laptop, with 21 minutes of processor time and 7 GB of memory."
  # Rust's version and flags come from files in antt/, which these would override.
  unset RUSTUP_TOOLCHAIN RUSTFLAGS CARGO_BUILD_TARGET
  if [[ -n ${LEMMA_RUST:-} ]]; then export RUSTUP_TOOLCHAIN=$LEMMA_RUST; fi
  cd "$source/antt"
  cargo build --release --locked --target-dir target "${programs[@]/#/--package=}"
  mkdir -p "$(dirname "$checker")"
  if [[ ${#programs[@]} == 2 ]]; then cp target/release/antt-core "$(dirname "$checker")/"; fi
  cp target/release/antt "$checker.new"
  mv "$checker.new" "$checker"
  echo "$key" > "$checker.key"
  rm -rf target
fi
echo "The checker is ready: .local/bin/checker"
