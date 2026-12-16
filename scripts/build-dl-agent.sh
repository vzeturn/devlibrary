#!/usr/bin/env bash
# Builds dl-agent release binaries for every site target in a container.
#
#   scripts/build-dl-agent.sh [--fault probation | --migration] <version> [out-dir] [targets...]
#
# --migration builds the one release that moves 1.4.x to 2.x (ADR 0016): dl-agent.<exe> in the
# output is the launcher with the dl-agent payload of the same <version> (2.0.0 or newer)
# compiled in; the bare payload stays beside it as dl-agent-payload.<exe> (not published).
# Windows targets only (default windows-x86_64 windows7-x86_64): the launcher is a Windows service.
#
# --fault probation builds the rollback smoke test (crates/dl-agent/PROTOCOL.md §6.6): a
# binary that never passes probation, so every agent that takes it rolls back and reports
# `update_rolled_back`. Off unless given here; DL_AGENT_FAULT from the environment is ignored.
# The output goes to dist/dl-agent/<version>-fault-<fault> unless out-dir is given.
#
# Targets (release target name -> rust triple):
#   linux-x86_64     x86_64-unknown-linux-gnu
#   windows-x86_64   x86_64-pc-windows-gnu      Windows 10 / Server 2016+
#   windows-x86      i686-pc-windows-gnu        32-bit Windows 10 (x86-only SDKs)
#   windows7-x86_64  x86_64-win7-windows-gnu    Windows 7 / Server 2008 R2 / 2012 (nightly build-std)
#                    built with has-thread-local=false (RT-2454): no implicit TLS reads
#                    (gs:0x58), so it also starts on 2008 R2 RTM 6.1.7600 without SP1.
#   windows7-x86     i686-win7-windows-gnu      32-bit Windows 7
# DL_AGENT_RELEASE_KEYS defaults to ~/.config/devlibrary-agent-hub/release.pub.
# DL_XBUILD_NATIVE=1 builds on this host instead of in the image: the host must have run
# the xbuildSetup steps of tools/dlops/xbuildsetup.go (the one-shot Fly build machine does, see scripts/release/).
# Windows binaries are linked statically and may import only system DLLs (checked);
# the Win7 x64 build is smoke-tested under wine.
# The Linux binary links glibc dynamically (needs glibc >= 2.36, Debian 12 / Ubuntu 23.04+):
# dl-tls loads the system libssl with dlopen, and a static glibc next to the libc that
# libssl pulls in crashed in OpenSSL when two threads opened TLS at once (1.2.0 canary).
set -euo pipefail

# Release key guard (RT-3608: ported to `dlops check-release-keys` on hosts; this container-side copy
# exists because the build image has no Go). Same rules: every key entry is rel-20xx:<key> and the
# current signing key id (DL_AGENT_REQUIRE_KEY_ID, default rel-2027) is present; keys are never printed.
key_guard() {
  local need=${DL_AGENT_REQUIRE_KEY_ID:-rel-2027} mode=$1 e
  shift
  case $mode in
  env)
    [ -n "${1:-}" ] || { echo "release key guard: DL_AGENT_RELEASE_KEYS is empty: refusing a release build that no agent could verify updates for" >&2; exit 1; }
    local es cur=0
    IFS=, read -ra es <<<"$1"
    for e in "${es[@]}"; do
      e=${e//[[:space:]]/}
      [ -n "$e" ] || continue
      [[ $e =~ ^rel-20[0-9]{2}:[A-Za-z0-9+/=_-]{43,}$ ]] || { echo "release key guard: malformed DL_AGENT_RELEASE_KEYS entry (want rel-20xx:<key>)" >&2; exit 1; }
      [[ $e == "$need":* ]] && cur=1
    done
    [ $cur = 1 ] || { echo "release key guard: DL_AGENT_RELEASE_KEYS lacks the current signing key $need" >&2; exit 1; }
    ;;
  bin)
    for e in "$@"; do
      LC_ALL=C grep -aqE 'rel-20[0-9]{2}:[A-Za-z0-9+/=_-]{43,}' "$e" || { echo "release key guard: $e has no compiled-in release key: refusing to publish" >&2; exit 1; }
      LC_ALL=C grep -aqE "$need:[A-Za-z0-9+/=_-]{43,}" "$e" || { echo "release key guard: $e does not embed the current signing key $need: refusing to publish" >&2; exit 1; }
    done
    ;;
  esac
}
fault=
migration=
if [ "${1:-}" = --migration ]; then
  migration=1
  shift
fi
if [ "${1:-}" = --fault ]; then
  case ${2:-} in
    probation) fault=probation ;;
    *) echo "unknown fault '${2:-}' (only: probation)" >&2; exit 2 ;;
  esac
  shift 2
  echo "warning: FAULT BUILD ($fault): never publish it to stable or to a customer site" >&2
