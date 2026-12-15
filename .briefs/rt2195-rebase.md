---
goal: PR #413 (imac/rt-2195-gap) mergeable and CI runs on head: resolve conflicts with origin/main
value: {metric: blocked PR, estimate: 1, unit: PR}
stack: {language: rust, scope: worktree devlibrary-rt-2195-gap, files in conflict only}
budget: {wall: 40m, tokens: 200k}
authority: merge origin/main into branch (no rebase/force), resolve conflicts, commit, push to imac/rt-2195-gap; no PR merge
acceptance:
  - {id: a1, kind: cmd, run: "gh pr view 413 --repo vzeturn/devlibrary --json mergeable", expect: MERGEABLE, verify: {tool: gh}}
  - {id: a2, kind: cmd, run: "cargo fmt --all -- --check && cargo clippy -q -p dl-agent-pda-sync --all-targets -- -D warnings", expect: exit 0, verify: {tool: bash}}
  - {id: a3, kind: cmd, run: "gh run list --repo vzeturn/devlibrary --branch imac/rt-2195-gap --limit 3", expect: new runs for pushed SHA started, verify: {tool: gh}}
---
Worktree /Users/imac/Projects/working/wt/devlibrary-rt-2195-gap (HEAD 5dc1797, behind origin/main by 2). git fetch, git merge origin/main, keep both sides' intent (known-diffs.txt, ops-registry.json, tests). Do not drop our known-diffs lines. Report <=10 lines (status | SHA | tests | open risks) to /Users/imac/Projects/devlibrary/.briefs/rt2195-rebase-report.md.
