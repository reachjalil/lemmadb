#!/usr/bin/env bash
# Run the real demo, then change one reply at a time in an isolated copy.
set -euo pipefail
cd "$(dirname "$0")/.."
./lemma demo | grep -F 'The committed transfer is whole'
work=$(mktemp -d "${TMPDIR:-/tmp}/lemma-test.XXXXXX")
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/engine" "$work/target/lemma"
cp lemma "$work/"
export REAL_SHELL=$PWD/target/lemma/shell
cat > "$work/target/lemma/shell" <<'SH'
#!/usr/bin/env bash
"$REAL_SHELL" | while IFS= read -r reply; do
  if [[ $reply == $ORIGINAL ]]; then reply=$FAULT; fi
  printf '%s\n' "$reply"
done
SH
chmod +x "$work/target/lemma/shell"
ORIGINAL=none FAULT=none "$work/lemma" demo | grep -F "The committed transfer is whole"
expect_failure() {
  if ORIGINAL=$1 FAULT=$2 "$work/lemma" demo >"$work/out" 2>"$work/err"; then
    echo "Demo accepted '$2'" >&2
    exit 1
  fi
  grep -F "$3" "$work/err"
  if grep -F 'The committed transfer is whole' "$work/out"; then exit 1; fi
}
expect_failure 'rows 1,i1,i50 2,i2,i50' 'rows 1,i1,i0 2,i2,i50' 'scan 2 0'
expect_failure 'begin 3' 'error' 'begin rr'
expect_failure 'recovered *' 'recovered unknown' 'crash'
