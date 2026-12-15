goal: ONE dl-agent canary release from current origin/main (bb4760b or newer), signed with rel-2027 seed, covering RT-3249 (signing access proof), RT-3219 (bo.gl.trnRows/jvHeaders/relRows), RT-3188 (moneycard.pay/payvoid, already on main), RT-3230 (cancel-bill grant fix 8afa703), RT-3177 (split folio einvoice fix 0a4915f), RT-3208 (fo.report.list ops c55adab), RT-3075 migration release.
acceptance:
  - build+sign per docs/runbooks/dl-agent-release.md; pick a free version newer than every hub canary and unused in R2; REL_TARGETS="windows-x86_64 windows7-x86_64 linux-x86_64"; hub shows version on canary
  - ops-manifest synced to hub; list whether hub lists bo.gl.trnRows/jvHeaders/relRows, moneycard.pay/payvoid, fo.report.list.drDetailTable/postedItemRevenue/clientSegments
  - gate/promote as far as soak allows; else report exact next commands. If an agent (e.g. dl-bench or a canary Windows agent) updates, record version seen
  - report: version, SHA, URL, gate state, which RTs' code is contained (git merge-base --is-ancestor checks)
budget: {wall: 120m}
authority: release per S2/S3; secrets never printed; no force-promote; commands >60s via HEAVY_REMOTE=1 heavy.sh --submit --rt 3249 -- <cmd>
