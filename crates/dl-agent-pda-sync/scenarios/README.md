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
| void | close, then ReOpenCheck, cmdVoid_Click per line (payment first), HideCheck on the empty check | order.check_void_closed |

## Gate

The local gate is the merge gate (GitHub Actions does not run for this repo): `scripts/pda-sync-gate.sh [base-ref]`
runs the live replay under `heavy.sh` when a change touches the pda-sync SQL and exits non-zero when it fails
(`scripts/pda-sync-gate.test.sh` tests that). The workflow below states the same paths.

### Workflow (`.github/workflows/parity-oracle.yml`)

- `parity-static` runs on every PR: `cargo test -p dl-parity-oracle` plus the static scenario checks
  (`cargo test -p dl-agent-pda-sync --test parity_replay_live scenario_`: every statement cited, one value
  per insert column).
- `parity-live` runs `scripts/live-sql-host.sh parity_replay_live parity_oracle_live` on SQL Server 2022
  when a PR changes `src/commands/`, `assets/sql/`, `scenarios/`, `testdata/sql/`, `tests/parity_*`,
  `tests/live_support/`, `scripts/live-sql-host.sh`, `crates/dl-parity-oracle/`, `crates/dl-tds/` or the
  workflow, and always on push to main. Any other PR gets a visible `::notice` that the live replay did not run.
- No silent skip: `PDA_SYNC_TEST_SQL_REQUIRED=1` makes a missing `PDA_SYNC_TEST_SQL` or fixture panic
  (`tests/live_support/orders.rs` `skip_or_fail`), and `live-sql-host.sh` exits 2 when the container does not
  come up. Without the variable (local runs) a live test still prints `skipped: ...` and passes.

## Verb coverage

Every command verb of `src/contracts/wire` that writes POS tables. "Replayed" = a scenario above. "Left" = no replay
yet: parity is NOT proven. "N/A" = no POS WIN flow to compare.

"Left" is not "N/A": these verbs have a POS WIN counterpart (or one not ruled out) and still need the 6.091
decompile. The specs in `docs/pos-win-verbs` and the pda-order parity specs are prose or give only the
`Add_Trn` argument list, not the statements, so no scenario is built from them.

| Verb | State | Scenario / reason |
|---|---|---|
| order.check_open, order.item_post, order.send | replayed | baseline |
| order.item_note | replayed | note |
| order.tender_add | replayed (cash, card, QR) | cash, card, qr |
| order.check_close | replayed | cash, card, qr |
| order.discount_apply, order.discount_remove | replayed | discount |
| order.check_reopen | replayed | reopen |
| order.check_split | replayed (the items_move batches, new check only) | split |
| order.check_void_closed | replayed | void |
| order.item_void | replayed (sent line); unsent line open | voidsent; voidline ignored |
| order.tender_remove | replayed | tenderremove |
| order.check_cancel_empty | replayed | cancelempty |
| order.currency_tender | left | spec available: `docs/pos-win-verbs/foreign-currency.md` |
| order.giftcard_tender | left | spec available: `docs/pos-win-verbs/gift-card.md` |
| order.deposit_settle | left | spec available: `docs/pos-win-verbs/deposit.md` |
| order.tip_add | left | pda-order payment-parity group1 spec gives `Add_Trn(800,..,"TIP",..)` but not the full column mapping |
| order.rounding_set | left | pda-order payment-parity group3 spec 3 (frmPayment.cs:5252-5255) gives `Add_Trn(810,..)`, same gap |
| order.foc_settle | left | group1 spec (frmPayment.cs:5089-5093) gives TrnCode/TrnSub/ItemCode only |
| order.room_charge | left | PostToSmile needs an FO database fixture; no statement-level POS WIN transcription on this host (the 6.091 decompile is not on it) |
| order.items_move (existing target check) | left | no statement-level POS WIN transcription on this host (the 6.091 decompile is not on it) (frmTable not decompiled, pda-order parity map 2026-09-22) |
| order.check_merge, order.table_change, order.table_transfer | left | no statement-level POS WIN transcription on this host (the 6.091 decompile is not on it) (frmTable not decompiled) |
| order.covers, order.item_qty, order.combo_post, order.po_number | left | no statement-level POS WIN transcription on this host (the 6.091 decompile is not on it); combo: frmChoicePost not decompiled |
| order.check_owner, order.check_lock | left | no statement-level POS WIN transcription on this host (the 6.091 decompile is not on it); POS WIN meaning of OpenBy unverified (pda-order docs/briefs/rt-2107-wire.md) |
| moneycard.issue, moneycard.topup | left | no statement-level POS WIN transcription on this host (the 6.091 decompile is not on it) |
| Voucher tender/redeem | N/A | no agent verb: `src/contracts/wire/money.rs` lists none; redeem is cloud only (pda-order RT-1559 S055) |
| moneycard.balance, member.points_balance, pos.* reads, fo.* | N/A | read verbs (pos.meal_check_post and pos.tip_group_sync write: see below) |
| txn.* | N/A here | cloud-authoritative tenants only (`txn_authority=cloud`), not a site_sync order/money verb (pda-order CLAUDE.md, RT-0826) |
| reservation.save, reservation.cancel, kds.line_state, master.upsert, pos.meal_check_post, pos.tip_group_sync | N/A here | not order or money verbs; not compared with POS WIN |

## Open questions

- Unsent line void: the agent archives it in `VoidTrn`; POS WIN asks a reason (and so writes `VoidTrn`) only for a
  re-opened or fired line (pda-order void-closed spec V4; parity map 2026-09-22, frmCheck.cs:5004-5081).
  `replay_voidline` is `#[ignore]` until the owner decides.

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
  unexplained: `Para LastTrn` (A 3, B 4) and `tmpTrn` `SubR/SrcR/STaxR/TaxR/TotalR` (A NULL, B 0.00).
  Assumed, not in the spec: `PmtDesc` = currency symbol, `PmtRef` '', `PaymentMode` 'CASH'. The replay sets the
  CASH mode's `PType` to 'CASH', which the agent looks it up by.
- `giftcard`: blocked. `MoneyCardTrn` is equal. The spec gives only TrnCode, ItemCode, TrnDesc and the org/base
  amount of the `tmpTrn` 720 line; side A fills the rest as cash `Add_Trn`, which is an assumption. Measured
  (A/agent): `TrnPref` -25000/0, `TrnQty` 0/1, `OrgCrCode` 0/1, `TaxNo, SrcNo, STaxNo, BaseSrc, BaseSTax,
  ClassCode, GroupCode, OrgPrice` 0/NULL, `StsCode1..4, Rsv2..4, AuthorCashier` ''/NULL, `*R` NULL/0,
  `Para LastTrn` 3/4. Needed: the statement POS WIN sends at `cmdOK_Click` 51500-51560.
- `tip_add`, `rounding_set`, `foc_settle`: no scenario; the pda-order payment-parity specs were not read in this round.
