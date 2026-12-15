package main

// Payloads run on the AWS demo SQL host through SSM (sent by sr-sql-ro). They are remote
// shell text, not local code: the host has bash, docker, sqlcmd and python3, not dlops.

const remoteMeasure = `# shellcheck shell=bash
# Runs on the demo host as root (sent by measure.sh, which sets MODE and WINDOWS first).
# Runs dbo.rptReservMasterList as ai_ro. Result rows are customer-derived: only STATISTICS and row-count
# lines (stats mode) or plan operator lines (plan mode) leave the host.
set -euo pipefail
SQLCMDPASSWORD="$(cat /root/ai_ro.pw)"; export SQLCMDPASSWORD
ro() {
  docker exec -i -e SQLCMDPASSWORD sql /opt/mssql-tools18/bin/sqlcmd \
    -C -S localhost -U ai_ro -d SMILE_FO -b -t 300 -w 65535 -i /dev/stdin
}
for w in $WINDOWS; do
  from="${w%:*}" to="${w#*:}"
  call="EXEC dbo.rptReservMasterList @sFromDate='$from', @sToDate='$to';"
  echo "=== window $from .. $to ($MODE)"
  if [ "$MODE" = plan ]; then
    printf 'SET SHOWPLAN_TEXT ON;\nGO\n%s\nGO\n' "$call" | ro | grep -E '^ *\|--' | sed 's/[[:space:]]*$//'
  else
    printf 'SET STATISTICS TIME ON;\nSET STATISTICS IO ON;\nGO\n%s\nGO\n' "$call" | ro \
      | grep -E "^(Table '[A-Za-z0-9_#]+'\. Scan count|SQL Server (parse and compile time|Execution Times)| *CPU time = [0-9]+ ms|\([0-9]+ rows affected\))" \
      | sed -E 's/, (page server|read-ahead page server|lob page server|lob read-ahead page server)[a-z -]* [0-9]+//g'
  fi
done
`

const remoteAgentLogs = `# shellcheck shell=bash
# Runs on the demo host (see agent-logs.sh, which sets DAY). Prints aggregates only.
set -eu
python3 - "$DAY" /srv/agent/data/logs/agent*.log <<'EOF'
import sys, re, collections
day_arg, files = sys.argv[1], sys.argv[2:]
done, timing = [], []
for path in files:
    for line in open(path, errors='replace'):
        if 'op=fo.reservation.list ' not in line:
            continue
        ts = line[:16]
        if not re.match(r'\d{4}-\d\d-\d\dT\d\d:\d\d$', ts):
            continue
        if 'agent.op.done' in line:
            m = re.search(r'status=([a-z_]+) code="?([A-Z0-9_]*)"? ms=(\d+)', line)
            if m:
                done.append((ts, m[1], m[2], int(m[3])))
        elif 'exec.op.timing' in line:
            m = re.search(r'pool_wait_ms=(\d+) sql_ms=(\d+)', line)
            if m:
                timing.append((ts, int(m[1]), int(m[2])))
done.sort()

def pcts(values):
    a = sorted(values)
    if not a:
        return '-'
    at = lambda p: a[min(len(a) - 1, int(p * len(a)))]
    return '%d/%d/%d' % (at(.5), at(.95), a[-1])

print('day results codes | ok_ms p50/p95/max | pool_wait_ms p50/p95/max | sql_ms p50/p95/max')
for day in sorted({d[0][:10] for d in done}):
    x = [d for d in done if d[0].startswith(day)]
    codes = collections.Counter(d[2] or d[1] for d in x)
    print(day, len(x), dict(codes), '|', pcts(d[3] for d in x if d[1] == 'applied'), '|',
          pcts(t[1] for t in timing if t[0].startswith(day)), '|',
          pcts(t[2] for t in timing if t[0].startswith(day)))

print('--- %s, last 40 active minutes: minute results errors max_ms' % day_arg)
minutes = collections.OrderedDict()
for d in done:
    if d[0].startswith(day_arg):
        minutes.setdefault(d[0], []).append(d)
for minute, v in list(minutes.items())[-40:]:
    print(minute, len(v), dict(collections.Counter(d[2] or d[1] for d in v if d[1] != 'applied')), max(d[3] for d in v))
EOF
`

