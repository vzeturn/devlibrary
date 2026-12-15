---
goal: RT-3075 slice 3 - HTTP Hub adapter in launcher-bin, construct Maintenance, embed trusted keys, flags config (flags stay default off)
model: sonnet
effort: medium
value: {metric: dl-agent 2.0.0 install-once update path progress, estimate: slice 3 of 5, unit: slice}
stack: {language: rust, scope: crates/dl-agent-launcher, crates/dl-agent-launcher-bin}
acceptance:
  - {id: a1, kind: test, run: "HEAVY_REMOTE=1 heavy.sh --submit --rt 3075 -- cargo test -p dl-agent-launcher -p dl-agent-launcher-bin", expect: pass, verify: {tool: cargo}}
  - {id: a2, kind: lint, run: "cargo clippy -p dl-agent-launcher -p dl-agent-launcher-bin --all-targets -- -D warnings", expect: clean, verify: {tool: clippy}}
  - {id: a3, kind: fmt, run: "cargo fmt --check", expect: ok, verify: {tool: rustfmt}}
budget: {tokens: 700000, wall: 3h, money: 0}
authority: edit the two crates in worktree /Users/imac/.claude/worktrees/rt3075-agent-v2 (branch feat/rt3075-agent-v2, HEAD 42d62ec); commit; no push-to-prod, no merge, no deploy, no release, no signing-key creation
refs: [.briefs/rt3075-report2.md, .briefs/rt3075.md, crates/dl-agent-launcher/src/maintenance.rs]
---
Do item (1) of "Remaining" in .briefs/rt3075-report2.md: HTTP Hub adapter in launcher-bin implementing the Hub trait used by Maintenance, construct Maintenance in the bin, embed trusted release public keys (read existing key material from the repo; do not generate or expose private keys), flags config with payload_updates/launcher_updates default false. Do not do items 3-5. Mocked-hub tests for the adapter. Report .briefs/rt3075-report3.md, reply <=10 lines: status | SHA | tests | open risks.
