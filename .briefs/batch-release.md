---
goal: ONE dl-agent canary release from origin/main (edb5916 or newer) carrying RT-3163 (bo.gl.* ops, PR 474), RT-3142 (folio.pos-signature, PR 475), RT-3078 (einvoice parity, PR 470), RT-3072 (install report, PR 460/469)
acceptance:
  - "build+sign per docs/runbooks/dl-agent-release.md, REL_TARGETS default (windows-x86_64 windows7-x86_64) +linux-x86_64 if runbook needs for bench; hub shows the new version on canary"
  - "ops-manifest synced to hub; hub lists bo.gl.trnAgg/relAgg/closingTypes and folio.pos-signature"
  - "gate/promote as far as the 2h soak allows; if not waitable, report exact next commands (scripts/release/rel.sh gate|promote <ver>)"
  - "report version, SHA, download URL; hub migration 0016_install_reports state"
budget: {wall: 150m}
authority: release per S2/S3; no secrets printed; no force-promote; commands >60s via heavy.sh --submit
value: {metric: versions released, estimate: 1, unit: release}
stack: {language: rust, scope: release}
---
Use a clean worktree at origin/main. Reply <=10 lines: status | version | SHA | URL | open risks. Report: /Users/imac/Projects/devlibrary/.briefs/batch-release-report.md.
