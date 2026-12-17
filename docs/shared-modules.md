# Shared-module catalog (RT-3566)

Read this before writing new Rust or Go code. Shared modules live in this repo; projects import them and never rewrite them. A new shared crate gets a row here. Every crate in `crates/` appears exactly once.

OS column: W = Windows, M = macOS, L = Linux; "stub" = compiles elsewhere but does nothing. "Importable" = no dependency on dl-agent or its modules; only other dl-* leaf crates.

## How a project imports

Cargo (workspace version 0.2.3; tags v0.1.0, v0.2.0, v0.2.1 exist; pin by tag or rev, never a branch):

```toml
dl-json = { git = "https://github.com/vzeturn/devlibrary.git", package = "dl-json", tag = "v0.2.1" }
dl-http = { git = "https://github.com/vzeturn/devlibrary.git", package = "dl-http", rev = "<commit sha>" }
```

Cargo resolves path dependencies between dl-* crates inside the git checkout, so one line per crate you use is enough. Go: there is no importable Go module here (only `tools/langratchet`, module `devlibrary/tools/langratchet`, an internal checker). Go projects use the C ABI crate `dl-ffi` or a gap crate below.

## RT client (Request Tracking)

| Crate | Purpose | Key API | OS | Importable (no dl-agent deps) |
|---|---|---|---|---|
| dl-agent-rt | dl-rt/1 session protocol: frame codec, seq/ack/credit/resume state machines (pure, no I/O) | frame codec; session state machines | W M L | yes |
| dl-http | HTTP/1.1 client with proxies and TLS | URL, Request, Response, client send | W M L | yes (uses dl-tls) |
| dl-json | JSON parser/serializer | Value, parse, to_string | W M L | yes |
| dl-signalr | ASP.NET Core SignalR client (JSON hub over WebSocket) | connect, invoke, events | W M L | yes |
| dl-ws | WebSocket RFC 6455 client and framing | connect, WebSocket, Message | W M L | yes |

Note: no crate yet wraps the RT HTTP API itself (see Gaps); build it on dl-http + dl-json.

## Auth

| Crate | Purpose | Key API | OS | Importable (no dl-agent deps) |
|---|---|---|---|---|
| dl-jwt | JWT with HMAC signatures (RFC 7519) | sign, verify, claims | W M L | yes |
| dl-otp | HOTP/TOTP and otpauth URIs | hotp, totp, uri | W M L | yes |
| dl-ed25519 | Ed25519 signatures (RFC 8032) | from_seed, sign, verify | W M L | yes |
| dl-hash | SHA-1/2, MD5, MD4, HMAC, PBKDF2, CRC-32, constant-time compare | sha256, hmac, pbkdf2, ct_eq | W M L | yes |
| dl-rand | OS CSPRNG and xoshiro256** PRNG | fill bytes, Xoshiro | W M L | yes |
| dl-tls | TLS client/server on the OS stack (SChannel, OpenSSL; no macOS backend, see AGENTS.md RT-3050) | client/server connect, accept | W L (not M) | yes |

## Config

| Crate / package | Purpose | Key API | Import |
|---|---|---|---|
| dl-config | Layered flat config: defaults, JSON file, env (`PREFIX_A__B` -> `a.b`); secret-safe Debug | Config, load_file, load_env, require, get_u64 | `dl-config = { git = "https://github.com/vzeturn/devlibrary", package = "dl-config" }` |
| Go dlkit/config | Go twin of dl-config | config.Config | `import "github.com/vzeturn/devlibrary/go/dlkit/config"` |

Parsing building blocks: dl-json, dl-cli (flags), dl-encoding.

## Request Tracking client

| Crate / package | Purpose | Key API | Import |
|---|---|---|---|
| dl-rt-client | Typed RT hub client over the MCP `run` tool (paging, SSE, envelope); reuses dl-http, dl-json, dl-jwt, dl-log, dl-config | RtConfig, RtClient, run, requests, get, comment, confirm | `dl-rt-client = { git = "https://github.com/vzeturn/devlibrary", package = "dl-rt-client" }` |
| Go dlkit/rtclient | Go twin (consumer: cc-admin, replaces its internal/dispatch/rt.go client) | rtclient.Client, FromClaudeJSON, FromToken | `import "github.com/vzeturn/devlibrary/go/dlkit/rtclient"` |

The RT hub itself is TypeScript and cannot import these.

## Logging

| Crate | Purpose | Key API | OS | Importable (no dl-agent deps) |
|---|---|---|---|---|
| dl-log | Structured logging: levels, text/JSON, rotating files | Logger, Level, file rotation | W M L | yes |

Use dl-log for new code; the logger inside dl-agent-ops is agent-internal.

| Go package | Purpose | Import |
|---|---|---|
| dlkit/log | slog wrapper: level parsing, secret-named attributes redacted | `import "github.com/vzeturn/devlibrary/go/dlkit/log"` |

Go module: `go get github.com/vzeturn/devlibrary/go/dlkit` (source `go/dlkit`).

## Print / POS

