use super::*;
use crate::ops::Manifest;

fn reg() -> Registry {
    Registry::parse(EMBEDDED, "2026-12-04").unwrap()
}

#[test]
fn ymd_is_the_utc_calendar_day() {
    assert_eq!(ymd(0), "1970-01-01");
    assert_eq!(ymd(1800000000), "2027-01-15");
    assert_eq!(ymd(1835481599), "2028-02-29");
    assert_eq!(today_utc().len(), 10);
}

#[test]
fn every_manifest_name_resolves_and_inherits_the_op_version() {
    let r = reg();
    let m = Manifest::load().unwrap();
    assert_eq!(r.ops().len(), 808);
    for op in &m.ops {
        match r.resolve(&op.name) {
            Some(Resolved::Op(n)) => assert_eq!(r.op(&n).unwrap().contract_ver, op.contract_ver),
            Some(Resolved::Alias { to }) => {
                assert_eq!(
                    r.op(&to).unwrap().contract_ver,
                    op.contract_ver,
                    "{}",
                    op.name
                );
            }
            Some(Resolved::InProcess) => assert!(op.calls.is_empty(), "{}", op.name),
            None => panic!("{} resolves to nothing", op.name),
        }
    }
}

#[test]
fn registry_aliases_are_kept_and_the_unaliased_renames_are_derived() {
    let r = reg();
    // fo.hotelDate.get was renamed without an alias row in the registry; the field still sends it.
    assert_eq!(
        r.resolve("fo.hotelDate.get"),
        Some(Resolved::Alias {
            to: "fo.hotel.get.date".into()
        })
    );
    assert_eq!(
        r.resolve("fo.hotel.get.date"),
        Some(Resolved::Op("fo.hotel.get.date".into()))
    );
    assert_eq!(r.canonical("fo.hotelDate.get"), "fo.hotel.get.date");
    assert_eq!(r.canonical("nope.not.here"), "nope.not.here");
    assert_eq!(
        r.manifest_name("fo.hotel.get.date"),
        Some("fo.hotelDate.get")
    );
    assert_eq!(r.manifest_name("fo.hotelDate.get"), None);
    // A merged op leads to its keeper.
    assert_eq!(
        r.resolve("bo.pur.departments"),
        Some(Resolved::Alias {
            to: "bo.fixedAsset.list.departments".into()
        })
    );
    // An op azolo-pms calls that the registry lacked before phase 4.
    assert_eq!(
        r.resolve("fo.lookup.userDefine3"),
        Some(Resolved::Alias {
            to: "fo.profile.list.userDefine3".into()
        })
    );
    for n in [
        "pos.checkVersion.get",
        "fo.folioLogDef.list",
        "fo.coCheckList.get",
        "fo.coCheckList.save",
    ] {
        assert_eq!(r.resolve(n), Some(Resolved::InProcess));
    }
}

#[test]
fn an_alias_past_its_date_stops_resolving() {
    let r = Registry::parse(EMBEDDED, "2027-02-28").unwrap();
    assert!(matches!(
        r.resolve("fo.hotelDate.get"),
        Some(Resolved::Alias { .. })
    ));
    let r = Registry::parse(EMBEDDED, "2027-03-01").unwrap();
    assert_eq!(r.resolve("fo.hotelDate.get"), None);
    assert_eq!(r.canonical("fo.hotelDate.get"), "fo.hotelDate.get");
    assert!(r.aliases().is_empty());
    assert_eq!(r.hello_ops(&r.effective(None, &[]).unwrap()).len(), 808);
}

