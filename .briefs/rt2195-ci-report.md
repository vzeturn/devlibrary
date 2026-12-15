# RT-2195 CI fix report
Status: DONE_WITH_CONCERNS
Commits (local, not pushed; sub-agents must not push): 6588142 (lint: cargo doc unresolved intra-doc link in crates/dl-agent/src/agent.rs:30), 9292410 (parity: restore CheckActivities + TmpTaxTable lines in known-diffs.txt).
Lint: cargo doc -D warnings, fmt --check, clippy clean locally.
parity-live root cause (from CI log): replay_card/cash/qr/reopen failed because the branch removed known-diffs lines CheckActivities and TmpTaxTable before a green run. Log: "close:CheckActivities(2; missing 1 extra 1)" in all four, plus reopen:CheckActivities and reopen:TmpTaxTable. The Close activity row is written now but differs from POS WIN in content. Brief rule: remove lines only when replay is green. The restored lines should clear the panic at parity_replay_live.rs:509.
Not verified: no local SQL Server, so parity-live not run; the diff_of_two_clones oracle test was not analysed separately.
Needed: push 6588142 and 9292410, then check gh pr checks 413. If CheckActivities still fails, compare the Close row columns (ActCode 9) against POS WIN CloseCheck 163682.
