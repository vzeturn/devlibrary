# RT-3075 slice1 report
status: DONE_WITH_CONCERNS | SHA 7474fd9 on branch rt3075-slice1 (worktree /Users/imac/.claude/worktrees/rt3075-slice1), NOT pushed (hook blocked push; main must push, open and merge PR)
changes: dl-agent HubClient::manifest_kind (?kind=); launcher core config.rs (launcher.json flags, all off by default), keys.rs (DL_AGENT_RELEASE_KEYS spec), launcher-bin hub.rs (HttpHub over signed HubClient) + build.rs release-key guard + main wiring (Maintenance only when a flag is on); removed selfupdate::apply stub; ADR 0016 updated.
tests: cargo test -p dl-agent-launcher -p dl-agent-launcher-bin green (heavy.sh), dl-agent manifest_kind test green, clippy clean for touched code (one pre-existing dl-agent tds_tests warning), cargo check windows-x86_64-gnu (dl-agent, launcher-bin) ok.
not run: windows7-x86_64 build (target not installed here), pda-sync-gate (untouched crates), root full suite.
open risks: Windows live rollback test, canary wiring (out of scope); launcher-bin now depends on dl-agent (bigger exe).
