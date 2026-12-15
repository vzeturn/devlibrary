---
goal: RT-3072 land local commit 80f0acc (pwsh reporter tests + New-Guid fix) on main
acceptance:
  - verify: agent-hub typecheck clean
  - verify: vitest all pass
  - verify: pwsh reporter tests pass
  - verify: PR merged to origin/main
budget: {tokens: 400000, wall: 90m}
authority: own worktree, push branch, open+merge PR when green; no deploy, no prod ops, no other RTs
model: sonnet
refs: [AGENTS.md]
---

Branch imac/rt-3072-ps-tests (local commit 80f0acc, unpushed). Own worktree off origin/main; cherry-pick/rebase; run checks (heavy.sh for >60s); push, PR, merge when green. No deploy (once at queue end). No secrets/PII.
Report: status | SHA | tests | open risks (<=10 lines) to /Users/imac/Projects/devlibrary/.briefs/rt3072-report.md