---
goal: RT-3106 release dl-agent carrying bo.is.* setup ops (vatRates, vatRateOn, vatRateSave, citParams, citParamSave, interfaceSetting, interfaceSettingSave, accountMaps, accountMapSave, accountMapDelete) and get the demo site agent on it
acceptance:
  - "origin/main contains PR #468 (676a773); handlers (not only registration) exist for all 10 ops, else report gap and stop"
  - "cargo tests for dl-agent-ops/dl-agent-pms relevant to ops registry pass (heavy.sh)"
  - "release canary built+signed per docs/runbooks/dl-agent-release.md, gate passed, promoted; hub shows version on stable"
  - "demo site agent reports the new version; azolo-bo demo routes tax/vat-rates, tax/cit-params, interface/settings, interface/account-maps answer 200 (sign in via secret store, never print secrets)"
budget: {wall: 120m}
authority: merge/deploy per S2/S3 (RT-3106 approved); no secrets printed; no force-promote
refs: [docs/runbooks/dl-agent-release.md, scripts/release/rel.sh, scripts/release/canary.sh, crates/dl-agent-ops/src/ops.rs]
value: {metric: demo routes 200, estimate: 4, unit: routes}
stack: {language: rust, scope: release}
---
Work in a new git worktree off origin/main (repo main checkout has unrelated dirty files; don't touch). Commands >60s: HEAVY_REMOTE=1 heavy.sh --submit --rt RT-3106 -- <cmd>. Targets default per AGENTS.md (windows-x86_64 + windows7-x86_64) plus linux-x86_64 for bench. If the soak (2h) cannot be waited, report status and the exact next command. Model sonnet/medium. Reply <=10 lines: status | SHA | tests | open risks. Write full report to /Users/imac/Projects/devlibrary/.briefs/rt3106-release-report.md.
