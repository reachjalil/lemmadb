#!/usr/bin/env bash
# Ask a real PostgreSQL which table locks conflict, and compare with the table in host.rs.
#
#   lemma_lock/tests/postgres_locks.sh      PG_BIN is the folder of the server's programs
#
# It makes a throwaway cluster with a Unix socket only, and deletes it.
set -euo pipefail
export LC_ALL=C
here=$(cd "$(dirname "$0")" && pwd)
pg=${PG_BIN:-/opt/homebrew/opt/postgresql@18/bin}
work=$(mktemp -d "${TMPDIR:-/tmp}/lemma-locks.XXXXXX")
stop() { "$pg/pg_ctl" -D "$work/data" stop -m fast >/dev/null 2>&1 || true; rm -rf "$work"; }
trap stop EXIT
"$pg/initdb" -D "$work/data" -U postgres -A trust --no-sync --locale=C >/dev/null
"$pg/pg_ctl" -D "$work/data" -w -l "$work/log" -o \
  "-c listen_addresses='' -c unix_socket_directories='$work' -c fsync=off -c shared_buffers=8MB -c max_connections=10" start >/dev/null || { cat "$work/log"; exit 1; }
sql() { "$pg/psql" -X -q -A -t -v ON_ERROR_STOP=0 -h "$work" -U postgres "$@"; }
sql -c "select 'server ' || version()"
sql -c 'create table t ()'

modes=()
while IFS= read -r mode; do modes+=("$mode"); done < <(sed -n 's/^    ("\([A-Z ]*\)", "[.X]*"),$/\1/p' "$here/host.rs")
[[ ${#modes[@]} == 8 ]] || { echo "host.rs has ${#modes[@]} modes"; exit 1; }

# One session holds a mode. Another asks for each mode in turn, without waiting.
mkfifo "$work/in" "$work/out"
sql <"$work/in" >"$work/out" 2>&1 &
exec 3>"$work/in" 4<"$work/out"
answer() { local line; IFS= read -r line <&4; [[ $line == "$1" ]] || { echo "the holder said: $line"; exit 1; }; }
declare -a found=("" "" "" "" "" "" "" "")
for held in "${modes[@]}"; do
  echo "begin; lock table t in $held mode; select 'held';" >&3; answer held
  # The holder's own requests never wait.
  for own in "${modes[@]}"; do echo "savepoint s; lock table t in $own mode nowait; rollback to s;" >&3; done
  echo "select 'still held';" >&3; answer 'still held'
  for i in "${!modes[@]}"; do
    if sql -c "begin; lock table t in ${modes[$i]} mode nowait; rollback" 2>"$work/error"; then found[i]+=.
    else grep -q 'could not obtain lock' "$work/error" || { cat "$work/error"; exit 1; }; found[i]+=X; fi
  done
  echo "rollback; select 'free';" >&3; answer free
done
exec 3>&-
wait $!
for i in "${!modes[@]}"; do printf '    ("%s", "%s"),\n' "${modes[$i]}" "${found[$i]}"; done > "$work/server"
sed -n '/^    ("[A-Z ]*", "[.X]*"),$/p' "$here/host.rs" | diff - "$work/server"
cat "$work/server"
echo "the server agrees with host.rs on all 64 pairs"
