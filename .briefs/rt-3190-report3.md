# RT-3190 report 3
Status: DONE_WITH_CONCERNS (gate submitted, result not awaited: >60s)
Commit: 4974ada on imac/rt-2195-next-r (crates/dl-agent-pda-sync/scenarios/known-diffs.txt only)
Gate job: j-20261214T015020-01b56f (HEAVY_REMOTE=1 heavy.sh --submit --rt RT-3190 -- scripts/pda-sync-gate.sh), queued.
Change: the A/B labels in brief3 were swapped (A = POS WIN replay, B = agent; known-diffs header). The tmpTrnInfo diff is the already-accepted "kitchen print flags" case (replay does not run PrintOrder; agent send sets PToOrder/Void/OrderQty). Extended the two existing tmpTrnInfo lines to foc, items_move, merge, transfer phases and added pinned lines for TrnNo 100000003 / CheckNo 100000002 / item_qty (qty 3.00). item_qty qty phase: POS WIN splits a unit off a sent line; the agent refuses by design (sent_qty_decrease), so TmpTrn (changed) and TrnActivities (missing SPLIT) lines were added with evidence.
No agent SQL changed, so no sqlreg/pin changes; sql_pins / sql_variants not run (not affected).
Concerns: row pins derived from temp/parity-replay reports (08:22 run); if the gate shows other diffs (e.g. TmpInvoice in item_qty/qty, Para/TmpPayment in foc/foc) add known-diffs lines from the new reports. Fixing the agent to split sent-line qty decreases like POS WIN is the alternative (owner decision).
