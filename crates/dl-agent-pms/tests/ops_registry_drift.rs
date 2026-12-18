//! RT-2055 drift tests for the op registry (`assets/ops-registry.json`, ADR 0013): the one place that defines
//! ops, names, profiles, aliases and limits. The embedded manifest and the agent constants are generated from it
//! (`go run -C tools/dlops . ops-registry generate`); these tests fail the build when any of them drift apart.

use std::collections::{BTreeMap, BTreeSet};

use dl_agent_pms::ops::EMBEDDED;
use dl_agent_pms::wire::{MAX_FRAME_BYTES, MAX_HELLO_OPS};
use dl_json::Value;

const REGISTRY: &str = include_str!("../assets/ops-registry.json");
/// Fields the registry adds to a manifest op; everything else is the manifest definition.
const REGISTRY_ONLY: [&str; 9] = [
    "name",
    "manifest_name",
    "manifest_index",
    "family",
    "area",
    "verb",
    "sub",
    "status",
    "into",
];

fn registry() -> Value {
    dl_json::parse(REGISTRY).expect("ops-registry.json parses")
}

fn arr<'a>(v: &'a Value, key: &str) -> &'a Vec<Value> {
    v[key]
        .as_array()
        .unwrap_or_else(|| panic!("{key} is not an array"))
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    match v[key].as_str() {
        Some(x) => x,
        None => panic!("{key} is not a string in {v:?}"),
    }
}

fn limit(reg: &Value, key: &str) -> usize {
    usize::try_from(
        reg["limits"][key]
            .as_u64()
            .unwrap_or_else(|| panic!("limits.{key} missing")),
    )
    .unwrap()
}

/// `^[a-z][a-zA-Z0-9]*(\.[a-zA-Z0-9]+)+$`, at most 100 characters (the clouds' frame rule without the `@ver`).
fn valid_name(n: &str) -> bool {
    let mut parts = n.split('.');
    let first = parts.next().unwrap_or("");
    let alnum = |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric());
    let rest: Vec<&str> = parts.collect();
    n.len() <= 100
        && first.chars().next().is_some_and(|c| c.is_ascii_lowercase())
        && alnum(first)
        && !rest.is_empty()
        && rest.iter().all(|p| alnum(p))
}

#[test]
fn registry_limits_match_the_agent_constants() {
    let reg = registry();
    assert_eq!(
        limit(&reg, "hello_max_ops"),
        MAX_HELLO_OPS,
        "registry hello_max_ops != agent MAX_HELLO_OPS"
    );
    assert_eq!(
        limit(&reg, "frame_max_bytes"),
        MAX_FRAME_BYTES,
        "registry frame_max_bytes != agent MAX_FRAME_BYTES"
    );
    assert_eq!(
        limit(&reg, "op_caps_check"),
        limit(&reg, "hello_max_ops"),
        "ctl.agents.op_caps CHECK must equal the hello cap (RT-2039)"
    );
}

#[test]
fn every_profile_hello_stays_within_75_percent_of_the_limits() {
    let reg = registry();
    let max_ops = limit(&reg, "hello_max_ops");
    let max_bytes = limit(&reg, "frame_max_bytes");
    let aliases = arr(&reg, "aliases");
    let profiles = reg["profiles"].as_object().expect("profiles");
    assert!(
        profiles.iter().count() >= 3,
        "smile-pms, azolo-pur and azolo-bo"
    );
    for (name, p) in profiles.iter() {
        let ops: BTreeSet<&str> = p["ops"]
            .as_array()
            .expect("profile ops")
            .iter()
            .map(|o| o.as_str().unwrap())
            .collect();
        let alias_names: Vec<&str> = aliases
            .iter()
            .filter(|a| ops.contains(s(a, "to")))
            .map(|a| s(a, "from"))
            .collect();
        let entries = ops.len() + alias_names.len();
        assert!(
            entries * 4 <= max_ops * 3,
            "profile {name}: hello {entries} entries + aliases is over 75% of {max_ops}"
        );
        let bytes: usize = ops
            .iter()
            .copied()
            .chain(alias_names.iter().copied())
            .map(|n| n.len() + 6)
            .sum();
        assert!(
            bytes * 4 <= max_bytes * 3,
            "profile {name}: hello is {bytes} bytes, over 75% of {max_bytes}"
        );
    }
}

