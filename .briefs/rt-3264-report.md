# RT-3264 report
Branch imac/rt-3264, commit a133b97, worktree /Users/imac/Projects/working/wt/devlibrary-3264.
Registered read op bo.purRpt.poLineFacts as bo.po.list.lineFacts: manifest, registry, azolo-pur profile, alias, rename map, proc allowlist, count 742 to 743, CHANGELOG.
Tests: cargo test -p dl-agent-ops -p dl-agent-pms green. Two module_lifecycle tests flaked under load, green alone.
Concern: the registry name is my choice; full workspace suite not run.
