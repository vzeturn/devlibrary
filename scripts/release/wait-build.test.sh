#!/usr/bin/env bash
# Dry-run harness for lib.sh wait_build: cold (machine destroyed) and warm (machine lingers in a
# non-terminal state) paths must both return. Run: bash scripts/release/wait-build.test.sh
set -uo pipefail
. "$(dirname "$0")/lib.sh"
export FLY_API_TOKEN=x CLOUDFLARE_API_TOKEN=x FLY_BUILD_POLL=0
api=http://fly.invalid
fail=0
# Stubs: STATE_SEQ = space-separated "<http>:<json state>" answers (last repeats); STATUS_AFTER = poll number from which the R2 status exists.
cnt=$(mktemp); trap 'rm -f "$cnt"' EXIT # subshells (command substitution) cannot bump a variable
bearer() { # prints "<body>\n<http>" like curl -w
  local n; n=$(cat "$cnt"); local arr=($STATE_SEQ) i=$(( n < ${#arr[@]} ? n : ${#arr[@]} - 1 )); echo $((n+1)) >"$cnt"
  local http=${arr[$i]%%:*} s=${arr[$i]#*:}
  printf '{"state":"%s"}\n%s' "$s" "$http"
}
r2() { [ "$(cat "$cnt")" -ge "${STATUS_AFTER:-9999}" ]; }
check() { # name expected-regex cmd...
  local name=$1 want=$2; shift 2
  local out; out=$("$@" 2>/dev/null); local rc=$?
  if [ $rc -eq 0 ] && [[ $out =~ $want ]]; then echo "ok   $name -> $out"; else echo "FAIL $name -> rc=$rc out=$out"; fail=1; fi
}
run() { echo 0 >"$cnt"; wait_build m1 dl-agent-builds/9.9.9 "$1"; }
STATE_SEQ="200:started 200:started 404:" STATUS_AFTER=9999; check "cold: destroyed ends the wait" '^destroyed$' run 60
STATE_SEQ="200:started 200:stopped" STATUS_AFTER=9999; check "warm: stopped ends the wait" '^stopped$' run 60
STATE_SEQ="200:started 200:started 200:replacing" STATUS_AFTER=3; check "warm: staged status ends the wait while state lingers" '^done$' run 60
STATE_SEQ="500:x" STATUS_AFTER=9999; FLY_BUILD_POLL=1 check "never finishes: bounded by timeout" '^timeout$' run 2
exit $fail
