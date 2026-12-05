#!/usr/bin/env bash
# dl-agent speed check (RT-2078): in-process loop timings (cargo test, 3 runs, lowest counts)
# against docs/perf/dl-agent-budgets.json; with --e2e also the release binary against a local
# fake hub (cold start, command ack, RSS, idle CPU, size). Local machine only, no SQL, no customers.
#
#   scripts/perf/run.sh [--e2e] [--ratchet]
#
# Heavy (compiles the release profile): run it through ~/.claude/scripts/heavy.sh when it exists.
set -euo pipefail
cd "$(dirname "$0")/../.."
e2e=0; extra=()
for a in "$@"; do case $a in --e2e) e2e=1 ;; --ratchet) extra+=(--ratchet) ;; *) echo "unknown $a" >&2; exit 2 ;; esac; done
out=$(mktemp -d); trap 'rm -rf "$out"' EXIT
files=()
for i in 1 2 3; do
  cargo test --release -p dl-agent perf_ -- --include-ignored --nocapture --test-threads=1 2>&1 | sed -n 's/.*\(PERF [a-z0-9_]*=[0-9.]* [A-Za-z]*\)$/\1/p' >"$out/core$i.txt"
  files+=("$out/core$i.txt")
done
group=core
if [ "$e2e" = 1 ]; then
  group=all
  cargo build --release -p dl-agent-bin
  bin=target/release/dl-agent
  node scripts/perf/probe-e2e.mjs "$bin" 60 | sed 's/^PERF idle_cpu_per_minute=/PERF idle_cpu_per_minute_e2e=/' >"$out/e2e.txt"
  size=$(stat -f %z "$bin" 2>/dev/null || stat -c %s "$bin")
  echo "PERF release_binary_size=$(awk -v s="$size" 'BEGIN{printf "%.3f", s/1048576}') MiB" >>"$out/e2e.txt"
  files+=("$out/e2e.txt")
fi
node scripts/perf/check.mjs --group "$group" ${extra[@]+"${extra[@]}"} "${files[@]}"
