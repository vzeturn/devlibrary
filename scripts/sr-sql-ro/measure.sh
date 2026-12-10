#!/bin/bash
# RT-2698: STATISTICS TIME/IO (or the estimated plan) of dbo.rptReservMasterList as the read-only login ai_ro.
# Usage: scripts/sr-sql-ro/measure.sh [--plan] [FROM:TO ...]   (dates MM/DD/YYYY, as the proc converts them)
# Default windows: 92 days and 7 days ending on the demo hotel date.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
. "$HERE/common.sh"
MODE=stats
if [ "${1:-}" = --plan ]; then MODE=plan; shift; fi
[ $# -gt 0 ] || set -- 08/24/2026:11/24/2026 11/17/2026:11/24/2026
for w in "$@"; do
  [[ "$w" =~ ^[0-9]{2}/[0-9]{2}/[0-9]{4}:[0-9]{2}/[0-9]{2}/[0-9]{4}$ ]] || { echo "bad window: $w" >&2; exit 2; }
done
ID="$(demo_instance)"
[ -n "$ID" ] || { echo "no running instance tagged Name=azolo-demo-sql" >&2; exit 1; }
WORK="$(mktemp -d)"; trap 'rm -rf "$WORK"' EXIT
{ echo "MODE=$MODE"; echo "WINDOWS='$*'"; cat "$HERE/remote-measure.sh"; } > "$WORK/remote.sh"
ssm_run "$ID" "$WORK/remote.sh"