#[test]
fn family_is_the_target_database() {
    let reg = registry();
    let fam = &reg["naming"]["family_is_target_db"];
    for o in arr(&reg, "ops") {
        let (name, family) = (s(o, "name"), s(o, "family"));
        assert!(
            name.starts_with(&format!("{family}.")),
            "{name}: name does not start with its family {family}"
        );
        if let Some(db) = o["target_db"].as_str() {
            assert_eq!(
                fam[family].as_str(),
                Some(db),
                "{name}: family {family} but target_db {db}"
            );
        }
    }
}

#[test]
fn names_are_strict_and_unique_across_names_and_aliases() {
    let reg = registry();
    let mut seen: BTreeMap<String, &str> = BTreeMap::new();
    let mut add = |n: &str, what: &'static str| {
        assert!(
            valid_name(n),
            "{what} {n:?} breaks ^[a-z][a-zA-Z0-9]*(\\.[a-zA-Z0-9]+)+$ or 100 chars"
        );
        if let Some(prev) = seen.insert(n.to_string(), what) {
            panic!("{n:?} is both {prev} and {what}");
        }
    };
    for o in arr(&reg, "ops") {
        add(s(o, "name"), "op name");
    }
    for a in arr(&reg, "aliases") {
        add(s(a, "from"), "alias");
    }
    for r in arr(&reg, "retired") {
        // a retired op with an alias is already counted as the alias; an in-process op has no alias
        if s(r, "status") == "in_process" {
            add(s(r, "manifest_name"), "in-process op");
        }
    }
}

/// RT-2055 phase 4: every name the field can send is a name or an alias: each op's manifest name is its own name
/// or an alias row that leads to it, each retired op with a keeper is an alias row too, and no alias is dated
/// differently.
#[test]
fn every_manifest_name_is_the_name_or_an_alias() {
    let reg = registry();
    let aliases: BTreeMap<&str, &str> = arr(&reg, "aliases")
        .iter()
        .map(|a| (s(a, "from"), s(a, "to")))
        .collect();
    assert_eq!(
        aliases.len(),
        arr(&reg, "aliases").len(),
        "an alias is listed twice"
    );
    for o in arr(&reg, "ops") {
        let (name, manifest) = (s(o, "name"), s(o, "manifest_name"));
        if manifest != name {
            assert_eq!(
                aliases.get(manifest).copied(),
                Some(name),
                "{manifest} was renamed to {name} but has no alias row"
            );
        }
    }
    for r in arr(&reg, "retired") {
        let manifest = s(r, "manifest_name");
        match r["into"].as_str() {
            Some(into) => assert_eq!(
                aliases.get(manifest).copied(),
                Some(into),
                "{manifest} merges into {into}"
            ),
            None => assert!(
                !aliases.contains_key(manifest),
                "{manifest} is in-process and has no keeper"
            ),
        }
    }
    let expected = arr(&reg, "ops")
        .iter()
        .filter(|o| s(o, "name") != s(o, "manifest_name"))
        .count()
        + arr(&reg, "retired")
            .iter()
            .filter(|r| r["into"].as_str().is_some())
            .count();
    assert_eq!(
        aliases.len(),
        expected,
        "an alias row without an op behind it"
    );
}

/// Old names reviewed to share their keeper's op although their SQL text differs (a subset select or the same rows,
/// ADR 0013). Adding one is a review decision: the keeper's SQL must answer the old caller.
const REVIEWED_MERGES: [&str; 15] = [
    "bo.pur.departments",
    "bo.pur.rvc",
    "fo.deposit.folios",
    "fo.discrepancy.occupiedFolios",
    "fo.inhouse.folioRows",
    "fo.lookup.balanceCodes",
    "fo.lookup.currencies",
    "fo.lookup.houseRooms",
    "fo.lookup.roomList",
    "fo.lookup.roomOos",
    "fo.lookup.wakeupDatabase",
    "fo.masterdata.balancecode",
    "fo.masterdata.packagecode",
    "fo.roomplan.rooms",
    "fo.settings.globalParam",
];

