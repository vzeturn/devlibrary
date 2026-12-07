//! The pda-sync ops as the registry records them (`ops-registry.json` `module_ops`, profile
//! `azolo-pda-order`).
//!
//! The statement texts stay where they are (the constants and builders of the command units,
//! pinned by sha256); the registry names each op, its database, its kind and the sha256, database
//! placeholders and parameters of the statements it may run. [`registry_ops_json`] renders that from
//! the code, and `tests/registry_ops.rs` fails when the committed registry differs.

use dl_agent_ops::stmt::Hole;
use dl_json::{Map, Value};

use super::statements;
use super::table::ops as table_ops;

/// The module name the registry files the ops under.
pub const MODULE: &str = "pda-sync";

/// The profile of the PDA Order cloud.
pub const PROFILE: &str = "azolo-pda-order";

fn target(db: &str) -> &'static str {
    match db {
        "SMILE_FO" => "FO",
        "SMILE_BO" => "BO",
        _ => "POS",
    }
}

/// One typed hole as the registry records it (RT-2017 R6b).
fn hole(name: &str, h: &Hole) -> Value {
    let mut m = Map::new();
    m.insert("name", name);
    m.insert("kind", h.kind());
    let list = |v: &[String]| Value::Array(v.iter().map(|c| Value::from(c.as_str())).collect());
    match h {
        Hole::Choice(v) => m.insert("choices", list(v)),
        Hole::Items(v) => m.insert("patterns", list(v)),
        _ => None,
    };
    Value::Object(m)
}

fn ops() -> Vec<Value> {
    let reg = statements();
    let mut out = Vec::new();
    for (name, db, kind) in table_ops() {
        let mut calls = Vec::new();
        for st in reg.iter().filter(|s| s.id == name) {
            let mut c = Map::new();
            c.insert("stmt", name);
            if let Some(v) = &st.variant {
                c.insert("variant", v.as_str());
            }
            c.insert("sha256", st.sha256());
            if !st.dynamic_dbs.is_empty() {
                c.insert(
                    "dynamic_dbs",
                    Value::Array(
                        st.dynamic_dbs
                            .iter()
                            .map(|d| Value::from(d.as_str()))
                            .collect(),
                    ),
                );
            }
            if !st.holes.is_empty() {
                c.insert(
                    "holes",
                    Value::Array(st.holes.iter().map(|(n, h)| hole(n, h)).collect()),
                );
            }
            if st.open_params {
                c.insert("open_params", true);
            }
            let params: Vec<Value> = st
                .params
                .iter()
                .map(|p| {
                    let mut m = Map::new();
                    m.insert("name", p.name.as_str());
                    m.insert("type", p.typ.name());
                    if let Some(n) = p.size {
                        m.insert("size", i64::from(n));
                    }
                    m.insert("nullable", p.nullable);
                    Value::Object(m)
                })
                .collect();
            c.insert("params", Value::Array(params));
            calls.push(Value::Object(c));
        }
        out.push(op(name, db, kind, calls));
    }
    out
}

fn op(name: &str, db: &str, kind: &str, calls: Vec<Value>) -> Value {
    let parts: Vec<&str> = name.split('.').collect();
    let mut m = Map::new();
    m.insert("name", name);
    m.insert("module", MODULE);
    m.insert("family", parts[0]);
    m.insert("area", parts[1]);
    m.insert("verb", parts[2]);
    m.insert("sub", parts[3]);
    m.insert("contract_ver", 1i64);
    m.insert("kind", kind);
    m.insert("target", target(db));
    m.insert("target_db", db);
    m.insert("timeout_ms", 15_000i64);
    m.insert("idempotent", true);
    m.insert("calls", Value::Array(calls));
    Value::Object(m)
}

/// The `module_ops` entries of the pda-sync module, compact JSON.
pub fn registry_ops_json() -> String {
    dl_json::to_string(&Value::Array(ops()))
}

/// The names of the pda-sync ops: the `azolo-pda-order` profile.
pub fn registry_op_names() -> Vec<String> {
    ops()
        .iter()
        .filter_map(|o| o.get("name").and_then(Value::as_str).map(str::to_owned))
        .collect()
}
