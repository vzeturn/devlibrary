# Hotel Link: switch a site to the registry SQL path

RT-2055 R4. Audience: the person who changes a customer's dl-agent config.

## What changes, what does not

- Hotel Link is a front-office module of dl-agent (`modules.hotellink`, owner decision of 04/12, which cancelled
  the RT-2021 split). The module keeps its job loop, its long poll to the HL hub, its `queue.jsonl`, its local
  config UI and its `config.json` (`%ProgramData%\SMILE-HL-Agent\config.json`): a hotel that runs dl-agent 1.3.105
  (modules sys, sql, hotellink) updates in place with nothing to change (test
  `recorded_1_3_105_install_loads_unchanged`).
- With `sql_mode: registry` every SQL statement of the module is checked against the op registry and run by the
  dl-agent-ops executor: 43 ops (`module_ops` in `crates/dl-agent-pms/assets/ops-registry.json`, profile
  `azolo-hotellink`), all on SMILE_FO, named by SMILE domain (`fo.reservation.*`, `fo.room.*`,
  `fo.availability.*`, `fo.rate.*`, `fo.profile.*`, `fo.hotel.*`; never `hotellink`). A statement or a parameter
  that is not registered is refused before it reaches SQL Server (the job fails with the refusal in the module log,
  nothing is written).
- The executor borrows its sessions from the module's own pool (the same login, the same transport ladder, the same
  `config.json`), so a site that needed the unencrypted rung keeps it.
- The statement texts are byte-identical (sha256 pins `dl-agent-ops/pins/hotellink*.tsv`; of the 45 pinned
  literals of the crate only the two pieces of the folio `UPDATE` became one literal, the same text). Parameter
  names, declared types, values and statement order are identical (test `registry_wire`:
  `recorded_wire_legacy_equals_registry`; every statement the module sends resolves to its own registration:
  `every_statement_resolves_to_its_own_registration`).
- Differences to know:
  1. In registry mode each repository call (one booking lookup, one folio write, one cancel, one mapping change)
     is one transaction on SMILE_FO. The calls that were one explicit transaction in legacy (insert a folio with its
     rates and its guest, cancel folios, replace the rates, the mapping writes) roll back as a whole on an error, as
     before; a call of auto-committed statements (create `RoomTypeMapped` then seed it) keeps what it did before an
     error, as before, because the transaction commits when the call ends.
  2. A call waits for locks as before (`LOCK_TIMEOUT -1` inside the transaction) and may take up to 5 minutes in total.
  3. The module has no install scripts of its own apart from the `RoomTypeMapped` table it creates when missing
     (`fo.room.apply.mappingTable`), so there is no provisioning op.

## The setting

`modules.hotellink.sql_mode` in the site's dl-agent remote config:

```json
{"modules": {"hotellink": {"enabled": true, "sql_mode": "registry"}}}
```

Values: `legacy` (default, also when the key is absent, misspelled or not a string) or `registry`. The module reads
the section when it starts; restart it after a change. The self test (`dl-agent selftest`) builds its repository in the
configured mode.

## Order: canary on azolo-demo, one live site for 7 days, then the rest

Customers move one by one, never as a batch. Flip in the morning, never at the evening booking peak.

### 1. Canary on azolo-demo

1. Before: note the jobs acked in the last hour, the availability push and the module state (`hotellink` in `dl-agent
   status`). Save one booking, one modification and one cancel from the demo hub as the reference (folio number,
   confirm number, `FolioLog` rows).
2. Set `sql_mode: registry`, restart the module, read the module log line for the SQL target.
3. Check: the module is `running` (not degraded), jobs are acked at the same rate, the availability push continues,
   `SELECT 1` and the hotel date answer in the self test.
4. Create a booking from the hub: one folio with the same number scheme, its nightly rates and its additional name; a
   modification changes only the diffed columns and stamps `LastChangeClerkID` `HLA`; a cancel sets the cancel number
   and the clerk `HLC`; a replay of the same job writes nothing twice (the queue's re-ack).
5. Leave it 24 h. Pass when: no new error class in the module log, no `registry: ...` refusal, no deadlock that was not
   there before.

### 2. One live site, 7 days

Pick a site with steady volume and a person who can call the hotel (not the biggest one).

1. Off-peak, same captures as the canary.
2. Day 1 to 7, each morning: jobs acked versus failed (no new failure code), mapping and availability pushes of the day
   versus the 7-day average before the flip, no `registry: ...` refusal, no `PmsDown` that was not there before.
3. If one check fails: roll back (below), file the finding, do not continue.
4. After 7 clean days record the site as migrated in the tracker (RT-2055) and take the next customer.

### Rollback

Set `sql_mode` to `legacy` (or remove the key) and restart the module. It returns to the old path: same statements,
same tables; nothing is converted, so there is nothing to undo in the database. The queue is untouched by the switch.
Re-check the module state and one write.

## When a refusal shows up

A `registry: ...` error in the log names the first thing that did not fit (the text is not a registered statement, a
parameter is not declared, a parameter has another type). It means the module built something the registry does not
know yet (a new statement is not fine; a new column of a registered table written by the diff is, once it is in
`ALLOWED_UPDATE_COLS`). Roll back, then add the statement to `crates/dl-agent-hotellink/src/sqlreg/table.rs` and
regenerate the registry (`DL_DUMP_MODULE_OPS=/tmp/h.json cargo test -p dl-agent-hotellink --test registry_ops`, then
`node scripts/ops-registry/merge-module-ops.mjs /tmp/h.json`).