/// RT-2083: two manifest ops never resolve to one name (aliases are agent-wide, whatever the profile) unless they
/// run the same SQL or the merge was reviewed. `bo.inv.rcv*` and `bo.purRcv.*` once shared `bo.receiving.*`.
#[test]
fn no_two_ops_collide_on_one_name() {
    let reg = registry();
    let ops: BTreeMap<&str, &Value> = arr(&reg, "ops").iter().map(|o| (s(o, "name"), o)).collect();
    let mut collisions = Vec::new();
    for r in arr(&reg, "retired") {
        let Some(into) = r["into"].as_str() else {
            continue;
        };
        let from = s(r, "manifest_name");
        if r["calls"] != ops[into]["calls"] && !REVIEWED_MERGES.contains(&from) {
            collisions.push(format!(
                "{from} -> {into} ({})",
                s(ops[into], "manifest_name")
            ));
        }
    }
    // Every other alias is the rename of its target's own op, so it cannot collide.
    for a in arr(&reg, "aliases") {
        let (from, to) = (s(a, "from"), s(a, "to"));
        let renamed = s(ops[to], "manifest_name") == from;
        let merged = arr(&reg, "retired")
            .iter()
            .any(|r| s(r, "manifest_name") == from && r["into"].as_str() == Some(to));
        if !renamed && !merged {
            collisions.push(format!("{from} -> {to} has no op of its own behind it"));
        }
    }
    assert!(collisions.is_empty(), "alias collisions: {collisions:#?}");
}

#[test]
fn names_follow_family_area_verb_sub_with_closed_lists() {
    let reg = registry();
    let verbs: BTreeSet<&str> = arr(&reg, "verbs")
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    for o in arr(&reg, "ops") {
        let name = s(o, "name");
        let mut expect = format!("{}.{}.{}", s(o, "family"), s(o, "area"), s(o, "verb"));
        if let Some(sub) = o["sub"].as_str() {
            expect = format!("{expect}.{sub}");
        }
        assert_eq!(name, expect, "name must be family.area.verb[.sub]");
        let areas: BTreeSet<&str> = reg["areas"][s(o, "family")]
            .as_array()
            .expect("areas of family")
            .iter()
            .map(|a| a.as_str().unwrap())
            .collect();
        assert!(
            areas.contains(s(o, "area")),
            "{name}: area {} is not in the closed list",
            s(o, "area")
        );
        assert!(
            verbs.contains(s(o, "verb")),
            "{name}: verb {} is not in the closed list",
            s(o, "verb")
        );
    }
}

#[test]
fn aliases_and_profiles_point_at_real_ops() {
    let reg = registry();
    let names: BTreeSet<&str> = arr(&reg, "ops").iter().map(|o| s(o, "name")).collect();
    for a in arr(&reg, "aliases") {
        assert!(
            names.contains(s(a, "to")),
            "alias {} -> {} has no target op",
            s(a, "from"),
            s(a, "to")
        );
        assert_eq!(
            s(a, "until"),
            reg["alias_until"].as_str().unwrap(),
            "alias {} has another end date",
            s(a, "from")
        );
    }
    // Ops a module runs through the executor (RT-2055 R2): registered apart from the wire ops.
    let module_names: BTreeSet<&str> = reg["module_ops"]
        .as_array()
        .map(|a| a.iter().map(|o| s(o, "name")).collect())
        .unwrap_or_default();
    for (pname, p) in reg["profiles"].as_object().unwrap().iter() {
        let module = p["module"].as_str().is_some();
        for n in p["ops"].as_array().unwrap() {
            let n = n.as_str().unwrap();
            if module {
                assert!(
                    module_names.contains(n) && !names.contains(n),
                    "module profile {pname} names {n}, which is not a module-only op"
                );
            } else {
                assert!(names.contains(n), "profile {pname} names unknown op {n:?}");
            }
        }
    }
    for r in arr(&reg, "retired") {
        if let Some(into) = r["into"].as_str() {
            assert!(
                names.contains(into),
                "retired {} merges into unknown {into}",
                s(r, "manifest_name")
            );
        }
    }
}