#[test]
fn profiles_narrow_and_allowed_ops_only_narrow_further() {
    let r = reg();
    assert_eq!(r.effective(None, &[]).unwrap().len(), 808);
    let pms = r.effective(Some("smile-pms"), &[]).unwrap();
    assert_eq!(pms.len(), 371);
    // An old name in allowed_ops counts as the op it leads to.
    let one = r
        .effective(Some("smile-pms"), &["fo.hotelDate.get".into()])
        .unwrap();
    assert_eq!(one, ["fo.hotel.get.date"]);
    // Outside the profile: refused, naming the entry.
    let out = r
        .effective(Some("azolo-pur"), &["fo.hotelDate.get".into()])
        .unwrap_err();
    assert!(
        out.contains("outside profile azolo-pur") && out.contains("fo.hotelDate.get"),
        "{out}"
    );
    assert!(
        r.effective(Some("nope"), &[])
            .unwrap_err()
            .contains("not in the registry")
    );
    assert!(
        r.effective(None, &["x.y.z".into()])
            .unwrap_err()
            .contains("does not run")
    );
}

#[test]
fn hello_lists_new_names_then_the_old_names_of_the_same_ops() {
    let r = reg();
    let set = r
        .effective(Some("smile-pms"), &["fo.hotelDate.get".into()])
        .unwrap();
    assert_eq!(
        r.hello_ops(&set),
        ["fo.hotel.get.date@1", "fo.hotelDate.get@1"]
    );
    for e in r.hello_ops(&r.effective(None, &[]).unwrap()) {
        assert!(crate::pat::is_op_cap(&e), "{e}");
    }
}

/// RT-3639: a profiled hello (what every deployed agent sends) stays within 75 percent of the cap; the unprofiled
/// union hello (every op plus every alias, 1500 entries at 800 ops + 700 aliases) within 90 percent. The hard cap
/// (2000) is mirrored in the clouds' `AGENT_MAX_HELLO_OPS` and the `ctl.agents.op_caps` CHECK, so it is not raised here.
#[test]
fn hello_size_per_profile_with_aliases_stays_within_the_cap_headroom() {
    let r = reg();
    let raw = dl_json::parse(EMBEDDED).unwrap();
    let max_bytes = usize::try_from(raw["limits"]["frame_max_bytes"].as_u64().unwrap()).unwrap();
    let mut names: Vec<Option<&str>> = r.profile_names().into_iter().map(Some).collect();
    names.push(None);
    assert!(names.len() >= 4);
    for p in names {
        let set = r.effective(p, &[]).unwrap();
        let hello = r.hello_ops(&set);
        let bytes: usize = hello.iter().map(|e| e.len() + 3).sum();
        eprintln!(
            "hello {p:?}: {} ops, {} with aliases, {bytes} bytes",
            set.len(),
            hello.len()
        );
        let (num, den) = if p.is_some() { (3, 4) } else { (9, 10) };
        assert!(
            hello.len() * den <= r.hello_max_ops * num,
            "{p:?}: {} entries",
            hello.len()
        );
        assert!(bytes * 4 <= max_bytes * 3, "{p:?}: {bytes} bytes");
        assert!(hello.len() > set.len());
    }
}

/// RT-3639: 200 more ops on top of the unprofiled union hello still pass the agent-side hello validation (cap 2000
/// entries) and stay far below the frame limit.
#[test]
fn unprofiled_hello_with_200_more_ops_stays_under_the_wire_limits() {
    let r = reg();
    let mut hello = r.hello_ops(&r.effective(None, &[]).unwrap());
    let before = hello.len();
    hello.extend((0..200).map(|i| format!("bo.fa.extra.op{i}@1")));
    let bytes: usize = hello.iter().map(|e| e.len() + 3).sum();
    eprintln!(
        "RT-3639 hello: {before} -> {} entries, {bytes} bytes",
        hello.len()
    );
    assert!(hello.len() <= crate::wire::MAX_HELLO_OPS);
    assert!(hello.len() * 10 <= r.hello_max_ops * 9);
    assert!(bytes * 100 <= crate::wire::MAX_FRAME_BYTES);
    let ops: Vec<String> = hello.iter().map(|e| format!("\"{e}\"")).collect();
    let js = format!(
        r#"{{"type":"hello","protocol":1,"agent_version":"dl-agent-1","schema_version":0,"contract_max":1,"ops":[{}]}}"#,
        ops.join(",")
    );
    assert!(crate::wire::decode_json(js.as_bytes()).is_ok());
}

