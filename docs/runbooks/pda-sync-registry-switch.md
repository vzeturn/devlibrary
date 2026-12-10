# PDA Order (pda-sync): switch a site's verbs to the registry SQL path

RT-2017 R5. Audience: the person who changes a customer's dl-agent config. Same pattern as
`einvoice-registry-switch.md` (R2), `membership-registry-switch.md` (R3) and
`hotellink-registry-switch.md` (R4).

## What changes, what does not

- Only the READ-ONLY verbs move to the executor's sessions: `pos.revenue_summary`, `pos.bills` (bills and their tenders), the PO number
  read, `fo.hotel_date`, `fo.inhouse_search`, `fo.ar_search`, `fo.guest_picture` and the meal package and
  meal group reads (`fo.meal_*`). 18 ops, `module_ops` of `crates/dl-agent-pms/assets/ops-registry.json`,
  profile `azolo-pda-order` (`pos.*` on SMILE_POS, `fo.*` on SMILE_FO with the RVC's `InterfaceDB` filled in
  as `[name]`, `bo.ar.search.accounts` on the A/R database of `GlobPara.ARDatabase`).
- The WRITE verbs follow the same setting (R6a money, R6b txn, R6c every other command verb; sections
  below). Capture, bootstrap and self-repair, the staff sync and the legacy export run as before in both
  modes. Nothing changes for the PDA Order cloud: same verbs, same answers, same heartbeat `commands`.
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

## Money verbs in registry mode (RT-2017 R6a)

The same setting also covers 13 money verbs: `order.tender_add`, `order.tender_remove`, `order.room_charge`,
`order.check_close` (the PostToSmile folio post is inside its batch), `order.check_reopen`, `order.foc_settle`,
`order.discount_apply`, `order.discount_remove`, `order.tip_add`, `order.rounding_set`, `moneycard.issue`,
`moneycard.topup`, `moneycard.balance` (18 more ops in `module_ops`, 12 of them `kind: write`).

