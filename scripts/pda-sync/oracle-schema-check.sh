#!/bin/bash
# RT-2195 (ADR 0244): build SMILE_POS + SMILE_FO from the schema-only vendor scripts and the synthetic seed on one
# throwaway SQL Server container, then check: 0 errors, object counts as expected, no top-level INSERT/BULK in the
# two schema files. Run under heavy.sh on the build runner:
#   ~/.claude/scripts/heavy.sh scripts/pda-sync/oracle-schema-check.sh
# The sa password is random and never printed; the container is removed on exit.
set -u
HERE=$(cd "$(dirname "$0")/../../crates/dl-agent-pda-sync" && pwd)
SQL="$HERE/testdata/sql/oracle"
TAG=${MSSQL_TAG:-2022-latest}
NAME="dl-oracle-schema-$$"
PW="Ora$(openssl rand -hex 12)!a"
cleanup() { docker rm -f "$NAME" >/dev/null 2>&1; }
trap cleanup EXIT
docker run -d --name "$NAME" -e ACCEPT_EULA=Y -e "MSSQL_SA_PASSWORD=$PW" -v "$SQL:/sql:ro" \
  "mcr.microsoft.com/mssql/server:$TAG" >/dev/null || exit 2
READY=0
for _ in $(seq 1 90); do
  if docker logs "$NAME" 2>&1 | grep -q "SQL Server is now ready for client connections"; then READY=1; break; fi
  sleep 2
done
[ $READY -eq 1 ] || { echo "SQL Server $TAG did not start" >&2; exit 2; }
sleep 5
q() { docker exec "$NAME" sh -c 'SQLCMDPASSWORD="$MSSQL_SA_PASSWORD" /opt/mssql-tools18/bin/sqlcmd -C -S localhost -U sa "$@"' sh "$@"; }
q -b -Q "CREATE DATABASE SMILE_POS COLLATE SQL_Latin1_General_CP1_CI_AS; ALTER DATABASE SMILE_POS SET COMPATIBILITY_LEVEL = 130;
 CREATE DATABASE SMILE_FO COLLATE SQL_Latin1_General_CP1_CI_AS; ALTER DATABASE SMILE_FO SET COMPATIBILITY_LEVEL = 140;
 CREATE DATABASE SMILE_SVR COLLATE SQL_Latin1_General_CP1_CI_AS;" || exit 2
FAIL=0
LOG=$(mktemp)
for step in "SMILE_POS smile_pos_vendor_schema.sql" "SMILE_FO smile_fo_vendor_schema.sql" "SMILE_POS smile_pos_oracle_seed.sql"; do
  set -- $step
  t0=$(date +%s)
  q -d "$1" -I -i "/sql/$2" > "$LOG" 2>&1
  errs=$(grep -cE '^Msg [0-9]+, Level (1[1-9]|2[0-5]),' "$LOG")
  echo "== $2 into $1: errors=$errs ($(( $(date +%s) - t0 )) s)"
  [ "$errs" -eq 0 ] || { FAIL=1; grep -A1 -E '^Msg [0-9]+, Level (1[1-9]|2[0-5]),' "$LOG" | head -40; }
done
rm -f "$LOG"
# Expected = the source catalog minus what is left out on purpose: the SQL 2000 diagram table dtproperties and its
# dt_* procedures (is_ms_shipped = 1; its default + primary key were counted as user objects) and the one encrypted
# procedure of SMILE_FO (SysAvailability, no text).
declare -A EXP=(
  [SMILE_POS]="D=62 FN=18 IF=2 P=365 PK=122 TF=5 TR=2 U=428 V=3"
  [SMILE_FO]="D=5 FN=23 IF=1 P=869 PK=50 TR=45 U=545 UQ=1 V=34"
)
for db in SMILE_POS SMILE_FO; do
  got=$(q -d "$db" -h -1 -W -s = -Q "SET NOCOUNT ON; SELECT RTRIM(type), COUNT(*) FROM sys.objects WHERE is_ms_shipped = 0 GROUP BY type ORDER BY 1" | tr -d '\r' | grep = | tr '\n' ' ' | sed 's/ $//')
  echo "== $db objects: $got"
  [ "$got" = "${EXP[$db]}" ] || { echo "   expected:     ${EXP[$db]}"; FAIL=1; }
done
rows=$(q -d SMILE_POS -h -1 -W -Q "SET NOCOUNT ON; SELECT COUNT(*) FROM dbo.GlobPara; SELECT COUNT(*) FROM dbo.ItemDef; SELECT COUNT(*) FROM dbo.TableList; SELECT COUNT(*) FROM SMILE_SVR.dbo.ListData" | tr -d '\r' | tr '\n' ' ')
echo "== seed rows (GlobPara ItemDef TableList SMILE_SVR.ListData): $rows"
# Top-level INSERT/BULK: statements outside CREATE PROCEDURE/FUNCTION/VIEW/TRIGGER batches.
for f in smile_pos_vendor_schema.sql smile_fo_vendor_schema.sql; do
  raw=$(grep -ciE '^\s*(INSERT|BULK)' "$SQL/$f")
  top=$(awk 'BEGIN{body=0; first=1; n=0; cm=0}
    {u=toupper($0)}
    u ~ /^GO\r?$/ {body=0; first=1; cm=0; next}
    first && cm { if (u ~ /\*\//) cm=0; next }
    first && u ~ /^[[:space:]]*\/\*/ { if (u !~ /\*\//) cm=1; next }
    first && /^[[:space:]]*(--.*)?\r?$/ {next}
    first { first=0; if (u ~ /^[[:space:]]*CREATE[[:space:]]/ && u !~ /^[[:space:]]*CREATE[[:space:]]+(TABLE|TYPE|UNIQUE|CLUSTERED|NONCLUSTERED|INDEX)/) body=1 }
    !body && u ~ /^[[:space:]]*(INSERT|BULK)/ {n++}
    END{print n}' "$SQL/$f")
  echo "== $f: grep -ciE '^\\s*(INSERT|BULK)' = $raw (inside module bodies), top-level INSERT/BULK = $top"
  [ "$top" -eq 0 ] || FAIL=1
done
[ $FAIL -eq 0 ] && echo "== RESULT: PASS" || echo "== RESULT: FAIL"
exit $FAIL
