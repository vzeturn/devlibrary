//! The einvoice ops as the registry records them (`ops-registry.json` `module_ops`).
//!
//! The statement texts stay where they are (consts and `sql/*.sql`, pinned by sha256); the
//! registry names each op, its database, its kind and the sha256 and parameters of the
//! statements it may run. `registry_ops_json` renders that from the code, and
//! `tests/registry_ops.rs` fails when the committed registry differs, so the two cannot drift.

use dl_agent_ops::provision::ProvisionScript;
use dl_json::{Map, Value};

use super::run::statements;
use super::stmts::{DEFS, Fam, PROVISION, marker_property, proc_slot};
use crate::install::{SCRIPTS, WRITEBACK_SCRIPT};

/// Every op of the module, in registry order (the order of the op table).
fn ops() -> Vec<Value> {
    let reg = statements();
    let mut out = Vec::new();
    for d in DEFS {
        for fam in [Fam::Fo, Fam::Pos] {
            let Some(name) = d.name(fam) else { continue };
            let mut calls = Vec::new();
            for st in reg.iter().filter(|s| s.id == name) {
                let mut c = Map::new();
                c.insert("stmt", name);
                if let Some(v) = &st.variant {
                    c.insert("variant", v.as_str());
                }
                c.insert("sha256", st.sha256());
                if let Some(s) = proc_slot(d.q) {
                    c.insert("proc_slot", s);
                }
                if st.allow_executesql {
                    c.insert("executesql", true);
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
            out.push(op(
                name,
                fam,
                if d.write { "write" } else { "read" },
                !d.write,
                calls,
            ));
        }
    }
    for (name, fam) in PROVISION {
        let scripts: Vec<Value> = SCRIPTS
            .iter()
            .copied()
            .chain([WRITEBACK_SCRIPT])
            .map(|(id, body)| {
                let mut m = Map::new();
                m.insert("id", id);
                m.insert("sha256", ProvisionScript::new(id, body).sha256());
                Value::Object(m)
            })
            .collect();
        let mut p = Map::new();
        p.insert("marker_property", marker_property(fam));
        p.insert("scripts", Value::Array(scripts));
        let mut c = Map::new();
        c.insert("provision", Value::Object(p));
        out.push(op(name, fam, "provision", true, vec![Value::Object(c)]));
    }
    out
}

fn op(name: &str, fam: Fam, kind: &str, idempotent: bool, calls: Vec<Value>) -> Value {
    let parts: Vec<&str> = name.split('.').collect();
    let mut m = Map::new();
    m.insert("name", name);
    m.insert("module", "einvoice");
    m.insert("family", parts[0]);
    m.insert("area", parts[1]);
    m.insert("verb", parts[2]);
    m.insert("sub", parts[3]);
    m.insert("contract_ver", 1i64);
    m.insert("kind", kind);
    m.insert("target", if fam == Fam::Fo { "FO" } else { "POS" });
    m.insert("target_db", fam.db());
    m.insert("timeout_ms", 60_000i64);
    m.insert("idempotent", idempotent);
    m.insert("calls", Value::Array(calls));
    Value::Object(m)
}

/// The `module_ops` entries of the einvoice module, compact JSON.
pub fn registry_ops_json() -> String {
    dl_json::to_string(&Value::Array(ops()))
}

/// The names of the einvoice ops: the `azolo-einvoice` profile.
pub fn registry_op_names() -> Vec<String> {
    ops()
        .iter()
        .filter_map(|o| o.get("name").and_then(Value::as_str).map(str::to_owned))
        .collect()
}
