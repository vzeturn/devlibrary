---
goal: ONE dl-agent canary release 1.4.60 from clean origin/main (>= 5305fd5 + PR 477 + PR 479) carrying RT-3177 (split-folio einvoice fix) and RT-3075 slice 2 (flags off)
acceptance:
  - {id: a1, kind: cmd, run: "build+sign+upload+canary per docs/runbooks/dl-agent-release.md and .briefs/batch-release-report.md (1.4.59 precedent, same targets incl linux-x86_64); first confirm 1.4.60 is free on the hub", expect: "hub shows 1.4.60 on canary", verify: {tool: rel.sh}}
  - {id: a2, kind: cmd, run: "scripts/release/rel.sh gate 1.4.60 (report state; do not force-promote)", expect: "gate state reported", verify: {tool: rel.sh}}
  - {id: a3, kind: read, run: "read-only hub check: 1.4.59 agents report parity (RT-3078, an-lam/demo) and hub ops list shows bo.gl.trnAgg/relAgg/closingTypes + folio.pos-signature", expect: "one line each, found/not found", verify: {tool: hub admin GET}}
budget: {wall: 90m}
authority: release per S2/S3; no secrets printed; no force-promote; no customer data export; commands >60s via heavy.sh --submit (HEAVY_REMOTE=1 --rt RT-3163)
value: {metric: versions released, estimate: 1, unit: release}
stack: {language: rust, scope: release}
---
Use a clean worktree at origin/main (git fetch first). Model sonnet, effort medium. Do not edit code. Reply <=10 lines: status | version | SHA | gate | open risks. Report: /Users/imac/Projects/devlibrary/.briefs/release-1460-report.md.