#[test]
fn embedded_manifest_is_generated_from_the_registry() {
    let reg = registry();
    let embedded = dl_json::parse(EMBEDDED).expect("embedded manifest parses");
    for key in [
        "manifest_version",
        "allowlist_hash",
        "procs",
        "tables",
        "excluded_proc_patterns",
    ] {
        assert_eq!(
            embedded[key], reg["manifest"][key],
            "manifest header {key} drifted: run tools/dlops (ops-registry generate)"
        );
    }
    let mut from_registry: BTreeMap<usize, Value> = BTreeMap::new();
    for o in arr(&reg, "ops").iter().chain(arr(&reg, "retired")) {
        let idx = usize::try_from(o["manifest_index"].as_u64().expect("manifest_index")).unwrap();
        let mut def = dl_json::Map::new();
        def.insert(
            "name".to_string(),
            Value::String(s(o, "manifest_name").to_string()),
        );
        for (k, v) in o.as_object().unwrap().iter() {
            if !REGISTRY_ONLY.contains(&k.as_str()) {
                def.insert(k.clone(), v.clone());
            }
        }
        assert!(
            from_registry.insert(idx, Value::Object(def)).is_none(),
            "manifest_index {idx} used twice"
        );
    }
    let embedded_ops = arr(&embedded, "ops");
    assert_eq!(
        from_registry.len(),
        embedded_ops.len(),
        "registry holds a different number of ops than the embedded manifest"
    );
    for (i, e) in embedded_ops.iter().enumerate() {
        assert_eq!(
            from_registry.get(&i),
            Some(e),
            "op {} drifted from the registry: run tools/dlops (ops-registry generate)",
            s(e, "name")
        );
    }
}

