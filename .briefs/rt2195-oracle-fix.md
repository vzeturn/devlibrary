---
goal: Make parity-live test diff_of_two_clones_shows_exactly_the_rows_the_verbs_wrote pass on PR #413 (branch imac/rt-2195-gap)
value: {metric: failing CI checks, estimate: 1, unit: checks}
stack: {language: rust, scope: crates/dl-agent-pda-sync/tests}
budget: {wall: 60m, tokens: 300k}
authority: edit/commit on the worktree branch only; do NOT push (main session pushes); no merge
refs: [crates/dl-agent-pda-sync/tests/live_support/oracle.rs:95, parity_oracle_live.rs, run 48289955092]
acceptance:
  - {id: a1, kind: cmd, run: "cargo fmt --all -- --check && cargo clippy -q -p dl-agent-pda-sync --all-targets -- -D warnings", expect: exit 0, verify: {tool: bash}}
  - {id: a2, kind: cmd, run: "grep -rn ActCode crates/dl-agent-pda-sync/tests crates/dl-agent-pda-sync/sql | head", expect: the oracle test DB schema has CheckActivities.ActCode like the replay schema, verify: {tool: bash}}
---
Model: sonnet, effort medium. Worktree: /Users/imac/Projects/working/wt/devlibrary-rt-2195-gap (HEAD 9292410, already rebased on main).
CI: order.check_open fails in parity_oracle_live with "Invalid column name 'ActCode'" (CheckActivities, line 72 of the batch). parity_replay_live passes (9/9) so its schema has the column. Find where the oracle test builds its clone schema (compare with the replay fixture and with branch imac/rt-2195-oracle-schema worktree /Users/imac/Projects/working/wt/devlibrary-rt-2195-schema) and add/align the CheckActivities column so the oracle test matches what the agent writes. No local SQL Server: reason from code; if the replay fixture holds the true schema, reuse it. Heavy commands: HEAVY_REMOTE=1 heavy.sh --submit --rt 2195 -- <cmd>.
Report <=10 lines (status | SHA | tests | open risks) to /Users/imac/Projects/devlibrary/.briefs/rt2195-oracle-report.md.
