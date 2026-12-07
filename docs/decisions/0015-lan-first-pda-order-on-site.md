# 0015. LAN-first PDA Order: the cloud's own artifact served by the store host on 443

- Status: proposed (RT-2352 slice 1; design only, nothing in production changes with this ADR)
- Date: 2026-12-07
- Scope: `crates/dl-agent` (a new `pda-edge` module: services, certificate, DNS, firewall), `crates/dl-agent-pda-sync`
  (second ingest/command target), `crates/dl-parity-oracle` (Postgres side of the diff), the PDAOrder repo
  (azolo-pda-order: build, a site role, replication to the cloud), agent-hub (release hash, DNS + ACME); RT-2352
- Supersedes: [0011](0011-realtime-lan-first-sync.md) D1 for PDA Order staff traffic (D1.1 discovery by probe from the
  cloud origin, D1.3 offline `dle1` tokens for the app path, slices 16-19). 0011 D2-D6 (Change Tracking capture, one
  duplex session, streaming apply) stay as they are and are reused here.

## Context

Owner, 2026-12-07: a user machine on the hotel network, also on another VLAN, that reaches port 443 of the dl-agent host
uses PDA Order there over the LAN; everything is 100% identical to the cloud and keeps working with no Internet.

What exists today (read for this ADR):

| Piece | State | Gap for this goal |
|---|---|---|
| 0011 D1 (LAN-first edge) | proposed | the app still loads from the cloud origin and only API calls go to the edge; the edge would re-implement read/write APIs (slices 16-17), so it is a second backend, never "identical" |
| `crates/dl-edge` | HTTP/1.1 + WS server core on `dl-tls` server mode, Host/SNI 421, CORS, rate limits, `dle1` Ed25519 offline tokens; not wired into dl-agent | body cap 64 KiB, no `Transfer-Encoding`, no reverse proxy: cannot carry the PDA web app, uploads (floor background 2 MB), SignalR/SSE streams |
| `crates/dl-tls` | client + server (SChannel on Windows, OpenSSL on Linux) | none for this ADR (Kestrel terminates TLS, D3) |
| `crates/dl-parity-oracle` | SQL Server snapshot + table/column diff, exit 0/1/2 | no Postgres side |
| PDA Order API (`MM.PdaOrder.Api`, .NET 10) | one edition since pda-order ADR 0021: Cloud + Postgres; boot refuses `OnPrem`/`SqlServer` (`DeploymentOptionsValidator`); image publishes `-r linux-x64` | the published tree is Linux-specific (RID), so a Windows build today is a different artifact |
| PDA Order data | 289 Postgres migrations: RLS per tenant, jsonb, `NOTIFY`, btree_gist `EXCLUDE`, advisory locks, `ctl.*` platform tables; access tokens ES256 from `ctl.jwt_keys` (`PgJwtKeyStore`) | needs Postgres; a SQL-Server-only mode means a rewrite of every repository |
| Native packages | `SkiaSharp` + `SkiaSharp.NativeAssets.Linux.NoDependencies` only; `Microsoft.Data.SqlClient` | no Windows Skia native asset; SqlClient native SNI on Windows |
| Paths | `CloudBoot` writes to `/data` when present, else the temp dir | data/log/blob paths must come from configuration |
| Web | Vite SPA with a PWA service worker (`web/src/pwa/register.ts`, `offlineDb`), built into the API's `wwwroot` | none: the same `wwwroot` serves the LAN origin |
| Store side | dl-agent (Windows service, signed self-update, lanes ADR 0001/0009), `pda-sync` module: capture to the cloud, order verbs on SMILE, `/sync/v1/session` | targets one cloud URL only |

The real decisions are therefore (a) what runs on the store host, (b) what database it uses, (c) who is the single
writer of the tenant's cloud-owned rows when there are two instances, (d) how a browser on another VLAN gets a valid
certificate and a name that resolves with no Internet, (e) how "identical" is proven, not claimed.

## Decision

### D1. The store host runs the cloud's own artifact, byte for byte

1. **One artifact.** The PDAOrder build publishes the API framework-dependent and RID-neutral (`dotnet publish` without
   `-r`, `--self-contained false`): managed DLLs, `wwwroot` (SPA + service worker), and `runtimes/<rid>/native` for
   both `linux-x64` and `win-x64`. Add `SkiaSharp.NativeAssets.Win32` beside the Linux asset (one source change,
   shipped to both). The artifact is a zip plus `artifact.json` (file list with SHA-256 each, and `artifactSha256` =
   SHA-256 of the sorted list); it is signed with the release Ed25519 key (ADR 0001 manifest).
