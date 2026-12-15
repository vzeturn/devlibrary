Goal: make scripts/pda-sync-gate.sh green on branch imac/rt-2195-next-r (RT-3190, POS WIN parity replay); fix 5 red parity_replay_live tests.
Acceptance: gate job (HEAVY_REMOTE=1 heavy.sh --submit --rt 3190 -- scripts/pda-sync-gate.sh) state green; cargo test -p dl-agent-ops --test sql_pins and --lib sql_variants green; commit SHA reported.
Model: sonnet, effort medium.
Budget: wall 120m, tokens 1500000, money 0 VND.
Authority: edit+commit only in worktree /Users/imac/.claude/worktrees/rt3190; test_tenant only; no merge, no push to main, no deploy.
Refs: RT-3190, RT-2195, AGENTS.md, .briefs/rt-3190-brief3.md (diagnosis: tmpTrnInfo diff; POS WIN writes PToOrder=true, Void=false, OrderQty=3.00, agent null; item_qty: agent rejects sent_qty_decrease).
Steps: fix agent to match POS WIN (or known-diffs with evidence), follow AGENTS.md gotchas (sqlreg, DL_WRITE_PINS), stage then commit, submit gate (>60s: report job id and stop).
Report file: /Users/imac/Projects/devlibrary/.briefs/rt-3190-report3.md. Reply <=10 lines: status | SHA | tests | open risks.
