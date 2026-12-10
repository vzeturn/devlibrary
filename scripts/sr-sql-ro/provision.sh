#!/bin/bash
# RT-2698: create (or re-check) the read-only SQL login ai_ro on the AWS demo SQL Server and store
# SR_SQL_RO_USER / SR_SQL_RO_PASSWORD in the dev-library cloud kit. Safe to rerun. See README.md.
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
. "$HERE/common.sh"
ID="$(demo_instance)"
[ -n "$ID" ] || { echo "no running instance tagged Name=azolo-demo-sql" >&2; exit 1; }

umask 077
WORK="$(mktemp -d)"; trap 'rm -rf "$WORK"' EXIT
openssl genrsa -out "$WORK/key.pem" 3072 2>/dev/null
openssl rsa -in "$WORK/key.pem" -pubout -out "$WORK/pub.pem" 2>/dev/null
{ echo "PUBKEY_B64=$(base64 < "$WORK/pub.pem" | tr -d '\n')"; cat "$HERE/remote-provision.sh"; } > "$WORK/remote.sh"

ssm_run "$ID" "$WORK/remote.sh" > "$WORK/out" || { grep -v '^PWENC:' "$WORK/out" >&2; exit 1; }
grep -v '^PWENC:' "$WORK/out"
sed -n 's/^PWENC://p' "$WORK/out" | base64 -d \
  | openssl pkeyutl -decrypt -inkey "$WORK/key.pem" -pkeyopt rsa_padding_mode:oaep \
  | python3 "$HERE/kit-put.py"
