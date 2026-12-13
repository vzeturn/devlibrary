# 0016 POS WIN parity oracle: accepted differences and verb coverage (RT-2195)

Status: Accepted (owner option A, 2026-12-11). Source of truth for the rows: crates/dl-agent-pda-sync/scenarios/known-diffs.txt.

## Decision
The oracle replays each scenario on clone A (POS WIN 6.091 SQL) and clone B (agent verbs, restricted login pda_sync) and diffs every table and column. Any diff not listed in known-diffs.txt fails the gate.

Accepted differences:
- tmpTrnInfo kitchen print flags (PToCheck, PToOrder, Void, OrderQty): the agent sets them at order.send, the replay does not run POS WIN PrintOrder; the agent's void chit and sent-line rules read them.
- Para LastTrn gap in split: numbering gap accepted (tip and rounding now re-total with UpdateSUMTmpInvoice and draw no extra number).
- Money, tax, InvStatus, PaymentType/PaymentInfo columns follow POS WIN (fixed in the agent, not accepted).
- itemqty (unsent line, no send): no tmpTrnInfo row on the agent side (POS WIN writes it when the screen closes, frmCheck.HideCheck 17139) and tmpTrn.NewTrn stays 1 (HideCheck 17145); the agent sets both at order.send.
- foc, giftcard, currency baselines: the same kitchen print flags as cash.
- tmpTrn.ItemCode is char(12): SQL Server pads for both sides; the oracle keeps the padding.

## Verb coverage (RT-2107)
Replayed: baseline, note, cash, discount, card, qr, reopen, split, void, voidline, voidsent, tender remove, empty-check cancel, tip, rounding, owner, deposit, currency, gift card (= money card: POS WIN has no other gift card tender), FOC settle, item quantity (tests/parity_replay_live.rs). Member points have verb-level SQL tests but no POS WIN replay (see docs/pos-win-verbs/).

Voucher tender is not replayed because the agent has no verb to compare (no voucher command type in src/contracts/wire/money.rs; the cloud keeps store vouchers guarded). POS WIN redeems one with VoucherDtl URVC/UCheckNo/UTrnSeq, GlbPostItem of the negative amount and TrnCode 720 (frmVoucherRcv.cs:821-850).

Money sign convention (checked against the decompile):
- Tip: POS WIN writes a positive TrnCode 800 line (frmPayment.cs:7134); order.tip_add does the same.
- Rounding: POS WIN writes the adjustment as it stands into the 810 line (frmPayment.cs:7140-7143), positive when the amount is rounded up (frmPayment.cs:8181-8191). The order.rounding_set wire amount is the negation of that value (the cloud convention), so the stored line matches; a caller must not send POS WIN's sign.

The tip (800) and rounding (810) rows keep the accepted column defaults listed in known-diffs.txt.

order.item_qty on an unsent line now edits the row in place as frmCheck.cmdChgQty_Click (frmCheck.cs:9503-9668) and mdlMain.SplitTrn (mdlMain.cs:1037-1229). It needs the new UPDATE grant in assets/sql/070_order_grants.sql; without it the verb voids and re-posts as before. A sent line still takes extra units as a new line, which POS WIN refuses (frmCheck.cs:9545-9549).

Table, multi-check and package verbs (2026-12-13). The agent now follows POS WIN for the merge (frmCheck.cs:8061-8090), the move re-total (frmSplitCheck.cs:2251-2262), the sub-table of a changed table (frmTableInfo.cs:2451-2470) and the package lines (frmPkgItemPosting.cs:1735-1837). Accepted, each listed in known-diffs.txt: kitchen print flags (the replay runs no PrintOrder); the form rewrite of FolioNum and the empty tmpTaxTable fields by frmTableInfo.EditTable; TableList.TableStatus = 1 written by the agent's table change (no POS WIN statement writes it); Rsv2 (menu of the pick) on package lines. Room charge has no replay yet: it needs a per-clone FO database.

A package posted by `order.item_post` keeps the vendor full re-total (`UpdateTmpInvoice`, as for any item), while
POS WIN routes it to `PostPkg` (frmCheck.cs:8449-8487), which inserts `BaseTTL`, `TrnBase` from `PostITrn`
(frmPkgItemPosting.cs:1831) and re-totals with `UpdateSUMTmpInvoice` (frmCheck.cs:5025-5028). The replay fixture's
`PostITrn` returns neither column, so the POS WIN side shows NULL line totals; the agent's run also takes one
`LastTrn` number for the tax calculation line. Scenarios `pkgitem`; lines in `scenarios/known-diffs.txt`.

`order.items_move` moves what a POS WIN split-check move moves: the rows its grid groups with the line (`Rsv1`
paid modifiers, `RefundRef` refunds, MyCheckDtl.cs:151) and the `StsCode3` lines under each of them
(frmSplitCheck.cs:2218-2233). Scenario `movegroup`.

## Cost (ADR 0244 in pda-order)
Windows oracle machine budget <= 300,000 VND/month: ADR estimate 276,380 VND at 20 runs x 1h t3.xlarge. Actual setup is a persistent stopped t3.large with an idle-stop alarm (CPU < 3 for 30 min); storage-only cost is an unverified estimate.
