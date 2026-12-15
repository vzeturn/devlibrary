---
goal: CI of PR #413 (imac/rt-2195-gap, head 2b7bd15) green: fix parity-live (parity_oracle_live fails), test (macos/ubuntu/windows)
value: {metric: blocked PR, estimate: 1, unit: PR}
stack: {language: rust, scope: worktree /Users/imac/Projects/working/wt/devlibrary-rt-2195-gap}
budget: {wall: 60m, tokens: 300k}
authority: edit, commit, push to imac/rt-2195-gap; no PR merge; no force push
acceptance:
  - {id: a1, kind: cmd, run: "gh pr checks 413 --repo vzeturn/devlibrary", expect: all pass, verify: {tool: gh}}
---
Runs 48301763930 (parity-live) and 48301763937 (test matrix). Get the real failure with: gh run view <run> --log-failed > file, then grep the file (output is truncated in tool results). Note which tests fail on ubuntu/macos/windows (maybe a main-side test, e.g. registry_wire.rs:75 recorded_wire_legacy_equals_registry, or pins/ops-registry regen after merge). If a failure also exists on origin/main CI, say so and fix only what is ours; regenerate pins (DL_WRITE_PINS=1) / ops-registry if stale. Push, then wait for CI and report. Report <=10 lines (status | SHA | tests | open risks) to /Users/imac/Projects/devlibrary/.briefs/rt2195-ci-report3.md.
