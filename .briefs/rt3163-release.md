---
goal: RT-3163 release dl-agent from branch feat/rt-3024-reports-s3a-ops (ops bo.gl.trnAgg, bo.gl.relAgg, bo.gl.closingTypes), merge PR #173, sync ops-manifest
acceptance:
  - "branch checked (git log, handlers exist for all 3 ops, not only registration); else report gap and stop"
  - "relevant cargo tests (dl-agent-ops/dl-agent-pms, registry_ops) pass via heavy.sh"
  - "merged per repo gate (AGENTS.md gotchas; pda-sync-gate.sh only if pda-sync/oracle/tds touched); ops-manifest synced; PR #173 merged"
  - "release canary built+signed per docs/runbooks/dl-agent-release.md; gate/promote as far as soak allows; report version, SHA, download URL"
budget: {wall: 120m}
authority: merge/release per S2/S3; no secrets printed; no force-promote
refs: [docs/runbooks/dl-agent-release.md, scripts/release/rel.sh, scripts/release/canary.sh, AGENTS.md]
---
Work in a NEW git worktree off the branch (main checkout is dirty; do not touch). Commands >60s: HEAVY_REMOTE=1 heavy.sh --submit --rt RT-3163 -- <cmd>. Targets default per AGENTS.md (windows-x86_64 + windows7-x86_64). If the 2h soak cannot be waited, report status and exact next commands. Reply <=10 lines: status | SHA | tests | open risks. Full report: /Users/imac/Projects/devlibrary/.briefs/rt3163-report.md.
