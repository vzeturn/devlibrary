# Release dl-agent (canary -> gate -> stable)

Signing works only on the owner's iMac: the release seed is `~/.config/devlibrary-agent-hub/release-2027.seed` (key id rel-2027). Never print or copy it.

## Environment (load, never echo)

| Variable | Source |
|---|---|
| CLOUDFLARE_API_TOKEN (R2 edit) | `~/.zshenv` (already in the shell; do not source a project kit over it: the `sr-pos.env` token answers 401, 2026-12-19). A 429 `code 10429` on every token means the account is rate-limited: kill any leftover `wrangler tail` first. `cargo` must be on PATH for signing (`~/.cargo/bin`). |
| hub admin | `~/.config/devlibrary-agent-hub/admin.env` |
| FLY_API_TOKEN | `~/.config/devlibrary-agent-hub/xbuild.token` |
| DL_AGENT_RELEASE_KEYS (public) | default `~/.config/devlibrary-agent-hub/release.pub` |

## Steps (worktree at the merged main commit to release)

1. Pick a free version: newer than every hub canary and unused in R2.
2. `REL_TARGETS="windows-x86_64 windows7-x86_64 linux-x86_64" go run -C tools/dlops . canary <v>` (linux feeds our bench agent dl-bench).
3. After the canary soak (patch: 1 agent, 2 h): `go run -C tools/dlops . rel gate <v>`.
4. `go run -C tools/dlops . rel promote <v>` from the same worktree (needs its `dist/`).
5. Verify: hub shows <v> on stable.

Customers stay on stable (ADR 0004). A failed gate is fixed at the cause; do not force-promote.

## Stuck canary hosts after a migration build (RT-3936)

Rule: always follow a migration build (`--migration`) on canary with a newer bare payload. A payload updater refuses the migration exe and marks it failed, so hosts stay on their old payload until a newer bare payload is on canary. List migration versions in `tools/dlops/migration-builds.txt`; `dlops rel canary` refuses a payload lower than the newest listed one.

Read first (read-only, record the numbers):
- R1: release list of the dl-agent canary line (`GET /admin/releases`): kind, published_at, channel; is the newest a migration build?
- R2: per host, latest heartbeat: payload_version, launcher_version, channel, config_version, update.state/version/detail (stuck: state=failed on the migration version, or idle while update_check is false).
- R3: per host hold status and channel_override (excludes held or stable hosts).
- R4: per host `GET /commands?agent_id=` history (earlier restart_service/update_now results).
- R5: `collect_diagnostics` per host (owner-delegated session): the log tail shows whether launcher.json exists.

Fix:
- U1 (newest canary is a migration build and R2 shows failed/idle): publish a bare payload (no `--migration`, `REL_KIND` unset) higher than every canary version, then per host `retry_update {version}` for the failed migration version and `update_now` (works on held hosts too). The new payload reconciles launcher.json from hub config and restarts the launcher once.
- U2 (payload predates enable_store_updates and its updater cannot run: hold, opt-out, no heartbeat): one manual step per host: install the migration release, or create launcher.json `{"channel":"canary","payload_updates":true}` and restart the service.

- U3 (S10, real cause for hosts with `channel_override=canary` on a launcher-2.0.0 host): the launcher polls the `stable` URL (launcher.json default), and the signed manifest carries its channel, so a canary manifest is never served there. The hub now keeps every stable 2.x+ payload out of the default stable answer (the manifest route 1.x agents self-update from) and serves it only to agents whose `channel_override` is `canary`; 1.x agents and stable hosts keep the newest 1.x stable. Steps: publish the bare payload to canary (`dlops rel canary <v>`, `gate`), then `dlops rel promote <v>` (the stable-signed manifest; `promote` refuses a version listed in `migration-builds.txt`). Check with a signed GET `/v1/releases/dl-agent/stable` from a canary-override agent (2.x) and a normal one (1.x). Then `update_now` per host.

Design: docs/plans/rt-3936-hub-config-authority.md.
