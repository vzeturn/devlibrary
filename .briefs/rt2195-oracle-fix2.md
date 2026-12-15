---
goal: PR #413 (branch imac/rt-2195-gap) CI green: parity_oracle_live and test(macos)
value: {metric: failing CI checks, estimate: 2, unit: checks}
stack: {language: rust, scope: crates/dl-agent-pda-sync/tests, exception: also dl-agent-membership if the macOS failure is caused by this branch}
budget: {wall: 60m, tokens: 300k}
authority: edit/commit on worktree branch; push to imac/rt-2195-gap allowed; no merge
refs: [run 48291874891 job 148261173189, run 48291874632 job 148261172437]
acceptance:
  - {id: a1, kind: cmd, run: "cargo fmt --all -- --check && cargo clippy -q -p dl-agent-pda-sync --all-targets -- -D warnings", expect: exit 0, verify: {tool: bash}}
  - {id: a2, kind: cmd, run: "gh pr checks 413 --repo vzeturn/devlibrary", expect: parity-live and test(macos) pass, or root-caused with evidence, verify: {tool: gh}}
---
Model sonnet, effort medium. Worktree /Users/imac/Projects/working/wt/devlibrary-rt-2195-gap (HEAD cd41c60).
1) parity_oracle_live now fails: order.check_open "Invalid column name 'CheckNo'" (after ActCode fix cd41c60). The Live::start() catalog fixture lacks unmapped vendor columns; patching column by column is a loop. Prefer start_vendor() (full vendor schema, as parity_replay_live which passes 9/9) and seed what the oracle needs (e.g. item CK01) in the test. Check column lists written by order.check_open / item_post against the vendor schema.
2) test (macos-latest): crates/dl-agent-membership/tests/registry_wire.rs:75 recorded_wire_legacy_equals_registry fails. Check if main also fails it (gh run list --branch main) and whether the branch's ops-registry.json change (SplitOpen/SplitFrom params of pos.check.open.bill) caused it; fix if ours.
No local SQL Server: reason from code, push, watch gh pr checks 413 (poll up to 20 min). Heavy commands: HEAVY_REMOTE=1 heavy.sh --submit --rt 2195 -- <cmd>.
Report <=10 lines (status | SHA | tests | open risks) to /Users/imac/Projects/devlibrary/.briefs/rt2195-oracle-report2.md.
