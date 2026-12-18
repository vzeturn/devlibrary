# RT-3936 design: hub-held agent/launcher config, self-applying agent, remote commands

Repo main @ a7d92124 (2026-12-19). Read-only investigation; nothing deployed, no hub writes, no host touched.
Paths are repo-relative. "L" = line.

## 1. Facts (file:line)

### Launcher (2.0.0 binary on every migrated host; it cannot change except by launcher self-update)
- `crates/dl-agent-launcher/src/config.rs:1,23-32,39-43`: no `launcher.json` = `LauncherConfig::default()` = channel stable, payload_updates / launcher_updates / content_updates all false. A file that does not parse is an Error (L37-64); `crates/dl-agent-launcher-bin/src/main.rs:93-96` turns that error into the same all-off default and logs "updates stay off".
- `crates/dl-agent-launcher/src/config.rs:47-62`: the loader reads only `channel` and the three flags; other keys are ignored. Extra keys (e.g. a hub config version) are safe in the file.
- `crates/dl-agent-launcher-bin/src/main.rs:93-96,128-130`: launcher.json is read once at supervise() start. With all three flags false the launcher returns at once (`run(&mut confirm_only)`): it never builds the hub client, so it never polls for payload, launcher or content updates.
- `main.rs:131-161`: with any flag on, `Maintenance` polls; `launcher_updates` and `payload_updates` are separate switches (L144-145).
- `crates/dl-agent-launcher-bin/src/adapters.rs:61-66`: the launcher sets `DL_LAUNCHER_PAYLOAD_UPDATES=1` for the payload only when `payload_updates` is true; otherwise it removes it.
- `crates/dl-agent-launcher/src/update.rs:84`: a launcher-exe artifact (carries `DL-LAUNCHER-EXE-MARK/1`) is refused as a payload.
- Launcher self-update is the only way to change the launcher binary; it needs `launcher_updates:true` in the file, which no generated file sets (`launcher_env.rs:64-71`) and ADR 0016 (`docs/decisions/0016-agent-v2-install-once.md:140-168`) gates on a live Windows rollback test.

### Payload (dl-agent)
- `crates/dl-agent/src/launcher_env.rs:52-59`: `launcher_updates_payload()` is true only when the env var is `1`. With launcher.json missing or `payload_updates=false` it is false.
- `crates/dl-agent/src/agent_update.rs:52-56`: the payload's own (1.x style) updater `try_update` is OFF only when that env var is `1`. So on the 6 stuck hosts the payload's own updater is ON.
- `agent_update.rs:97-108`: that updater downloads a release and, under a launcher (`DL_LAUNCHER_EXE` set), rejects a launcher-exe artifact (`record_failure`, keeps the current payload). A `--migration` build (AGENTS.md RT-3075) that is the newest release on the canary line is therefore refused by launcher hosts and recorded as a failed version.
- `launcher_env.rs:78-99` `enable_store_updates`: writes `{"channel":..,"payload_updates":true}` only when launcher.json does not exist (temp file + hard link; never replaces). Called at boot (`agent.rs:269`) and from `restart_service` (`agent.rs:644-658`).
- `launcher_env.rs:106-139` `sync_channel`: rewrites only the `channel` key of an existing file (`agent.rs:589-599`, after each heartbeat answer). It never changes `payload_updates`.
- `launcher_env.rs:148` `restart_launcher_service` + `agent.rs:660-671`: starts the launcher's `relaunch` helper detached, stops the service, the helper restarts it; the launcher then re-reads launcher.json.
- `crates/dl-agent/src/command.rs:8-18` BUILT_IN: `restart, restart_service, restart_module, update_now, retry_update, set_log_level, collect_diagnostics, reload_config, revoke`. Anything else is routed to a module (`agent.rs:683-686`). No command writes launcher.json or sets a flag.
- `agent.rs:693-700`: `restart_service` answers, flushes the result, then stops the service. `agent.rs:721-730`: `update_now` (skips window and `auto:false`, not the failure cap) and `retry_update{version}`.
- `launcher_env.rs:186-197` + `agent.rs:526-540`: the heartbeat already carries `launcher_version`, `payload_version` (from env) and `config_version`.
- `crates/dl-agent/src/config.rs:13-48` `RemoteConfig{version, body}`; body is an open object `{"modules":{<name>:{enabled,..}},"log_level":..}`. Unknown top-level keys are carried but unused. `agent.rs:444-458` `apply_config` restarts only modules whose section changed and sets the log level; `agent.rs:405-441` reverts a config that makes a changed module restart-loop (trial).
- `agent.rs:602-604`: a heartbeat answer with `config` is applied at once; `agent.rs:605-610` runs `commands`; results go back via the outbox (`agent.rs:673-675`).
- `crates/dl-agent/src/supervisor.rs:41-43,470-473`: module on/off is `modules.<name>.enabled`. Modules are compiled into `dl-agent-bin`; "install" means enable plus its config section (no code download exists).
- `crates/dl-agent/src/hub.rs:153-200`: heartbeat answer fields parsed: `channel, heartbeat_seconds, config, commands, update_check, hub_urls`.