#[test]
fn registry_counts_are_the_adr_numbers() {
    let reg = registry();
    let retired = arr(&reg, "retired");
    let count = |st: &str| retired.iter().filter(|r| s(r, "status") == st).count();
    assert_eq!(
        count("merged"),
        15,
        "ADR 0013: 16 merges, less fo.discrepancy.rooms (un-merged, RT-1711)"
    );
    assert_eq!(
        count("duplicate"),
        0,
        "ADR 0013: the 20 bo.inv.rcv* ops call other procs than bo.purRcv.*, so they are their own ops (RT-2083)"
    );
    assert_eq!(
        count("in_process"),
        6,
        "ADR 0013: 4 in-process ops dropped from hello, plus the 2 fo.coCheckList.* ops (RT-2055 phase 4)"
    );
    assert_eq!(
        arr(&reg, "ops").len(),
        815,
        "3 bo.inventory.get.foDepletionSource / post.foDepletion / reopen.foDepletion site procs SMILE_Bo_InvDepletionFoSourceRun / FoPostRun / FoReopenRun, the FO stock depletion preview read and the keyed FO post / reopen of an agent tenant (RT-3026 slice 3 D) on top of: 4 bo.inventory.get.depletionSource / get.depletionStock / post.depletion / reopen.depletion site procs SMILE_Bo_InvDepletionSourceRun / StockRun / PostRun / ReopenRun, the POS stock depletion preview reads and the keyed post / reopen of an agent tenant (RT-3026 slice 3 C) on top of: 2 bo.inventory.get.depletionSettings / list.depletions site procs SMILE_Bo_InvDepletionSettingsRun / SMILE_Bo_InvDepletionsRun, the stock depletion settings and the depletion log reads of an agent tenant (RT-3026 slice 3) on top of: 4 bo.inventory.list.rcvHandoffQueue / get.rcvHandoffPo / list.rcvHandoffs / handoff.receipt site procs SMILE_Pur_BoRcvQueueRun / PoRun / ListRun / HandoffRun, the keyed PUR receiving handoff to the BO of an agent tenant (RT-3026 slice 2) on top of: 2 bo.ar.save.statement / bo.ar.list.statementBatch site procs SMILE_Bo_ArapStatement / SMILE_Bo_ArapStatementBatch, the keyed AR statement run, statement e-mail claim / close and opt-out and the statement batch pick (RT-3025 slice 8) on top of: 4 bo.fixedAsset depreciation-run procs SMILE_Bo_FaGetDeprGroups (set 4: the script version) / FaGetDeprCheck / FaGetDeprRuns and the keyed write FaDeprPost, the month-end depreciation run on a site (RT-3028 slice 2) on top of: 3 bo.fixedAsset read procs SMILE_Bo_FaGetDepreciation / FaGetAssetCard / FaGetAsset, the fixed-asset inquiry on a site (RT-3028) on top of: 1 bo.inventory.get.stockHandoffScriptVersion site proc SMILE_Pur_BoHandoffScriptVersion, the version gate of the stock handoff (RT-3026 review) on top of: 3 bo.inventory.list.stockHandoffQueue / list.stockHandoffs / handoff.stockVoucher site procs SMILE_Pur_BoHandoffQueueRun / ListRun / Run, the PUR store voucher handoff to the BO of an agent tenant, keyed (RT-3026) on top of: 1 bo.ar.save.document (RT-3025) + 1 fo.report.list.autoPostCodes select (TransactionCode where AutoPost = 9) for BO report 19 Rpt_checkDoubleAR (RT-3024) on top of: 1 bo.ap.list.paymentList select (APInvoicePayment, ReceivingHeader, CLIENT) for BO report 2 APrptPaymentList (RT-3024) on top of: 2 bo.ar.save.ems / bo.ar.list.glPullable site procs SMILE_Bo_ArapEmsStamp / SMILE_Bo_ArapGlPullable, the keyed EMS number stamp and the from-GL pull list (RT-3025) on top of: 2 fo.stay.update.checkIn / checkOut site procs SMILE_Fo_CheckIn / SMILE_Fo_CheckOut, the check-in and check-out writes of the azolo FO E2E in one site transaction each (RT-2978 round 2) on top of: 1 fo.reservation.create.booking site proc SMILE_Fo_CreateReservation, one individual reservation folio in one site transaction for the azolo FO E2E (RT-2978) on top of: 1 bo.ar.save.master site proc SMILE_Bo_ArapMasterSave, the keyed AR/AP class code, account group and client number counter saves (RT-3025) on top of: 1 bo.ar.apply.documents site proc SMILE_Bo_ArapApply, the versioned AR/AP apply and FIFO apply (RT-3025) on top of: 1 bo.ar.get.scriptVersion site proc read SMILE_Bo_ArapScriptVersion, the AR/AP site script version the azolo-bo switches compare (RT-3025) on top of: 1 bo.ar.delete.application site proc SMILE_Bo_ArapUnapply, the versioned AR/AP unapply (RT-3025) on top of: 1 bo.ar.get.versions site proc read SMILE_Bo_ArapVersions, the document / client / master versions of an AR/AP command (RT-3025) on top of: 1 bo.inventory.list.receivingLines select (ReceivingHeader + ReceivingDetail) for BO reports 59, 60 and 70 (RT-3024) on top of: 5 bo.gl site procs of the 454 trial balance (bo.gl.get.trialBalance) and the GL allocation log (bo.gl.list.allocLog, get.allocLogRows, create.allocLog, delete.allocLog, RT-3020) on top of: 4 fo.report.list.productionForecast / tenDayForecast / resForecast / dailyOccupancyPace proc reads of the vendor rptProductionForecast / rpt4DaysForecast / rptResForecast / rptRoomReservationStsQK (RT-1881) on top of: 4 report 94 client statement reads (bo.ar.list.statementClient, fo.report.list.statementFolios|statementLines|statementGroups, RT-1827) on top of: 1 bo.ap.list.movement proc read of the vendor APrptMovement (RT-2994) on top of: 6 bo.fixedAsset department / location master ops (RT-3028) on top of: 1 bo.po.list.lineFacts proc read for the azolo-pur report engine (RT-3264) on top of: 22 BO report reads (RT-3024: DR detail and budget, tax invoices and definitions, invoice clients, month balances, AR applications, FA posts, stock ranges) on top of: 3 daily revenue list reads fo.report.list.drDetailTable / postedItemRevenue / clientSegments (RT-3208) on top of: 3 bo.gl aggregate reads trnAgg / relAgg / closingTypes for BO reports 47-56 and 58 (RT-3024) on top of: 10 bo.is VAT / CIT / interface setting / account map procs (RT-3106) on top of: 2 daily revenue selects (RT-2927) on top of: 10 bo.is AR payment map / POS database / tax definition procs (RT-3019) on top of: 3 bo.is.foTrnEdit* FO override procs (RT-3019) on top of: 35 BO report reads (RT-1827) + 8 revenue report procs + the salesperson stays select (RT-2869) on top of: 6 member lookup selects (RT-2779) on top of: 8 telephone / breakfast card selects (RT-2712) on top of: bo.receiving.list.reportLines (RT-2737) on top of: 3 fo.reservation.list.page|names|balances (RT-2695) on top of: 20 bo.inv.rcv* un-merged (RT-2083) on top of: 593 manifest ops + bo.purSec.options - 40 retired + 18 fo.lookup.* reads azolo-pms calls (RT-2055 phase 4) + 16 bo.gl (RT-1991) + 4 bo.security rights / report grants (RT-1856) + 8 RT-1711 fo.lookup selects + fo.discrepancy.rooms un-merged (RT-1711) + bo.pur.itemsAfter and bo.pur.poAfter (RT-2274) + bo.purStr.handoff and bo.purStr.reopen (RT-1858)"
    );
}

