#!/usr/bin/env bash
# Runs inside the one-shot Fly build machine that fly-build.sh starts (image rust:1-bookworm
# or a prebuilt xbuild image). It never sees the release seed: it builds, then stages the
# unsigned binaries and the build log in R2 under dl-agent-builds/<version>/, where
# rel.sh fetch picks them up for signing. The process exits either way and the machine,
# created with auto_destroy, is removed by Fly.
#
# Environment (set by fly-build.sh): DL_BUILD_REPO, DL_BUILD_REF, DL_BUILD_VERSION,
# DL_BUILD_TARGETS, DL_AGENT_RELEASE_KEYS (public), MMEI_BUILD_DEFAULT_SQL_PASSWORD,
# CLOUDFLARE_API_TOKEN, R2_ACCOUNT_ID, R2_BUCKET.
set -uo pipefail
v=$DL_BUILD_VERSION
log=/tmp/build.log
stage="dl-agent-builds/$v"
put() { # put <key> <file>
  curl -sS -f -X PUT --data-binary "@$2" -H 'content-type: application/octet-stream' -o /dev/null \
    -K <(printf 'header = "Authorization: Bearer %s"\n' "$CLOUDFLARE_API_TOKEN") \
    "https://api.cloudflare.com/client/v4/accounts/$R2_ACCOUNT_ID/r2/buckets/$R2_BUCKET/objects/$1"
}
build() {
  set -euo pipefail
  echo "build $v from $DL_BUILD_REPO@$DL_BUILD_REF targets: $DL_BUILD_TARGETS ($(nproc) cpu)"
  if mountpoint -q /cache; then
    # Warm machine (RT-1340): the checkout, cargo registry and target dir live on the volume, so
    # only changed files are recompiled. git rewrites just the files that differ, which keeps
    # the mtimes cargo's fingerprints depend on; a fresh tarball would touch every file.
    mkdir -p /cache/registry /cache/git /cache/target
    rm -rf /usr/local/cargo/registry /usr/local/cargo/git
    ln -s /cache/registry /usr/local/cargo/registry; ln -s /cache/git /usr/local/cargo/git
    if [ ! -d /cache/src/.git ]; then git init -q /cache/src && git -C /cache/src remote add origin "https://github.com/$DL_BUILD_REPO.git"; fi
    git -C /cache/src fetch -q --depth 1 origin "$DL_BUILD_REF"
    git -C /cache/src checkout -q -f "$DL_BUILD_REF"
    git -C /cache/src clean -q -fdx -e target
    rm -rf /src; ln -s /cache/src /src
    ln -sfn /cache/target /cache/src/target
    df -h /cache | tail -1
  else
    mkdir -p /src
    curl -fsSL "https://codeload.github.com/$DL_BUILD_REPO/tar.gz/$DL_BUILD_REF" | tar -xz -C /src --strip-components=1
  fi
  if ! command -v x86_64-w64-mingw32-gcc >/dev/null; then xbuild_setup >/tmp/setup.log 2>&1 || { tail -40 /tmp/setup.log; exit 1; }; fi
  cd /src
  # The build driver is Go (dlops build-dl-agent, RT-3590): the rust image has no Go, so install a pinned one.
  if ! command -v go >/dev/null; then
    case $(uname -m) in
      x86_64) goarch=amd64; gosha=d3847fef834e9db11bf64e3fb34db9c04db14e068eeb064f49af747010454f90 ;;
      aarch64) goarch=arm64; gosha=52ce172f96e21da53b1ae9079808560d49b02ac86cecfa457217597f9bc28ab3 ;;
      *) echo "no Go for $(uname -m)" >&2; exit 1 ;;
    esac
    curl -sS -fL -o /tmp/go.tgz "https://go.dev/dl/go1.23.12.linux-$goarch.tar.gz"
    echo "$gosha  /tmp/go.tgz" | sha256sum -c - >/dev/null
    tar -C /usr/local -xzf /tmp/go.tgz && rm -f /tmp/go.tgz
    export PATH=$PATH:/usr/local/go/bin
  fi
  # shellcheck disable=SC2086 # target list is word-split on purpose
  GOCACHE=${GOCACHE:-/tmp/gocache} DLOPS_ROOT=/src DL_XBUILD_NATIVE=1 go run -C tools/dlops . build-dl-agent ${DL_BUILD_MIGRATION:+--migration} "$v" "dist/dl-agent/$v" $DL_BUILD_TARGETS
  for t in $DL_BUILD_TARGETS; do
    f=dl-agent.exe; case $t in linux-*) f=dl-agent ;; esac
    put "$stage/$t/$f" "dist/dl-agent/$v/$t/$f"
    echo "staged $stage/$t/$f"
  done
}
start=$(date +%s)
( build ) 2>&1 | tee "$log"
rc=${PIPESTATUS[0]}
echo "exit $rc after $(( $(date +%s) - start ))s" | tee -a "$log"
echo "$rc" >/tmp/status
put "$stage/build.log" "$log" || echo "could not stage the log" >&2
put "$stage/status" /tmp/status || echo "could not stage the status" >&2
exit "$rc"