fi
version=${1:?usage: build-dl-agent.sh [--fault probation | --migration] <version> [out-dir] [targets...]}
if [ -n "$migration" ]; then
  [ -z "$fault" ] || { echo "--migration cannot be a fault build" >&2; exit 2; }
  [[ $version =~ ^([0-9]+)\.[0-9]+\.[0-9]+$ ]] && [ "${BASH_REMATCH[1]}" -ge 2 ] \
    || { echo "--migration needs a version of 2.0.0 or newer, got $version" >&2; exit 2; }
fi
out=${2:-dist/dl-agent/$version${fault:+-fault-$fault}}
shift $(( $# >= 2 ? 2 : 1 ))
targets=("$@")
if [ ${#targets[@]} -eq 0 ]; then
  if [ -n "$migration" ]; then targets=(windows-x86_64 windows7-x86_64)
  else targets=(linux-x86_64 windows-x86_64 windows-x86 windows7-x86_64 windows7-x86); fi
fi
if [ -n "$migration" ]; then
  for t in "${targets[@]}"; do
    case $t in windows*) ;; *) echo "--migration builds Windows targets only, not $t" >&2; exit 2 ;; esac
  done
fi
root=$(cd "$(dirname "$0")/.." && pwd)
keys=${DL_AGENT_RELEASE_KEYS-$(cat "$HOME/.config/devlibrary-agent-hub/release.pub" 2>/dev/null || true)}
key_guard env "$keys"
image=dl-agent-xbuild:local
native=${DL_XBUILD_NATIVE:-}
# The zero-prompt `einvoice-enroll` default SQL password is compiled in from this variable.
# Passed by name only, so docker takes the host value and nothing is echoed.
if [ -z "${MMEI_BUILD_DEFAULT_SQL_PASSWORD:-}" ]; then
  echo "warning: MMEI_BUILD_DEFAULT_SQL_PASSWORD is unset; einvoice-enroll then needs --sql-password (or --sql-prompt)" >&2
fi
if [ -n "$native" ]; then
  export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc \
    CARGO_TARGET_I686_PC_WINDOWS_GNU_LINKER=i686-w64-mingw32-gcc \
    CARGO_TARGET_X86_64_WIN7_WINDOWS_GNU_LINKER=x86_64-w64-mingw32-gcc \
    CARGO_TARGET_I686_WIN7_WINDOWS_GNU_LINKER=i686-w64-mingw32-gcc
else
  docker image inspect "$image" >/dev/null 2>&1 || docker build -q -t "$image" "$root/scripts/xbuild" >/dev/null
fi
# on_bin <cmd...>: runs a check on the built binary, whose folder is $bdir.
on_bin() {
  if [ -n "$native" ]; then WINEDEBUG=-all "$@"; else docker run --rm -v "$root/$out/$t:/b" -e WINEDEBUG=-all "$image" "$@"; fi
}
sha256() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi; }
# shellcheck disable=SC2086 # $std and $feat are word-split on purpose
# build_bin <version> <cargo build args...>: one release build for the loop's target. In a
# container the launcher's payload path is given relative to the mounted repo.
build_bin() {
  local v=$1; shift
  if [ -n "$native" ]; then
    (cd "$root" && env DL_AGENT_VERSION="$v" DL_AGENT_RELEASE_KEYS="$keys" ${fault:+DL_AGENT_FAULT=$fault} \
      ${payload:+DL_LAUNCHER_PAYLOAD="$root/$payload" DL_LAUNCHER_PAYLOAD_VERSION="$v"} \
      CARGO_TARGET_DIR="$root/target/xbuild" RUSTFLAGS="$rf" \
      cargo $tc build -q --release --target "$tgt" $std "$@")
    bdir=$root/$out/$t
  else
    docker run --rm -v "$root:/src" -e DL_AGENT_VERSION="$v" -e DL_AGENT_RELEASE_KEYS="$keys" \
      -e MMEI_BUILD_DEFAULT_SQL_PASSWORD ${fault:+-e DL_AGENT_FAULT=$fault} \
      ${payload:+-e DL_LAUNCHER_PAYLOAD="/src/$payload" -e DL_LAUNCHER_PAYLOAD_VERSION="$v"} \
      -e CARGO_TARGET_DIR=/src/target/xbuild -e RUSTFLAGS="$rf" "$image" \
      cargo $tc build -q --release --target "$tgt" $std "$@"
    bdir=/b
  fi
}
# check_image: what every published binary ($bdir/dl-agent$exe) must satisfy for target $t.
check_image() {
  if [ -n "$exe" ]; then
    # Only Windows system DLLs may be imported (no MinGW runtime DLLs to ship; winspool.drv
    # is the print spooler the pms-device module prints through, present since NT), and the
    # Win7 builds must not need bcryptprimitives.dll (Windows 8+).
    dlls=$(on_bin x86_64-w64-mingw32-objdump -p "$bdir/dl-agent.exe" \
      | awk '/DLL Name:/ {print tolower($3)}' | sort -u | tr '\n' ' ')
    for d in $dlls; do
      case $d in kernel32.dll|advapi32.dll|ws2_32.dll|ntdll.dll|userenv.dll|secur32.dll|crypt32.dll|bcrypt.dll|ncrypt.dll|api-ms-win-core-synch-l1-2-0.dll|msvcrt.dll|shell32.dll|ole32.dll|oleaut32.dll|user32.dll|iphlpapi.dll|netapi32.dll|version.dll|wtsapi32.dll|winspool.drv) ;;
        bcryptprimitives.dll) case $t in windows7-*) echo "$t imports $d (Windows 8+)" >&2; exit 1 ;; esac ;;
        *) echo "$t imports non-system DLL $d" >&2; exit 1 ;;
      esac
    done
    echo "$t imports: $dlls"
  fi
  if [ -n "$feat" ]; then
    # RT-2467: Windows 7 has no winsqlite3.dll; SQLite is compiled in (dl-sqlite/bundled), so the
    # exe must not carry the name of the OS library it would load otherwise.
    if on_bin grep -qaF winsqlite3 "$bdir/dl-agent.exe"; then echo "$t still refers to winsqlite3.dll" >&2; exit 1; fi
    echo "$t SQLite: bundled (no winsqlite3 reference)"
  fi
  if [ -n "${spec:-}" ]; then
    # No implicit TLS read may be left anywhere (std, deps, CRT): see the spec note above.
    # The PE still has the MinGW CRT TLS directory (callbacks + an 8-byte template), which
    # no code reads through gs:0x58.
    reads=$(on_bin x86_64-w64-mingw32-objdump -d --no-show-raw-insn "$bdir/dl-agent.exe" | grep -c '%gs:0x58' || true)
    [ "$reads" = 0 ] || { echo "$t still has $reads implicit TLS reads (gs:0x58)" >&2; exit 1; }
    echo "$t implicit TLS reads (gs:0x58): 0"
  fi
}
# add_launcher: replaces the built payload with the 2.x launcher that carries it (ADR 0016).
add_launcher() {
  payload=$out/$t/dl-agent-payload$exe
  local payload_file=$payload
  mv "$root/$out/$t/dl-agent$exe" "$root/$payload"
  build_bin "$version" -p dl-agent-launcher-bin --features embed-payload
  payload=
  cp "$root/target/xbuild/$triple/release/dl-agent-launcher$exe" "$root/$out/$t/dl-agent$exe"
  check_image
  # RT-3075: launcher hosts refuse any release carrying the mark as a payload, so the payload must
  # not and the launcher must.
  local pm lm
  pm=$(grep -c -a 'DL-LAUNCHER-EXE-MARK/1' "$root/$payload_file" || true)
  lm=$(grep -c -a 'DL-LAUNCHER-EXE-MARK/1' "$root/$out/$t/dl-agent$exe" || true)
  [ "$pm" = 0 ] || { echo "$t payload carries the launcher mark ($pm)" >&2; exit 1; }
  [ "$lm" -ge 1 ] || { echo "$t launcher lacks the launcher mark" >&2; exit 1; }
  echo "$t launcher mark: payload=$pm launcher=$lm"
  # `--version` through the launcher unpacks the embedded payload and asks it: the answer and
  # the stored copy prove the migration path. Only the Win7 x64 build runs under wine (above).
  [ "$t" = windows7-x86_64 ] || return 0
  local got
  got=$(on_bin bash -c 'd=$(mktemp -d); /usr/lib/wine/wine64 "$1" --version --data "$d" 2>/dev/null; if [ -s "$d/versions/$2/payload.bin" ]; then echo " stored=ok"; fi; rm -rf "$d"' \
    _ "$bdir/dl-agent.exe" "$version" | tr -d '\r' | tr '\n' ' ' || true)
  case $got in *"$version"*stored=ok*) echo "$t launcher smoke: $got" ;; *) echo "launcher smoke failed for $t: $got" >&2; exit 1 ;; esac
}
payload=
mkdir -p "$root/$out"
for t in "${targets[@]}"; do
  spec=
  feat=
  case $t in
    linux-x86_64) triple=x86_64-unknown-linux-gnu; tc=+stable; std=; exe=; rf= ;;
    windows-x86_64) triple=x86_64-pc-windows-gnu; tc=+stable; std=; exe=.exe; rf="-C target-feature=+crt-static" ;;
    windows-x86) triple=i686-pc-windows-gnu; tc=+stable; std=; exe=.exe; rf="-C target-feature=+crt-static" ;;
    windows7-x86_64) triple=x86_64-win7-windows-gnu; tc=+nightly; std="-Zbuild-std=std,panic_abort -Zjson-target-spec"; exe=.exe; rf="-C target-feature=+crt-static"; spec=1; feat="--features dl-agent-bin/bundled-sqlite" ;;
    windows7-x86) triple=i686-win7-windows-gnu; tc=+nightly; std="-Zbuild-std=std,panic_abort"; exe=.exe; rf="-C target-feature=+crt-static"; feat="--features dl-agent-bin/bundled-sqlite" ;;
    *) echo "unknown target $t" >&2; exit 2 ;;
  esac
  tgt=$triple
  if [ -n "${spec:-}" ]; then
    # RT-2454: the built-in target reads std's thread locals through the PE implicit TLS slot
    # (gs:0x58 -> TLS[_tls_index]), which 2008 R2 RTM (6.1.7600, no SP1) leaves NULL for the
    # exe, so 1.4.32 crashed in main (c0000005). The same target spec with has-thread-local
    # off makes std use TlsAlloc keys instead. The file keeps the triple's name, so the output
    # folder and CARGO_TARGET_X86_64_WIN7_WINDOWS_GNU_LINKER stay as they were.
    mkdir -p "$root/target/xbuild/spec"
    sj=$root/target/xbuild/spec/$triple.json
    if [ -n "$native" ]; then
      rustc $tc -Z unstable-options --print target-spec-json --target "$triple" >"$sj.in"
    else
      docker run --rm "$image" rustc $tc -Z unstable-options --print target-spec-json --target "$triple" >"$sj.in"
    fi
    sed 's/"has-thread-local": true/"has-thread-local": false/' "$sj.in" >"$sj"
    rm -f "$sj.in"
    grep -q '"has-thread-local": false' "$sj" || { echo "$t: cannot turn off has-thread-local in $sj" >&2; exit 1; }
    if [ -n "$native" ]; then tgt=$sj; else tgt=/src/target/xbuild/spec/$triple.json; fi
  fi
  build_bin "$version" -p dl-agent-bin --bin dl-agent $feat
  mkdir -p "$root/$out/$t"
  cp "$root/target/xbuild/$triple/release/dl-agent$exe" "$root/$out/$t/dl-agent$exe"
  key_guard bin "$root/$out/$t/dl-agent$exe"
  check_image
  if [ -z "$exe" ]; then
    # Must stay dynamically linked (see above) and start in the build image.
    on_bin readelf -l "$bdir/dl-agent" | grep -q 'program interpreter' \
      || { echo "$t is statically linked; dl-tls needs the dynamic glibc" >&2; exit 1; }
    got=$(on_bin "$bdir/dl-agent" --version 2>&1 || true)
    case $got in *"$version"*) echo "$t smoke: $got" ;; *) echo "smoke failed for $t: $got" >&2; exit 1 ;; esac
  fi
  if [ "$t" = windows7-x86_64 ]; then
    # wine 8 lacks bcryptprimitives.dll, so only the Win7 build can run under it.
    got=$(on_bin /usr/lib/wine/wine64 "$bdir/dl-agent.exe" --version 2>/dev/null | tr -d '\r' || true)
    case $got in *"$version"*) echo "$t wine smoke: $got" ;; *) echo "wine smoke failed for $t: $got" >&2; exit 1 ;; esac
    # Threads + thread locals: `run` on an empty data dir starts the logger (its writer
    # thread and per-thread context), then stops with 78 (not enrolled) after writing the log.
    got=$(on_bin bash -c 'd=$(mktemp -d); /usr/lib/wine/wine64 "$1" run --data "$d" >/dev/null 2>&1; e=$?; [ -s "$d/logs/agent.log" ] && grep -q "not enrolled" "$d/logs/agent.log" && echo "exit=$e log=ok" || echo "exit=$e log=missing"; rm -rf "$d"' _ "$bdir/dl-agent.exe" || true)
    case $got in "exit=78 log=ok") echo "$t wine run smoke: $got" ;; *) echo "wine run smoke failed for $t: $got" >&2; exit 1 ;; esac
  fi
  if [ -n "$migration" ]; then add_launcher; fi
  echo "$t $(sha256 "$root/$out/$t/dl-agent$exe" | cut -d' ' -f1)"
done
