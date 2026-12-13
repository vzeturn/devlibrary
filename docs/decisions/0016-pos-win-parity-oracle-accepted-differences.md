# 0016 POS WIN parity oracle: accepted differences and verb coverage (RT-2195)

Status: Accepted (owner option A, 2026-12-11). Source of truth for the rows: crates/dl-agent-pda-sync/scenarios/known-diffs.txt.

## Decision
The oracle replays each scenario on clone A (POS WIN 6.091 SQL) and clone B (agent verbs, restricted login pda_sync) and diffs every table and column. Any diff not listed in known-diffs.txt fails the gate.

Accepted differences:
- tmpTrnInfo kitchen print flags (PToCheck, PToOrder, Void, OrderQty): the agent sets them at order.send, the replay does not run POS WIN PrintOrder; the agent's void chit and sent-line rules read them.
- Para LastTrn gap in split (and where listed in known-diffs.txt): numbering gap accepted.
- Money, tax, InvStatus, PaymentType/PaymentInfo columns follow POS WIN (fixed in the agent, not accepted).
- tmpTrn.ItemCode is char(12): SQL Server pads for both sides; the oracle keeps the padding.

## Verb coverage (RT-2107)
Replayed: baseline, note, cash, discount, card, qr, reopen, split (tests/parity_replay_live.rs). Closed-bill void, gift card, foreign currency, deposit and member points have verb-level SQL tests but no POS WIN replay yet (see docs/pos-win-verbs/). Voucher is cloud only; money card has no tender verb.

## Cost (ADR 0244 in pda-order)
Windows oracle machine budget <= 300,000 VND/month: ADR estimate 276,380 VND at 20 runs x 1h t3.xlarge. Actual setup is a persistent stopped t3.large with an idle-stop alarm (CPU < 3 for 30 min); storage-only cost is an unverified estimate.