/// RT-2083: azolo-bo's `bo.inv.rcv*` ops run their own BO procedures. Merged into the PUR receiving names, a BO call
/// reached SMILE_Pur_* SQL.
#[test]
fn bo_receiving_ops_keep_their_own_sql_and_never_share_a_pur_name() {
    let r = reg();
    let m = Manifest::load().unwrap();
    let bo = r.effective(Some("azolo-bo"), &[]).unwrap();
    let bo_hello = r.hello_ops(&bo);
    let pur = r.effective(Some("azolo-pur"), &[]).unwrap();
    let old: Vec<&str> = m
        .ops
        .iter()
        .map(|o| o.name.as_str())
        .filter(|n| n.starts_with("bo.inv.rcv"))
        .collect();
    assert_eq!(old.len(), 21);
    for name in old {
        let new = r.canonical(name).to_owned();
        assert_eq!(r.manifest_name(&new), Some(name), "{name} runs other SQL");
        assert!(bo.contains(&new), "{name}: {new} is not in azolo-bo");
        assert!(!pur.contains(&new), "{name}: {new} is also in azolo-pur");
        assert!(
            bo_hello.iter().any(|h| h.split('@').next() == Some(name)),
            "{name} is not in the azolo-bo hello"
        );
    }
    // The cloud sends the new name first when the hello lists it, so a BO hello must not list a PUR one.
    assert!(bo_hello.iter().all(|h| !h.starts_with("bo.purRcv.")));
    for h in &bo_hello {
        let n = h.split('@').next().unwrap();
        if n.starts_with("bo.receiving.") {
            let manifest = r.manifest_name(r.canonical(n)).unwrap();
            assert!(!manifest.starts_with("bo.purRcv."), "{n} runs {manifest}");
        }
    }
    assert_eq!(
        r.manifest_name("bo.receiving.list.entry"),
        Some("bo.purRcv.entryList")
    );
    assert!(pur.contains(&"bo.receiving.list.entry".to_owned()));
    assert!(bo.contains(&"bo.fixedAsset.list.departments".to_owned()));
    assert!(pur.contains(&"bo.fixedAsset.list.departments".to_owned()));
}

#[test]
fn a_registry_with_a_clashing_alias_is_refused() {
    let bad = EMBEDDED.replacen("\"aliases\": [", "\"aliases\": [{\"from\": \"fo.hotel.get.date\", \"to\": \"fo.hotel.get.date\", \"until\": \"2027-02-28\"},", 1);
    assert!(
        Registry::parse(&bad, "2026-12-04")
            .unwrap_err()
            .contains("also an op name")
    );
}

