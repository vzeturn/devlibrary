---
goal: RT-3190 continuation: fix red gate job j-20261214T011957-0dabda (rc=101, 5 failed in parity_replay_live) and rerun gate
model: sonnet
acceptance:
  - id: A1
    run: HEAVY_REMOTE=1 ~/.claude/scripts/heavy.sh --submit --rt RT-3190 -- scripts/pda-sync-gate.sh
    expect: exit 0
    verify: job state green
  - id: A2
    run: cargo test -p dl-agent-ops --test sql_pins; --lib sql_variants
    expect: green
    verify: test counts
budget: {tokens: 1500000, wall_ms: 7200000, money: {amount_minor: 0, currency: VND}}
authority:
  capabilities: [edit+commit in /Users/imac/.claude/worktrees/rt3190 (branch imac/rt-2195-next-r), heavy.sh]
  deny: [merge, push to main, deploy, edit main checkout]
  escalate_to: main session
refs: [/Users/imac/Projects/devlibrary/AGENTS.md]
---
Read the failed job log (heavy.sh log / rt build_jobs log_url). Hint from RT next_red: apply encrypt=disable (test-only) in bootstrap/change_tracking_sql.rs and probes.rs; rerun gate. Follow AGENTS.md gotchas. Commit. If HEAVY_DETACHED, stop and report job id. Do NOT merge.
Report to /Users/imac/Projects/devlibrary/.briefs/rt-3190-report2.md. Reply <=10 lines: status | SHA | tests | open risks.
