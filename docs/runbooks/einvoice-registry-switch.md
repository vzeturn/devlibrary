# E-Invoice: switch a site to the registry SQL path, and retire the standalone agent

RT-2055 R2 (and RT-2019 acceptance). Audience: the person who changes a customer's dl-agent config.

## What changes, what does not

- The einvoice module keeps its scheduler, its transport and its wire protocol to the einvoice cloud
  (`/api/v1/agent/*`). Nothing changes for the cloud.
- With `sql_mode: registry` every SQL statement of the module is run by the dl-agent-ops executor from the
  registered text (30 ops + 2 provisioning ops, `module_ops` in `crates/dl-agent-pms/assets/ops-registry.json`,
  profile `azolo-einvoice`). The module still opens its own sessions: the sealed `config.enc` DSN with its
  transport ladder, or the `sql.json` pool when `sql_source` is `site`. The executor only borrows them.
- The statement texts are byte-identical (sha256 pins, `dl-agent-ops/pins/einvoice*.tsv`). Parameter names,
  declared types, values and statement order are identical (test `registry_wire`:
  `recorded_wire_legacy_equals_registry`).
- One difference to know: in registry mode each statement runs in its own short transaction (`BEGIN`,
  statement, `ROLLBACK` for a read or `COMMIT` for `sp_MarkCollected` / `sp_ApplyInvoiceWriteback`) with
  `SET LOCK_TIMEOUT` equal to the call's timeout. The legacy path had no `BEGIN` and no lock timeout.
- `einvoice-enroll` (the CLI) installs the MMEI_* procedures the legacy way in both modes. Self-heal inside the
  running module (missing write-back procedure, old select procedure) uses the provisioning ops in registry
  mode; they leave an extended property `dl.einvoice.collector.fo|pos` on the database (harmless; rollback does
  not need to remove it).
- The shared SA_ layer (`dl-agent-smile-shared`) is installed through the same session as before in both modes;
  it has its own SQL and moves in a later release.

## The setting

`modules.einvoice.sql_mode` in the site's dl-agent remote config, next to `sql_source`:

```json
{"modules": {"einvoice": {"enabled": true, "sql_mode": "registry"}}}
```

Values: `legacy` (default, also when the key is absent or misspelled) or `registry`. The module reads the
section when it starts. `status` of the module shows the mode in force at `sql.sql_mode`; confirm it after
every change.

## Order: canary, one live site for 7 days, then the rest

Never flip a business day peak (the night sweep runs from 02:00 Vietnam time; the busiest billing hours are
the evening). Flip in the morning.

### 1. Canary on azolo-demo

1. Before: run the module `collect_dry_run` command for the last 2 days and `writeback_probe` on one bill; save
   both answers (bill ids, hashes, marks). Note the pushed-invoice count of the last 24 h.
2. Set `sql_mode: registry`, wait for the module to restart, check `sql.sql_mode = registry`.
3. Run `einvoice-selftest` (all SQL checks green, same as before) and the same `collect_dry_run` and
   `writeback_probe`: the answers must be identical (same bills, same hashes, same marks).
4. Create a bill in azolo-demo (FO and POS), wait one collect cycle: it is pushed once, marked once
   (`dbo.MMEI_Collected`), and a test write-back lands in the bill.
5. Leave it 24 h. Pass when: no new error class in the module log, pushed count per day in line with the
   baseline, the 02:00 sweep page ran, no transport step down that was not there before.

### 2. One live site, 7 days

Pick a site with steady volume and a person who can call the hotel (not the biggest one).

1. Off-peak, same before/after captures as in the canary.
2. Day 1 to 7, each morning: pushed invoices of the day versus the 7-day average before the flip (within the
   usual spread), no failed push in the hub that was not failing before, write-back acks present, module log
   free of `agent: ...` SQL errors that are new, `sql.sql_mode` still `registry`.
3. If one check fails: roll back (below), file the finding, do not continue.
4. After 7 clean days record the site as migrated in the tracker (RT-2019) and take the next customer. Customers
   move one by one, never as a batch.

### Rollback

Set `sql_mode` to `legacy` (or remove the key). The module restarts on the old path: same procedures, same
marker table, same pushed state; nothing is converted, so there is nothing to undo in the database. Check
`sql.sql_mode = legacy`, run the dry run once and compare it with the capture from before the flip.

## Removing the old standalone E-Invoice agent (RT-2019)

Only for a site that has finished the 7 clean days in registry mode (or has run the dl-agent einvoice module
in legacy mode with the same evidence, if the owner decides to retire the old agent first).

1. Check the einvoice cloud shows pushes from the dl-agent device id and from no other agent in the last 7 days.
2. Stop the old agent's Windows service (as listed by `sc query` or the installer's uninstall entry) and set
   it to disabled. Never leave both agents collecting: they would race for the same pending bills.
3. Watch one collect cycle and the 02:00 sweep: the dl-agent module pushes, nothing is missed.
4. After 7 more days uninstall the old agent with its own uninstaller. Keep `config.enc` in the shared config
   directory (the module uses the same sealed file); keep the old installer for 30 days.
5. Record in the tracker: site, date flipped, date old agent stopped, date uninstalled. RT-2019 is accepted when
   the last live site is recorded.
6. Rollback of the removal (within the 30 days): reinstall the old agent, stop the dl-agent einvoice module
   (`enabled: false`), never run both.

## Evidence the engineers keep

- `cargo test -p dl-agent-einvoice --test registry_wire` (wire diff), `--test registry_ops` (registry equals
  code, texts pinned), `cargo test -p dl-agent-ops --test sql_pins` (pins).
- With a SQL Server: `MMEI_SQL_MODE=registry` makes the gated live test `legacy_live` run its drift check through
  the executor.
