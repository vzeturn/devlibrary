# RT-3188 report
Status: DONE (no change needed). moneycard.pay / moneycard.payvoid already exist on origin/main (8afa703), added by 717d7d4 "RT-3050: moneycard.pay/payvoid verbs + points tender for site_sync (#472)" (RT-1959 S033d).
Present: wire types (money_card_types::PAY/PAYVOID), executor dispatch (executor.rs:449), money_card.rs pay(), sql_money_card pay_sql, sqlreg entry pos.payment.pay.moneyCard, pins, tests (commands_money_card.rs).
Branch imac/rt-3188-moneycard-pay rebased onto origin/main, no commits.
Test: cargo test -p dl-agent-pda-sync --lib money_card -> 10 passed. Full suite, re-pin not run (nothing changed).
Concern: if site_sync still lacks money-card on azolo-demo, the cause is the deployed agent version (needs a release containing #472) or the store config, not missing verbs.
