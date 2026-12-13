#!/usr/bin/env bash
# Tests scripts/pda-sync-gate.sh in a throwaway repo with a stub replay command.
set -u
gate=$(cd "$(dirname "$0")" && pwd)/pda-sync-gate.sh
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
cd "$dir" || exit 2
git init -q . && git -c user.email=t@t -c user.name=t commit -q --allow-empty -m base && git branch base
fails=0
expect() { # name want-exit want-text stub
  out=$(PDA_GATE_LIVE_CMD="$4" bash "$gate" base 2>&1); got=$?
  if [ "$got" != "$2" ] || ! grep -q "$3" <<<"$out"; then echo "FAIL $1: exit $got: $out"; fails=1; else echo "ok $1"; fi
}
expect "no change skips" 0 "did not run" "exit 9"
mkdir -p crates/dl-agent-pda-sync/src/commands && echo x > crates/dl-agent-pda-sync/src/commands/a.rs
expect "replay runs and passes" 0 "replay-ran" "echo replay-ran"
expect "replay failure fails the gate" 7 "replay-ran" "echo replay-ran; exit 7"
exit $fails
