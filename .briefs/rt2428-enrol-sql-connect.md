---
goal: "RT-2428: pda-sync enrol/grant bootstrap connects to SQL Server on hosts where dl-agent's own SQL module already connects (Windows 7, SQL reachable at localhost:1433, TLS 1.0), so the bootstrap can enrol and grant pda_sync INSERT on dbo.DailyCashLog"
acceptance:
  - id: A1
    check: "Root cause named with file:line: why bootstrap/admin.rs (enrol path) fails with SQL_UNREACHABLE error 0 at '.' and 'localhost,1433' while the dl-agent SQL module (diag) connects at localhost:1433 with Windows login over TLS 1.0"
    verify: {tool: "report file", how: "diff of the two connect paths (dl-tds/dl-tls options: TLS min version, encryption, instance parsing of '.' and 'host,port', SSPI)"}
  - id: A2
    check: "Fix makes the enrol path use the same connection behaviour as the working module (TLS 1.0 allowed where the working path allows it; '.' and 'host,port' parsed to the same target); no weakening for hosts that support newer TLS"
    verify: {tool: "cargo test", how: "new unit tests for target parsing and TLS options in dl-agent-pda-sync (and dl-tds/dl-tls if touched); cargo test -p dl-agent-pda-sync green"}
  - id: A3
    check: "Workspace builds and existing tests stay green"
    verify: {tool: "cargo", how: "cargo build --workspace && cargo test -p dl-agent-pda-sync -p dl-tds -p dl-tls; long runs via HEAVY_REMOTE=1 heavy.sh --submit --rt 2428 -- <cmd>"}
budget: {wall: "45m", tokens: "400k", money: 0}
model: sonnet
effort: medium
authority: "Code + tests in own git worktree /Users/imac/Projects/devlibrary-wt/rt2428 on branch rt-2428-enrol-sql-connect from main; commit there. No merge, no release, no deploy, no hub agent_command. Never print secrets."
value: {metric: "pda-sync sites blocked from enrolling", estimate: 1, unit: "sites (An Lam), plus unblocks RT-2129 gate"}
stack: {language: rust, scope: "crates/dl-agent-pda-sync bootstrap + shared dl-tds/dl-tls only if the difference lives there"}
refs:
  - /Users/imac/Projects/devlibrary/crates/dl-agent-pda-sync/src/bootstrap/admin.rs:17-130,630-640
  - /Users/imac/Projects/devlibrary/crates/dl-agent-pda-sync/src/hosting/enroll_attempts.rs:290-320
  - /Users/imac/Projects/devlibrary/crates/dl-tds
  - /Users/imac/Projects/devlibrary/crates/dl-tls
  - /Users/imac/Projects/devlibrary/crates/dl-agent (the SQL module diag uses; find its connect)
  - /Users/imac/Projects/devlibrary/AGENTS.md (RT-2017 gotcha on bootstrap exists checks)
---
# Facts (from hub, 2026-12-09)
- Site host KALAM-SMILE (Windows 7), dl-agent 1.4.35, pda-sync module not enrolled.
- diag: agent SQL module reaches SMILE_BO/SMILE_FO/SMILE_POS at localhost:1433, Windows login, TLS 1.0.
- enrol dry run on '.': SQL_UNREACHABLE. attach --sql-instance localhost,1433: exit 78, first login 'windows', "[SQL_UNREACHABLE] Cannot reach SQL Server 'localhost,1433' (error 0)".
- Site-side enrol log (not available to you): C:\ProgramData\dl-agent\modules\pda-sync\logs\tools-20261209.log.

# Out of scope
Release/version bump, hub changes, any change to SMILE login handling. If root cause can't be pinned from code alone, add a diagnostic (the underlying TLS/IO error text in the SQL_UNREACHABLE detail) as the fix and say so.

# Report
Write /Users/imac/Projects/devlibrary/.briefs/rt2428-report.md: root cause, files changed, commit SHA, test commands + results. Reply <=10 lines: status | SHA | tests | open risks.