### Hub (services/agent-hub, TypeScript; SQL in crates/dl-hub-core)
- `services/agent-hub/src/domain/schemas.ts:29-70`: `heartbeatBody` has `launcher_version, payload_version, channel, config_version, update{state,version,detail}, modules[]`. No launcher.json state field.
- `services/agent-hub/src/repo/heartbeats.ts:45`: `saveHeartbeat` persists `launcher_version` explicitly; the full body goes in `rawBody`.
- `services/agent-hub/src/services/agentApi.ts:42-70`: the answer includes `config` when `config.version > hb.config_version`, plus pending commands, `channel` (override-aware, L38-40) and `update_check`.
- `services/agent-hub/src/services/config.ts:18-21`: `setConfig` -> io op in `crates/dl-hub-core/src/host_io/svc.rs:66,89,148` (RT-3590 slice 18); replaces the whole body, returns the new version.
- `services/agent-hub/src/services/admin.ts:127-143,145-150`: `enqueueCommand` (any kind, ttl) and `setChannel` (channel_override). `routes/admin.ts:145,169,174,178`: `PUT /agents/:id/channel`, `PUT /agents/:id/config`, `POST /commands`, `GET /commands` (status pending/delivered/done/failed/expired, with output).
- `services/agent-hub/src/services/agentApi.ts:79-91` `commandResult` stores the result.
- RT-3590 state: slices 16-19 merged (holds, setConfig, testRuns, sites, selftest are Rust io ops in `crates/dl-hub-core/src/host_io/svc.rs`, called from thin TS services via `runIo`). Pattern for new hub DB logic: Rust io op in `svc.rs`; zod + routes stay TS. Direction (memory: Rust+Go 90%) says new logic in Rust.
- AGENTS.md RT-3075 (launcher dispatches on first arg; a `--migration` build stays on canary) and RT-3566 (search `docs/shared-modules.md` / `crates/` first). No new shared crate is needed.
- Version stamping: payload version comes from `DL_AGENT_VERSION` at build (`crates/dl-agent/src/lib.rs:77-82`, `tools/dlops/builddlagent.go:215`); the repo has no tags for 2.0.x, so the commit behind "2.0.2" is NOT recoverable from git. Relevant commits (all 2026-12-15): `f704af02` 06:46 payload writes launcher.json + restart_service; `2babf7f4` 08:10 sync_channel; `fbc08515` 10:10 launcher-exe guard in payload updater; `5f4d8ea8` 10:25 mark build check.

## 2. Unstick-2.0.2 path (the key question)

Answer: **(b)** with one new release and no manual step. (a) is not available; (c) applies only to a sub-case that the reads below measure first.