2. **The cloud image is built from that zip** (the Dockerfile `COPY`s the unpacked artifact instead of running its own
   `publish -r linux-x64`), so cloud and store run the same bytes. `/health/version` answers `artifactSha256`
   beside `commitSha` on both.
3. **On the store host** dl-agent's new `pda-edge` module installs, per release, the pinned ASP.NET Core 10 x64 runtime
   (zip, SHA-256 pinned, private `DOTNET_ROOT` under the agent data dir, no machine-wide install) and runs
   `dotnet MM.PdaOrder.Api.dll` as the Windows service `AzoloPdaEdge` (restart recovery as the agent's own service).
4. **Only configuration differs**, never code: `Edge:Role = site` (absent = `cloud`), connection string, data/log/blob
   paths, Kestrel endpoint and certificate path. Any behaviour switch on the role is listed in one place
   (`EdgeRole`) and covered by D6 parity tests; no `#if`, no Windows-only build.
5. **Updates follow the cloud.** The hub publishes the artifact hash the cloud currently runs; the agent installs only an
   artifact whose `artifactSha256` equals it (and whose signature verifies), on the site's lane (ADR 0001/0009). Before
   the new version migrates the database, the agent takes a `pg_dump -Fc` of the local database; a failed health check
   within 2 minutes rolls back binaries and restores that dump (same rule as the agent's own rollback).

### D2. Postgres on the store host, same major as the cloud

The API is Postgres-only by design (pda-order ADR 0021) and its correctness lives in Postgres features (RLS, `EXCLUDE`,
`NOTIFY`, advisory locks). The `pda-edge` module installs PostgreSQL (EDB Windows x64 binaries, the cloud's major
version, SHA-256 pinned in the release manifest) as the service `AzoloPdaEdgePg`: data under the agent data dir,
`listen_addresses = 'localhost'`, port from config (default 5440, so a hotel's own Postgres on 5432 is untouched),
roles created by the API's own provisioning (`mig`, the app role), passwords generated on site and sealed with DPAPI
(machine scope), never sent anywhere. Minor upgrades follow the cloud's; a major upgrade is its own ADR.

### D3. TLS, name and reach on the LAN

1. **Name**: one per site, `<site>.lan.azolo.vn`, A record = the agent host's LAN IP, kept by the hub (the agent reports
   IP changes on the session, as 0011 D1.1).
2. **Certificate**: the agent makes the key pair (ECDSA P-256) and a CSR for exactly that name; the hub runs ACME DNS-01
   (DNS API token only in the hub). Profile: the CA's 90-day classic profile, **not** `shortlived` (160 h would expire
   during a long outage); renewed when 30 days are left, so a site survives at least 30 days offline with a valid
   certificate. The private key never leaves the host (file ACL: the service account and Administrators only). The
   agent warns from 21 days left (`EDGE_CERT_EXPIRING`) and the hub alerts.
3. **Kestrel terminates TLS itself** on `<LAN IP>:443` (and loopback), reading the PEM pair the agent writes; endpoint
   configuration reloads on change, so a renewal needs no restart. HTTP/1.1 + HTTP/2, WebSockets for SignalR: the same
   server the cloud runs behind Fly's proxy.
4. **Other VLANs**: the Windows firewall rule the agent installs allows TCP 443 from the RFC 1918 ranges
   (10/8, 172.16/12, 192.168/16), narrowed by an optional site list; never `Any`, never the public internet. Routing
   between VLANs is the hotel's; the acceptance check runs from another VLAN.
5. **Offline name resolution**: a public DNS answer is not reachable with the WAN down. The install checklist adds a
   static record for `<site>.lan.azolo.vn` on the site's LAN DNS (router or AD DNS), and the agent proves it: it asks the
   DHCP-advertised resolver directly for the name (`EDGE_LOCAL_DNS_OK` / `EDGE_LOCAL_DNS_MISSING`, site event and hub
   status). A site without a local record is marked "online-only LAN" in the hub, never sold as offline-capable. The same
   local record also covers resolvers that drop public answers pointing at private IPs (rebinding protection).
6. **Same origin**: the browser loads the app from `https://<site>.lan.azolo.vn/` (the API's own `wwwroot`), so all
   API, SignalR and service-worker traffic is same-origin: no CORS, no Private Network / Local Network Access prompt (the
   page itself is in the local address space). The PWA installs per origin; staff on site use the LAN origin, staff away
   use the cloud origin.
7. **Port 443 busy** (IIS on the SMILE server, for example): install preflight refuses with `EDGE_PORT_443_BUSY` and names
   the owner process; the site needs a free host or IP. Sharing 443 with IIS through http.sys is a later option, not v1.

### D4. One writer per tenant: the site primary, the cloud a replica

| Option | Offline | Conflicts | Verdict |
|---|---|---|---|
| Cloud primary, store read replica + write queue | reads stale, writes confirmed late | queue replay can fail after the user saw "done" | rejected: not identical offline |
| **Site primary for the tenant, cloud replica** | full read/write on the LAN | none: one writer | **chosen** |
| Two writers + merge (CRDT / last writer wins) | full | money rows (tenders, vouchers, deposits, points) cannot merge safely | rejected |

1. A tenant switches to `edge_authority = site` (new per-tenant control field, flipped only by a TenantCli verb,
   audited, like `txn_authority`). From then the store instance is the only writer of that tenant's rows; the cloud copy
   is a replica.
2. **Seed**: the switch exports the tenant from the cloud (the ADR 0037 tenant snapshot, `ITenantSnapshotSource`, the
   same export backups use), imports it into the store Postgres, and only then flips authority; the cloud refuses
   tenant writes from the flip (409 `EDGE_SITE_PRIMARY`, read-only banner). Switching back is the same in reverse and
   needs the store online.
3. **Replication to the cloud**: with `Edge:Role = site` the API runs a replicator (Npgsql logical replication,
   `pgoutput`, one slot and one publication over the tenant tables) and ships committed transactions outbound over
   HTTPS to a cloud ingest endpoint signed by the agent's Ed25519 identity (`MM-SYNC1`, as today), applied in commit order
   under the tenant's RLS, idempotent by LSN. Offline it simply stops; the slot holds the WAL (disk alarm at 80% of the
   cap `max_slot_wal_keep_size`, 20 GB default) and catches up on reconnect.
4. **SMILE stays the truth for site-owned rows**: `pda-sync` captures into the store instance's `/sync/v1` ingest (and no
   longer into the cloud's: the cloud learns those rows through D4.3), and order verbs come from the store instance's
   command socket. POS WIN keeps writing SMILE as today.
5. **Platform rows** (`ctl.*`: licence, plans, platform config) stay cloud-owned and are pulled by the site on reconnect;
   a stale copy is used offline (licence grace 30 days, matching the certificate).
6. **v1 limit**: one site per tenant. A tenant with two branches on two hosts stays cloud-only until a later ADR.
7. Remote users (owner at home) read the cloud replica in v1; proxying their writes to the site over the agent's outbound
   session is a later slice.

### D5. Login and tokens

Staff log in to the store instance itself: the same `/login` (PIN, password, TOTP, step-up) against the same tables,
so verification is local and offline by construction. Access tokens are the app's ES256 tokens from the store's own
`ctl.jwt_keys`; revocation is the app's own (refresh chain, `auth_stamp`). The `dle1` Ed25519 tokens of `dl-edge` are
**not** used for the app path (rejected: a second auth system beside the app's is drift by design); `dl-edge` stays
for agent-native endpoints of 0011 if those are ever built. Cloud tokens are not valid on the store and the reverse
(different issuers); a user switches origin by logging in.

### D6. Proof of "100% identical"

Identical means: same artifact bytes, same answers to the same requests, same database rows after the same scenario,
same pixels. Each is a check with a number:

1. **Artifact**: `artifactSha256` of `/health/version` on the cloud and the site are equal.
2. **Contract**: the PDAOrder Playwright API/journey suite (`web/e2e`, the `demo` project's synthetic seed) runs
   against both base URLs with one config switch (`E2E_BASE_URL`); pass counts equal, 0 failures on both.
3. **Data**: one scripted scenario (open check, post items, send, split, tender, close, reopen) runs once through the cloud
   path on fixture clone A and once through the LAN path on fixture clone B (same seed). `parity-oracle diff` on the two
   SMILE databases = exit 0; and on the Postgres side the two tenant exports (ADR 0037 format) converted to oracle
   snapshots (a new `parity-oracle pg-import`, file conversion only: DevLibrary has no Postgres client) diff = exit 0,
   with an `oracle-ignore.toml` whose every rule has a reason (ids, timestamps, `kid`).
4. **UI**: sr-eye screenshots of the same screens and states on both origins, pixel diff 0 beyond the documented
   masks (clock, hostname in the address bar).

### Rejected options

| Option | Why not |
|---|---|
| SQL-Server-only store mode (API writes SMILE / a SQL Server DB) | every repository is Postgres SQL (289 migrations, RLS, `EXCLUDE`); a rewrite is a second product, never identical; contradicts pda-order ADR 0021 |
| Linux container on the store host (Docker Desktop / WSL2) | needs Hyper-V/WSL2 on hotel Windows (often Server 2012-2016 or older desktops), a VM to patch, licence questions; the managed bytes are the same with D1 anyway |
| `win-x64` self-contained build | a different artifact hash from the cloud; fails D6.1 |
| `dl-edge` as reverse proxy or native re-implementation of the APIs (0011 slices 16-17) | second HTTP stack or second backend in the path: parity cannot be proven; body cap, no chunked/streaming today |
| App loaded from the cloud, API calls to the LAN (0011 D1.1) | the app cannot load with the WAN down; CORS + Chrome LNA prompts; mixed origins |
| Private CA / self-signed certificate | every staff device would need a root installed (PDAs, guest-facing tablets); the request asks for a valid certificate |
| `shortlived` 160 h certificates | expire inside a week offline |
| Agent-run DNS server via DHCP | makes the agent host the resolver of the whole hotel: its outage takes the hotel's Internet down |

## Risks

- **Store host load**: Postgres + the API (~300-500 MB RAM) beside SQL Server and POS WIN. Preflight requires 4 GB free
  RAM and 20 GB free disk, else `EDGE_HOST_TOO_SMALL`; measured at the canary before any second site.
- **Windows version**: .NET 10 and the Postgres major need a supported Windows (10 1607+/Server 2016+, to verify per
  release); older hosts are refused by preflight (`EDGE_OS_UNSUPPORTED`), not worked around.
- **Platform-specific code** in the API: `/data` paths, fonts for PDF, Skia native, SqlClient native SNI. Found by D6
  suites on Windows; every fix ships to both. Unknown until slice 2 runs.
- **Replica lag / slot growth**: a long outage grows WAL; capped and alarmed (D4.3), a cap hit drops the slot and forces
  a re-seed of the cloud replica (never the site).
- **Split brain**: authority lives in one field flipped by one audited verb; the site refuses to serve tenant writes unless
  its own copy says `edge_authority = site` and the cloud refuses unless it says `cloud`; the flip is a two-step handshake
  over the session (cloud read-only first, then site writable).
- **Local DNS record missing or changed** by the hotel's IT: online keeps working (public record); offline breaks; the
  agent re-checks every 10 minutes and reports.
- **New attack surface** on the hotel LAN (443 open to RFC 1918): same app auth, rate limits and audit as the cloud;
  security review of the firewall rule, file ACLs and the DPAPI-sealed secrets before the canary.
- **Data on site**: the store Postgres holds the tenant's full PDA data (PII of members, staff): disk encryption is the
  hotel's; backups follow the existing admin backup (sealed, ADR pda-order 0223) run against the site instance.
- **Number clash**: ADR numbers in other open branches; renumber at merge if 0015 is taken.

## Slice plan (ordered; each slice ends with a runnable check)

| # | Slice | Repo | Acceptance check (runnable) |
|---|---|---|---|
| 1 | This ADR | DevLibrary | `git show --stat HEAD` lists `docs/decisions/0015-lan-first-pda-order-on-site.md` |
| 2 | RID-neutral publish + `artifact.json` + Win32 Skia asset + `/health/version.artifactSha256`; cloud image built from the zip | PDAOrder | `dotnet publish src/MM.PdaOrder.Api -c Release --self-contained false -o out` then `node scripts/artifact-hash.mjs out` equals the `artifactSha256` that `curl -s https://<demo>/health/version` returns after deploy; full PDAOrder test gate green |
| 3 | Windows boot of the artifact against local Postgres (configured paths, `Edge:Role`, no `/data` assumption) | PDAOrder | on a Windows x64 runner: `dotnet MM.PdaOrder.Api.dll --migrate-only` exit 0 on an empty PG of the cloud major, then `curl -s http://127.0.0.1:<port>/health/ready` = 200 |
| 4 | `pda-edge` module: install pinned runtime + Postgres as services, sealed secrets, preflight codes (`EDGE_PORT_443_BUSY`, `EDGE_HOST_TOO_SMALL`, `EDGE_OS_UNSUPPORTED`), backup-before-migrate + rollback | DevLibrary | `cargo test -p dl-agent pda_edge` green; on the Windows canary `dl-agent pda-edge status` shows both services running and `artifactSha256` = cloud |
| 5 | Name + certificate: IP report, hub DNS record, ACME DNS-01 from CSR, cert push, Kestrel reload, firewall rule (RFC 1918) | DevLibrary, agent-hub | from a machine on **another VLAN**: `curl -sS https://<site>.lan.azolo.vn/health/version` (no `-k`) exits 0 and prints the cloud's `artifactSha256`; `openssl s_client -connect <ip>:443 -servername <site>.lan.azolo.vn -verify_return_error` = `Verify return code: 0 (ok)`; renewal test with a 1-day staging cert swaps without a restart |
| 6 | Local DNS probe (`EDGE_LOCAL_DNS_OK/MISSING`) + hub status | DevLibrary | `cargo test -p dl-agent local_dns`; on canary with the router record set: `nslookup <site>.lan.azolo.vn <router>` = LAN IP and the hub shows `EDGE_LOCAL_DNS_OK` |
| 7 | `edge_authority` field + TenantCli verb + seed from the ADR 0037 export + cloud read-only 409 `EDGE_SITE_PRIMARY` + two-step handshake | PDAOrder | Postgres tests (local PG16 recipe) for flip, refusal and handshake; on demo: after the flip a cloud write answers 409 and the site export row counts equal the cloud's |
| 8 | `pda-sync` targets the store instance (ingest + command socket) when `edge_authority = site` | DevLibrary | `cargo test -p dl-agent-pda-sync` green; live: `crates/dl-agent-pda-sync/scripts/live-sql-host.sh` order-verb run through the local API writes SMILE |
| 9 | Replicator site -> cloud (logical slot, signed ingest, LSN idempotency, WAL cap alarm) | PDAOrder | Postgres test: 1,000 mixed transactions on the site DB, replica rows equal (tenant export diff = 0); kill/restart mid-stream, still 0 diff and no duplicate |
| 10 | `parity-oracle pg-import` (tenant export -> oracle snapshot) | DevLibrary | `cargo test -p dl-parity-oracle` green with a golden export pair (equal = exit 0, one changed cell = exit 1) |
| 11 | Parity run: D6.2 contract suite on both URLs + D6.3 scenario on clones A/B + D6.4 sr-eye | both | Playwright pass counts equal, 0 failures on both; `parity-oracle diff A B --rules oracle-ignore.toml` exit 0 for SMILE and for Postgres; sr-eye diff 0 beyond masks; results recorded in `TestResults/pr-<n>.json` |
| 12 | Internet-unplugged run on the canary | site | with the WAN cable pulled (or the router's WAN rule blocking all outbound): a PDA on another VLAN opens `https://<site>.lan.azolo.vn`, logs in by PIN, opens a check, posts, sends to kitchen, pays, closes; SMILE shows the bill (`parity-oracle snapshot` before/after); reconnect, replica catches up within 5 min, Postgres diff site vs cloud replica = exit 0 |
| 13 | Rollout: per-site flag (default off), kill switch = flip authority back, canary MuineBay, then other sites | hub, PDAOrder | canary 7 days with 0 `EDGE_*` errors unhandled and replica lag p95 recorded in the hub |

## Consequences

- PDA Order on site no longer depends on the Internet; the cloud becomes the replica and remote view for those tenants.
- The cloud build changes shape once (slice 2); after that every release ships the same bytes to Fly and to the sites.
- dl-agent becomes the manager of two more services and a certificate per site; the store host needs more RAM and disk.
- 0011's native edge APIs (slices 16-18) and offline `dle1` app tokens are not built for PDA Order; `dl-edge` stays a
  library until an agent-native endpoint needs it.
