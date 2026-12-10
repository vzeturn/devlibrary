#!/bin/bash
# RT-2720: fo.reservation.list results in the demo dl-agent log, aggregated: counts, status/error codes, milliseconds.
# Usage: scripts/sr-sql-ro/agent-logs.sh [YYYY-MM-DD]   (per-minute detail for that UTC day; default today)
# No log line leaves the host.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
. "$HERE/common.sh"
DAY="${1:-$(date -u +%F)}"
[[ "$DAY" =~ ^[0-9]{4}-[0-9]{2}-[0-9]{2}$ ]] || { echo "bad day: $DAY" >&2; exit 2; }
ID="$(demo_instance)"
[ -n "$ID" ] || { echo "no running instance tagged Name=azolo-demo-sql" >&2; exit 1; }
WORK="$(mktemp -d)"; trap 'rm -rf "$WORK"' EXIT
{ echo "DAY=$DAY"; cat "$HERE/remote-agent-logs.sh"; } > "$WORK/remote.sh"
ssm_run "$ID" "$WORK/remote.sh"
