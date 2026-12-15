Goal: confirm no shape gap between cloud pda-order SiteOrderVerbs.MoneyCard.cs and dl-agent-pda-sync moneycard.pay / moneycard.payvoid (RT-3188; verbs exist on main per .briefs/rt3188-report.md); fix any gap in worktree /Users/imac/Projects/working/wt/devlibrary-rt3188 (branch imac/rt-3188-moneycard-pay) and commit.
Acceptance: written per-field comparison (args, result, error codes) of cloud caller vs agent verb, no mismatch left; cargo test -p dl-agent-pda-sync --test commands_money_card and --test registry_money_wire green; if SQL text changed follow AGENTS.md gotchas (sqlreg, DL_WRITE_PINS).
Model: sonnet, effort medium.
Budget: wall 60m, tokens 600000, money 0 VND.
Authority: read pda-order repo (read-only); edit+commit only in the rt3188 worktree; no merge, no deploy.
Refs: RT-3188, AGENTS.md, .briefs/rt3188-report.md.
Report file: /Users/imac/Projects/devlibrary/.briefs/rt3188-verify-report.md. Reply <=10 lines: status | SHA | tests | open risks.
