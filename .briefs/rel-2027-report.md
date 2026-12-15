# rel-2027 report (interim)
- Worktree: /Users/imac/Projects/working/wt/devlibrary-rel-2027 at bb4760b (origin/main)
- A2: 8afa703 0a4915f c55adab 717d7d4 034458a are all ancestors of bb4760b (checked).
- Version: 1.4.64 (hub max canary 1.4.63; R2 dl-agent/1.4.64 and dl-agent-builds/1.4.64 absent).
- Canary job submitted: heavy job j-20261214T134131-13e57f (REL_TARGETS="windows-x86_64 windows7-x86_64 linux-x86_64" scripts/release/canary.sh 1.4.64), running at report time.
- Pending (A1/A3): confirm job rc=0 via heavy.sh --status; then GET /admin/releases lists 1.4.64 canary; then scripts/release/rel.sh gate 1.4.64 (if soak, 2h patch, report); verify ops-manifest listing (bo.gl.trnRows/jvHeaders/relRows, moneycard.pay/payvoid, fo.report.list.drDetailTable/postedItemRevenue/clientSegments).
- No promote done.