What a 2.0.2 host with launcher.json missing / payload_updates=false already does:
1. The launcher is dormant (no hub client; `main.rs:128-130`), so launcher self-update (a) cannot run: `launcher_updates` is false in the default and in every file the payload writes. Nothing the hub sends can turn it on, because no 2.0.2 code replaces an existing launcher.json (`enable_store_updates` returns false when the file exists; `sync_channel` touches only `channel`).
2. The payload's own updater is ON in exactly this state (env var unset, `agent_update.rs:52`). Canary agents get `update_check:true` when a newer release exists and the host is not held (`agentApi.ts:58-63`). So these hosts are blocked not by the missing file but by what the newest canary release is, or by a hold, or by the failure cap. Most likely cause from repo evidence: the newest release on the dl-agent canary line is a `--migration` build (launcher exe). The payload updater refuses it and marks that version failed (`agent_update.rs:98-108`), and the launcher store path is dormant. AGENTS.md says migration builds stay on canary, so this recurs until a newer bare payload is published.
3. Existing 2.0.2 commands usable from the hub today (`POST /commands`): `retry_update {version}` (clears the failure record for that version), `update_now` (forces a check, skips window), `restart_service` (applies a launcher.json the payload wrote at boot; needs payload >= f704af02 and a launcher), `collect_diagnostics`, `reload_config`, `set_log_level`.

### Exact hub reads needed to confirm (read-only, M0: record numbers)
R1. Release list of the `dl-agent` line, canary channel (admin releases view / `GET /releases` in `services/agent-hub/src/routes/admin.ts`, service `src/services/releases.ts`): for each version `kind` (payload vs launcher exe / migration), `published_at`, channel. Confirms or refutes "newest canary is a migration build"; also dates 2.0.2 against `f704af02` (2026-12-15 06:46) and `fbc08515` (10:10).
R2. For each of the 6 hosts (Muine Bay SERVER_SMILE_MN, Victory WIN-9MSEUDJNDOQ, + 4 others from the agents view): latest heartbeat `rawBody` (table written by `repo/heartbeats.ts:45`): `payload_version`, `launcher_version`, `channel`, `config_version`, `update.state`, `update.version`, `update.detail`. The expected stuck signature is `update.state=failed` with the migration version and a launcher-exe detail, or `update.state=idle` while `update_check` is false.
R3. Per host hold status (holds view; `agentHeld` gates `update_check`, `agentApi.ts:58-63`) and `channel_override` (`admin.ts` setChannel) so a stuck cause "held" or "stable" is excluded.
R4. Per host `GET /commands?agent_id=<id>` history: any earlier `restart_service`/`update_now` results (the `restart_service` result error text says whether `launcher.json` was written or `missing_launcher_reason` applies, `agent.rs:644-658`).
R5. One safe command per host, read only: `collect_diagnostics` (enqueue is a hub write, so ask the owner-delegated session to run it; it does not change host state). Its log tail shows the boot line from `enable_store_updates` or the missing-launcher reason, which tells whether launcher.json exists.
Decision table: (R1 newest canary is migration build AND R2 shows failed/idle on that version) -> U1 below. (R2 shows `payload_version` < f704af02-equivalent AND heartbeat stale/updater blocked) -> U2/(c) for that host only.

Minimum path (all hub-driven; nobody touches a host):
- U1: publish a bare payload (no `--migration`, `REL_KIND` unset, version higher than every canary version including the migration build) to canary, containing slices S1-S3. Per host: `retry_update` for the failed migration version (if recorded) and `update_now`. The host takes the bare payload via its own updater; the new payload then reconciles launcher.json from hub config (payload_updates=true) and restarts the launcher once, moving the host to the store path. Canary only; no stable line effect.
- U2: a host whose payload predates `enable_store_updates` and whose updater cannot run (hold, opt-out, no heartbeat): no existing command fixes it, so it is (c): one manual step (install the migration release, or create `launcher.json` `{"channel":"canary","payload_updates":true}` and restart the service). Named per host only after R2; expected count 0 because all 6 heartbeat.
- A held host: `update_now` still works while `update_check` is false, so the forced command covers held hosts.

## 3. Config model (hub = single source)

Stored in the existing per-agent config (`ConfigView{version, body}`), no new table. New reserved top-level body key `launcher`; existing keys unchanged. Old payloads ignore it (open body), so it can be written before any host is updated.