/// RT-2274: bo.pur.items reads the whole ItemDef capped at 5000 rows, so a site with more items is refused as
/// maybe-truncated. bo.pur.itemsAfter is the same 24-column read in ICode key windows (ICode > @after, ORDER BY
/// ICode, 5000 a page) for the azolo-pur profile; read-only, one parameterised select.
#[test]
fn pur_items_after_is_the_items_read_in_icode_windows() {
    let reg = registry();
    let ops = arr(&reg, "ops");
    let by_manifest = |m: &str| {
        ops.iter()
            .find(|o| s(o, "manifest_name") == m)
            .unwrap_or_else(|| panic!("{m} is an active op"))
    };
    let items = by_manifest("bo.pur.items");
    let after = by_manifest("bo.pur.itemsAfter");
    assert_eq!(s(after, "name"), "bo.inventory.list.itemDefsAfter");
    assert_eq!(s(after, "kind"), "read");
    assert_eq!(s(after, "target_db"), "SMILE_BO");
    assert_eq!(after["idempotent"].as_bool(), Some(true));
    let calls = arr(after, "calls");
    assert_eq!(calls.len(), 1);
    let sel = &calls[0]["select"];
    assert_eq!(s(sel, "table"), "ItemDef");
    assert_eq!(
        arr(sel, "columns"),
        arr(&items["calls"][0]["select"], "columns")
    );
    assert_eq!(arr(sel, "columns").len(), 24);
    let w = arr(sel, "where");
    assert_eq!(w.len(), 1);
    assert_eq!(s(&w[0], "column"), "ICode");
    assert_eq!(s(&w[0], "op"), ">");
    let p = &w[0]["param"];
    assert_eq!(
        (s(p, "name"), s(p, "type"), s(p, "arg"), p["size"].as_i64()),
        ("after", "varchar", "after", Some(20))
    );
    let order: Vec<&str> = arr(sel, "order_by")
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    assert_eq!(order, ["ICode"]);
    assert_eq!(sel["max_rows"].as_i64(), Some(5000));
    assert!(
        arr(&reg["profiles"]["azolo-pur"], "ops")
            .iter()
            .any(|n| n.as_str() == Some("bo.inventory.list.itemDefsAfter"))
    );
    assert!(
        arr(&reg, "aliases")
            .iter()
            .any(|a| s(a, "from") == "bo.pur.itemsAfter"
                && s(a, "to") == "bo.inventory.list.itemDefsAfter")
    );
}

