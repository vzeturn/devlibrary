#!/usr/bin/env bash
# rel.sh signs per-kind manifests (RT-3075, ADR 0016): dry run with a throwaway seed and fake binaries.
# The launcher manifest carries a signed kind=launcher; the payload manifest has no kind (1.x unchanged).
set -u
dir=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$dir/../.." && pwd)
t=$(mktemp -d) || exit 1
trap 'rm -rf "$t"' EXIT
fail() { echo "FAIL $*"; exit 1; }
k=$(printf 'A%.0s' {1..43})
(cd "$root" && cargo run -q -p dl-agent --example release -- keygen "$t/seed" rel-2027 >/dev/null) || fail "keygen"
export REL_TARGETS=windows-x86_64 DL_AGENT_RELEASE_SEED_FILE="$t/seed" DL_AGENT_DIST="$t/dist" DL_AGENT_REQUIRE_KEY_ID=rel-2027
v=2.0.0
mkdir -p "$t/dist/$v/windows-x86_64" "$t/dist/$v/any"
printf 'MZ rel-2027:%s' "$k" >"$t/dist/$v/windows-x86_64/dl-agent-launcher.exe"
printf 'PK zip bytes' >"$t/dist/$v/any/content.zip"
REL_KIND=launcher REL_REQUIRED=1 "$dir/rel.sh" sign "$v" canary >/dev/null 2>"$t/err" || { cat "$t/err"; fail "launcher sign"; }
REL_KIND=content "$dir/rel.sh" sign "$v" canary >/dev/null 2>"$t/err" || { cat "$t/err"; fail "content sign"; }
j="$t/dist/$v/canary-launcher.json"
[ -f "$j" ] || fail "no per-kind manifest file"
python3 - "$j" "$t/dist/$v/canary-content.json" <<'PY' || exit 1
import json, sys
l = json.load(open(sys.argv[1])); c = json.load(open(sys.argv[2]))
assert l["kind"] == "launcher", l.get("kind")
assert c["kind"] == "content", c.get("kind")
assert l["required"] is True and "required" not in c, (l.get("required"), c.get("required"))
assert l["signature"] and "dl-agent-launcher/2.0.0/windows-x86_64/dl-agent-launcher.exe" in json.dumps(l)
assert "dl-agent-content/2.0.0/any/content.zip" in json.dumps(c)
PY
REL_KIND=bogus "$dir/rel.sh" sign "$v" canary >/dev/null 2>&1 && fail "unknown kind accepted"
echo "ok   rel.sh signs launcher and content manifests with a signed kind"
