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
  `tes
...[5453 bytes cut; full output: /Users/imac/.claude/state/spill/1797143007-51cf98af9d88-stdout.txt]...
`Para LastTrn` (A 3, B 4) and `tmpTrn` `SubR/SrcR/STaxR/TaxR/TotalR` (A NULL, B 0.00).
  Assumed, not in the spec: `PmtDesc` = currency symbol, `PmtRef` '', `PaymentMode` 'CASH'. The replay sets the
  CASH mode's `PType` to 'CASH', which the agent looks it up by.
- `giftcard`: blocked. `MoneyCardTrn` is equal. The spec gives only TrnCode, ItemCode, TrnDesc and the org/base
  amount of the `tmpTrn` 720 line; side A fills the rest as cash `Add_Trn`, which is an assumption. Measured
  (A/agent): `TrnPref` -25000/0, `TrnQty` 0/1, `OrgCrCode` 0/1, `TaxNo, SrcNo, STaxNo, BaseSrc, BaseSTax,
  ClassCode, GroupCode, OrgPrice` 0/NULL, `StsCode1..4, Rsv2..4, AuthorCashier` ''/NULL, `*R` NULL/0,
  `Para LastTrn` 3/4. Needed: the statement POS WIN sends at `cmdOK_Click` 51500-51560.
- `tip_add`, `rounding_set`, `foc_settle`: no scenario; the pda-order payment-parity specs were not read in this round.