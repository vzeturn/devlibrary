RT-3188 report
status: DONE_WITH_CONCERNS (no code change needed)
SHA: none; worktree /Users/imac/Projects/working/wt/devlibrary-rt3188 at origin/main d20f42c, branch imac/rt-3188-moneycard-pay, no commits
finding: moneycard.pay/payvoid already exist on main (commit 717d7d4 RT-3050 + RT-1959): executor dispatch, sql_money_card PAY_SQL, sqlreg table entries, registry_money_wire cases, grants.
tests: cargo test -p dl-agent-pda-sync --test commands_money_card (12) registry_money_wire (2) grants_cover_writes (3) registry_ops (6) all pass.
not run: pda-sync-gate.sh, sql_pins re-pin (no SQL changed).
risks: confirm with cloud (pda-order SiteOrderVerbs.MoneyCard.cs) that no shape gap remains; brief may be stale.
