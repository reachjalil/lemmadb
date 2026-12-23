#!/bin/bash
# The tests about the log and about waiting, many times: as they are, and with each of the mistakes that they are for.
git worktree add -q ../tree "$1" && cd ../tree || exit 1
program() { cargo test "$@" --no-run --package lemmadb 2>&1 | sed -n 's/.*(\(target[^)]*\)).*/\1/p'; }
many() {
  says=$1; times=$2; shift 2
  failed=0
  for _ in $(seq "$times"); do "$@" > last 2>&1 || { failed=$((failed + 1)); cp last bad; }; done
  echo "== $says: $failed of $times runs failed"
  if [ $failed -gt 0 ]; then grep -h "FAILED\|panicked" -A1 bad | head -14 | sed 's/^/== /'; fi
}
lib=$(program --lib); waiting=$(program --test waiting)
(cd crates/lemmadb && many "store as it is" 150 "../../$lib" -q store::tests)
(cd crates/lemmadb && many "waiting as it is" 40 "../../$waiting" -q)
crash=$(program --test crash)
(cd crates/lemmadb && many "restarts as they are" 5 "../../$crash" -q has_all_that_it_had)
store=crates/lemmadb/src/store.rs
sed -i 's/let Some(mut log) = progress.log.take() else { return };/let mut log = progress.log.take().expect("nobody else has it");/' $store
git diff --stat
lib=$(program --lib)
(cd crates/lemmadb && many "a flush that counts on the log" 40 "../../$lib" -q store::tests)
git checkout -q $store
sed -i '/^    turn.forget_log();$/d; s/^    catalog::prepare(&mut turn)?;$/    turn.forget_log();\n&/' crates/lemmadb/src/sql/mod.rs
git diff --stat; git diff | grep '^[-+]'
crash=$(program --test crash)
(cd crates/lemmadb && many "a start that forgets the log too early" 1 "../../$crash" -q has_all_that_it_had)
git checkout -q crates/lemmadb/src/sql/mod.rs