```
body = {
  "log_level": "info",
  "modules": { "<name>": { "enabled": true, ... } },          // exists today
  "launcher": {                                                 // new
    "payload_updates": true,      // fleet default true
    "launcher_updates": false,    // default false; true needs explicit confirm (ADR 0016 rollback-test gate)
    "content_updates": false
  }
}
```
- `channel` is NOT duplicated in the section: the hub already owns it (`channel_override`, `agentApi.ts:38-40`) and returns it every heartbeat; the agent writes it into launcher.json via `sync_channel`. Constitution 7: one source per fact.
- Fleet default: an agent whose config has no `launcher` section gets `{payload_updates:true, launcher_updates:false, content_updates:false}` when the hub first sees `launcher_version` in a heartbeat (S7; bumps `config_version`, delivered next beat).
- Agent-side file: `<data>/launcher.json` = `{"channel":..,"payload_updates":..,"launcher_updates":..,"content_updates":..,"hub_config_version":N}`; the extra key is ignored by the 2.0.0 launcher and gives drift detection without a new state file. Written temp + atomic rename; previous copy kept as `launcher.json.prev`. A contract test proves the rendered text loads through `LauncherConfig::load`.
- Hub value always wins over the local file (local file is a copy); hand edits are reverted at the next heartbeat.
- Version: reuse `config.version` (monotonic per agent).

## 4. Heartbeat protocol

Agent -> hub (additive, zod `.optional()` so old agents and old hub keep working):
```
"launcher_cfg": {
  "present": true,
  "digest": "<first 16 hex of sha256 of file bytes>",
  "applied_version": 7,            // hub_config_version read back from the file
  "channel": "canary", "payload_updates": true, "launcher_updates": false, "content_updates": false,
  "error": null | "parse: ..." | "no_launcher"   // no_launcher = 1.x host or bare payload
}
```
`payload_version`, `launcher_version`, `config_version` already exist; `payload_version` is not a column yet (only in rawBody): S4 exposes it.

Hub -> agent: answer shape unchanged. Drift is resolved from data both sides hold:
1. Hub sends `config` when `config.version > hb.config_version` (existing); the `launcher` section arrives inside it.
2. Agent `apply_config` (S2): after the module apply, reconcile launcher.json against desired section + current channel. If the rendered file differs from disk: write atomically, then restart the launcher service once (`restart_launcher_service`) after the result flush. Guard: one restart per desired version, at most 3 per hour, so a rejected file cannot loop.
3. Every heartbeat (cheap file read) the agent re-checks file vs desired, so a hand edit is repaired without any hub message; the next heartbeat reports the state.
4. Hub computes `launcher_drift = launcher_cfg.applied_version != config.version || digest mismatch` in the agent view (S4). Stuck count = agents whose `payload_version` < newest bare canary; target 0.
Failure handling: module trial/revert (`agent.rs:405-441`) concerns modules only; S2 must verify the launcher section never restarts modules. A bad launcher.json is not fatal: the launcher falls back to all-off (`main.rs:93-96`) and the payload keeps running; the agent reports `error` and restores `launcher.json.prev` if the next read fails to parse.

## 5. Commands

A setting change goes through the hub config (the source of truth) so the next config push cannot undo it. Hence the verbs named in the brief are hub API calls that patch config; only two new agent command kinds are needed.

New agent built-ins (`command.rs` BUILT_IN, handled in `agent.rs run_command`):
- `apply_config`: reconcile now (no heartbeat wait); answers `{before_digest, after_digest, restarted, config_version}` - the visible proof on the hub.
- `launcher_state`: answers the `launcher_cfg` JSON, payload/launcher versions, update state and module states (lighter than `collect_diagnostics`).
Reused unchanged: `restart_service`, `restart_module`, `restart`, `collect_diagnostics`, `retry_update`, `update_now`, `reload_config`.

New hub verbs (TS routes `POST /agents/:id/actions/<verb>`, audit-logged like other admin routes; each patches config via Rust op `patchConfig`, then enqueues `apply_config`, returns `{config_version, command_id}`):
- `enable_updates {payload_updates?, content_updates?}` -> `launcher.*`.
- `set_launcher_config {payload_updates?, launcher_updates?, content_updates?}`; `launcher_updates:true` refused without `confirm`.
- `set_channel {channel|null}` -> existing `channel_override`; agent follows on the next answer, then `apply_config`.
- `install_module {module, config?}` -> `modules.<m>={enabled:true,..config}` (modules are built in; shipping binaries is out of scope). `remove_module {module}` -> `modules.<m>.enabled=false`. The existing apply path restarts only that module, with trial/revert.
Results: `GET /commands?agent_id=` already returns `status` and `output`.

