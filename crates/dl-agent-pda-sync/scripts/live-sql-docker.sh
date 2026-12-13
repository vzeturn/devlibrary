#!/bin/bash
# Live SQL Server tests of dl-agent-pda-sync on a machine without a usable host toolchain (RT-2195): the tests run in a
# Linux Rust container next to one throwaway SQL Server container. Same arguments as live-sql-host.sh.
#
#   crates/dl-agent-pda-sync/scripts/live-sql-docker.sh <test-binary>|--lib ... [-- <libtest args>]
#
# One scenario with its table/column diff:
#   crates/dl-agent-pda-sync/scripts/live-sql-docker.sh parity_replay_live -- replay_cash --nocapture
# Reports: temp/parity-replay/<scenario>/<phase>/report.{md,json}. Exit status is that of cargo test.
# The SQL password is random and never printed. Cargo registry and target are kept in docker volumes.
set -u
[ $# -gt 0 ] || { echo "usage: live-sql-docker.sh <test-binary>... [-- <libtest args>]" >&2; exit 64; }
TESTS=()
while [ $# -gt 0 ] && [ "$1" != "--" ]; do
  if [ "$1" = "--lib" ]; then TESTS+=(--lib); else TESTS+=(--test "$1"); fi
  shift
done
[ "${1:-}" = "--" ] && shift
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
NET="dl-pda-net-$$"
SQL="dl-pda-sql-$$"
cleanup() { docker rm -f "$SQL" >/dev/null 2>&1; docker network rm "$NET" >/dev/null 2>&1; }
trap cleanup EXIT
docker network create "$NET" >/dev/null || exit 2
PW="Pda$(openssl rand -hex 12)!a"
docker run -d --name "$SQL" --network "$NET" --platform linux/amd64 -e ACCEPT_EULA=Y -e "MSSQL_SA_PASSWORD=$PW" \
  "mcr.microsoft.com/mssql/server:${MSSQL_TAG:-2022-latest}" >/dev/null || exit 2
READY=0
for _ in $(seq 1 90); do
  if docker logs "$SQL" 2>&1 | grep -q "SQL Server is now ready for client connections"; then READY=1; break; fi
  sleep 2
done
[ $READY -eq 1 ] || { echo "SQL Server did not start" >&2; exit 2; }
sleep 5
ENC=$(python3 -c 'import sys,urllib.parse;print(urllib.parse.quote(sys.argv[1],safe=""))' "$PW")
docker run --rm --network "$NET" -v "$ROOT:/w" -w /w -v dl-pda-parity-target:/w/target \
  -v dl-pda-parity-cargo:/usr/local/cargo/registry \
  -e PDA_SYNC_TEST_SQL_REQUIRED=1 -e "PDA_SYNC_TEST_SQL=sqlserver://sa:$ENC@$SQL:1433?encrypt=disable" \
  "${RUST_IMAGE:-rust:1-bookworm}" cargo test -p dl-agent-pda-sync "${TESTS[@]}" --no-fail-fast -- --test-threads=1 "$@"
