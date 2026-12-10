//! The membership ops of `ops-registry.json` (`module_ops`, profile `azolo-membership`) are what the
//! code registers (RT-2055 R3), the statement texts are the pinned ones, and the names follow the
//! registry's closed lists. Refresh the registry on purpose:
//! `DL_DUMP_MODULE_OPS=/tmp/membership-ops.json cargo test -p dl-agent-membership --test registry_ops`
//! then `node scripts/ops-registry/merge-module-ops.mjs /tmp/membership-ops.json`.

use std::path::Path;

use dl_agent_membership::sqlreg::export::{registry_op_names, registry_ops_json};
use dl_json::Value;

const REGISTRY: &str = include_str!("../../dl-agent-pms/assets/ops-registry.json");

fn registry() -> Value {
    dl_json::parse(REGISTRY).expect("ops-registry.json parses")
}

fn generated() -> Value {
    dl_json::parse(&registry_ops_json()).expect("the generated ops are JSON")
}

fn ops_of(v: &Value) -> Vec<Value> {
    v.as_array().expect("an array").clone()
}

fn mine(reg: &Value) -> Vec<Value> {
    ops_of(&reg["module_ops"])
        .into_iter()
        .filter(|o| o["module"].as_str() == Some("membership"))
        .collect()
}

#[test]
fn dump_for_the_registry_merge() {
    if let Ok(path) = std::env::var("DL_DUMP_MODULE_OPS") {
        std::fs::write(path, registry_ops_json()).expect("write the dump");
    }
}

#[test]
fn the_registry_lists_exactly_the_ops_the_code_registers() {
    let want = ops_of(&generated());
    let have = mine(&registry());
    assert_eq!(
        have.len(),
        want.len(),
        "module_ops is stale: run the dump and merge steps in this file's header"
    );
    for (h, w) in have.iter().zip(&want) {
        assert_eq!(h, w, "{} differs from the code", w["name"]);
    }
    assert_eq!(want.len(), OPS, "the membership ops");
}

const OPS: usize = 79;

#[test]
fn the_azolo_membership_profile_lists_every_membership_op() {
    let reg = registry();
    let p = &reg["profiles"]["azolo-membership"];
    assert_eq!(p["module"].as_str(), Some("membership"));
    let listed: Vec<String> = p["ops"]
        .as_array()
        .expect("ops")
        .iter()
        .map(|n| n.as_str().expect("a name").to_owned())
        .collect();
    assert_eq!(listed, registry_op_names());
}

#[test]
fn names_use_the_closed_lists_and_the_family_is_the_database() {
    let reg = registry();
    let list = |v: &Value| -> Vec<String> {
        v.as_array()
            .expect("array")
            .iter()
            .map(|x| x.as_str().expect("str").to_owned())
            .collect()
    };
    let verbs = list(&reg["verbs"]);
    for op in mine(&reg) {
        let name = op["name"].as_str().unwrap();
        let family = op["family"].as_str().unwrap();
        let area = op["area"].as_str().unwrap();
        let verb = op["verb"].as_str().unwrap();
        assert!(
            list(&reg["areas"][family]).iter().any(|a| a == area),
            "{name}: area {area} is not a {family} area"
        );
        assert!(verbs.iter().any(|v| v == verb), "{name}: verb {verb}");
        assert_eq!(op["target_db"].as_str(), Some("SMILE_FO"), "{name}");
        assert_eq!(family, "fo", "{name}");
        assert_eq!(
            format!("{family}.{area}.{verb}.{}", op["sub"].as_str().unwrap()),
            name
        );
        assert!(name.len() <= 100, "{name}");
    }
}

/// The sha256 of every pinned literal and builder variant of the crate.
fn pinned() -> Vec<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../dl-agent-ops/pins");
    let mut out = Vec::new();
    for f in ["membership.tsv", "membership.variants.tsv"] {
        let text = std::fs::read_to_string(dir.join(f)).expect("a pin file");
        for l in text.lines() {
            let c: Vec<&str> = l.split('\t').collect();
            if c.len() == 4 {
                out.push(c[2].to_owned());
            }
        }
    }
    out
}

/// A statement without holes is a pinned text (a literal, or a builder's output the variant
/// pins record); a statement with holes is a template over pinned builders and is checked by
/// `every_pinned_builder_variant_is_an_instance_of_a_registered_statement` in the crate.
#[test]
fn every_fixed_registered_text_is_a_pinned_text() {
    let pins = pinned();
    let (mut fixed, mut templates, mut procs, mut composed) = (0, 0, 0, 0);
    for op in mine(&registry()) {
        for call in op["calls"].as_array().unwrap() {
            let name = call["stmt"].as_str().unwrap();
            if call["proc"].as_bool() == Some(true) {
                procs += 1;
            } else if call.get("holes").is_some() {
                templates += 1;
            } else {
                fixed += 1;
                let sha = call["sha256"].as_str().unwrap();
                if !pins.iter().any(|p| p == sha) {
                    assert!(
                        COMPOSED.contains(&name),
                        "{name}: its text is not a pinned text"
                    );
                    composed += 1;
                }
            }
        }
    }
    assert_eq!(
        (fixed, templates, procs),
        FIXED,
        "fixed texts, templates, procedure calls"
    );
    assert_eq!(
        composed,
        COMPOSED.len(),
        "every composed text is registered once"
    );
}

/// Fixed texts that are two pinned parts put together (a `DECLARE` in front of a pinned body):
/// `sqlreg::tests::composed_texts_are_pinned_parts` pins their parts.
const COMPOSED: [&str; 7] = [
    "fo.folio.list.roomChargeSince",
    "fo.stay.get.occupancyProbe",
    "fo.stay.list.occupancy",
    "fo.room.list.blocks",
    "fo.group.list.blocks",
    "fo.stay.list.extraBedSpecialRows",
    "fo.stay.list.extraBedRows",
];

const FIXED: (usize, usize, usize) = (51, 32, 6);
