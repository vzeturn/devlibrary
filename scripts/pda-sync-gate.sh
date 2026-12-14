#!/usr/bin/env bash
# Local merge gate of dl-agent-pda-sync (RT-2195): GitHub Actions does not run for this repo, so run this before
# a merge. A change that can alter the POS SQL runs the POS WIN parity replay on a throwaway SQL Server.
#
#   scripts/pda-sync-gate.sh [base-ref]     # default origin/main
#
# Exit: 0 = passed or not needed (said so), non-zero = failed. The changed paths are the workflow's
# (.github/workflows/parity-oracle.yml), committed and uncommitted. PDA_GATE_LIVE_CMD overrides the replay (tests).
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"
BASE=${1:-origin/main}
FILTER='^(crates/dl-agent-pda-sync/(src/commands/|assets/sql/|scenarios/|testdata/sql/|tests/parity_|tests/live_support/|scripts/live-sql-host\.sh)|crates/dl-parity-oracle/|crates/dl-tds/|scripts/pda-sync-gate\.sh|\.github/workflows/parity-oracle\.yml)'
merge_base=$(git merge-base "$BASE" HEAD)
changed=$( { git diff --name-only "$merge_base"; git ls-files --others --exclude-standard; } )
if ! grep -Eq "$FILTER" <<<"$changed"; then
  echo "pda-sync gate: no pda-sync SQL change since $BASE; the live POS WIN replay did not run"
  exit 0
fi
echo "pda-sync gate: pda-sync SQL changed since $BASE; running the POS WIN parity replay"
export PDA_SYNC_TEST_SQL_REQUIRED=1
if [ -n "${PDA_GATE_LIVE_CMD:-}" ]; then
  exec bash -c "$PDA_GATE_LIVE_CMD"
fi
run=("$PWD/crates/dl-agent-pda-sync/scripts/live-sql-host.sh" parity_replay_live parity_oracle_live)
heavy=${HOME}/.claude/scripts/heavy.sh
[ -x "$heavy" ] && run=("$heavy" "${run[@]}")
exec "${run[@]}"
