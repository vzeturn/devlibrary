# 0016. dl-agent 2.0: install once, update by signed packages

- Status: accepted for phase 1 (RT-3075); phase 2 listed below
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
