# 0013. One op registry, three families: fo.*, pos.*, bo.*

- Status: accepted 2026-12-04 (owner decisions: fold module SQL now; keep the PUR receiving set; rename all ops to the strict area/verb scheme with a 60-day alias window)
- Date: 2026-12-04
- Scope: `crates/dl-agent-pms` (ops manifest, module `pms-site`, hello), `services/agent-hub` (product links), the clouds that
  consume ops (azolo-pms, azolo-pur, azolo-bo; later the module-based products)
- Request: RT-2055 (owner: dl-agent serves only SMILE_FO, SMILE_POS and SMILE_BO; each project inherits the subset it uses
  and defines no ops of its own; fewer ops, no duplicates, one place for limits)

## Context

Measured on the 1.3.113 line (devlibrary master 937d9dd, PR #293):

- The embedded manifest `crates/dl-agent-pms/assets/ops-manifest.json` holds 593 ops (589 advertised, 4 have no site call):
  fo 210, pos 23, bo 360. Databases: SMILE_BO 358, SMILE_FO 210, SMILE_POS 24, none 1. 426 reads, 167 writes, 311 procs, 192 tables.
- The manifest is the union of three hand-maintained copies, one per cloud (`packages/shared/src/ops/ops-manifest.json` in
  azolo-pms 345 ops, azolo-pur 220, azolo-bo 229; 123 names are in pms+bo, 29 in all three). `tools/demo/union-agent-manifest.mjs`
  merges them by hand, then pinned op lists in `dl-agent-pms` (`src/ops.rs`, `tests/fake_cloud.rs`) are edited. 20 `fo.*`
  names exist in the pms copy and not in the agent (calls end in CONTRACT_UNSUPPORTED).
- The family prefix already matches the database except four ops: `bo.foTrn.codes` and `bo.foTrn.lines` run on FO,
  `fo.lookup.posRvcs` and `fo.lookup.posTables` run on POS.
- The hello cap is stored eight times: `MAX_HELLO_OPS` (agent), `AGENT_MAX_HELLO_OPS` (3 clouds), `ctl.agents.op_caps` CHECK
  (3 clouds; RT-2039 found the CHECK still at 500 after the code moved to 2000 and every hello was refused).
- `HelloFrameSchema` is `.strict()` in every cloud: a new hello field is refused by a cloud that does not know it.
- Only module `pms-site` speaks ops. `arrival`, `einvoice`, `pda-sync`, `membership`, `hotellink`, `pms-device` carry their
  own SQL against the same three databases (pda-sync alone names SMILE_BO 89 times, SMILE_POS 111, SMILE_FO 50). The
  checkin, einvoice and pda-order clouds use no ops.
- Real duplicates: 2 groups of identical selects, 14 selects that are a column subset of another op on the same table and
  filter, 20 `bo.inv.rcv*` ops that mirror `bo.purRcv.*` with different procs (azolo-bo and azolo-pur each built receiving).
- ADR 0012 already gives a binding an `allowed_ops` list (names, absent = all). Profiles generalise that list.

## Decision

### 1. Three families, one naming rule

`<family>.<area>.<verb>[.<sub>]`, family = the database the op runs on: `fo` = SMILE_FO, `pos` = SMILE_POS, `bo` = SMILE_BO.
The registry validates family against `target_db` (the four mismatches move). Area is lowerCamel and comes from a closed
list in the registry; verbs are `get`, `list`, `search`, `save`, `create`, `update`, `delete`, `post`, `approve` and
named domain verbs. All lower-case multiword names such as `fo.masterdata.creditcardtype` are renamed to camelCase in the
same pass as the aliases. Names must keep matching the cloud's frame regex `^[a-z][a-zA-Z0-9]*(\.[a-zA-Z0-9]+)+@[1-9]\d{0,3}$`
(no hyphen, op name <= 100 chars). Cross-database reads are not an op: they are two ops composed by the cloud.

### 2. One registry, projects hold profiles only

`ops-registry.json` is the only definition of ops, owned by devlibrary (generated first from the embedded manifest). It
holds: ops (as the manifest today, plus `family`, `area`, `aliases`), `limits` (`hello_max_ops`, `op_caps_check`,
`frame_max_bytes`), and `profiles`: `{ name, ops: [names or area globs] }`, for example `smile-pms`, `azolo-pur`,
`azolo-bo`. A project defines no ops. Clouds vendor a generated, read-only copy (name list + hash + limits) with the same
script that replaces the three hand-copied `packages/shared/src/ops` trees; a new op is a devlibrary PR.

A profile is enforced at both ends: the cloud refuses to queue an op outside its profile, and the agent refuses it
(`OP_REJECTED op_not_allowed_for_this_cloud`, already built for `allowed_ops`) before the journal or any database. A binding
config gets `profile: "<name>"`; `allowed_ops` stays and may only narrow a profile.

### 3. Limits in one place, with drift tests

- `limits` in the registry is the only value. devlibrary generates `MAX_HELLO_OPS` from it; each cloud's vendored copy
  generates `AGENT_MAX_HELLO_OPS`.
- Drift tests (all fail the build): registry limit == agent constant; registry limit == cloud constant (vendored copy hash
  check); cloud constant == latest `ctl.agents.op_caps` CHECK (the existing test, kept); hello size of every profile <=
  limit with 25 percent headroom; every op in a cloud's call sites exists in the registry or its alias table
  (fixes the 20 missing names).
- Long term the hello stops carrying the list: it carries `profile` + `registry_hash`, and the cloud resolves the ops from its
  vendored copy. The cap then no longer depends on op count. That field is new, so it follows the gating rule below.

### 4. Alias period

An alias is `old name -> new op`, one table in the registry (`aliases: [{from, to, until}]`). Both ends resolve it:
- cloud sending an old name: the agent maps it to the new op, runs it, and bumps a counter `alias_hit{from}` in telemetry;
- agent hello: lists the new names and, for the alias window only, the old names too (about 45 extra entries, far below the cap).
Merged ops keep the old name as an alias and also add a column projection when the keeper has more columns than the old
caller used. Removal: the earlier of `agent release date + 60 days` and the day `alias_hit` has been zero for 14 days across all
live agents, never before both clouds that call the name have shipped the new name. The date is written in the alias row.

### 5. Hello and binding protocol

- `module` stays the enrolment and hub `product_links` unit. `pms-site` keeps its id (renaming it breaks `remoteAttach`,
  `bindings` and installs in the field); it is described as "the db gateway module" in docs. `arrival`, `einvoice`,
  `pda-sync` keep their modules and are not ops (see Consequences).
- Hello keeps `ops: ["name@ver"]` as the carrier. New optional fields (`profile`, `registry_hash`, `registry_ver`) are sent
  only after the cloud has said it understands them (the cloud's `cfg` or token response carries `hello_ext: 1`); an old cloud
  never sees them. Until then the profile name travels in the binding config, not on the wire.
- `registry_hash` is the lower-case hex sha256 of the active op names (`ops[].name` of the registry) sorted ascending by byte order and joined by `\n` (no trailing newline); the registry states it in its `meta.registry_hash`, and the clouds compute it from their vendored name list. The agent journals a keyed write under the wire name the request arrived with and matches a stored entry by wire name or alias/new name, so a rolled-back agent still reads the journal.
- `contract_ver` per op is unchanged; a new op name starts at 1 or inherits the aliased op's version.

### 6. Migration order (no cloud ever refuses a hello)

1. devlibrary: registry + generator + drift tests, no behaviour change.
2. Clouds (azolo-pms, azolo-pur, azolo-bo): accept the new names and the aliases, make hello extension fields optional in the
   schema (`.strict()` stays, the new keys are listed), serve both names. Deploy and verify first.
3. Agent: new names, alias table, profiles, gated hello extension. Released after step 2 is live in all clouds.
4. Clouds switch their call sites to the new names (one PR each, behind the alias window).
5. Remove old names (registry, agent, clouds) at the date in the alias row.
The cap is not touched at any step; sizes stay <= 640 against 2000.

## Consequences

- Ops: 593 -> 573 firm (16 merges, 4 in-process dropped from hello) -> 553 with the 20 receiving duplicates; moves and renames do not change the count.
- Advertised ops during the alias window: about 610; after removal: 549 to 573.
- Manifests: 4 hand-maintained full manifests (1 embedded union + 3 cloud copies) plus 2 pinned lists become 1 registry and
  3 generated name lists.
- Module-embedded SQL (einvoice, arrival, pda-sync, membership, hotellink, pms-device) is not covered by this ADR's
  mechanism. They are listed against the same three databases in the registry's `consumers` section so that a table or proc
  change has one impact list, and are moved to shared ops only by a later decision (they push or capture, they are not
  request/response).
- Risk: merging a select into a wider one returns more columns; the cloud decoders must ignore extras (checked per merge).
  The 20 `bo.inv.rcv*` versus `bo.purRcv.*` pairs call different procs; merging means deciding which proc set is installed on
  sites, which is a data decision, not code (see report Q3).

## Appendix A. Closed lists (phase 1, ops-registry.json)

Name = `<family>.<area>.<verb>[.<sub>]`; `sub` is lowerCamel and may name the entity or a variant. An op name is at most 100 characters and
matches `^[a-z][a-zA-Z0-9]*(\.[a-zA-Z0-9]+)+$`. The registry holds the lists; the drift test `ops_registry_drift` refuses a name outside them.

Verbs (49): get, list, post, unpost, rebalance, save, create, update, adjust, batch, dispose, import, delete, apply, reopen, approve, assign, back, cancel, change, hold, notAllow, recreate, reissue, send, split, add, search, finish, mark, reassign, remove, audit, handoff, clear, reject, submit, markPaid, ack, decide, invite, signIn, signOut, login, close, open, pay, claim, complete.
Reads use `get` (one record or a fixed shape), `list` (a set or code list) and `search` (filtered). Writes use `save`, `create`, `update`, `delete`,
`approve`, `post` and the named domain verbs above.

Areas (RT-2055 phase 1b: SMILE business domains of the database, 43 in total; ops per area in brackets): an area is never a project name and never a generic bucket. The agent has three parts (fo, pos, bo) and the projects (azolo-pms, azolo-pur, azolo-bo) inherit ops through profiles, so a name carries no project: `bo.purPo.*` became `bo.po.*`, `bo.purRcv.*` `bo.receiving.*`, and `fo.lookup.*` / `fo.masterdata.*` were split into the domain each code list or setting belongs to (`fo.room.list.buildings`, `fo.profile.list.country`, `fo.transaction.list.currency`). The drift test `areas_are_smile_domains_never_project_names_or_buckets` fails when an area equals or starts with `pur`, `pms`, `bo`, `checkin`, `pda` or `einvoice`, is `lookup`, `masterdata`, `misc` or `common`, or when the list differs from the areas the ops use.
- fo (18): report 25, folio 21, profile 21, housekeeping 16, transaction 15, reservation 13, room 12, stay 10, service 9, clerk 8, hotel 8, availability 7, rate 7, group 5, owner 5, deposit 4, sales 4, wakeup 3
- pos (7): check 10, outlet 4, cashier 3, menu 3, recipe 2, payment 1, shift 1
- bo (18): inventory 61, pr 39, receiving 33, security 25, gl 22, po 21, ar 17, config 17, marketList 16, cashBank 14, storeRequisition 14, vendorPortal 13, fixedAsset 10, vendorContract 10, vendor 8, ap 7, vendorQuote 7, recipe 2
Old names stay as aliases until 2027-02-28 (the manifest names; the phase 1 names were never released). Profiles stay per project and only list ops; a profile name never appears in an op name.

Measured counts: 553 active ops, 40 retired (16 merged, 20 duplicate receiving ops, 4 in-process), 531 aliases until 2027-02-28. RT-2055 phase 4 (agent release): +50 alias rows for renamed ops that had none, +18 `fo.lookup.*` reads azolo-pms calls (now `fo.room|owner|rate|sales|profile.list.*`) and +2 in-process `fo.coCheckList.*` ops: 571 active ops, 42 retired (6 in-process), 599 aliases.
Profiles (ops + aliases pointing at them): smile-pms 305+305, azolo-pur 219+204, azolo-bo 223+227; limit 2000, 75 percent = 1500. After phase 4: smile-pms 323 + 331, azolo-pur 219 + 240, azolo-bo 223 + 242, no profile 571 + 599.

RT-1711 (2026-12-05): `fo.discrepancy.rooms` is un-merged (15 merges): it is the op `fo.housekeeping.list.discrepancyRooms` again (alias from its old name), because its keeper `fo.housekeeping.list.rooms` is decoded by the cloud with a NULL `HSKPOccupied` read as false, while `GetDiscrepancyNumber` counts a room whose flag is NULL on neither side. A merge is only safe when the keeper keeps every value the old read returned, NULLs included.

RT-2083 (2026-12-05): the 20 `bo.inv.rcv*` ops are un-merged. They call `SMILE_Bo_InvRcv*` procedures, `bo.purRcv.*` call `SMILE_Pur_Rcv*`; as aliases of `bo.receiving.*` every azolo-bo receiving call ran the PUR procedure. They are `bo.inventory.<verb>.rcv*` in the `azolo-bo` profile (old names alias to them), `bo.receiving.*` of the 20 pairs is `azolo-pur` only. Now 620 ops, 0 duplicates, registry hash moved. Rule (drift test `no_two_ops_collide_on_one_name`): two manifest ops share a name only when their SQL is identical or the merge is on the reviewed list; aliases are agent-wide, so this holds across profiles.
`bo.purSec.options` was missing from the inventory CSV (592 rows for 593 manifest ops); it is a PUR read, profile azolo-pur.
The full old (manifest) -> new map is `crates/dl-agent-pms/assets/ops-rename-map.csv`.

## Appendix B. Module ops (RT-2055 R2)

Ops that a module runs through the executor (the einvoice module first) are listed in the registry under `module_ops`, with `module`, `kind` (`read`, `write` or `provision`), the sha256 of every statement text and its typed parameters, and in a profile that carries `module` (`azolo-einvoice`). Names follow Appendix A: the family is the database the statement runs on and the area is a SMILE domain of that database (`fo.folio`, `pos.check`, `fo.hotel`, `pos.outlet`, `pos.menu`, `fo.transaction`), never the module. They are not wire ops: they never enter the hello, the alias table or `registry_hash`, and no frame can name them, so the hello of every pms profile stays byte-identical. The code renders the entries (`dl_agent_einvoice::sql::registry_ops_json`), `scripts/ops-registry/merge-module-ops.mjs` writes them, and the test `registry_ops` fails when the file and the code differ. Einvoice: 30 statement ops and 2 provisioning ops.

## Appendix C. Module SQL that is composed at run time (RT-2055 R3)

The membership module composes part of its SQL with `format!`: an `IN` list as long as its input, the columns an install has, the fields that changed. A statement of that kind is registered as its **template**: the text with `{name}` tokens, and each token declares what may stand there (`choice`, `param_list`, `ident`, `ident_list`, `value_list`, `set_list`, `expr`). The executor accepts a runtime text only when it is the template with every hole filled by what its kind allows; values never enter a hole, they are parameters. A parameter name ending in `#` declares a numbered family (`Codes#`: `Codes0`, `Codes1`, ...); `open_params` lets a statement carry a parameter per schema-probed column (names are identifiers the text uses; types are still checked). A stored-procedure call is a statement with `kind: proc` whose text is the procedure name. The sha256 of a template is the sha256 of the template text; the texts it can produce are covered by the pins of the builders (`membership.variants.tsv`), and a test shows each pinned builder variant is an instance of a registered template.

The module keeps building its text; the registry checks it (`Tx::stmt_checked`, `Tx::call_checked`). That is deliberate: the SQL stays byte-identical in both modes and the pins stay valid, at the price that the registry proves "nothing outside the registration reaches SQL Server" and not "the registry generated this text". Names: all membership ops run on SMILE_FO and are `fo.<domain>.<verb>.<sub>`; `membership` is never an area.

## Appendix D. Hotel Link is a front-office module of dl-agent (RT-2055 R4)

Owner decision 04/12: "Hotel Link is related to FO, so sharing dl-agent is right". Hotel Link stays a module of dl-agent (the `fo` family, the same agent as pms-site, arrival and membership); the split ordered by RT-2021 (the crate `dl-agent-hotellink` removed from the workspace in #298) is cancelled and the crate is back with its module registration, its `hl-enroll` tool, its self test, its legacy SQL source and its hub demo row. Two hotels run it on dl-agent 1.3.105 (modules sys, sql, hotellink); the config format, `queue.jsonl` and the hub protocol are unchanged, so the next release upgrades them in place.

Its SQL follows R2 and R3: 43 module ops on SMILE_FO named by SMILE domain (`fo.reservation.*`, `fo.room.*`, `fo.availability.*`, `fo.rate.*`, `fo.profile.*`, `fo.hotel.*`, never `hotellink`), profile `azolo-hotellink`, sha256 pins `hotellink.tsv` and `hotellink.variants.tsv`, setting `modules.hotellink.sql_mode` = `legacy` (default) | `registry`, recorded-wire diff test `recorded_wire_legacy_equals_registry`. The engine gains the parameter type `float` (the repository binds folio numbers and amounts as floats) and the hole `pos_set` (`, Col = @p2, Col2 = @p3` over the listed columns, for the folio diff `UPDATE`). Runbook `docs/runbooks/hotellink-registry-switch.md`.