const remoteProvision = `# shellcheck shell=bash
# Runs on the demo host as root (sent by provision.sh, which sets PUBKEY_B64 on the first line).
# Creates the SQL login ai_ro with EXECUTE + VIEW DEFINITION on dbo.rptReservMasterList and SHOWPLAN, nothing else.
set -euo pipefail
PWFILE=/root/ai_ro.pw
ADMIN_PW="$(tr -d '\r\n' </srv/agent/dlagent.pw)"

sql_as() { # sql_as <login> <password> [sqlcmd args]; the password travels in the environment, never in argv
  local login="$1" pw="$2"; shift 2
  SQLCMDPASSWORD="$pw" docker exec -i -e SQLCMDPASSWORD sql /opt/mssql-tools18/bin/sqlcmd \
    -C -S localhost -U "$login" -d SMILE_FO -h -1 -W "$@"
}
admin() { sql_as dlagent "$ADMIN_PW" -b "$@"; }

exists=$(admin -Q "SET NOCOUNT ON; SELECT COUNT(*) FROM sys.server_principals WHERE name='ai_ro'" | tr -d ' \r')
if [ "$exists" = 0 ]; then
  [ -s "$PWFILE" ] || (umask 077; printf 'Ro1_%s' "$(openssl rand -hex 20)" >"$PWFILE")
  printf "CREATE LOGIN ai_ro WITH PASSWORD='%s', DEFAULT_DATABASE=SMILE_FO;\n" "$(cat "$PWFILE")" | admin -i /dev/stdin
  echo "login ai_ro: created"
else
  [ -s "$PWFILE" ] || { echo "login ai_ro exists but $PWFILE is missing; not changing any password"; exit 1; }
  echo "login ai_ro: already there, password unchanged"
fi

admin -i /dev/stdin <<'SQL'
IF USER_ID('ai_ro') IS NULL CREATE USER ai_ro FOR LOGIN ai_ro;
GRANT EXECUTE ON OBJECT::dbo.rptReservMasterList TO ai_ro;
GRANT VIEW DEFINITION ON OBJECT::dbo.rptReservMasterList TO ai_ro;
GRANT SHOWPLAN TO ai_ro;
-- public holds EXECUTE on the vendor's diagram objects (they write sysdiagrams); take that away from ai_ro only.
DECLARE @deny nvarchar(max) = N'';
SELECT @deny += N'DENY ' + p.permission_name + N' ON OBJECT::' + QUOTENAME(SCHEMA_NAME(o.schema_id)) + N'.' + QUOTENAME(o.name) + N' TO ai_ro;'
  FROM sys.database_permissions p JOIN sys.objects o ON o.object_id = p.major_id
  WHERE p.class = 1 AND p.grantee_principal_id = 0 AND o.is_ms_shipped = 0
    AND p.state IN ('G', 'W') AND p.permission_name IN ('INSERT', 'UPDATE', 'DELETE', 'EXECUTE', 'ALTER', 'CONTROL');
EXEC sys.sp_executesql @deny;
SQL

RO_PW="$(cat "$PWFILE")"
echo "--- checks as ai_ro"
sql_as ai_ro "$RO_PW" -b -s '|' -i /dev/stdin <<'SQL'
SET NOCOUNT ON;
SELECT 'sysadmin', IS_SRVROLEMEMBER('sysadmin');
SELECT 'db_datawriter', IS_ROLEMEMBER('db_datawriter');
SELECT 'db_datareader', IS_ROLEMEMBER('db_datareader');
SELECT 'db_owner', IS_ROLEMEMBER('db_owner');
SELECT 'role_memberships', COUNT(*) FROM sys.database_role_members WHERE member_principal_id = USER_ID();
SELECT 'grant', permission_name, class_desc, ISNULL(OBJECT_NAME(major_id), '-'), state_desc
  FROM sys.database_permissions WHERE grantee_principal_id = USER_ID() ORDER BY permission_name;
SELECT 'public_grants_still_usable_by_ai_ro', COUNT(*)
  FROM sys.database_permissions p JOIN sys.objects o ON o.object_id = p.major_id
  WHERE p.class = 1 AND p.grantee_principal_id = 0 AND o.is_ms_shipped = 0
    AND p.state IN ('G', 'W') AND p.permission_name IN ('INSERT', 'UPDATE', 'DELETE', 'EXECUTE', 'ALTER', 'CONTROL')
    AND HAS_PERMS_BY_NAME(QUOTENAME(SCHEMA_NAME(o.schema_id)) + '.' + QUOTENAME(o.name), 'OBJECT', p.permission_name) = 1;
SQL

# Writes and a direct read must be refused. WHERE 1 = 0 and ROLLBACK keep the data untouched even if one is not.
denied() { # denied <label> <statement>
  local out
  out=$(printf 'SET XACT_ABORT ON;\nBEGIN TRAN;\n%s;\nROLLBACK;\n' "$2" | sql_as ai_ro "$RO_PW" -b -i /dev/stdin 2>&1) && {
    echo "FAIL $1: was allowed"; exit 1; }
  echo "$out" | grep -qi 'permission' || { echo "FAIL $1: failed for another reason: $(echo "$out" | head -2)"; exit 1; }
  echo "ok $1 denied: $(echo "$out" | grep -i permission | head -1)"
}
denied update 'UPDATE dbo.Folio SET FolioStatus = 1 WHERE 1 = 0'
denied delete 'DELETE FROM dbo.FolioTransaction WHERE 1 = 0'
denied create-table 'CREATE TABLE dbo.ai_ro_probe (i int)'
denied select-table 'SELECT TOP (0) FolioNum FROM dbo.Folio'

# Hand the password back encrypted for the caller's one-time key: SSM output is logged.
pub=$(mktemp); trap 'rm -f "$pub"' EXIT
echo "$PUBKEY_B64" | base64 -d >"$pub"
echo "PWENC:$(openssl pkeyutl -encrypt -pubin -inkey "$pub" -pkeyopt rsa_padding_mode:oaep -in "$PWFILE" | base64 -w0)"
`