/// RT-2274: bo.pur.po reads a PODate / POID window capped at 5000 rows with no ORDER BY, so a year of 5000 or more POs is
/// refused as maybe-truncated. bo.pur.poAfter is the same 23-column read in POID key windows (PODate >= @fromDate,
/// POID > @after, POID <= @toPo, ORDER BY POID, 5000 a page) for the azolo-pur profile.
#[test]
fn pur_po_after_is_the_po_read_in_poid_windows() {
    let reg = registry();
    let ops = arr(&reg, "ops");
    let by_manifest = |m: &str| {
        ops.iter()
            .find(|o| s(o, "manifest_name") == m)
            .unwrap_or_else(|| panic!("{m} is an active op"))
    };
    let po = by_manifest("bo.pur.po");
    let after = by_manifest("bo.pur.poAfter");
    assert_eq!(s(after, "name"), "bo.po.list.headersAfter");
    assert_eq!(s(after, "kind"), "read");
    assert_eq!(s(after, "target_db"), "SMILE_BO");
    let sel = &arr(after, "calls")[0]["select"];
    assert_eq!(s(sel, "table"), "tmpPO");
    assert_eq!(
        arr(sel, "columns"),
        arr(&po["calls"][0]["select"], "columns")
    );
    let w: Vec<(&str, &str, &str, &str)> = arr(sel, "where")
        .iter()
        .map(|f| {
            (
                s(f, "column"),
                s(f, "op"),
                s(&f["param"], "arg"),
                s(&f["param"], "type"),
            )
        })
        .collect();
    assert_eq!(
        w,
        [
            ("PODate", ">=", "fromDate", "date"),
            ("POID", ">", "after", "bigint"),
            ("POID", "<=", "toPo", "bigint")
        ]
    );
    let order: Vec<&str> = arr(sel, "order_by")
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    assert_eq!(order, ["POID"]);
    assert_eq!(sel["max_rows"].as_i64(), Some(5000));
    assert!(
        arr(&reg["profiles"]["azolo-pur"], "ops")
            .iter()
            .any(|n| n.as_str() == Some("bo.po.list.headersAfter"))
    );
}

/// RT-1711 S2: fo.discrepancy.rooms is its own op again, not an alias of fo.housekeeping.list.rooms. The keeper
/// reads ten Room columns and the cloud's housekeeping decoder turns a NULL HSKPOccupied into false, while the
/// vendor GetDiscrepancyNumber counts a room with a NULL flag on neither side; the discrepancy read needs the NULL.
#[test]
fn discrepancy_rooms_is_not_merged_into_the_housekeeping_rooms() {
    let reg = registry();
    let op = arr(&reg, "ops")
        .iter()
        .find(|o| s(o, "manifest_name") == "fo.discrepancy.rooms")
        .expect("fo.discrepancy.rooms is an active op");
    assert_eq!(s(op, "name"), "fo.housekeeping.list.discrepancyRooms");
    let columns: Vec<&str> = arr(&op["calls"][0]["select"], "columns")
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    assert_eq!(columns, ["RoomCode", "HSKPOccupied"]);
    assert!(
        arr(&reg, "retired")
            .iter()
            .all(|r| s(r, "manifest_name") != "fo.discrepancy.rooms")
    );
    assert!(
        arr(&reg["profiles"]["smile-pms"], "ops")
            .iter()
            .any(|n| n.as_str() == Some("fo.housekeeping.list.discrepancyRooms"))
    );
}

/// Project names an area must never carry: the agent has three parts (fo, pos, bo) and the projects only list ops.
const PROJECT_TOKENS: [&str; 6] = ["pur", "pms", "bo", "checkin", "pda", "einvoice"];
/// Generic buckets that hide the domain.
const BUCKET_AREAS: [&str; 4] = ["lookup", "masterdata", "misc", "common"];

