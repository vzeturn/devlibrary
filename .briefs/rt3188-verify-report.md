# RT-3188 verify report
Status: DONE (no gap, no code change, no commit)
Cloud source: pda-order SiteOrderVerbs.MoneyCard.cs + MoneyCardSiteService.PayAsync + Sync.Contracts/Wire/MoneyCard.cs (worktree azolo-pda-order-rt3091).
Agent source: dl-agent-pda-sync contracts/wire/money_card.rs, commands/money_card.rs, commands/sql_money_card.rs.

Per-field comparison
- Verb names: moneycard.pay / moneycard.payvoid, match (cloud picks by reverse flag).
- Args: cloud sends MoneyCardTopUpPayload(rvc_no, card_no, amount, clerk, check_no=checkNo) for both verbs, positive amount for payvoid. Agent MoneyCardTopUpPayload has same 5 JSON keys, same types (i32, string, decimal, string, opt i64). Same validation text (rvc_no, card, amount 0..1e12, 4 decimals, check_no positive, clerk). check_no missing -> agent rejects moneycard_check_required (cloud always sends it).
- Aggregate key: both moneycard:{cardNo}.
- Result: cloud MoneyCardTopUpResult(RvcNo, CardNo, AccountId, TrnSeq, TrnType, Amount, Balance, TrnTime) vs agent keys rvc_no, card_no, account_id, trn_seq, trn_type(301), amount (positive payload amount), balance, trn_time. Match; cloud DTO uses TrnSeq, Amount, Balance, TrnTime only.
- Error codes: 12 reason strings identical in cloud MoneyCardReasons and agent money_card_reasons (tables_missing, mode_off, remote_mode, card_format, exists, not_found, not_active, text_unsupported, check_not_open, check_required, insufficient, nothing_to_reverse). Pay/payvoid SQL emits check_required, check_not_open, not_found, not_active, insufficient, nothing_to_reverse; cloud maps all 12 to Error codes.
Mismatches: none. No SQL changed, so no sqlreg/DL_WRITE_PINS work.

Tests (PATH needs ~/.cargo/bin): ~/.claude/scripts/heavy.sh cargo test -p dl-agent-pda-sync --test commands_money_card --test registry_money_wire -> 12 passed, 2 passed.
Not run: pda-sync-gate.sh (no code change). Worktree is 8 commits behind origin/main, untouched.
