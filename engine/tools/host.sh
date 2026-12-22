#!/usr/bin/env bash
# Compile a crate's statements as Rust and run its behavior tests.
#
#   tools/host.sh CRATE...     builds dependencies too, then runs CRATE/tests/host.rs
#
# LEMMA_HOST_ARGS goes to the test program, as in LEMMA_HOST_ARGS="--ignored --nocapture longer".
#
# Overflow, bounds and cast checks are on, so an unproved operation panics
# instead of wrapping. Passing here is a test result, and never a proof.
set -euo pipefail
# A rustup toolchain for these builds alone, if the default isn't the right one
if [[ -n ${LEMMA_RUST:-} ]]; then export RUSTUP_TOOLCHAIN=$LEMMA_RUST; fi
engine=$(cd "$(dirname "$0")/.." && pwd)
# Without a crate it would run nothing and still succeed.
[[ $# -gt 0 ]] || { echo "usage: host.sh CRATE..." >&2; exit 2; }
declare_deps() {
  case $1 in
    lemma_key|lemma_exec) echo lemma_row ;;
    lemma_core) echo lemma_row lemma_key lemma_mvcc lemma_lock lemma_index lemma_wal lemma_exec ;;
    shell) echo lemma_row lemma_key lemma_mvcc lemma_lock lemma_index lemma_wal lemma_exec lemma_core ;;
  esac
}
work=$(mktemp -d "${TMPDIR:-/tmp}/lemma-host.XXXXXX")
trap 'rm -rf "$work"' EXIT
flags=(--edition 2024 -C opt-level=2 -C overflow-checks=on -C debug-assertions=on -L "$work" -A warnings)
built=" "
build() {
  local crate=$1 dep; local externs=()
  [[ $built == *" $crate "* ]] && return
  for dep in $(declare_deps "$crate"); do build "$dep"; externs+=(--extern "$dep=$work/lib$dep.rlib"); done
  python3 -I "$engine/tools/strip.py" "$work/src" "$engine/$crate"
  if [[ -f $work/src/$crate/lib.rs ]]; then
    rustc "${flags[@]}" ${externs[@]+"${externs[@]}"} --crate-type rlib --crate-name "$crate" -o "$work/lib$crate.rlib" "$work/src/$crate/lib.rs"
  fi
  built+="$crate "
}
for crate in "$@"; do
  build "$crate"
  externs=(--extern "$crate=$work/lib$crate.rlib")
  for dep in $(declare_deps "$crate"); do externs+=(--extern "$dep=$work/lib$dep.rlib"); done
  rustc "${flags[@]}" "${externs[@]}" --test --crate-name host -o "$work/$crate-host" "$engine/$crate/tests/host.rs"
  echo "== $crate"
  LEMMA_ENGINE_DIR=$engine "$work/$crate-host" --quiet ${LEMMA_HOST_ARGS:-}
done