| Crate | Purpose | Key API | OS | Importable (no dl-agent deps) |
|---|---|---|---|---|
| dl-winos | Windows registry reads, RAW print spooler jobs, COM IDispatch, dynamic DLL load | registry, spooler RAW job, COM | W (stub M L) | yes |
| dl-serial | Serial ports (COM/tty): open, configure, read, write, list | open, configure, list ports | W M L | yes |
| dl-pcsc | PC/SC smart card access (readers, events, APDU) | readers, events, transmit APDU | W M L | yes |
| dl-qr | QR Code Model 2 encoder, SVG/text output | encode, to_svg | W M L | yes |
| dl-vn | Vietnam utilities: number to words, diacritics, TCVN3, MST, phone, CCCD, VietQR | number words, TCVN3, VietQR | W M L | yes |
| dl-decimal | Exact decimal arithmetic for money (i128, scale to 28) | Decimal ops, parse, format | W M L | yes |
| dl-parity-oracle | POS WIN parity oracle (ADR 0244): snapshot and diff SQL Server tables | snapshot, diff | W M L (gate runs in Linux) | no (see crate deps; gate tooling) |
| dl-agent-smile-shared | Shared SMILE read layer (SA_ objects) | SA_ install/repair | W (SQL Server) | no (dl-tds, SMILE specific) |

## Build tooling

| Crate | Purpose | Key API | OS | Importable (no dl-agent deps) |
|---|---|---|---|---|
| dl-bench | Minimal benchmark harness (replaces criterion) | bench runner | W M L | yes |
| dl-ffi | C ABI over DevLibrary for .NET, Go, Flutter, wasm hosts | extern "C" exports | W M L | yes |
| dl-hub-core | Pure agent-hub decisions (update lanes, rollout bucket, version compare, edge gate, installer script templates; op 20 `demo`: demo-module table, PowerShell `$DemoTable` rendering and bench SQL-name/grant helpers, RT-3590 slice 11), builds to wasm32 | version compare, rollout bucket | any (wasm32) | yes |

Non-crate tooling: `tools/dlops/rellib.go` (release targets), `go run -C tools/dlops . pda-sync-gate`, `tools/langratchet` (run `go run -C tools/langratchet . check`).

## Other reusable

| Crate | Purpose | Key API | OS | Importable (no dl-agent deps) |
|---|---|---|---|---|
| dl-tds | SQL Server client (TDS 7.4): login, batches, RPC, all column types | connect, query, RPC params | W M L (TLS: not M) | yes (uses dl-tls) |
| dl-sqlite | SQLite via the OS library (winsqlite3 / libsqlite3) | open, prepare, step | W M L | yes |
| dl-time | Dates, times, offsets, durations, RFC 3339 | DateTime, Duration, parse/format | W M L | yes |
| dl-uuid | RFC 9562 UUID v3/v4/v5/v7, .NET Guid and SQL Server interop | Uuid parse/format/new_v7 | W M L | yes |
| dl-encoding | Hex, Base64, Base32 (RFC 4648) | encode, decode | W M L | yes |
| dl-flate | DEFLATE/gzip/zlib | compress, decompress | W M L | yes |
| dl-zip | ZIP read/write with ZIP64, CRC-32, limits | ZipArchive, ZipWriter | W M L | yes |
| dl-cli | Argument parser with subcommands and generated help | parser, subcommands | W M L | yes |
| dl-edge | LAN edge server core: HTTP/1.1 + WebSocket over dl-tls server mode, CORS, rate limit | server core | W L | yes (dl-tls, dl-ws) |
| dl-winsvc | Windows services (dispatcher, SCM) and DPAPI | service main, SCM, DPAPI | W (stub M L) | yes |

## dl-agent runtime and modules (agent-specific, not for other repos)

These depend on dl-agent; import only to build a dl-agent product module.

| Crate | Purpose | Key API | OS | Importable (no dl-agent deps) |
|---|---|---|---|---|
| dl-agent | On-prem agent runtime: supervisor, signed self-update, canary, rollback, remote config | Module trait, supervisor | W (M L partial) | no |
| dl-agent-bin | The dl-agent executable registering every module | binary | W | no |
| dl-agent-launcher | 2.0 install-once launcher core: signed manifests, payload store, atomic switch, rollback | payload store, switch | W M L | no (launcher family) |
| dl-agent-launcher-bin | Launcher executable (Windows service main); dispatches on first argument (AGENTS.md RT-3075) | binary | W | no |
| dl-agent-schema | Read-only SQL Server schema collector | tables, columns, keys | W M L | no (agent family) |
| dl-agent-ops | SMILE ops engine: wire frames, registry, executor, replay journal | op frames, registry | W | no |
| dl-agent-arrival | Azolo Check-In module | module | W | no |
| dl-agent-backup | SQL Server backup module (SRBackup) | module | W | no |
| dl-agent-einvoice | Azolo E-Invoice module | module | W | no |
| dl-agent-hotellink | SMILE Hotel Link module | module | W | no |
| dl-agent-membership | Azolo Membership module | module | W | no |
| dl-agent-pda-sync | PDAOrder site sync module (gate: AGENTS.md RT-2195) | module | W | no |
| dl-agent-pms | SMILE PMS site module | module | W | no |
| dl-agent-pms-device | PMS door-lock and POS hardware command module | module | W | no |
| dl-agent-speaker | PDAOrder speaker module | module | W | no |

## Gaps (no shared crate yet; do not create RTs from this list)

- Receipt/ESC-POS formatting on top of dl-winos RAW spooler: proposed `dl-escpos`.
- macOS TLS backend for dl-tls (blocks dl-http/dl-tds on macOS, RT-3050): proposed `dl-tls` Secure Transport backend.
