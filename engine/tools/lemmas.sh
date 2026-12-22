#!/usr/bin/env bash
# Check crates' specs and lemmas with AnTT alone, on any machine.
#
#   engine/tools/lemmas.sh [CRATE...]        all crates by default
#   engine/tools/lemmas.sh --goals CRATE     allow named holes and print their goals
#   engine/tools/lemmas.sh --report FILE     check everything once more from nothing, and write the
#                                            checker's own report. This is the result to quote
#
# The checker keeps what it accepted in a cache and takes it on trust the next time, which is
# quick while you work. --report gives it an empty cache and one session for all crates.
#
# ANTT is the checker and RATTLE a checkout of the pinned Rattle repository.
# This proves facts about the definitions. It says nothing about the code.
set -euo pipefail
engine=$(cd "$(dirname "$0")/.." && pwd)
root=$(cd "$engine/.." && pwd)
antt=${ANTT:-$root/.local/bin/checker}
rattle=${RATTLE:-$root/.local/rattle-src}
holes=(); report=
if [[ ${1:-} == --goals ]]; then holes=(--allow-holes); shift; fi
if [[ ${1:-} == --report ]]; then report=${2:?--report needs a file}; shift 2; fi
crates=("$@")
if [[ ${#crates[@]} == 0 ]]; then
  for d in "$engine"/*/specs/Lib.antt; do crates+=("$(basename "$(dirname "$(dirname "$d")")")"); done
fi
# One project for each run, so parallel runs never share a folder.
work=$(mktemp -d "${TMPDIR:-/tmp}/lemma-lemmas.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/src"
logic=$rattle/rattle/logic; lib=$rattle/antt/lib
{
  echo '{"name": "Rattle", "mounts": {'
  for pair in RattleAssertions:assertions RattleDenotation:semantics/denotation RattleDescriptions:descriptions \
      RattleGenerated:generated RattleGuarantees:guarantees RattleIeee:semantics/ieee RattleIntegers:semantics/integers \
      RattleLanguage:semantics/language RattleLinuxInputs:linux/inputs RattleLinuxSignatures:linux/signatures \
      RattleMachine:semantics/machine RattleOwnership:ownership RattleSpecs:specs RattleTriples:triples; do
    echo "  \"${pair%%:*}\": \"$logic/${pair#*:}\","
  done
  echo "  \"native\": \"$lib/native\", \"std\": \"$lib\"}, \"native-extensions\": [\"nat\", \"char\", \"string\"]}"
} > "$work/antt-project.json"
: > "$work/src/Lib.antt"
for d in "$engine"/*/; do
  name=$(basename "$d")
  [[ -f $d/specs/Lib.antt ]] || continue
  echo "pub mod $name" >> "$work/src/Lib.antt"
  mkdir -p "$work/src/$name/specs"
  { [[ -f $d/tests/types.antt ]] && echo "pub mod types"; echo "pub mod specs"; } > "$work/src/$name.antt"
  # The compiler writes `types` from the code. tests/types.antt is our copy of it.
  if [[ -f $d/tests/types.antt ]]; then cp "$d/tests/types.antt" "$work/src/$name/types.antt"; fi
  cp "$d/specs/Lib.antt" "$work/src/$name/specs.antt"
  (cd "$d/specs" && find . -name '*.antt' ! -path ./Lib.antt -print) | while read -r f; do
    mkdir -p "$work/src/$name/specs/$(dirname "$f")"; cp "$d/specs/$f" "$work/src/$name/specs/$f"
  done
done
if [[ -n $report ]]; then
  mkdir "$work/cache"
  ANTT_CACHE_DIR=$work/cache "$antt" report "$work/src" > "$report"
  exit
fi
status=0
for c in "${crates[@]}"; do
  files=("$work/src/$c/specs.antt")
  while read -r f; do files+=("$f"); done < <(find "$work/src/$c/specs" -name '*.antt' | sort)
  for f in "${files[@]}"; do
    label=$c/specs${f#"$work/src/$c/specs"}
    if out=$("$antt" check ${holes[@]+"${holes[@]}"} "$f" 2>&1); then echo "ok      $label"
    else echo "REFUSED $label"; status=1; fi
    if [[ -n $out ]]; then echo "${out//$work\/src\//}"; fi
  done
done
exit $status
