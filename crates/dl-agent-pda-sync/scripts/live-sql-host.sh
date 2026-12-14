#!/bin/bash
# Live SQL Server tests of dl-agent-pda-sync on the HOST toolchain (the build runner), against one throwaway
# SQL Server container published on 127.0.0.1 (RT-2107 test POS).
#
#   crates/dl-agent-pda-sync/scripts/live-sql-host.sh <test-binary>... [-- <test filter / libtest args>]
#
# Starts mcr.microsoft.com/mssql/server:${MSSQL_TAG:-2022-latest} with a random sa password (never printed), waits until it
# accepts connections, runs `cargo test -p dl-agent-pda-sync --test <each> --no-fail-fast -- --test-threads=1` with
# PDA_SYNC_TEST_SQL pointing at it, then removes the container. Each test creates and drops its own databases.
# PDA_SYNC_TEST_SQL_MODE=legacy|registry picks the sql_mode of the sources (builds with the test-only feature
# test-sql-mode).
# Use live-sql.sh for the containerised two-version run; this one is for a quick per-verb pass under heavy.sh.
set -u
# RT-3190: a non-login shell (heavy.sh job) has no ~/.cargo/bin on PATH: `cargo: command not found` (rc 127).
command -v cargo >/dev/null 2>&1 || PATH="$HOME/.cargo/bin:$PATH"
[ $# -gt 0 ] || { echo "usage: live-sql-host.sh <test-binary>... [-- <libtest args>]" >&2; exit 64; }
TESTS=()
while [ $# -gt 0 ] && [ "$1" != "--" ]; do TESTS+=(--test "$1"); shift; done
[ "${1:-}" = "--" ] && shift
TAG=${MSSQL_TAG:-2022-latest}
NAME="dl-sql-host-$$"
PORT=$(( 20000 + RANDOM % 20000 ))
PW="Pda$(openssl rand -hex 12)!a"
cleanup() { docker rm -f "$NAME" >/dev/null 2>&1; }
trap cleanup EXIT
docker run -d --name "$NAME" -p "127.0.0.1:$PORT:1433" -e ACCEPT_EULA=Y -e "MSSQL_SA_PASSWORD=$PW" \
  "mcr.microsoft.com/mssql/server:$TAG" >/dev/null || exit 2
READY=0
for _ in $(seq 1 90); do
  if docker logs "$NAME" 2>&1 | grep -q "SQL Server is now ready for client connections"; then READY=1; break; fi
  sleep 2
done
[ $READY -eq 1 ] || { echo "SQL Server $TAG did not start" >&2; exit 2; }
sleep 5
ENC=$(python3 -c 'import sys,urllib.parse;print(urllib.parse.quote(sys.argv[1],safe=""))' "$PW")
echo "== SQL Server $TAG on 127.0.0.1:$PORT; tests: ${TESTS[*]}"
FEATURES=()
[ -n "${PDA_SYNC_TEST_SQL_MODE:-}" ] && FEATURES=(--features test-sql-mode)
PDA_SYNC_TEST_SQL="sqlserver://sa:$ENC@127.0.0.1:$PORT?encrypt=disable" \
  cargo test -p dl-agent-pda-sync ${FEATURES[@]+"${FEATURES[@]}"} "${TESTS[@]}" --no-fail-fast -- --test-threads=1 "$@"
