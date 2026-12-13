# 0016. dl-agent 2.0: install once, update by signed packages

- Status: accepted for phases 1 and 2 (RT-3075); canary steps listed under Phase 2 status
- Date: 2026-12-13
- Scope: new `crates/dl-agent-launcher` (2.0.0); `crates/dl-agent` unchanged in phase 1 (stays 1.4.x); hub: agent-hub releases (phase 2)

## Context

Today (1.4.x) the service binary is the agent itself. `cli_install_win.rs:547-572` connects to the SCM, creates
the service (`manager.create`, line 564) and starts it; the service config points at the one exe. A self-update
(`update.rs:435-454`, `Installer::install`) renames the staged file over that exe (previous kept as `.prev`) and the
service exits with the restart code (`agent_update.rs`, `Checked::Installed`). So updates already avoid the SCM, but
the exe, the service identity and the data are one unit: any change that must touch the service entry (path, account,
recovery actions, a new service) needs the installer and IT, and anything beyond the exe (SQL schema/data, guides,
templates) has no update path. Owner goal: install once, then only download packages; never reinstall, never re-enroll.

## Decision

1. **Launcher** = the Windows service binary (`dl-agent-launcher`, 2.0.0). Tiny and stable. It calls the SCM only at
   first install (CreateService); updates never do (the crate has no dependency on `dl-winsvc`/`dl-winos`, asserted by a
   test). It owns the enrollment identity (agent id, credentials, DPAPI-sealed in `%ProgramData%\dl-agent\identity`) so
   payload swaps cannot lose it.
2. **Payload** = a versioned dir `%ProgramData%\dl-agent\versions\<ver>\payload.bin`, run by the launcher as a supervised
   **child process** (not a DLL: Rust has no stable ABI, and a crashed payload must not take the service down). Pointers
   `current` and `previous` are small files replaced by write-temp + rename. N=2 versions are kept.
3. **Content packs** (SQL schema/data, guides, templates) use the same manifest, store layout and updater, with
   `kind = "content"` and their own pointer and channel, versioned independently of the payload.
4. **Launcher self-update** is a separate, rare, guarded path (phase 2): signed like a payload, staged as
   `launcher.new`, swapped by the 1.x rename technique, only on `required` releases and never in the same step as a
   payload update; `launcher.prev` kept for rollback.

### Manifest (one per package)

Compact-JSON fields: `product, kind (payload|content), channel, version (MAJOR.MINOR.PATCH), published_at, url, sha256
(hex), size, key_id`; `signature` = Ed25519 (base64) over the compact JSON of all other fields, the same scheme and
release keys as the 1.x manifest (PROTOCOL.md §5). The hash and size bind the bytes to the signed manifest, so the
download host needs no trust. Replay guard: `published_at` older than the last accepted is refused.

### Update flow and rollback

fetch manifest -> verify signature (known `key_id`) -> check product/kind/channel -> newer than current? -> download ->
verify size + sha256 -> stage into its own dir -> flip pointers (previous := current; current := new) -> health check
(payload started, registered with the hub, stays up for the probation window) -> commit (prune to current + previous).
Health failure: pointer rolls back to previous and the bad dir is deleted; error is reported to the hub. Crash between
steps is safe: staging never touches pointers, and `previous` is written before `current`. Boot recovery (phase 2): a
flip not committed before a restart (marker file) counts as failed and rolls back, mirroring 1.x `on_boot`.

### Migration from 1.4.x

A 1.4.x agent receives a final 1.x-format release whose artifact is the **2.0.0 launcher exe with the 1.x-compatible
payload embedded**. The existing `Installer::install` swaps it into the same service path (no SCM call, no IT action),
the service restarts, the launcher finds no `versions` dir, unpacks the embedded payload as the first version and adopts
the existing `data_dir` identity (migration reads the 1.x identity file, so no re-enroll). `.prev` (the 1.4.x exe)
remains the 1.x rollback target until the first successful 2.0 payload commit. The service path must stay the same exe
path; the launcher is installed under the old file name.

### Hub API changes (phase 2)

- `GET /agent/v1/manifest?product&kind&channel`: add `kind` (default `payload`, keeps 1.x behaviour).
- Release publishing (`scripts/release/`): produce one signed manifest per package kind; sign with the existing key.
- Heartbeat reports launcher version, payload version, content versions; hub rollout/canary applies per kind.
- Artifact store: serve packages by content hash.

### Risks

- Antivirus/SmartScreen on a child exe spawned from ProgramData: sign payloads like the launcher; test on a hardened box.
- A buggy launcher cannot be fixed by a payload update: hence minimal code, and the guarded self-update path.
- Disk growth: bounded by N=2 and prune after commit.
- Health check too lax passes a bad payload: probation window plus hub-visible failures (reuse 1.x failure cap).
- Phase 1 ships a tested core only; nothing in 1.4.x production changes.

## Phase 1 status

Implemented in `crates/dl-agent-launcher`: signed manifest, FS payload store with atomic pointers, updater with
hash/signature checks, rollback on failed health. Not yet: child-process supervision, service wiring, boot recovery,
embedded-payload migration, hub endpoints.

