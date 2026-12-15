---
goal: RT-3190 fix 5 red parity_replay_live tests (tmpTrnInfo diff vs POS WIN) and rerun gate
acceptance:
  - id: A1
    run: HEAVY_REMOTE=1 ~/.claude/scripts/heavy.sh --submit --rt RT-3190 -- scripts/pda-sync-gate.sh
    expect: job green
    verify: heavy.sh job state green
  - id: A2
    run: cargo test -p dl-agent-ops --test sql_pins; cargo test -p dl-agent-ops --lib sql_variants
    expect: green
    verify: test counts pass
budget: {tokens: 1500000, wall_ms: 7200000, money: {amount_minor: 0, currency: VND}}
authority:
  capabilities: [edit+commit in /Users/imac/.claude/worktrees/rt3190 on branch imac/rt-2195-next-r, heavy.sh]
  deny: [merge, push to main, deploy, edit main checkout]
  escalate_to: main session
refs: [/Users/imac/Projects/devlibrary/AGENTS.md]
---
Job j-20261214T011957-0dabda (rc=101): replay_foc, item_qty, items_move, merge, transfer red at parity_replay_live.rs:883. Cause: dbo.tmpTrnInfo differs; POS WIN (B) writes PToOrder=true, Void=false, OrderQty=3.00, agent (A) leaves null. replay_item_qty also: agent rejects sent_qty_decrease. (encrypt=disable already applied in f6e41f2.)
Fix agent to write tmpTrnInfo like POS WIN, or add known-diffs with evidence. Follow AGENTS.md gotchas (sqlreg, pins). Commit. If HEAVY_DETACHED, stop and report job id. Do NOT merge.
Report to /Users/imac/Projects/devlibrary/.briefs/rt-3190-report3.md. Reply <=10 lines: status | SHA | tests | open risks.
