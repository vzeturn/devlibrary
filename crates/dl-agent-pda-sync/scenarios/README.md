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
| voidline | one unsent line voided, then cash close (no `VoidTrn` row: check not re-opened, line not fired) | order.item_void |
| voidsent | one sent line voided with a reason, then cash close | order.item_void |
| currency | 5000 VND + 1 USD for a 25000 bill, 5000 VND change (foreign-currency.md) | order.currency_tender |
| giftcard | money card pays the bill (gift-card.md) | order.giftcard_tender |
| deposit | deposit taken, then partly released (deposit.md) | order.deposit_settle |
| tenderremove | cash tender removed (cmdVoid_Click on the payment line), no close | order.tender_remove |
| cancelempty | unsent line voided, then HideCheck on the empty check | order.check_cancel_empty |
| tip | tip line 800 added, then sent | order.tip_add |
| rounding | rounding line 810 set, then sent | order.rounding_set |
| owner | tmpInvoice.OpenBy changed | order.check_owner |
| void | close, then ReOpenCheck, cmdVoid_Click per line (payment first), HideCheck on the empty check | order.check_void_closed |

## Gate

The local gate is the merge gate (GitHub Actions does not run for this repo): `go run -C tools/dlops . pda-sync-gate [base-ref]`
runs the live replay under `heavy.sh` when a change touches the pda-sync SQL and exits non-zero when it fails
(`go test -C tools/dlops -run Gate` tests that). The workflow `.github/workflows/parity-oracle.yml` states the same paths:

- `parity-static` runs on every PR: `cargo test -p dl-parity-oracle` plus the static scenario checks
  (`cargo test -p dl-agent-pda-sync --test parity_replay_live scenario_`: every statement cited, one value
  per insert column).
- `parity-live` runs `go run -C tools/dlops . live-sql-host parity_replay_live parity_oracle_live` on SQL Server 2022 when a PR
  changes `src/commands/`, `assets/sql/`, `scenarios/`, `testdata/sql/`, `tests/parity_*`, `tests/live_support/`,
  `crates/dl-parity-oracle/` or `crates/dl-tds/`.
- No silent skip: `PDA_SYNC_TEST_SQL_REQUIRED=1` makes a missing `PDA_SYNC_TEST_SQL` or fixture panic.

## Verb coverage

Every command verb of `src/contracts/wire` that writes POS tables. "Replayed" = a scenario above, with remaining
differences listed in `known-diffs.txt` with evidence. "Open", "left" and "needs owner" = parity is NOT proven.
"N/A" = no POS WIN flow to compare. ILSPY = lines of `ilspy-6091/SMILE_POS_Win-6091.ilspy.cs` (the decompile is not
on every host).

| Verb | State | Scenario / evidence |
|---|---|---|
| order.check_open, order.item_post, order.send | replayed | baseline |
| order.item_note | replayed | note |
| order.tender_add | replayed (cash, card, QR) | cash, card, qr |
| order.check_close | replayed | cash, card, qr |
| order.discount_apply, order.discount_remove | replayed | discount |
| order.check_reopen | replayed | reopen |
| order.check_split | replayed (the items_move batches, new check only) | split |
| order.check_void_closed | replayed | void |
| order.item_void | replayed (sent and unsent line) | voidsent, voidline |
| order.tender_remove | replayed | tenderremove |
| order.check_cancel_empty | replayed | cancelempty |
| order.deposit_settle | replayed | deposit |
| order.tip_add | replayed | tip |
| order.rounding_set | replayed | rounding |
| order.check_owner | replayed | owner |
| order.currency_tender | replayed (RT-3222) | currency; see below |
| order.tender_foreign | alias of order.currency_tender (RT-3599): the cloud's single-currency payload (no base cash) maps onto the same batch; above the due the batch writes the VND change (RT-3820); refusals renamed `currency_not_found`, `fx_over_due`, `fx_change_invalid`; not replayed separately | currency |
| order.giftcard_tender | replayed (RT-3222) | giftcard; see below |
| order.foc_settle | replayed (RT-3190) | ILSPY frmFOCMode 19472, 68405, 68615-69242 |
| order.check_merge | replayed (RT-3190) | ILSPY 20140-20148: `Update tmpTrn set CheckNo`, `Update tmpTrnInfo set CheckNo`, `Update tmpInvoice set NGuest=NGuest+..`, then an invoice copy |
| order.po_number | open | ILSPY 77590-77603 `CheckInfoUpdate`, 145266-145269, 154501 |
| order.table_change | open | ILSPY cmdChangeTable_Click 21489, SQL not read |
| order.covers | N/A (probably) | only `Update tmpInvoice Set NGuest=1` at ILSPY 127325/130270 found |
| order.item_qty | needs owner | no matching SQL found by search of the decompile |
| order.room_charge | needs owner | PostToSmile needs an FO database fixture |
| order.combo_post | left | frmChoicePost not decompiled |
| order.check_lock | left | no statement-level POS WIN transcription |
| voucher tender | N/A | no agent verb (`src/contracts/wire/money.rs`) |
| txn.* | N/A here | cloud-authoritative tenants only (`txn_authority=cloud`), not a site_sync order/money verb (pda-order CLAUDE.md, RT-0826) |
| reservation.save, reservation.cancel, kds.line_state, master.upsert, pos.meal_check_post, pos.tip_group_sync | N/A here | not order or money verbs; not compared with POS WIN |

