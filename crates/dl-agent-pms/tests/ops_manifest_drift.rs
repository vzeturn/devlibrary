//! The embedded ops manifest is the union of the source manifests: SMILE-PMS
//! (`packages/shared/src/ops/ops-manifest.json`), the BO inventory reads and the Azolo PUR
//! manifest (`bo.pur*`). Set `OPS_MANIFEST_SOURCES` to the source files separated by `:` (a
//! single file in `PMS_OPS_MANIFEST` works too). The test is skipped when neither is set.
//!
//! Each source must be a subset of the embedded manifest (same `ops` entries, every `procs`
//! entry present) and the embedded manifest must hold nothing that no source declares.

use std::collections::BTreeMap;

use dl_agent_pms::ops::EMBEDDED;
use dl_json::Value;

fn sources() -> Vec<String> {
    let mut paths: Vec<String> = std::env::var("OPS_MANIFEST_SOURCES")
        .map(|v| {
            v.split(':')
                .filter(|p| !p.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    if let Ok(p) = std::env::var("PMS_OPS_MANIFEST") {
        paths.push(p);
    }
    paths
}

fn load(path: &str) -> Value {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path}: {e}"));
    dl_json::parse(&text).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn ops_by_name(m: &Value, who: &str) -> BTreeMap<String, Value> {
    m["ops"]
        .as_array()
        .unwrap_or_else(|| panic!("{who}: ops is not an array"))
        .iter()
        .map(|o| (o["name"].as_str().expect("op name").to_string(), o.clone()))
        .collect()
}

fn procs(m: &Value, who: &str) -> Vec<String> {
    m["procs"]
        .as_array()
        .unwrap_or_else(|| panic!("{who}: procs is not an array"))
        .iter()
        .map(|p| p.as_str().expect("proc name").to_string())
        .collect()
}

#[test]
fn embedded_manifest_is_the_union_of_its_sources() {
    let paths = sources();
    if paths.is_empty() {
        eprintln!("OPS_MANIFEST_SOURCES is unset; skipping the drift check");
        return;
    }
    let ours = dl_json::parse(EMBEDDED).expect("embedded manifest is JSON");
    let our_ops = ops_by_name(&ours, "embedded");
    let our_procs = procs(&ours, "embedded");
    let mut union_ops: BTreeMap<String, ()> = BTreeMap::new();
    let mut union_procs: BTreeMap<String, ()> = BTreeMap::new();
    for path in &paths {
        let theirs = load(path);
        assert_eq!(
            ours["manifest_version"], theirs["manifest_version"],
            "{path}: manifest_version differs"
        );
        for (name, op) in ops_by_name(&theirs, path) {
            let embedded = our_ops.get(&name).unwrap_or_else(|| {
                panic!("{path}: op {name} is missing from the embedded manifest")
            });
            assert!(
                embedded == &op,
                "{path}: op {name} drifted from the embedded manifest"
            );
            union_ops.insert(name, ());
        }
        for p in procs(&theirs, path) {
            assert!(
                our_procs.contains(&p),
                "{path}: proc {p} is missing from the embedded manifest"
            );
            union_procs.insert(p, ());
        }
    }
    for name in our_ops.keys() {
        assert!(
            union_ops.contains_key(name),
            "embedded op {name} is in none of the sources"
        );
    }
    for p in &our_procs {
        assert!(
            union_procs.contains_key(p),
            "embedded proc {p} is in none of the sources"
        );
    }
}