Where hub code goes: validation and routes in TS `services/agent-hub/src` (as slices 16-19 left them); the atomic read-modify-write of the config body (`patchConfig`) as a new io op beside `setConfig` in `crates/dl-hub-core/src/host_io/svc.rs` (no TS read/merge/write race; follows RT-3590). No new crate, so no `docs/shared-modules.md` row (RT-3566 satisfied by reusing `launcher_env`, `RemoteConfig`, `setConfig`, `enqueueCommand`).

## 6. Slices (each <= 45 min for an implementer; dependency order; S1, S4, S5 independent)

| # | Slice | Scope files | Acceptance check | Est |
|---|-------|-------------|------------------|-----|
| S1 | launcher.json render + atomic reconcile (replace allowed, `.prev` backup, parse-back validation, `hub_config_version` key) | `crates/dl-agent/src/launcher_env.rs`; new `crates/dl-agent-launcher/tests/launcher_json_contract.rs` | `cargo test -p dl-agent launcher_env && cargo test -p dl-agent-launcher --test launcher_json_contract` (rendered text loads via `LauncherConfig::load`; existing file replaced; unwritable dir -> error, no panic) | 0.7 h |
| S2 | agent applies `launcher` section: parse in config, reconcile in `apply_config` + per-heartbeat check, restart-once + 3/h cap, `launcher_cfg` in `heartbeat_body` | `crates/dl-agent/src/config.rs`, `crates/dl-agent/src/agent.rs`, `crates/dl-agent/src/agent_tests.rs` | `cargo test -p dl-agent agent_tests config` incl. new tests: launcher change restarts no module; identical second config writes nothing; cap holds | 0.75 h |
| S3 | built-ins `apply_config`, `launcher_state` | `crates/dl-agent/src/command.rs`, `crates/dl-agent/src/agent.rs` | `cargo test -p dl-agent command` (kinds in BUILT_IN; answers carry digests; 1.x host answers `no_launcher`) | 0.5 h |
| S4 | hub accepts and shows `launcher_cfg`, `payload_version`; computed `launcher_drift` | `services/agent-hub/src/domain/schemas.ts`, `src/repo/heartbeats.ts`, `src/services/admin.ts` (agent view), `test/heartbeat.test.ts` | `cd services/agent-hub && npm run typecheck && npx vitest run test/heartbeat.test.ts` (old body without field still 200; new field stored; drift true/false) | 0.7 h |
| S5 | Rust io op `patchConfig` (read body, set one top-level key, bump version, atomic in one op) | `crates/dl-hub-core/src/host_io/svc.rs` (+arity/dispatch) | `cargo test -p dl-hub-core set_config patch_config` (missing agent -> error; merge keeps other keys; version +1) | 0.7 h |
| S6 | hub verbs `enable_updates, set_launcher_config, set_channel, install_module, remove_module`, zod for `launcher` section, each enqueues `apply_config` | `services/agent-hub/src/routes/admin.ts`, `src/services/config.ts` (+`launcherActions.ts`), `src/domain/schemas.ts`, new `test/launcherActions.test.ts` | `cd services/agent-hub && npm run typecheck && npx vitest run test/launcherActions.test.ts` (verb patches config and enqueues command; `launcher_updates:true` without confirm -> 400; revoked agent -> 409) | 0.75 h |
| S7 | fleet default + adopt: first heartbeat with `launcher_version` and no `launcher` section gets `{payload_updates:true}`; `POST /admin/launcher/adopt` for a list of agent ids (the 6 hosts) | `services/agent-hub/src/services/agentApi.ts`, `src/routes/admin.ts`, `test/heartbeat.test.ts` | `cd services/agent-hub && npx vitest run test/heartbeat.test.ts test/launcherActions.test.ts` (non-2.x agents untouched; idempotent second beat; held tenants unaffected) | 0.6 h |
| S8 | unstick runbook + release guard: runbook for R1-R5/U1-U2 and "bare payload after migration build" rule; `dlops` check refusing `canary` of a version lower than the newest migration build | `docs/runbooks/dl-agent-release.md`, `tools/dlops/rellib.go` (+`_test.go`) | `go test -C tools/dlops ./... -run 'Rel|Canary'` (lower-than-migration canary refused; newer bare payload ok) | 0.6 h |
| S9 | Azolo Demo e2e driver: dlops subcommand that sets one launcher setting, waits for the heartbeat, runs `apply_config`, prints hub view and result; allow-list = `az-azolo-demo` only | `tools/dlops/agentcfg_e2e.go` (+test) | `go test -C tools/dlops ./... -run AgentCfgE2E` against a fake hub (refuses any other agent id, including Azolo Demo 2027; times out clearly) | 0.7 h |