- `tip`, `rounding`: the agent stores the negation of the cloud amount, so a sent -500 matches POS WIN's +500 line.
  Whether the cloud's sign convention equals POS WIN's is not verified here (open risk).

## Accepted differences (option A, 2026-12-11)

`known-diffs.txt` holds only these two kinds, both accepted by decision of 2026-12-11:

- `tmpTrnInfo` print flags: the agent keeps the kitchen print flags (`PToCheck`, `PToOrder`, `Void`,
  `OrderQty`) that it sets at `order.send`. The replay does not run POS WIN `PrintOrder`, so side A leaves them
  NULL, and the agent's void chit and sent-line rules read them. In `void` the same flags are on the voided
  lines (`order.check_void_closed` reuses the reopen moves).
- `Para` `LastTrn` in `split`: the gap in the sequence number after a split is accepted.

## RT-2195 round 2: measured results

- `deposit`: equal in baseline, take and release; only the accepted kitchen print flags differ. `ItemDef.ICost`
  units are still unverified, and the FOC PaymentMode at zero total (deposit.md write 4) is not replayed.
- `currency`: the agent was changed to match the spec and `Add_Trn`: it needed `TrnPref`/`AmountPref`, the
  `Add_Trn` default columns, and no `PaymentType` write. `tmpPayment` is now equal. Two differences remain,
  classified in RT-3222: `Para LastTrn` (A 3, B 4) and `tmpTrn` `SubR/SrcR/STaxR/TaxR/TotalR` (A NULL, B 0.00) were one divergence: the agent re-totalled with UpdateTmpInvoice where POS WIN (Glob_Add_Trn) uses UpdateSUMTmpInvoice; fixed in CURRENCY_TENDER as in TENDER_ADD. Only the accepted kitchen print flags remain.
  Assumed, not in the spec: `PmtDesc` = currency symbol, `PmtRef` '', `PaymentMode` 'CASH'. The replay sets the
  CASH mode's `PType` to 'CASH', which the agent looks it up by.
- `giftcard`: RT-3222, replayed. Side A now follows the decompiled call (RE/pos-win-6091 src): frmMoneyCardPay
  .cmdOK_Click 1594 -> mdlMain.Glob_Add_Trn 2407-2455, so the 720 line has TrnQty 0, OrgCrCode 0, TrnPref 0 (APref 0.0,
  the earlier cash-like -25000 was an assumption), StsCode1 = balance after, StsCode2 = AccountID, Rsv3 = the MoneyCardTrn
  identity (LocalAddTrn 472-476). The agent writes the same row and re-totals with `UpdateSUMTmpInvoice` (no extra
  LastTrn, `*R` NULL). Only the accepted kitchen print flags differ. Not replayed: frmPayment.PayMoneyCard 8799
  PostPayment (settle/close of a whole-bill draw, `order.check_close`) and the void path (negative amount).
- `foc_settle`: no scenario. `tip_add`, `rounding_set` and `check_owner` are replayed (`tip`, `rounding`, `owner`).
