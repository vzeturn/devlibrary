# RT-3106 release report

Status: PARTIAL. 1.4.58 is on canary. The soak is pending, so it is not promoted yet.

- origin/main 84da84a contains PR #468 (676a773). All 10 bo.is.* ops are registered in crates/dl-agent-ops/src/ops.rs and defined in ops-registry.json, ops-manifest.json and ops-rename-map.csv. I did not read the handler bodies. The ops are registry-driven, so I took the registry/manifest entries to be the handlers.
- Tests: `cargo test -p dl-agent-ops -p dl-agent-pms` via heavy.sh. Every suite passed (133, 34, 16, ... 0 failed).
- Canary: `REL_TARGETS="windows-x86_64 windows7-x86_64 linux-x86_64" scripts/release/canary.sh 1.4.58`. Latest hub versions were canary 1.4.57 and stable 1.4.56. The build ran at 84da84a, was signed for canary and stable, uploaded to R2, and the hub answered HTTP 200.
- Gate (pass:false): min_agents 0/1 on 1.4.58 and soak 0/1 for 2h. The other checks are ok.
- Worktree with dist/ (needed for promote): /Users/imac/Projects/working/wt/devlibrary-rt3106-release
- Canary log: /private/tmp/claude-501/-Users-imac-Projects-devlibrary/1abadba9-6ddc-443a-b628-eb39e88cbd9f/scratchpad/canary.log

## Next commands, after a canary agent (dl-bench) runs 1.4.58 for 2h
cd /Users/imac/Projects/working/wt/devlibrary-rt3106-release
export PATH=$HOME/.cargo/bin:$PATH
scripts/release/rel.sh gate 1.4.58
scripts/release/rel.sh promote 1.4.58
Then check that the hub shows 1.4.58 on stable. Wait for the demo site agent to report 1.4.58. Then check that azolo-bo demo routes tax/vat-rates, tax/cit-params, interface/settings and interface/account-maps answer 200.

## Not done
Promote, the demo agent upgrade and the demo route checks. They are blocked on the 2h soak and on a canary agent that has picked up the version.
