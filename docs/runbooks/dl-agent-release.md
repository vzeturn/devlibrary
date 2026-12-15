# Release dl-agent (canary -> gate -> stable)

Signing works only on the owner's iMac: the release seed is `~/.config/devlibrary-agent-hub/release-2027.seed` (key id rel-2027). Never print or copy it.

## Environment (load, never echo)

| Variable | Source |
|---|---|
| CLOUDFLARE_API_TOKEN (R2 edit) | a project kit that has it, e.g. `~/.config/rt-kits/sr-pos.env` |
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
