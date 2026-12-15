DONE_WITH_CONCERNS | 5dc1797 (local, not pushed; main pushes) | fmt+clippy -D warnings (a1) exit 0; no local SQL Server so parity_oracle_live not run
- Fix 1: parity_oracle_live now uses Live::start_vendor() (full vendor schema, seed TST01/T01/cashier TST, RVC 1).
- Fix 2: test(macos) registry_wire recorded_wire_legacy_equals_registry fails on a wall-clock sSystemTime second boundary (18:31:17 vs :18); not caused by this branch (ops-registry.json change is in dl-agent-pms). Not fixed (brief allows only if ours).
- Risks: parity-live unverified against real SQL Server until CI; a2 not checked since nothing pushed; main ci also red (lint/doc).
