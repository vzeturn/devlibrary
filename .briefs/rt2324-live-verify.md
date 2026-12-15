---
goal: Read-only live verification of RT-2324 on Wyndham, Victory SG, Victory VT (dl-agent FO collector, VAT band fix, running 1.4.37).
acceptance:
  - {id: a1, run: "recent_errors per tenant (hub/ops tool) since the 1.4.37 install", expect: "0 lines 'VAT ratio ... not in legal band'", verify: {tool: hub-read}}
  - {id: a2, run: "FO:32700 (Victory SG) bill status", expect: "invoiced exactly once, no folio_net_not_positive after 1.4.37 process start; folio NET -35000, VAT 2625/22375 matches", verify: {tool: hub-read}}
  - {id: a3, run: "count of skipped bills (credit_item) on Wyndham and FO:38832 on Victory SG", expect: "0, or list remaining with reason", verify: {tool: hub-read}}
  - {id: a4, run: "duplicate invoices for bills touched since install", expect: 0, verify: {tool: hub-read}}
budget: {tokens: 120000, wall: 1500s, money: 0}
authority: {capabilities: ["read-only prod reads, masked, logged", "rt MCP get_request RT-2324 (tasks, comments) for earlier verify notes e.g. rt-2324-verify-1436.md", "azolo-checkin MCP read tools"], deny: ["writes", "deploy", "export or print customer data/PII (guest names, tax ids)"], escalate_to: main}
refs: [RT-2324, RT-2531, PR #409 merged fa0afa21]
---
Model: sonnet, effort medium. Find how the earlier canary verify (1.4.36, 'rt-2324-verify-1436.md') queried the hub and repeat it. Report <=10 lines: status | per-criterion 'where checked -> what seen' (counts and bill ids only, no PII) | open risks.
