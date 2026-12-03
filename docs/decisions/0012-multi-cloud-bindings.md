# 0012. One dl-agent install, several clouds: bindings instead of re-enrolling

- Status: accepted
- Date: 2026-12-03
- Scope: `crates/dl-agent-pms` (module `pms-site`, `pms-enroll`), `services/agent-hub` (remote attach and detach)
- Request: RT-2016 (owner 03/12: dl-agent is the single on-prem agent for every Azolo SaaS project; one install is bound to
  several cloud services at the same time; never re-enrol from one cloud to another)

## Context

ADR 0002 and 0003 let one agent serve several *products*: each product has its own module (`einvoice`, `arrival`,
`pda-sync`, `pms-site` ...) with its own enrolment. The `pms-site` module, however, speaks the SMILE site-agent
contract that more than one cloud implements (SMILE PMS front office, Purchasing, Back Office, ...), and it held exactly one
cloud: one config file (`cloud_url`), one state directory (Ed25519 key, `identity.json`, op journal). Enrolling it for a
second cloud meant `pms-enroll --force`, which deletes the identity and key and rewrites `cloud_url`: the first cloud's
agent stopped heartbeating (RT-1988: the AWS demo agent's `pms-site` was moved from PMS to PUR and the PMS demo tenant
lost its site agent). On the hub the re-enrol also dropped the agent's other `product_links` of `pms-site`.

## Decision

A **binding** is one cloud served by the module. An install has N bindings; each is independent.

### Agent (`dl-agent-pms`)

- The binding `default` is what every older install has: the config file the module settings point at (or the
  `SmilePmsAgent` one), its state directory and the `PMS_AGENT_*` environment. Nothing about it changes.
- A named binding `NAME` (`a-z`, `0-9`, `-`, 1 to 32 characters) lives in `<dir of the default config>/bindings/NAME/`:
  `config.json` (`cloud_url`, one-time `enrollment_code`, optional `allowed_ops`, `log_level`) and `state/` (own
  `agent.key`, `identity.json`, `op-journal/`). The environment is not applied to it.
- **Credentials and signing per cloud.** Each binding generates its own Ed25519 key and signs its own token requests with
  it, against its own `cloud_url`; identities, keys and journals are never shared, so replays and request keys of one
  cloud cannot be answered to another.
- **Ops per cloud.** The embedded manifest is the union of every op this build runs. A binding may narrow it with
  `allowed_ops` (op names such as `fo.hotelDate.get`; absent or empty: all). The hello lists only the allowed ops and an
  op outside the list is refused `OP_REJECTED op_not_allowed_for_this_cloud` before the journal or any database is
  touched. A name the build does not run makes that binding `config invalid` (reported, the others unaffected).
- **One lane per binding.** The module thread starts one lane (the previous single-cloud loop: prepare, enrol, token,
  stream, executor behind its journal, own telemetry and stop handling) per binding and re-reads the `bindings/` directory
  every 30 s. A new directory starts a lane; a removed one stops its lane (close 1000) without a module restart, so the
  other streams are untouched. A lane that fails (error or panic) is restarted by the module after 5 s without affecting the
  others. SMILE database pools are the core's shared `sql.json` pools and `databases.json` per state directory, as before.
- **Status.** One binding: the module status is exactly what it was. Several: `running` when all are, `degraded` when
  any is, the detail lists `name: detail` per binding; metrics of `default` stay unprefixed, the others are `NAME.<metric>`.
  Commands take `args.binding` (default: `default`, else the first binding); `pms.status` names the binding and lists all.
  The self-test runs every binding (ids `NAME.<id>`, titles `[NAME] ...`).
- **Tool.** `dl-agent pms-enroll --binding NAME --cloud-url URL --code CODE [--ops a,b] [--force]` writes only that
  binding; `--force` deletes only that binding's identity and key. `--binding NAME --remove` deletes that binding's directory.
  `--state-dir` cannot be combined with `--binding`.

### Hub (`agent-hub`)

- `POST /admin/agents/:id/attach` (and the RT route) accept `binding` and `ops` for `pms-site` only. The queued
  `pms-enroll` command gets `--binding NAME [--ops ...]` and not the module's `--config`/`--state-dir`; the module's
  config section is not changed, and **no `restart_module` is queued** after a binding attach or detach (the running
  module picks the directory up; a restart would cut the streams of the other clouds).
- `product_links` of a binding use the product `pms-site:NAME` (the default binding keeps `pms-site`), so the same
  external id on two clouds does not collide and `reenroll` of one binding (which replaces the agent's other links of the
  *same* product) leaves the others.
- `POST /admin/agents/:id/detach {module, binding}` drops that binding's links and queues `pms-enroll --binding NAME
  --remove`. The default binding cannot be removed this way.

## Migration of existing installs

Backward compatible, no customer downtime, nothing to run:

1. Existing single-binding installs have no `bindings/` directory: the module runs one `default` lane on the same config,
   key, identity and journal, with the same status text, metrics, command answers and self-test rows. The code path is the
   old loop under one lane; the pre-existing test suite passes unchanged apart from the `Settings`/`Args` literals.
2. Hub config needs no change; agents older than this release ignore `--binding` only because the hub sends it only on an
   explicit binding attach: do not use `binding` before the agent is updated (the `pms-enroll` of an older agent answers
   an unknown flag and the command fails visibly; nothing is changed).
3. To add a cloud to an agent that is already enrolled to another one: update the agent (canary lane first), then attach
   with `binding` (for example `pur`). The existing cloud keeps its stream.
4. The `default` binding is skipped only when it has no config file and a named binding exists (a PUR-only install).

## Consequences

- RT-1988 shape: the AWS demo agent keeps PMS as `default` and takes PUR as `pur`; no cloud is re-enrolled.
- The 30 s directory scan is the add/remove path, so a binding appears within 30 s of its enrol tool finishing (the enrolment
  code is redeemed by that lane at once).
- On Windows the removal of a binding's directory can fail while the lane still holds a journal file; the tool reports the
  error and the hub command fails visibly; run it again (the lane stops when the config file is gone).
- Same host, same SQL Server: all bindings use the site's SMILE databases; a binding's `allowed_ops` is the only per-cloud
  fence on what a cloud may run there. Cloud-side tenant isolation is each cloud's own.

## Later work

- Other modules (`arrival`, `membership`, `einvoice`) with several clouds: they enrol into one config each today.
- Console view of an agent's bindings (the heartbeat module detail already lists them).
- Hub-side policy for `ops` per product key.
- Removing the `default` binding from the hub.
