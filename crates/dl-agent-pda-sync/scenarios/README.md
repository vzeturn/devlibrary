# POS WIN parity scenarios (RT-2195, pda-order ADR 0244)

Each `*.yaml` replays the SQL that POS WIN 6.091 sends for one flow, with every statement cited by method
and line of the decompile. `tests/parity_replay_live.rs` runs it on fixture clone A and runs the matching
agent verbs on clone B, then diffs the two clones with `dl-parity-oracle`. `known-diffs.txt` lists the
accepted differences per column and per row
(`table | phases | changed|missing|extra spec | classification | evidence`); any other difference fails the replay.

| Scenario | Flow | Agent verbs |
|---|---|---|
| baseline | open, post, send | order.check_open, order.item_post, order.send |
| note | line note | order.item_note |
| cash | cash tender + close | order.tender_add, order.check_close |
| discount | whole-bill discount applied, then removed | order.discount_apply, order.discount_remove |
| card | card tender + close | order.tender_add, order.check_close |
| qr | QR tender + close | order.tender_add, order.check_close |
| reopen | close then reopen | order.check_reopen |
| split | frmSplit.DoManualSplit moves line 2 to a new check | order.check_split (kind items) |
| voidline (ignored) | one unsent line voided, then cash close (open question below) | order.item_void |
| voidsent | one sent line voided with a reason, then cash close | order.item_void |
| currency (ignored) | 5000 VND + 1 USD for a 25000 bill, 5000 VND change (foreign-currency.md) | order.currency_tender |
| giftcard (ignored) | money card pays the bill (gift-card.md) | order.giftcard_tender |
| deposit | deposit taken, then partly released (deposit.md) | order.deposit_settle |
| tenderremove | cash tender removed (cmdVoid_Click on the payment line), no close | order.tender_remove |
| cancelempty | unsent line voided, then HideCheck on the empty check | order.check_cancel_empty |
| tip | tip line 800 added, then sent | order.tip_add |
| rounding | rounding line 810 set, then sent | order.rounding_set |
| owner | tmpInvoice.OpenBy changed | order.check_owner |
| void | close, then ReOpenCheck, cmdVoid_Click per line (payment first), HideCheck on the empty check | order.check_void_closed |

## Gate

The local gate is the merge gate (GitHub Actions does not run for this repo): `scripts/pda-sync-gate.sh [base-ref]`
runs the live replay under `heavy.sh` when a change touches the pda-sync SQL and exits non-zero when it fails
(`scripts/pda-sync-gate.test.sh` tests that). The workflow `.github/workflows/parity-oracle.yml` states the same paths:

- `parity-static` runs on every PR: `cargo test -p dl-parity-oracle` plus the static scenario checks
  (`cargo test -p dl-agent-pda-sync --test parity_replay_live scenario_`: every statement cited, one value
  per insert column).
- `parity-live` runs `scripts/live-sql-host.sh parity_replay_live parity_oracle_live` on SQL Server 2022 when a PR
  changes `src/commands/`, `assets/sql/`, `scenarios/`, `testdata/sql/`, `tests/parity_*`, `tests/live_support/`,
  `crates/dl-parity-oracle/` or `crates/dl-tds/`.
- No silent skip: `PDA_SYNC_TEST_SQL_REQUIRED=1` makes a missing `PDA_SYNC_TEST_SQL` or fixture panic.

## Verb coverage (RT-2195 task 7277)

Replayed with diff 0 on every money column (remaining differences are listed in `known-diffs.txt` with evidence):
`void` (order.check_void_closed, verified by `replay_void`), `tip`, `rounding`, `owner`, plus the table above.

- `tip`, `rounding`: the agent stores the negation of the cloud amount, so a sent -500 matches POS WIN's +500 line.
  Whether the cloud's sign convention equals POS WIN's is not verified here (open risk).
- `voidline` is ignored: the agent archives an unsent line in VoidTrn, POS WIN (spec V4) does not. Open question.
- `currency` (ignored): measured diffs include `Para LastTrn` (A 3, B 4) and `tmpTrn` `SubR/SrcR/STaxR/TaxR/TotalR`
  (A NULL, B 0.00). Assumed, not in the spec: `PmtDesc` = currency symbol, `PmtRef` '', `PaymentMode` 'CASH'.
- `giftcard` (ignored): blocked. `MoneyCardTrn` is equal. Measured (A/agent): `TrnPref` -25000/0, `TrnQty` 0/1,
  `OrgCrCode` 0/1, `TaxNo, SrcNo, STaxNo, BaseSrc, BaseSTax, ClassCode, GroupCode, OrgPrice` 0/NULL,
  `StsCode1..4, Rsv2..4, AuthorCashier` ''/NULL. Needed: the statement POS WIN sends at `cmdOK_Click`
  (ilspy SMILE_POS_Win-6091 lines 51500-51560). Needs owner.

Not replayed (needs owner / na), evidence from the ilspy decompile (`ilspy-6091/SMILE_POS_Win-6091.ilspy.cs`):

| Verb | Status | Evidence |
|---|---|---|
| check_merge | not replayed, open | 20140-20148: `Update tmpTrn set CheckNo`, `Update tmpTrnInfo set CheckNo`, `Update tmpInvoice set NGuest=NGuest+..`, then an invoice copy |
| po_number | not replayed, open | 77590-77603 `CheckInfoUpdate`, 145266-145269, 154501 |
| foc_settle | not replayed, open | frmFOCMode 19472, 68405, 68615-69242 |
| table_change | not replayed, open | cmdChangeTable_Click 21489, SQL not read |
| covers | na (probably) | only `Update tmpInvoice Set NGuest=1` at 127325/130270 found |
| items_move, table_transfer, item_qty | needs owner | no matching SQL found by search of the decompile |
| room_charge | needs owner | needs an FO fixture database |
| Voucher, money-card tender | na | no agent verb: `src/contracts/wire/money.rs:15-26`, `money_card.rs:17-23` |
