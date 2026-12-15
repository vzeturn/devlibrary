# RT-1318 S29 report (update)
Status: NEEDS_CONTEXT, nothing merged, no commits on main.
- New worktree /Users/imac/Projects/working/wt/devlibrary-rt1318-s29b (branch rt1318-s29b off origin/main 717d7d4), unchanged.
- Wake pause after busy pass: already on main (scheduler.rs wake_delay, governor back-off, #367). Nothing to port; old worktree branch (9e6d8fb) is superseded, can be deleted.
- Cloud apply profile (1 frame/pass): PgSyncIngestService is C# in PDAOrder (docs/plans/2026-11-26-rt1318-s1-report.md), not in devlibrary and not found under /Users/imac/Projects *.cs. One project per session forbids editing it from here; needs a PDAOrder session.
- Tests/gate not run (no change). Measured numbers: none.
