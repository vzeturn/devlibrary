# PDA Order (pda-sync): switch a site's read verbs to the registry SQL path

RT-2017 R5. Audience: the person who changes a customer's dl-agent config. Same pattern as
`einvoice-registry-switch.md` (R2), `membership-registry-switch.md` (R3) and
`hotellink-registry-switch.md` (R4).

## What changes, what does not

- Only the READ-ONLY verbs move: `pos.revenue_summary`, `pos.bills` (bills and their tenders), the PO number
  read, `fo.hotel_date`, `fo.inhouse_search`, `fo.ar_search`, `fo.guest_picture` and the meal package and
  meal group reads (`fo.meal_*`). 18 ops, `module_ops` of `crates/dl-agent-pms/assets/ops-registry.json`,
  profile `azolo-pda-order` (`pos.*` on SMILE_POS, `fo.*` on SMILE_FO with the RVC's `InterfaceDB` filled in
  as `[name]`, `bo.ar.search.accounts` on the A/R database of `GlobPara.ARDatabase`).
- Everything else runs as before in both modes: the order/money/txn/stock/master WRITE verbs (R6), capture,
  bootstrap and self-repair, staff, the legacy export. Nothing changes for the PDA Order cloud: same verbs,
  same answers, same heartbeat `commands`.
- The statement texts are byte-identical (sha256 pins, `crates/dl-agent-ops/pins/pda-sync*.tsv`). Parameter
  names, declared types, values and statement order are identical (test `registry_wire`:
  `recorded_wire_legacy_equals_registry`). A text or parameter the registry does not know is refused before
  it reaches SQL Server (`registry: not a registered statement`).
- Differences to know: in registry mode each statement runs in its own read transaction (`BEGIN`, statement,
  `ROLLBACK`) on sessions of the same `pda_sync` login (the module's own connection settings). The module has
  ONE registry executor shared by the command store and the in-house search: one pool per SMILE family
  (POS, FO, BO), at most 4 sessions each, so up to 12 sessions on top of the legacy store pool (one per
  command worker). Locks are waited for as in legacy (`SET LOCK_TIMEOUT -1`: until the 15 s statement
  timeout); no row or byte cap applies (the module reads the driver's results untouched). The transaction
  may take the statement timeout plus 15 s, so waiting for a session or opening one does not eat into the
  statement's own time. A server error keeps every message of the batch (a permission error that is not
  the last message is still recognised). The legacy path sent the statements with no transaction on the
  pooled store connection. A Front Office database name is
  accepted only as a bracketed `[A-Za-z0-9_]+` name (the module already refused anything else).

## The setting

`modules.pda-sync.sql_mode` in the site's dl-agent remote config (bound as `Agent:sql_mode`):

```json
{"modules": {"pda-sync": {"enabled": true, "sql_mode": "registry"}}}
```

Values: `legacy` (default, also when the key is absent) or `registry`. Unlike einvoice, a misspelled value
is a settings error: the module does not start and its status names `sql_mode`. Check the module status after
every change. The module reads the section when it starts.

## Order: canary, one live site for 7 days, then the rest

Flip in the morning, never during a meal peak.

### 1. Canary on azolo-demo

1. Before: from the PDA Order cloud (or `/platform/mcp`), read for one RVC: revenue summary of the last 7 days,
   the bill list of today, `fo.hotel_date`, one in-house search by room and one by name, one A/R account search,
   one guest picture, the meal packages of one room and the meal groups of today. Save the answers.
2. Set `sql_mode: registry`, wait for the module restart, confirm it runs (status green, heartbeat fresh).
3. Repeat the same reads: answers must be identical (same rows, same totals, same refusal reasons).
4. Take an order end to end on the demo (open, post, pay, close): the write verbs are untouched and must
   behave as before.
5. Leave it 24 h. Pass when: no new error class in the module log (`registry:` refusals in particular), no new
   `last_error` on the read verbs in `sync.commands`, the POS vs FO date guard still answers.

### 2. One live site, 7 days

Pick a site with an FO interface and steady volume (not the biggest one).

1. Off-peak, same before/after captures as in the canary.
2. Day 1 to 7, each morning: no new failed read command (`sync_commands` on `/platform/mcp`), revenue summary
   of the previous day equal to the POS WIN figure, in-house search and A/R lookup answer at the till, module
   log free of new `registry:` or SQL errors.
3. If one check fails: roll back (below), file the finding, do not continue.
4. After 7 clean days record the site as migrated in the tracker (RT-2017) and take the next site. Sites move
   one by one, never as a batch.

### Rollback

Set `sql_mode` to `legacy` (or remove the key). The module restarts on the old path; reads write nothing, so
there is nothing to undo in any database. Repeat one capture read and compare with the one before the flip.

## Evidence the engineers keep

- `cargo test -p dl-agent-pda-sync --test registry_wire` (wire diff, legacy vs registry, on a scripted TDS
  server), `--test registry_ops` (registry equals code, names follow the closed lists, reads only),
  `cargo test -p dl-agent-pms --test ops_registry_drift` and `cargo test -p dl-agent-ops` (registry parses,
  module ops never reach a hello or `registry_hash`).
- Refresh the registry after a statement change on purpose:
  `DL_DUMP_MODULE_OPS=/tmp/pda-sync-ops.json cargo test -p dl-agent-pda-sync --test registry_ops`, then
  `node scripts/ops-registry/merge-module-ops.mjs /tmp/pda-sync-ops.json azolo-pda-order`.
- Not yet run against a real SQL Server in registry mode: the wire test uses a scripted server that answers no
  rows, so the texts behind a row (Front Office, A/R, picture) are compared one by one.
