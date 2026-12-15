DONE | merge commit 2b7bd15 pushed to imac/rt-2195-gap | tests: dl-agent-pda-sync/pms/ops all green (pda-sync lib 900), fmt + clippy -D warnings OK | PR 413 MERGEABLE, new ci + parity-oracle runs started on 2b7bd15.
Conflicts: pins/pda-sync.tsv and pms ops-registry.json (generated hashes): took origin/main, regenerated pins with DL_WRITE_PINS=1. Registry generate.mjs produced no diff and drift tests pass. known-diffs.txt auto-merged, nothing dropped.
Risk: CI result on the new head not yet seen (earlier ci run failed on the old head).
