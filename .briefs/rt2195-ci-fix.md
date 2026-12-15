---
goal: Make PR #413 (devlibrary, branch imac/rt-2195-gap) CI green on jobs lint and parity-live
value: {metric: failing CI checks, estimate: 2, unit: checks}
stack: {language: rust, scope: crates/dl-agent-pda-sync}
budget: {wall: 90m, tokens: 400k}
authority: edit/commit/push branch imac/rt-2195-gap only; no merge, no deploy
refs: [PR 413, ci run 48287870136, parity-oracle run 48287870263]
acceptance:
  - {id: a1, kind: cmd, run: "cargo fmt --all -- --check && cargo clippy -q -p dl-agent-ops -p dl-agent-pda-sync --all-targets -- -D warnings", expect: exit 0, verify: {tool: bash}}
  - {id: a2, kind: cmd, run: "gh pr checks 413", expect: lint, parity-static, parity-live success or parity-live root-caused with evidence, verify: {tool: gh}}
---
Model: sonnet, effort medium.
Worktree: /Users/imac/Projects/working/wt/devlibrary-rt-2195-gap (PR #413).
Problem on b9984bd: (1) ci job "lint" (run 48287870136) FAILED; (2) parity-oracle "parity-live" (run 48287870263) FAILED: parity_oracle_live diff_of_two_clones..., parity_replay_live replay_card/cash/qr/reopen panic at parity_replay_live.rs:509 (diff: missing in B TmpTrn/TmpPayment/TmpTaxTable rows, extra in B dbo.Trn: sides differ on whether the bill closed). main passes both; replay_discount/note/split pass.
Do: gh run view <id> --log-failed, find root cause in git diff origin/main...HEAD, fix, commit, push same branch. known-diffs.txt lines only removed when replay green. Heavy commands (>60s): HEAVY_REMOTE=1 heavy.sh --submit --rt 2195 -- <cmd>. No merge.
Report <=10 lines (status | SHA | tests | open risks) to /Users/imac/Projects/devlibrary/.briefs/rt2195-ci-report.md.
