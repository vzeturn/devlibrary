#!/usr/bin/env bash
# Refuses a dl-agent build or artifact that lacks release public keys (1.4.51 had none).
#   check-release-keys.sh env            DL_AGENT_RELEASE_KEYS is set and every entry is rel-20xx:<key>
#   check-release-keys.sh bin <file...>  each binary contains a rel-20xx:<key> entry (key never printed)
# Both modes also require the CURRENT signing key id (default rel-2027, override DL_AGENT_REQUIRE_KEY_ID):
# a build that embeds only an older key could not verify the manifests we sign now (RT-3067).
set -euo pipefail
need=${DL_AGENT_REQUIRE_KEY_ID:-rel-2027}
die() { echo "release key guard: $*" >&2; exit 1; }
mode=${1:?usage: check-release-keys.sh env|bin <file...>}
shift
case $mode in
env)
  [ -n "${DL_AGENT_RELEASE_KEYS:-}" ] || die "DL_AGENT_RELEASE_KEYS is empty: refusing a release build that no agent could verify updates for"
  IFS=, read -ra es <<<"$DL_AGENT_RELEASE_KEYS"
  for e in "${es[@]}"; do
    e=${e//[[:space:]]/}
    [ -n "$e" ] || continue
    [[ $e =~ ^rel-20[0-9]{2}:[A-Za-z0-9+/=_-]{43,}$ ]] || die "DL_AGENT_RELEASE_KEYS has a malformed entry (want rel-20xx:<base64>)"
    [ "${e%%:*}" != "$need" ] || have=1
  done
  [ "${have:-0}" = 1 ] || die "DL_AGENT_RELEASE_KEYS lacks the current signing key $need: agents built with it could not verify our releases"
  ;;
bin)
  [ $# -gt 0 ] || die "no binary given"
  for f in "$@"; do
    [ -f "$f" ] || die "missing $f"
    grep -aqE 'rel-20[0-9]{2}:[A-Za-z0-9+/=_-]{43,}' -- "$f" \
      || die "$f has no compiled-in release key (rel-20xx): built with DL_AGENT_RELEASE_KEYS empty, refusing to publish"
    grep -aqE "$need:[A-Za-z0-9+/=_-]{43,}" -- "$f" \
      || die "$f does not embed the current signing key $need: agents built from it could not verify our releases, refusing to publish"
  done
  ;;
*) die "unknown mode $mode" ;;
esac
