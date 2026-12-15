# Key rotation (RT-2129)

No secret value belongs in this file, in a commit, a log or a brief. Seeds and tokens load through the environment or a pipe into the consumer.

## 1. Release signing key (Ed25519, rel-2026 to rel-2027)

Agents verify manifests against the public keys baked in at build time (`DL_AGENT_RELEASE_KEYS="id:base64,id2:base64"`, `crates/dl-agent/src/agent.rs`). An agent only accepts a key it already carries, so the new key must ship in a release signed by the old key first (transition).

1. Keygen: `cargo run -p dl-agent --example release -- keygen <seed-file> rel-2027`. It writes the seed to the file you name (outside the repo, mode 600) and prints only the `key-id:public-key` pair. Keep the seed out of the repo and out of subagent reach.
2. Bridge release: build with `DL_AGENT_RELEASE_KEYS` holding BOTH public pairs (rel-2026 and rel-2027). Sign it with the OLD key (`DL_AGENT_RELEASE_KEY_ID=rel-2026`).
3. Canary, gate, promote with `go run -C tools/dlops . rel`: `sign <version> canary`, `upload`, `canary`, `gate`, then `sign <version> stable` and `promote`. Promote only when every gate check passes.
4. Wait for the fleet: `GET /admin/agents` and check the versions column. Every agent that must keep updating runs the bridge version or later. Offline machines: update them by hand or revoke them (`POST /admin/agents/:id/revoke`).
5. Switch signing: set `DL_AGENT_RELEASE_KEY_ID=rel-2027` and the new seed (via `DL_AGENT_RELEASE_SEED` or `DL_AGENT_RELEASE_SEED_FILE`), release a normal version signed by the new key through the same canary, gate, promote path. Confirm agents take it.
6. Drop the old key: in a LATER release build with only the rel-2027 public key. Run the same path.
7. Retire the old seed once the fleet is on the release from step 6: delete the seed file and any backup, record the date in the tracker.

2026-12-10: step 5 done (1.4.45 stable, signed rel-2027). Step 6 done (1.4.46 stable, rel-2027 only). Step 7 done: old seed deleted from the iMac, the cloud kits, the local kit env files and SSM. Transcripts and backups were not scrubbed. Releases are signed only by the main session on the iMac; the runner has no seed.

The hub serves the stored 1.4.44 bridge manifest to dl-agent agents older than 1.4.44 (`services/agent-hub/src/services/releases.ts`), so their recovery does not need the old seed.

RT-3067: dl-agent 1.4.51 (windows-x86_64) was published with NO release keys compiled in (every other 1.4.45-1.4.57 binary that exists carries rel-2027; 1.4.45 also rel-2026; 1.4.53 is not downloadable). It cannot verify any manifest, so install.ps1 lets the downloaded build check itself when the installed agent is 1.4.51 (same trust as a new PC; size and SHA-256 are still checked). `go run -C tools/dlops . check-release-keys` now also requires the current signing key id (rel-2027, override `DL_AGENT_REQUIRE_KEY_ID`) in the env and in every binary. 1.4.51's own auto-update cannot be fixed by a signed bridge (it trusts no key): update those PCs by running install.ps1 or by hand.

Rollback: before step 6 the old key still works everywhere; if step 5 fails, sign with rel-2026 again.

## 2. Hub product keys

Admin routes (`services/agent-hub/src/routes/admin.ts`): `POST /admin/product-keys` (create, body product and label, the secret is shown once), `GET /admin/product-keys` (list with `last_used`, `revoked_at`), `DELETE /admin/product-keys/:id` (revoke).

Current keys are in SSM as `/hubvn/devlibrary/DL_PRODUCT_KEY_<PRODUCT>` (arrival, backup, einvoice, hotellink); update them on every rotation.

1. Create the new key with POST and hand it to the consumer by env or pipe, never in chat or a file in the repo.
2. Overlap: both keys valid while the consumer switches.
3. Check GET: the new key's `last_used` moves and the old key's `last_used` stops moving (wait at least one full consumer cycle, e.g. 24 hours).
4. Revoke the old key with DELETE. If a consumer fails, create another key; a revoked key cannot return.

## 3. Subagent briefs

A subagent brief must forbid, in so many words:

- opening, listing or searching the hub config folder under `~/.config` (the agent hub folder with the seed, admin env and build env);
- opening any seed, key or pem file;
- opening `deploy/secrets`.

Secrets load through environment variables or a pipe straight into the consumer; a subagent never reads, prints or logs the value. Key names may be read with `jq` or `grep -c`, values never. A subagent that needs a signed release or an admin call asks the main session to run it.
