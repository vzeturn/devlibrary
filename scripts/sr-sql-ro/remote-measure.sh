# shellcheck shell=bash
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