- They do NOT move to the executor's own sessions. A money verb is one transaction on the store connection
  (`SET TRANSACTION ISOLATION LEVEL READ COMMITTED; BEGIN TRANSACTION;`), with its `dbo.Pda_SyncCommandLog` row in
  the same transaction, and its batch reaches the Front Office by three-part name inside it. The executor's
  `tx` would open another session per database family with another `BEGIN` and a 10 s lock timeout, so in
  registry mode the verb keeps that connection, transaction, isolation, lock waits, command log, exactly-once
  replay and busy re-run (deadlock 1205 / lock time-out 1222, at most 3 runs, the log row read first) byte for
  byte. What registry mode adds: every statement of the verb is admitted by the registry before it is sent
  (the registered text, sha256-pinned, and the parameters the module's own builder declares). A statement the
  registry does not know fails the verb with `registry: not a registered statement`; nothing of it is sent
  and the store rolls the whole transaction back (no log row, no COMMIT), like any other error. A refusal is
  not a busy error, so it is never re-run.
- The transaction control and the command log row are the store's frame, the same in both modes, and are not
  admitted statements.
- Evidence: `cargo test -p dl-agent-pda-sync --test registry_money_wire` (each verb through the executor in
  both modes on a scripted TDS server: same statements, same outcome, same request count at the server; a
  failure after the batch was sent reaches the server as BEGIN, log read, batch, ROLLBACK) and the
  `sqlreg` unit tests (`every_money_statement_resolves`, `a_refused_statement_mid_transaction_sends_nothing_and_rolls_back`).
- RT-2017 R6b adds 14 verbs the same way (49 more ops, 22 `kind: write`): `txn.snapshot`, `txn.shift_open`,
  `txn.shift_close`, `txn.cash_in`, `txn.cash_out`, `txn.counters`, `txn.room_charge`, `txn.room_charge_void`,
  `txn.fo_post_batch`, `txn.ar_post_invoice`, `txn.ar_unapply`, `txn.ar_folio_transfer` and the reads
  `pos.stock_balance`, `pos.order_residue`. Same connection, transaction, isolation, savepoint
  (`SAVE TRANSACTION pda_txn_snapshot`, now an admitted statement), verb log row (`Pda_TxnApplied`,
  `Pda_FoPostLog`, `Pda_ArPostLog`, `Pda_ArCorrectionLog`) and busy re-run as legacy. The statements the
  module composes from a live table or a list are registered as templates with typed holes
  (`dl_agent_ops::stmt::Hole`): table and key columns are a choice of the allow-listed names, the column,
  value and `SET` lists are `items` of the builder's own forms over bracketed columns and `@p<n>` parameters,
  an `IN` list is a `param_list`, and a database name next to other holes is a `db` hole (one bracketed
  `[A-Za-z0-9_]+` name). The `@p<n>` parameters and the uniqueidentifier `CommandId` of a verb log row are
  accepted undeclared (`open_params`); every declared parameter is still checked.
- Evidence for R6b: `cargo test -p dl-agent-pda-sync --test registry_txn_wire` and the `sqlreg::tests_r6b`
  unit tests (every statement built by the module's builders resolves; tables outside the allow-list, an
  edited list, a linked-server database name and a literal in an `IN` list are refused).
- Every other write verb and `sync.verify` follow in R6c (own section below).
- Canary for the money verbs: on azolo-demo only, after the read canary passed. Take an order end to end in
  registry mode (open, post, tender, discount, close, reopen, close again, money card issue/top-up/balance),
  then check: every command `applied`, no `registry:` in any `last_error`, the bill and the folio post
  equal to the same flow in legacy mode. Never on a live site before the money SQL tests ran against a SQL
  Server in registry mode (not done in R6a: no fixture was reachable).

## The other write verbs and sync.verify in registry mode (RT-2017 R6c)

The same setting covers the last 28 command verbs (73 more ops in `module_ops`, 37 of them `kind: write`).
After this, every command verb the agent runs is either one of the R5 reads or admitted by the registry;
`legacy.export` is the one exception (below).

- Orders: `order.check_open`, `order.item_post`, `order.send`, `order.item_void`, `order.covers`,
  `order.combo.post`, `order.item_note`, `order.item_qty`.
- Tables: `order.table_change`, `order.table_transfer`, `order.check_merge`, `order.items_move`,
  `order.check_split`, `order.check_cancel_empty`, `order.po_number`.
- Other: `kds.line_state`, `reservation.save`, `reservation.cancel`, `master.upsert` (every entity,
  cashier included), `pos.meal_check_post`, `pos.tip_group_sync`.
- Stock: `txn.stock_deplete`, `txn.stock_restore`, `txn.stock_count`, `txn.stock_receipt`,
  `txn.stock_issue`.
- `sync.verify`, `sync.resnapshot`: covered, but they send no statement to the store (verify reads the
  cloud manifest and the shadow, resnapshot marks capture), so both modes are the same by construction
  (test `the_verbs_without_store_sql_send_nothing_in_either_mode`).
- Same rules as R6a: the verb keeps its legacy connection, transaction, isolation, command log row and busy
  re-run; registry mode only admits each statement before it is sent, and an unknown one fails the verb and
  rolls it back. A stock verb whose stores sit in two SMILE_BO databases may name either of the databases the
  module resolved and checked, no other.
- `legacy.export` stays legacy: it opens its own read-only connection and its table and column names come
  from the export catalog, outside any command transaction.
- Evidence: `cargo test -p dl-agent-pda-sync --test registry_write_wire` (legacy and registry send the same
  statements and parameters for the R6c verbs; a verb that fails after its writes rolls them back in both
  modes) and the `sqlreg::tests_r6c` unit tests (one resolve test per group, every master entity, and the
  inventory test that fails when a new command verb is not covered).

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

Set `sql_mode` to `legacy` (or remove the key). The module restarts on the old path. Reads write nothing and
write verbs send the same statements in the same transaction in both modes, so there is nothing to undo. Repeat one capture read and compare with the one before the flip.

## Evidence the engineers keep

- `cargo test -p dl-agent-pda-sync --test registry_wire` (wire diff, legacy vs registry, on a scripted TDS
  server), `--test registry_ops` (registry equals code, names follow the closed lists),
  `cargo test -p dl-agent-pms --test ops_registry_drift` and `cargo test -p dl-agent-ops` (registry parses,
  module ops never reach a hello or `registry_hash`).
- Refresh the registry after a statement change on purpose:
  `DL_DUMP_MODULE_OPS=/tmp/pda-sync-ops.json cargo test -p dl-agent-pda-sync --test registry_ops`, then
  `node scripts/ops-registry/merge-module-ops.mjs /tmp/pda-sync-ops.json azolo-pda-order`.
- Not yet run against a real SQL Server in registry mode: the wire test uses a scripted server that answers no
  rows, so the texts behind a row (Front Office, A/R, picture) are compared one by one.
