---
goal: Complete RT-3190 (task 7277 of RT-2195) - rebase imac/rt-2195-next onto origin/main and verify the 9 POS WIN equivalence checks
model: sonnet
acceptance:
  - id: A1
    run: git -C /Users/imac/.claude/worktrees/rt3190 merge-base --is-ancestor origin/main HEAD
    expect: exit 0 (rebased on origin/main)
    verify: shell exit code
  - id: A2
    run: scripts/pda-sync-gate.sh (via heavy.sh)
    expect: exit 0; parity replay passes for check_merge, foc_settle, covers, items_move, table_transfer, item_qty, room_charge, giftcard, currency
    verify: gate output with scenario counts
  - id: A3
    run: cargo test dl-agent-pda-sync, dl-agent-ops (sql_pins, sql_variants)
    expect: green
    verify: test counts in report
budget: {tokens: 1500000, wall_ms: 7200000, money: {amount_minor: 0, currency: VND}}
authority:
  capabilities: [edit+commit in worktree /Users/imac/.claude/worktrees/rt3190, run heavy.sh, git fetch]
  deny: [merge, push to main, deploy, edit main checkout]
  escalate_to: main session
refs: [/Users/imac/Projects/devlibrary/AGENTS.md, scripts/pda-sync-gate.sh]
---
# RT-3190 brief
1. Worktree from origin/imac/rt-2195-next at /Users/imac/.claude/worktrees/rt3190 (branch imac/rt-2195-next-r); rebase onto origin/main (about 8 commits diverged). Leave dirty files in the main checkout alone.
2. Follow AGENTS.md gotchas (sqlreg, DL_WRITE_PINS re-pin, ops registry, pda-sync-gate.sh). Long runs: HEAVY_REMOTE=1 ~/.claude/scripts/heavy.sh --submit --rt RT-3190 -- <cmd>; if detached, stop and report job ids.
3. Complete the 9 checks vs POS WIN: check_merge, foc_settle, covers, items_move, table_transfer, item_qty, room_charge, giftcard, currency. Fix gaps; add replay scenarios.
4. Commit; do NOT merge or deploy.
Report: /Users/imac/Projects/devlibrary/.briefs/rt-3190-report.md (per-check result, SHA, test commands+counts, open risks). Reply <=10 lines.
