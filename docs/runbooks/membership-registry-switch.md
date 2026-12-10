# Membership: switch a site to the registry SQL path

RT-2055 R3. Audience: the person who changes a customer's dl-agent config.

## What changes, what does not

- The membership module keeps its scheduler, its transport and its wire protocol to the Membership hub
  (heartbeat, jobs, folio observations, availability, earn). Nothing changes for the hub.
- With `sql_mode: registry` every SQL statement of the module is checked against the op registry and run by
  the dl-agent-ops executor: 79 ops (`module_ops` in `crates/dl-agent-pms/assets/ops-registry.json`, profile
  `azolo-membership`), all on SMILE_FO. A statement or a parameter that is not registered is refused before it
  reaches SQL Server (the job fails with the refusal in the module log, nothing is written).
- The module opens its own sessions from its own connection settings: the executor has a pool of one session over the
  SMILE connection string in `config.dpapi`, with the same defaults, and makes sure of the shared SA_ read layer on
  every new session as before.
- The statement texts are byte-identical (sha256 pins `dl-agent-ops/pins/membership*.tsv`, builder variants included).
  Parameter names, declared types, values and statement order are identical (test `registry_wire`:
  `recorded_wire_legacy_equals_registry`; every statement of every reader resolves: `registry_scan`; every writer
  scenario of the unit tests resolves, because the recording fake refuses unregistered statements).
- Differences to know:
  1. In registry mode each module session is one transaction on the SMILE database. Reads roll back at the end; a
     writer session commits at the end. The writer's own `BEGIN` / `COMMIT` are left to the executor, its `ROLLBACK`
     rolls the transaction back, and `SET LOCK_TIMEOUT` goes through the executor. In legacy a session was a series of
     auto-commit statements and the booking write was the only explicit transaction.
  2. A session may take up to 4 command timeouts in total (legacy: each statement had its own); a session that
     writes waits for locks as before (`LOCK_TIMEOUT -1`), scan sessions keep the 2 s lock timeout.
  3. The module has no install scripts, so there is no provisioning op and nothing is installed by this switch.
- Not changed by this switch: the shared SA_ layer is installed through the same session in both modes (it has its
  own SQL and moves in a later release).

## The setting

`modules.membership.sql_mode` in the site's dl-agent remote config:

```json
{"modules": {"membership": {"enabled": true, "sql_mode": "registry"}}}
```

Values: `legacy` (default, also when the key is absent or misspelled) or `registry`. The module reads the
section when it starts; restart it after a change.

## Order: canary on azolo-demo, one live site for 7 days, then the rest

Customers move one by one, never as a batch. Flip in the morning, never at the evening check-out peak.

### 1. Canary on azolo-demo

1. Before: note the folio-observation count of the last hour, the availability push (probe interval 5 s) and the
   heartbeat (`SmileOk`). Save one booking write and one cancel from the demo hub as the reference (folio number,
   confirm number, applock acquired).
2. Set `sql_mode: registry`, restart the module, read the module log line for the SMILE target.
3. Check: heartbeat `SmileOk: true`, folio observations and availability pushes continue at the same rate, the
   checkout scan reports the same counts for the last day.
4. Create a booking from the hub (writes on): the folio is created once, with the same number scheme, the guests,
   the extra-bed rows and the profile as the reference; a cancel and a voucher discount behave the same; a replay of
   the same job writes nothing twice.
5. Leave it 24 h. Pass when: no new error class in the module log, no `registry: ...` refusal, no deadlock that was
   not there before, the 02:00 availability full push ran.

### 2. One live site, 7 days

Pick a site with steady volume and a person who can call the hotel (not the biggest one).

1. Off-peak, same captures as the canary.
2. Day 1 to 7, each morning: folio observations and availability pushes of the day versus the 7-day average before the
   flip (within the usual spread), jobs acked versus failed (no new failure code), no `registry: ...` refusal and no
   `APPLOCK_TIMEOUT` / deadlock that was not there before, heartbeat `SmileOk` steady.
3. If one check fails: roll back (below), file the finding, do not continue.
4. After 7 clean days record the site as migrated in the tracker (RT-2055) and take the next customer.

### Rollback

Set `sql_mode` to `legacy` (or remove the key) and restart the module. It returns to the old path: same
procedures, same tables; nothing is converted, so there is nothing to undo in the database. Re-check the heartbeat and
one write.

## When a refusal shows up

A `registry: ...` error in the log names the first thing that did not fit (the text is not a registered statement, a
parameter is not declared, a parameter has another type). It means the module built something the registry does not
know yet (a new column the install added to a registered table is fine; a new statement is not). Roll back, then add
the statement to `crates/dl-agent-membership/src/sqlreg/table.rs` and regenerate the registry
(`DL_DUMP_MODULE_OPS=/tmp/m.json cargo test -p dl-agent-membership --test registry_ops`, then
`node scripts/ops-registry/merge-module-ops.mjs /tmp/m.json`).