Total about 5.9 h. Each slice lands as its own commit; deploy only from master after all merge and the owner's deploy gate (out of scope here). Rollout order: S5, S4, S6, S7 (hub, additive, safe with old agents) -> S1, S2, S3 (payload) -> S8 (publish bare payload to canary) -> R1-R5 + U1 for the 6 hosts -> S9 e2e.

## 7. Test plan on Azolo Demo (az-azolo-demo only; never Azolo Demo 2027)

Preconditions: the agent runs a 2.x payload under a launcher (heartbeat has `launcher_version`); if 1.x, reconcile answers `no_launcher` and only steps 1, 3 apply. Record starting `launcher_cfg.digest`, `config_version`, `payload_version`.
1. Local, before anything live: all slice acceptance commands pass; `cargo test -p dl-agent -p dl-agent-launcher -p dl-agent-launcher-bin -p dl-hub-core` and `cd services/agent-hub && npm run typecheck && npm test`.
2. Setting change in one heartbeat: `set_launcher_config {content_updates:true}` on az-azolo-demo. Expect within one heartbeat (`MIN_HEARTBEAT_SECONDS=5`): hub agent view shows `config_version` N+1, `launcher_cfg.applied_version=N+1`, new digest, `content_updates:true`. Revert the same way; the original digest returns.
3. Remote command with result: `apply_config` and `launcher_state`; `GET /commands?agent_id=az-azolo-demo` shows `done` with before/after digest in the output; `collect_diagnostics` still returns.
4. Drift self-heal (only if a local edit on the demo host is acceptable): edit `launcher.json` locally, confirm the agent restores the hub value within one heartbeat and `launcher_drift` returns to false. Otherwise steps 2-3 already prove apply and report.
5. Restart safety: exactly one launcher service restart per config change (launcher log shows one start), none on a repeated identical `apply_config`; the 3/hour cap is unit-level.
6. Unstick rehearsal (the demo host as a 7th host, if its payload can be put on the previous canary): publish the bare payload to canary, run `retry_update` + `update_now`, expect `payload_version` to rise and `launcher_cfg.payload_updates=true` after one beat. Then the 6 canary hosts through the S7 adopt call; metric = hosts below the newest bare canary: 6 -> 0 (report the measured count from the hub).
Pass criteria (RT-3936 acceptance): a hub change to one demo-agent setting is applied in one heartbeat and shown on the hub; a remote command completes with its result on the hub; no step needs a person on the machine.

## Open risks
- The 2.0.2 commit mapping is unverified (no tags); R1/R2 settle it with hub reads. U1 holds in both cases because the payload updater is on whenever the env var is unset.
- Replacing an existing launcher.json is new behaviour (today it is never replaced); the 2.0.0 launcher reads it only at start, hence one controlled restart. A hub value `payload_updates:false` would fall back to the payload's own updater (still safe).
- `launcher_updates:true` stays off by default; it is the only way to change the 2.0.0 launcher binary and belongs to a separate owner-gated step after the Windows rollback test.
- A hub verb races with a concurrent `PUT /agents/:id/config` (full replace); `patchConfig` removes the race for verbs, not for an admin's full replace.