/// The definition written in the registry's `meta` block is the one the agent computes.
#[test]
fn registry_hash_is_the_documented_sha256_of_the_sorted_names() {
    let raw = dl_json::parse(EMBEDDED).unwrap();
    assert!(
        raw["meta"]["registry_hash"]
            .as_str()
            .unwrap()
            .contains("sorted ascending")
    );
    let mut names: Vec<&str> = raw["ops"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(reg().hash, crate::sha256_hex(names.join("\n").as_bytes()));
}

/// RT-2055 R2/R3/R4 and RT-2017 R5-R6c: the ops a module runs through the executor are registered and
/// profiled (`module_ops`, profiles `azolo-einvoice`, `azolo-membership`, `azolo-hotellink` and
/// `azolo-pda-order`) but are not wire ops: no
/// hello, alias or `registry_hash` of any pms profile moves.
#[test]
fn module_ops_never_reach_a_hello_or_the_registry_hash() {
    let r = reg();
    // The hash and the op count of the registry before module ops existed.
    assert_eq!(
        r.hash,
        "9e9eee02623e44c84dbc98a6e91827fadb69788c5e50dd6fd6665aad4c9014ae"
    );
    assert_eq!(r.ops().len(), 808);
    assert_eq!(r.module_ops().len(), 32 + 79 + 43 + 166);
    assert_eq!(r.profile_names(), ["azolo-bo", "azolo-pur", "smile-pms"]);
    let names = r.module_profile("azolo-einvoice").unwrap();
    assert_eq!(names.len(), 32);
    assert!(names.iter().all(|n| r.module_op(n).is_some()));
    assert!(r.module_op("fo.folio.list.pendingInvoices").is_some());
    let membership = r.module_profile("azolo-membership").unwrap();
    assert_eq!(membership.len(), 79);
    assert!(membership.iter().all(|n| r.module_op(n).is_some()));
    assert!(r.module_op("fo.folio.list.lookup").is_some());
    let hotellink = r.module_profile("azolo-hotellink").unwrap();
    assert_eq!(hotellink.len(), 43);
    assert!(hotellink.iter().all(|n| r.module_op(n).is_some()));
    assert!(r.module_op("fo.reservation.list.liveFolios").is_some());
    let pda_order = r.module_profile("azolo-pda-order").unwrap();
    assert_eq!(pda_order.len(), 166);
    assert!(pda_order.iter().all(|n| r.module_op(n).is_some()));
    assert!(r.module_op("fo.hotel.get.currentDate").is_some());
    assert!(r.module_op("pos.check.close.bill").is_some());
    assert!(r.module_op("bo.ar.post.invoice").is_some());
    // No module op resolves as a wire op or an alias: a frame cannot name one.
    for n in names
        .iter()
        .chain(membership.iter())
        .chain(hotellink.iter())
        .chain(pda_order.iter())
    {
        assert!(r.resolve(n).is_none(), "{n}");
        assert!(r.op(n).is_none(), "{n}");
    }
    // The same registry without module_ops and its profile hands out the same hellos.
    let mut raw = dl_json::parse(EMBEDDED).unwrap();
    let obj = raw.as_object_mut().unwrap();
    assert!(obj.remove("module_ops").is_some());
    for module_profile in [
        "azolo-einvoice",
        "azolo-membership",
        "azolo-hotellink",
        "azolo-pda-order",
    ] {
        assert!(
            obj.get_mut("profiles")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .remove(module_profile)
                .is_some()
        );
    }
    let before = Registry::parse(&dl_json::to_string(&raw), "2026-12-04").unwrap();
    assert!(before.module_ops().is_empty());
    assert_eq!(before.hash, r.hash);
    let mut profiles: Vec<Option<&str>> = r.profile_names().into_iter().map(Some).collect();
    profiles.push(None);
    for p in profiles {
        let (a, b) = (
            r.effective(p, &[]).unwrap(),
            before.effective(p, &[]).unwrap(),
        );
        assert_eq!(a, b, "{p:?}");
        assert_eq!(r.hello_ops(&a), before.hello_ops(&b), "{p:?}");
    }
}

#[test]
fn a_module_op_that_clashes_or_names_the_wrong_database_is_refused() {
    let first = "\"fo.folio.list.pendingInvoices\"";
    // The module op list starts after the retired ops; the profile names the op earlier.
    let at = EMBEDDED.find("\"module_ops\"").unwrap();
    let (head, tail) = EMBEDDED.split_at(at);
    // An existing wire name.
    let clash = format!("{head}{}", tail.replacen(first, "\"fo.hotel.get.date\"", 1));
    assert!(
        Registry::parse(&clash, "2026-12-04")
            .unwrap_err()
            .contains("clashes")
    );
    // The family is not the database.
    let wrong = format!(
        "{head}{}",
        tail.replacen(
            "\"target_db\": \"SMILE_FO\"",
            "\"target_db\": \"SMILE_BO\"",
            1
        )
    );
    assert!(
        Registry::parse(&wrong, "2026-12-04")
            .unwrap_err()
            .contains("family")
    );
    // A profile naming an op that no module registered.
    let ghost = EMBEDDED.replacen(first, "\"fo.folio.get.nothing\"", 1);
    assert!(
        Registry::parse(&ghost, "2026-12-04")
            .unwrap_err()
            .contains("names no einvoice op")
    );
}