## Phase 2 decisions (implemented)

- **Hub storage per kind.** A non-payload kind is stored under the product `<product>-<kind>` (`dl-agent-launcher`,
  `dl-agent-content`); the payload line stays `dl-agent`, so 1.x agents and hub rows are untouched and no D1
  migration is needed. The manifest carries an optional signed `kind`; the agent fetches
  `/v1/releases/dl-agent/<channel>?kind=launcher|content` (unknown kind: 400 `unknown_kind`). The hub still only
  shape-checks manifests; agents verify Ed25519.
- **Heartbeat.** `launcher_version` and `payload_version` are optional fields; with `launcher_version` the hub
  upserts the `agent_versions` row of `<product>-launcher`. 1.x heartbeats are unchanged.
- **dl-agent 1.x Manifest** gained the optional `kind`, written into the signed body only when set, so every
  existing manifest verifies byte-for-byte. `scripts/release/rel.sh` takes `REL_KIND=launcher|content` (product
  `dl-agent-<kind>`, file `<ch>-<kind>.json`, `--kind=` signing); unset is the 1.x payload line.
  Test: `scripts/release/kind-sign.test.sh`.
- **Supervisor** (`supervisor.rs`, ports Runner/Child/Probe/Env, fake-driven tests): probe every 5 s, restart after 3
  failed probes, backoff 1 s doubling to 60 s, a run of 60 s counts as stable and confirms the version. An
  unconfirmed version that crashes fast 3 times with a previous version rolls back. The probe adapter treats a
  fresh `payload.alive` (mtime within 90 s) as healthy; without the file, 15 s of uptime counts (old payloads).
- **Boot marker** `boot.json` (version, attempts, confirmed): the launcher counts a start per version; at start,
  3 unconfirmed attempts roll back to `previous` (`recover`).
- **Identity adoption** is read-only: the launcher reads the 1.x `identity.json` and DPAPI `identity.key` from the
  data dir (`--data`, `DL_AGENT_DATA`, `%ProgramData%\dl-agent`) and never rewrites them: no re-enroll.
- **Service main** lives in the separate bin crate `dl-agent-launcher-bin` (uses `dl-winsvc`), keeping the core crate free of
  service-manager code.
- **Migration release.** The 1.4.x `Installer` renames `<exe>.new` over the service exe and keeps the service
  config. The migration release is therefore the launcher exe built with feature `embed-payload` (env
  `DL_LAUNCHER_PAYLOAD`, `DL_LAUNCHER_PAYLOAD_VERSION`), published as an ordinary 1.x-line payload manifest
  (no kind). On first start it installs the embedded payload once (`install_embedded`, only when `current` is
  empty). The data dir must differ from the exe dir (1.x: Program Files vs ProgramData), because the updater's
  `previous/` directory would clash with the store's `previous` pointer. Test: `tests/migration.rs`.
- **Content packs** are zip files extracted by `dl-zip` into `content/<ver>.tmp`, then renamed, with
  `content-current`/`content-previous` pointers; hostile names are refused.
- **Launcher self-update** stays a guarded stub: `plan` allows only a newer, `required` launcher manifest with no
  payload update in flight; `apply` always refuses ("not enabled"). Design to enable later: stage
  `launcher.new`, rename-swap, keep `launcher.prev`, boot-marker rollback.

## Phase 2 status

Before a canary: the real HTTP hub adapter (signed requests, update polling for payload/content/launcher in the
launcher bin); a payload that writes `payload.alive`; building the `embed-payload` release; a live Windows test
of migration (1.4.x agent_update installs the launcher, service restarts, payload runs, identity kept) and of
rollback; enabling launcher self-update only after that. Done in the library (not wired, `apply` still refuses):
`selfupdate::Swap` (stage `launcher.new` after size+sha256 check, rename-swap keeping `launcher.prev`, `launcher.swap`
start counter, restore of `launcher.prev` after 3 unconfirmed starts), tested in `tests/selfswap.rs`.

## Phase 3: hub poll loop (off by default)

- The launcher polls the hub from inside the supervisor loop (cargo feature `hub-updates`, default off; a build
  without it fetches and writes nothing). Signed requests use the adopted 1.x identity; the trust key is the
  build-time `DL_AGENT_RELEASE_KEYS`, as in 1.x. Channel: `DL_LAUNCHER_CHANNEL`, default `stable`.
- The launcher reads the release manifest `rel.sh` signs (`artifacts` per target). It refuses one without a signed
  `kind` (the 1.x line), with `rollout_percent` below 100, or with `min_version`.
- A check runs every 300 s while the payload is confirmed, or while it is stuck crashing. An applied payload is
  restarted at once and must earn confirmation; three fast crashes roll it back and the version is remembered in
  `rejected-payloads`. `last-published-<kind>` keeps the replay guard across restarts.
- A confirmed payload calls `Swap::confirm`. Launcher self-update stays off.
- Open before the flag can be turned on: no publish path for a 2.x payload (the hub serves the payload line without
  `kind`, which the launcher refuses), staged rollout, and the live Windows tests of update and rollback.
