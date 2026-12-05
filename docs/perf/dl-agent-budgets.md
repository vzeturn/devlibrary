# dl-agent speed standard and budgets (RT-2078)

Rule: profile, fix only what the profile ranks, and keep the output equal to the old output
(an equivalence test per fix). The budgets live in `dl-agent-budgets.json`; a budget only goes
down (`scripts/perf/check.mjs --ratchet` lowers, never raises). dl-agent is already Rust and std
only, so there is no port: the work is inside the loop.

## Run it

```sh
~/.claude/scripts/heavy.sh scripts/perf/run.sh          # in-process loop timings, 3 runs, lowest counts
~/.claude/scripts/heavy.sh scripts/perf/run.sh --e2e    # plus the release binary against a local fake hub
PERF_GATE=1 scripts/release/canary.sh <version>         # refuses a build over budget before publishing
node --test scripts/perf/check.test.mjs
```

Local only: the in-process cases use a fake hub, the e2e case `scripts/perf/fake-hub.mjs` on 127.0.0.1.
No SQL Server, no customer machine. Numbers below: Intel iMac (20 threads), macOS, release profile, 05/12/2026.

## Baseline, before and after

| Metric | Before | After | Budget | Where |
|---|---|---|---|---|
| Command ack delay (module command, simulated clock, 60 s heartbeat) | 60 s | 1 s | 1 s | `command_ack_delay` |
| Command ack, real binary, 5 s heartbeat, median / worst of 6 | 9461 / 9606 ms | 2794 / 4901 ms | 4500 / 6500 ms | e2e |
| Heartbeat step CPU (in process) | 20.0 ms | 0.39 ms | 1.5 ms | `heartbeat_cpu` |
| Idle loop step | 334.8 us | 6.2 us | 25 us | `idle_step` |
| Idle CPU per minute (in process) | 20.1 ms | 0.37 ms | 1.5 ms | `idle_cpu_per_minute` |
| Idle CPU per minute (real process, ps 10 ms resolution) | 40 ms | 20-30 ms | 60 ms | e2e |
| Cold start, process to first heartbeat (local hub) | 46.5 ms | 27.8 ms | 100 ms | e2e |
| Cold start in process (new + boot + first step) | 100 ms | 61 ms | 150 ms | `cold_start_to_first_heartbeat` |
| Peak RSS after 60 s idle | 3.2 MiB | 2.8 MiB | 8 MiB | e2e |
| Release binary (macOS x86_64) | 17 MB | 16.5 MiB | 19 MiB | e2e |
| Release build, clean, 20 threads, fat LTO | about 3 min | about 3 min (incremental 2 m 52 s) | not gated | measured once |
| Heartbeat parts: body / survey / signature / hub call | 30 / 6 / 164 / 165 us | 16 / 5 / 100 / 100 us | see json | `part_*` |

Heartbeats seen: 19 in 90 s at the 5 s test interval (production default 60 s, hub-controlled).

## Hot spots, ranked by measured cost

1. Command result held until the next heartbeat: a module command finished in milliseconds but was
   uploaded by `heartbeat()` only, up to `heartbeat_seconds` (60 s) later. Fixed: the 1 s loop
   uploads finished results at once (`flush_ready_results`, a failed upload waits 30 s).
   Equivalence: same `/v1/commands/<id>/result` body, sent once (`agent_perf_tests.rs`).
2. Liveness beat `heartbeat.json` written with `fsync` (21.4 ms on macOS) once a minute and again
   after every successful heartbeat: 20 ms of the 20 ms heartbeat step and 335 us of the idle step
   (amortised). Fixed: `store::write_json_volatile` (atomic rename, no fsync); same bytes
   (`the_liveness_beat_has_the_same_bytes_with_or_without_fsync`).
3. Pickup of a hub command is bounded by the heartbeat interval (average half of it): the agent
   polls. Event-driven pickup needs a hub long-poll or a push channel; not done here (hub side).
4. Cold start 58-100 ms in process: fsync-ed state files at boot (update state, config). Once per
   start; left alone.
5. Ed25519 signature 100-160 us per call (`Point::add` rebuilds the curve constant `d` on every
   addition, 512 additions per signature): about 1 ms per minute; left alone, below any budget.
6. Heartbeat body, survey hash, signature, JSON: under 0.2 ms each. Not worth work.
7. Sys module polls its command queue every 500 ms: worst 0.5 s on a sys command; negligible CPU.
8-10. Module ticks (pda-sync, einvoice collect, arrival): NOT measured. They need an SQL Server
   fixture; the code reuses pooled or cached sessions (`SqlPools`, the Smile client slot), and the
   per-run connects found are diagnostic tools (`sweep`, `install`). Baseline for these is still open:
   run them against the demo SQL and add `PERF` lines through the same harness.

## Standard for new work

- A change on the agent loop, heartbeat, command path, a module tick or an SQL read ships a `PERF`
  case or a budget line in `dl-agent-budgets.json`, plus an equivalence test (recorded input, same
  output).
- A budget that the measurement beats by more than 2.5x is lowered with `--ratchet`; raising one
  needs the owner.
- Timing cases are `#[ignore]` in `crates/dl-agent/src/agent_perf_tests.rs`; the equivalence cases
  run in the normal `cargo test`.
