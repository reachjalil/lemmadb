#!/usr/bin/env bash
# Compile the engine's shell as Rust.
#
#   engine/tools/shell.sh OUT [--fast]
#
# --fast leaves the overflow checks out, as a release build does. Use it only for timing.
set -euo pipefail
# A rustup toolchain for these builds alone, if the default isn't the right one
if [[ -n ${LEMMA_RUST:-} ]]; then export RUSTUP_TOOLCHAIN=$LEMMA_RUST; fi
engine=$(cd "$(dirname "$0")/.." && pwd)
work=$(mktemp -d "${TMPDIR:-/tmp}/lemma-shell.XXXXXX")
trap 'rm -rf "$work"' EXIT
flags=(--edition 2024 -L "$work" -A warnings -C opt-level=3)
if [[ ${2:-} == --fast ]]; then flags+=(-C codegen-units=1); else flags+=(-C overflow-checks=on -C debug-assertions=on); fi
crates=(lemma_row lemma_key lemma_mvcc lemma_lock lemma_index lemma_wal lemma_exec lemma_core)
python3 -I "$engine/tools/strip.py" "$work/src" "${crates[@]/#/$engine/}" "$engine/lemma_shell"
externs=()
for c in "${crates[@]}"; do
  rustc "${flags[@]}" ${externs[@]+"${externs[@]}"} --crate-type rlib --crate-name "$c" -o "$work/lib$c.rlib" "$work/src/$c/lib.rs"
  externs+=(--extern "$c=$work/lib$c.rlib")
done
rustc "${flags[@]}" "${externs[@]}" --crate-name shell -o "$1" "$work/src/lemma_shell/main.rs"
