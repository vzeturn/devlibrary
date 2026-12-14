#!/usr/bin/env bash
# Regression for RT-3033: with DL_AGENT_RELEASE_KEYS unset, fly-build.sh must export the default read
# from release.pub so check-release-keys.sh sees it. Dry run only: temp HOME and config dir, a fake
# key, no network. Run: bash scripts/release/fly-build-keys.test.sh
set -uo pipefail
dir=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
key="rel-2027:$(printf 'A%.0s' {1..43})"
echo "$key" >"$tmp/release.pub"
# A shim (mise, pyenv) on PATH would read the user's config under the temp HOME: link the real python3.
mkdir "$tmp/bin" && ln -s "$(python3 -c 'import sys;print(sys.executable)')" "$tmp/bin/python3" || exit 1
# env -i: nothing from the caller (DL_AGENT_RELEASE_KEYS, tokens, passwords) reaches the script.
out=$(env -i PATH="$tmp/bin:$PATH" HOME="$tmp" DL_AGENT_CONFIG_DIR="$tmp" FLY_BUILD_DRY_RUN=1 \
  DL_BUILD_NO_DEFAULT_SQL_PASSWORD=1 DL_BUILD_REF="$(printf '0%.0s' {1..40})" DL_BUILD_REPO=example/repo \
  bash "$dir/fly-build.sh" 9.9.9 2>&1); rc=$?
if [ $rc -eq 0 ] && [[ $out == *"\"DL_AGENT_RELEASE_KEYS\": \"$key\""* ]]; then
  echo "ok   default release keys reach the guard and the machine config"
else
  echo "FAIL rc=$rc out=$out"; exit 1
fi
[[ $out == *'"DL_BUILD_MIGRATION": ""'* ]] || { echo "FAIL migration set without REL_MIGRATION: $out"; exit 1; }
out=$(env -i PATH="$tmp/bin:$PATH" HOME="$tmp" DL_AGENT_CONFIG_DIR="$tmp" FLY_BUILD_DRY_RUN=1 REL_MIGRATION=1 \
  DL_BUILD_NO_DEFAULT_SQL_PASSWORD=1 DL_BUILD_REF="$(printf '0%.0s' {1..40})" DL_BUILD_REPO=example/repo \
  bash "$dir/fly-build.sh" 2.0.0 2>&1) || { echo "FAIL migration dry run: $out"; exit 1; }
[[ $out == *'"DL_BUILD_MIGRATION": "1"'* ]] || { echo "FAIL REL_MIGRATION does not reach the machine: $out"; exit 1; }
echo "ok   REL_MIGRATION reaches the machine config"
