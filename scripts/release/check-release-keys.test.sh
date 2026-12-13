#!/usr/bin/env bash
# check-release-keys.sh refuses a build that lacks the current signing key id (RT-3067). Fake keys only.
set -u
dir=$(cd "$(dirname "$0")" && pwd)
g="$dir/check-release-keys.sh"
t=$(mktemp -d) || exit 1
trap 'rm -rf "$t"' EXIT
k=$(printf 'A%.0s' {1..43})
fail() { echo "FAIL $*"; exit 1; }
printf 'xx rel-2027:%s yy' "$k" >"$t/ok.bin"
printf 'xx rel-2026:%s yy' "$k" >"$t/old.bin"
printf 'nothing here' >"$t/none.bin"
"$g" bin "$t/ok.bin" 2>/dev/null || fail "binary with rel-2027 refused"
"$g" bin "$t/old.bin" 2>/dev/null && fail "binary with only rel-2026 accepted"
"$g" bin "$t/none.bin" 2>/dev/null && fail "keyless binary accepted"
DL_AGENT_REQUIRE_KEY_ID=rel-2026 "$g" bin "$t/old.bin" 2>/dev/null || fail "override id refused"
DL_AGENT_RELEASE_KEYS="rel-2026:$k,rel-2027:$k" "$g" env 2>/dev/null || fail "env with both keys refused"
DL_AGENT_RELEASE_KEYS="rel-2026:$k" "$g" env 2>/dev/null && fail "env with only rel-2026 accepted"
DL_AGENT_RELEASE_KEYS="" "$g" env 2>/dev/null && fail "empty env accepted"
echo "ok   check-release-keys requires the current signing key id"
