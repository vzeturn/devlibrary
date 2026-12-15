# RT-2531 report
Commit 5c7bf48 on imac/rt-2531-sg-bills (worktree devlibrary-rt-2531). No push/merge/deploy.

## Band bills (root cause, fixed) - crates/dl-agent-einvoice/src/money.rs (FO line path only, derive_fo_line_rate)
- FO:26586 (1110/13890) and FO:18438 (1332/16668): bases under 20000 keep a 1 VND lower margin, but the merged FO line is 1.2 / 1.4 VND short of 8% (rows each round down). FO line margin on small bases is now 2 VND.
- FO:17799 and FO:16599 (1/7): VAT rounded up to a whole dong on a 7 VND base; the upper edge was exceeded. Now 1 VND over the upper edge is allowed on small bases (FO line only); the closest rate is picked (10).
- Shared Go band (derive_legal_rate: POS, FO net checks) unchanged; tests assert it still refuses these. Regression tests added in money.rs legal_rate_bands (incl. negative cases: 11 VND short, 100/30 still error).

## Amount-mismatch bills (NOT fixed: root cause not provable from available data)
- FO:24821 line 6 merged=30000 detail=51960; FO:14764 line 3 merged=47500 detail=82270. Both ratios are exactly 1.732 (= 2 x 0.866, 0.866 = 1/1.155 net-price backing; 25980 = the FO:21419 item). Hypothesis: the detail carries the same item twice (each backed out of a net price), so Σdetail is 2x. The realign band [0.8,1.25] rejects it deliberately. Not confirmed: folio_bill(vic-saigon, folio=14764) returns no bills (FO ref is not the folio number), no row data available. A blind fix (dedupe/scale) risks wrong invoices, so none made.
- Added numbers-only diagnostics to the mismatch error (domain.rs): items=[first 8 detail amounts]. The next cycle's report will show the structure; then fix with a test. Collector tests unaffected (strings are fixtures).

## Tenant mapping
azolo tenants_list/library_tenants: Victory Saigon = slug vic-saigon (id 470a7a40-..., agentConnected true, created 2026-11-18); Vung Tau = victory-vungtau. The verify-side id demo-victory-hotel-saigon-abd9a7 has no counterpart in the azolo list; it could not be matched from here (needs the einvoice-side tenant table). Unconfirmed.

## Tests
Submitted: HEAVY_REMOTE=1 heavy.sh --submit --rt RT-2531 -- cargo test -p dl-agent-einvoice -> job j-20261209T080300-bbb369 (queued when I stopped; hook denied further status polling). RESULT NOT SEEN. Local cargo is refused (heavy.sh iMac-path rule). cargo fmt not run.
## PII
None exported; only bill numbers and amounts read. Note: tests not green-verified.
