# batch-release report
Status: PARTIAL (canary live; gate/promote pending soak)
Version 1.4.59, SHA edb5916 (origin/main), worktree /Users/imac/Projects/working/wt/devlibrary-rel1459
Targets: windows-x86_64 windows7-x86_64 linux-x86_64, signed canary+stable, uploaded R2, canary PUT HTTP 200.
URL: https://agent.pms.id.vn/v1/artifacts/dl-agent/1.4.59/<target>/<dl-agent.exe|dl-agent>
Job: j-20261213T180101-010f08 (heavy.sh --submit, canary.sh, 595s build).
Gate (18:12Z): pass=false; min_agents 0/1 and soak 0/1 (2h); other checks ok.
Hub migration 0016_install_reports: applied (GET /admin/install-reports returns rows).
Ops-manifest hub listing (bo.gl.*, folio.pos-signature): NOT verified; hub gets it when a canary agent updates and reports; no canary agent was on 1.4.59 yet.
Next: when an agent is on 1.4.59 for 2h: cd /Users/imac/Projects/working/wt/devlibrary-rel1459 && scripts/release/rel.sh gate 1.4.59 && scripts/release/rel.sh promote 1.4.59 (needs env: CF token from rt-kits/sr-pos.env not required for promote; hub admin from admin.env).
