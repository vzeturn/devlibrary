# shellcheck shell=bash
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
