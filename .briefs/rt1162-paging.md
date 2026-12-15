---
goal: "RT-1162 /reservations paged via SQL select op on Folio; p50 <= SaaS floor + 350 ms"
model: sonnet
effort: medium
value: {metric: "/reservations p50 ms", estimate: 350, unit: "ms over floor"}
stack: {language: "rust+ts", scope: "dl-agent registry op + azolo-pms /reservations caller"}
acceptance:
  - {id: A1, kind: test, run: "cargo test for touched dl-agent crates", expect: "pass", verify: {tool: cargo}}
  - {id: A2, kind: test, run: "azolo-pms repo test for /reservations", expect: "pass; response shape unchanged", verify: {tool: repo-test}}
  - {id: A3, kind: review, run: "git diff main..HEAD", expect: "parameterised SQL, ORDER BY arrival+folio, OFFSET/FETCH+COUNT", verify: {tool: git}}
budget: {tokens: 600000, wall_ms: 3600000, money: {amount_minor: 0, currency: VND}}
authority: {capabilities: [read, edit, test, commit], deny: [push, deploy, prod-data-export], escalate_to: main}
refs: ["docs/plans/2026-11-25-agent-latency-budget.md:236"]
---
Worktree: /Users/imac/Projects/working/wt/devlibrary-rt-1162-page (branch imac/rt-1162-reservation-paging). Read only §12.3 of the plan doc.
Implement option 1: new select op on Folio in the dl-agent registry (filter status, arrival/departure dates, name; ORDER BY arrival date, folio no; OFFSET/FETCH + COUNT); switch azolo-pms /reservations to it instead of rptReservMasterList. Parameterised SQL only; response shape identical; no lost commands. Out of scope: deploy, push, real customer data (G3).
Verify once at the end (long commands via ~/.claude/scripts/heavy.sh). Commit on the branch.
Report to /Users/imac/Projects/working/wt/rt-1162-page-report.md; reply <=10 lines: status | SHA | tests | open risks.