#[test]
fn areas_are_smile_domains_never_project_names_or_buckets() {
    let reg = registry();
    let mut used: BTreeSet<(String, String)> = BTreeSet::new();
    for o in arr(&reg, "ops") {
        used.insert((s(o, "family").to_string(), s(o, "area").to_string()));
    }
    let mut listed: BTreeSet<(String, String)> = BTreeSet::new();
    for (family, list) in reg["areas"].as_object().expect("areas").iter() {
        for a in list.as_array().expect("area list") {
            let area = a.as_str().unwrap();
            let lower = area.to_ascii_lowercase();
            for token in PROJECT_TOKENS {
                assert!(
                    lower != token && !lower.starts_with(token),
                    "{family}.{area}: an area is a SMILE domain, not a project name ({token})"
                );
            }
            assert!(
                !BUCKET_AREAS.contains(&lower.as_str()),
                "{family}.{area}: a generic bucket hides the domain"
            );
            listed.insert((family.clone(), area.to_string()));
        }
    }
    assert_eq!(
        listed, used,
        "the closed area list must be exactly the areas the ops use"
    );
}

/// RT-2055 phase 1c: the object of an op never restates its area (fo.room.list, not fo.room.list.rooms). An object
/// stays only when dropping it would collide with another op of the same area and verb.
#[test]
fn objects_never_restate_the_area() {
    let reg = registry();
    let names: BTreeSet<String> = arr(&reg, "ops")
        .iter()
        .map(|o| s(o, "name").to_string())
        .collect();
    for o in arr(&reg, "ops") {
        let Some(sub) = o["sub"].as_str() else {
            continue;
        };
        let area = s(o, "area");
        let low = sub.to_ascii_lowercase();
        let rest = low.strip_prefix(area);
        let restates = rest == Some("")
            || rest == Some("s")
            || (rest.is_some() && sub[area.len()..].starts_with(|c: char| c.is_ascii_uppercase()));
        if !restates {
            continue;
        }
        let tail = if rest == Some("") || rest == Some("s") {
            String::new()
        } else {
            format!(
                "{}{}",
                sub[area.len()..area.len() + 1].to_ascii_lowercase(),
                &sub[area.len() + 1..]
            )
        };
        let shorter = if tail.is_empty() {
            format!("{}.{}.{}", s(o, "family"), area, s(o, "verb"))
        } else {
            format!("{}.{}.{}.{tail}", s(o, "family"), area, s(o, "verb"))
        };
        assert!(
            names.contains(&shorter),
            "{}: object restates the area {area}; rename to {shorter}",
            s(o, "name")
        );
    }
}

/// RT-2695: fo.reservation.list ran rptReservMasterList whole (18,750 rows over 92 days, a refused read, then the
/// cloud's halving: 13 reads, 15 s). The replacement is three selects keyed by the same FolioNum window, so the
/// cloud reads a window of folios, their active guests and their balances (summed by the site) and joins them.
#[test]
fn reservation_list_page_names_and_balances_share_one_folio_window() {
    let reg = registry();
    for sub in ["page", "names", "balances"] {
        let name = format!("fo.reservation.list.{sub}");
        let op = arr(&reg, "ops")
            .iter()
            .find(|o| s(o, "name") == name)
            .unwrap_or_else(|| panic!("{name} is not in the registry"));
        assert_eq!(s(op, "kind"), "read");
        let select = &arr(op, "calls")[0]["select"];
        let wheres: Vec<(String, String, String)> = arr(select, "where")
            .iter()
            .map(|w| {
                (
                    s(w, "column").to_string(),
                    s(w, "op").to_string(),
                    s(&w["param"], "name").to_string(),
                )
            })
            .collect();
        for want in [
            ("FolioNum", ">=", "folioFrom"),
            ("FolioNum", "<=", "folioTo"),
        ] {
            assert!(
                wheres
                    .iter()
                    .any(|(c, o, p)| (c.as_str(), o.as_str(), p.as_str()) == want),
                "{name} lacks {want:?}"
            );
        }
        assert_eq!(select["max_rows"].as_f64(), Some(10000.0), "{name}");
    }
    let page = arr(&reg, "ops")
        .iter()
        .find(|o| s(o, "name") == "fo.reservation.list.page")
        .unwrap();
    let cols: Vec<&str> = arr(&arr(page, "calls")[0]["select"], "columns")
        .iter()
        .map(|c| c.as_str().unwrap())
        .collect();
    assert!(cols.contains(&"ReservationTime") && cols.contains(&"FolioNum"));
}
