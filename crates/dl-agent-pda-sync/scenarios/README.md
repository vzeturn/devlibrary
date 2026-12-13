# POS WIN parity scenarios (RT-2195, pda-order ADR 0244)

Each `*.yaml` replays the SQL that POS WIN 6.091 sends for one flow, with every statement cited by method
and line of the decompile. `tests/parity_replay_live.rs` runs it on fixture clone A and runs the matching
agent verbs on clone B, then diffs the two clones with `dl-parity-oracle`. `known-diffs.txt` lists the
accepted differences per column and per row
(`table | phases | changed|missing|extra spec | classification | evidence`); any other difference fails the replay.

| Scenario | Flow | Agent verbs |
|---|---|---|
| baseline | open, post, send | order.check_open, order.item_post, order.send |
| note | line note | order.item_note |
| cash | cash tender + close | order.tender_add, order.check_close |
| discount | whole-bill discount applied, then removed | order.discount_apply, order.discount_remove |
| card | card tender + close | order.tender_add, order.check_close |
| qr | QR tender + close | order.tender_add, order.check_close |
| reopen | close then reopen | order.check_reopen |
| split | frmSplit.DoManualSplit moves line 2 to a new check | order.check_split (kind items) |

## Gate (`.github/workflows/parity-oracle.yml`)

- `parity-static` runs on every PR: `cargo test -p dl-parity-oracle` plus the static scenario checks
  (`cargo test -p dl-agent-pda-sync --test parity_replay_live scenario_`: every statement cited, one value
  per insert column).
- `parity-live` runs `scripts/live-sql-host.sh parity_replay_live parity_oracle_live` on SQL Server 2022
  when a PR changes `src/commands/`, `assets/sql/`, `scenarios/`, `testdata/sql/`, `tests/parity_*`,
  `tests/live_support/`, `scripts/live-sql-host.sh`, `crates/dl-parity-oracle/`, `crates/dl-tds/` or the
  workflow, and always on push to main. Any other PR gets a visible `::notice` that the live replay did not run.
- No silent skip: `PDA_SYNC_TEST_SQL_REQUIRED=1` makes a missing `PDA_SYNC_TEST_SQL` or fixture panic
  (`tests/live_support/orders.rs` `skip_or_fail`), and `live-sql-host.sh` exits 2 when the container does not
  come up. Without the variable (local runs) a live test still prints `skipped: ...` and passes.

## Run one scenario

One command (throwaway SQL Server in Docker, random sa password, exit status of cargo is propagated):

```
HEAVY_REMOTE=1 ~/.claude/scripts/heavy.sh --submit --rt RT-2195 -- crates/dl-agent-pda-sync/scripts/live-sql-docker.sh parity_replay_live -- replay_cash --nocapture
```

The table/column diff lands in `temp/parity-replay/<scenario>/<phase>/report.{md,json}` (a = POS WIN, b = agent).
Without the `-- replay_cash` filter all scenarios run; `parity_oracle_live` is the oracle self-test.

## Verbs with no replay

| POS WIN flow | Why not replayed | Evidence |
|---|---|---|
| Voucher tender/redeem | the agent has no voucher verb: redeem is cloud only (pda-order RT-1559 S055, `payments/{rvc}/{check}/voucher`, `G` rule + `IsSiteSyncMode`) | `src/contracts/wire/money.rs:15-26` lists the money verbs (tender_add, tender_remove, check_close, room_charge, check_reopen), none for vouchers |
| Money-card tender | N/A: the agent has only issue/topup/balance (no `moneycard.pay` tender verb in this crate); the site_sync money-card tender stays closed (pda-order RT-1558 S033b) | `src/contracts/wire/money_card.rs:17`, `:19`, `:21` (`ALL` at `:23`) |
| Closed-bill void | NOT YET REPLAYED (open, RT-2195). The verb exists (`order.check_void_closed`, `src/contracts/wire/money.rs:47`, payload in `src/contracts/wire/void_closed.rs`) and its T-SQL runs live in `tests/commands_void_closed_sql.rs`; the POS WIN side is three operator steps (ReOpenCheck, one frmCheck.cmdVoid_Click per line, HideCheck on the empty check), transcribed in pda-order `docs/superpowers/specs/2026-12-06-rt-2107-void-closed-check-spec.md` section 3 with project-mode decompile lines, not yet as a cited scenario | `src/contracts/wire/money.rs:47` |

Split bill is replayed (`split.yaml`, test `replay_split`): wire `src/contracts/wire/table_commands.rs:25`, dispatch
`src/commands/executor.rs:466`. The verb takes its expected state in the payload's `state_fingerprint` and
refuses a command `expected_hash`.

## Accepted differences (option A, 2026-12-11)

`known-diffs.txt` holds only these two, both accepted by decision of 2026-12-11:

- `tmpTrnInfo` print flags: the agent keeps the kitchen print flags (`PToCheck`, `PToOrder`, `Void`,
  `OrderQty`) that it sets at `order.send`. The replay does not run POS WIN `PrintOrder`, so side A leaves them
  NULL, and the agent's void chit and sent-line rules read them.
- `Para` `LastTrn` in `split`: the gap in the sequence number after a split is accepted.
