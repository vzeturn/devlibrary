---
goal: RT-3188: add verbs moneycard.pay and moneycard.payvoid to dl-agent-pda-sync (cloud pda-order already queues commands; RT-3050 waits to check site_sync returns money-card on azolo-demo)
model: sonnet
acceptance:
  - id: A1
    run: cargo test -p dl-agent-pda-sync (new verb tests)
    expect: green
    verify: test counts
  - id: A2
    run: SQL registered in commands/sqlreg, DL_WRITE_PINS=1 re-pin on dl-agent-ops sql_pins + sql_variants, merged into ops registry (tests/registry_ops.rs header)
    expect: tests green
    verify: test counts
budget: {tokens: 1500000, wall_ms: 7200000, money: {amount_minor: 0, currency: VND}}
authority:
  capabilities: [edit+commit in /Users/imac/Projects/working/wt/devlibrary-rt3188 (branch imac/rt-3188-moneycard-pay), heavy.sh]
  deny: [merge, push to main, deploy, release, edit main checkout]
  escalate_to: main session
refs: [/Users/imac/Projects/devlibrary/AGENTS.md]
---
Inspect git log of the branch first. Mirror an existing verb for structure. Follow AGENTS.md gotchas (RT-2195, RT-2017). Long runs: HEAVY_REMOTE=1 ~/.claude/scripts/heavy.sh --submit --rt RT-3188 -- <cmd>; if detached stop and report job ids. Commit. Do NOT merge.
Report to /Users/imac/Projects/devlibrary/.briefs/rt-3188-report.md. Reply <=10 lines: status | SHA | tests | open risks.
