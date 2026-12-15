status: DONE_WITH_CONCERNS
SHA: e8d1d20 (on top of merge of origin/main d610085); NOT pushed (hook removed push; main must push imac/rt-2195-gap)
fix: regenerated ops-registry.json (pos.check.close.bill sha stale: fixes registry_ops + registry_wire on ubuntu/macos/windows);
 parity_oracle_live expectations updated to the vendor-schema run (CheckActivities, CheckOpenLog, TmpInvoice, TmpTaxTable, TmpTrn extra 1; Para extra 2; tmpInvoiceInfo)
tests local: cargo test -p dl-agent-pda-sync -p dl-agent-membership -p dl-agent-ops -p dl-agent-pms: all pass; parity_oracle_live compiled only (needs SQL Server)
risks: parity-live expectation derived from CI failure output, unverified live (Para 0/2/0 means seed has no Para rows). origin/main ci also red (test matrix), same registry cause.
