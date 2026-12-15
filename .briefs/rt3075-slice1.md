---
goal: RT-3075 slice1: HTTP hub adapter + trusted key embed + flag config (flags stay off); remove apply() stub if safe
acceptance:
  - verify: cargo tests for touched crates pass via heavy.sh
  - verify: windows-x86_64 + windows7-x86_64 targets still build/check
  - verify: PR merged when green, flags off
budget: {tokens: 400000, wall: 90m}
authority: own worktree, push branch, open+merge PR when green; no deploy, no prod ops, no other RTs
model: sonnet
refs: [docs/decisions/0016-agent-v2-install-once.md, AGENTS.md]
---

State: PR #473 + #479 merged. Reference worktree /Users/imac/.claude/worktrees/rt3075-agent-v2 (42d62ec); make a NEW worktree off origin/main. Out of scope (list as open risks): Windows live rollback test, canary wiring.
Report: status | SHA | tests | open risks (<=10 lines) to /Users/imac/Projects/devlibrary/.briefs/rt3075-report.md