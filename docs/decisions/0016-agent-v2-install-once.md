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
- **Launcher self-update** is guarded: `plan` allows only a newer, `required` launcher manifest with no
  payload update in flight. Mechanism: stage `launcher.new`, rename-swap, keep `launcher.prev` (`selfupdate::Swap`).

## Phase 2 status

Wired, everything off by default:

- **Hub adapter** (`dl-agent-launcher-bin/src/hub.rs`): the 1.x signed `HubClient`, identity and release target. Every 15 min
  on a healthy payload it polls `/v1/releases/dl-agent/<channel>[?kind=launcher]` when `<data>/launcher.json` says so
  (`{"channel":"stable|canary","payload_updates":bool,"launcher_updates":bool}`; no file or a bad file = off).
  With `content_updates` (default off) the same hooks then poll `?kind=content` into the separate `content/` store
  (`ContentPoller`, `src/hub.rs`): signed manifest, hash check, atomic pointer flip; the payload is not restarted.
- **Manifests**: `PackageManifest::open` verifies the release manifest `rel.sh` signs (artifact for the machine's target,
  else `any`). Trusted keys are compiled in from `DL_AGENT_RELEASE_KEYS`.
- **Rollback memory**: a rolled-back payload version is written to the store's `rejected` list, and a restored or
  confirmed launcher version to `<exe>.rejected` / `<exe>.installed`; neither is installed again (publish a newer one).
- **Launcher self-update**: only with `launcher_updates` and a release signed required (`REL_REQUIRED=1 rel.sh sign`).
  `Swap::recover` runs before anything else at start. A new exe that cannot even start cannot restore itself.
- **Swap order** (the exe path always holds a whole exe): keep the old exe as `launcher.prev` by a second name, write the
  marker, then one rename over the exe; restore does the same from `prev`. If Windows refuses to rename over a running
  exe, the swap fails and the old launcher stays: the live Windows test must show it is allowed.
- **Heartbeat versions**: the launcher sets `DL_LAUNCHER_VERSION` / `DL_PAYLOAD_VERSION` on the payload child, whose
  heartbeat sends them.

Before a canary (needs real Windows): a payload that writes `payload.alive`; building the `embed-payload` release; migration
(1.4.x `agent_update` installs the launcher, service restarts, payload runs, identity kept); rollback of payload and launcher
under the SCM (rename over the running exe, failure actions on a non-zero exit, DPAPI identity, AV on the child exe); only then
enabling `launcher_updates`.

### The 1.x command line at the migrated exe path

The 1.4.x service, its watchdog task and its restart helper keep starting the same exe with their own verbs, so the
launcher dispatches on the first argument (`invocation.rs`): `run` (or none) supervises; `relaunch` runs the 1.x
restart helper in the launcher itself (it is how the service gets started right after the migration install); every
other verb (`watchdog`, `status`, `selftest`, `--version`, ...) is answered by the current payload, unpacking the
embedded one first if needed, and counts no boot. Both kinds of payload process get `DL_LAUNCHER_EXE`, so a watchdog
task registered by the payload names the launcher, not a versioned payload file.

### Publishing the migration release

- Build: `scripts/build-dl-agent.sh --migration 2.0.0` (launcher with the 2.0.0 payload embedded as `dl-agent[.exe]`,
  bare payload beside it as `dl-agent-payload[.exe]`); then `rel.sh sign / upload / canary / promote` as for any 1.x
  release, without `REL_KIND`. On the Fly builder: `REL_MIGRATION=1 scripts/release/canary.sh 2.0.0`.
- The `dl-agent` line serves both 1.x agents and migrated payload updates: keep the migration release as the newest
  one on a channel until every 1.x agent of that channel has taken it, or a late 1.x agent gets a bare payload and stays 1.x.
- RT-3075: every release after the migration one that is built without `--migration` puts a bare payload on the line; a 1.4.x host that updates then reports 2.x with no launcher (ADR hosts ADMIN-PC, WIN-LL6DB0H4B5L; `restart_service` answers "not running under a launcher"). Such a host moves only with a newer migration release taken by its 1.x updater, so publish it on a channel holding just those hosts, not on the stable line that launcher hosts also read.
- Payload updates stay off until `<data>/launcher.json` enables them; until then the payload's own 1.x updater
  replaces `payload.bin` in place.

Open before a fleet rollout: the payload child is not tied to the launcher by a Windows job object, so a killed or
crashed launcher (the watchdog kills a stuck service) can leave the old payload running beside the new one.


## Switching migrated hosts to the store path (RT-3075)

Hosts migrated from 1.x without `<data>/launcher.json` ran the launcher with every update path off, so payload releases still came through the payload's own 1.x updater, which overwrites `payload.bin` inside the store entry. The launcher reads `launcher.json` once, at its start, and the 2.0.0 launcher binaries on hosts cannot change. The switch therefore lives in the payload:

- On boot, a payload that runs under a launcher (`DL_LAUNCHER_VERSION` set) and finds no `launcher.json` writes one (`{"channel": <host channel>, "payload_updates": true}`; launcher self-update stays off). The write is atomic (temp file, then a hard link that fails when the name exists), so an existing file is never replaced.
- The hub command `restart_service` (built-in) applies it: the payload starts the launcher's own `relaunch` helper (already dispatched by 2.0.0) detached and stops the service through the service manager; the helper starts it again and the launcher reads the file. It fails with a message when the payload has no launcher.
- Until that restart, `DL_LAUNCHER_PAYLOAD_UPDATES` is unset, so the payload's 1.x updater stays on: there is no window without an updater. After it, the launcher sets the variable and the 1.x updater stands down.
