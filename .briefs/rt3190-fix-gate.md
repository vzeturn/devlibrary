---
goal: Make POS WIN parity gate (scripts/pda-sync-gate.sh) green on branch imac/rt-2195-next-r for RT-3190
acceptance:
  - verify: parity_replay_live passes 0 failed (replay_foc, replay_items_move, replay_merge, replay_transfer) via heavy.sh job rc=0
  - verify: pda-sync-gate.sh covers 9 items check_merge foc_settle covers items_move table_transfer item_qty room_charge giftcard currency, all pass or explained known-diff
  - verify: fixes committed on branch, report file written
budget:
  wall: 90m
  tokens: 400000
authority: edit only inside worktree /Users/imac/.claude/worktrees/rt3190; no push/merge/deploy; no owner decisions
refs: [RT-3190, RT-2195, job j-20261214T015020-01b56f]
Model: sonnet
---
# RT-3190 brief
Worktree: /Users/imac/.claude/worktrees/rt3190. Read AGENTS.md first.
Failed job j-20261214T015020-01b56f: 26 pass / 4 fail in parity_replay_live. Log via ~/.claude/scripts/heavy.sh --status <id>.
Likely fix: add missing known-diffs rows (TmpInvoice/Para) in crates/dl-agent-pda-sync/scenarios/known-diffs.txt. Only genuine explained diffs; never mask real regressions.
item_qty sent_qty_decrease: owner decision whether agent splits like POS WIN - do not decide, report.
Runs >60s: HEAVY_REMOTE=1 ~/.claude/scripts/heavy.sh --submit --rt RT-3190 -- <cmd>; report job id, don't wait.
Report: /Users/imac/Projects/devlibrary/.briefs/rt3190-report.md. Reply <=10 lines: status | SHA | tests | open risks.
