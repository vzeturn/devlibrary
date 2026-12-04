//! The Hotel Link ops as the registry records them (`ops-registry.json` `module_ops`).
//!
//! The statement texts stay where they are (consts, builders and the `.sql` of this crate, pinned
//! by sha256); the registry names each op, its database, its kind and the sha256, holes and
//! parameters of the statements it may run. [`registry_ops_json`] renders that from the code,
//! and `tests/registry_ops.rs` fails when the committed registry differs, so the two cannot drift.

use dl_agent_ops::stmt::{Hole, StmtKind};
use dl_json::{Map, Value};

use super::statements;
use super::table::{FAMILY, ops as table_ops};

fn hole(name: &str, h: &Hole) -> Value {
    let mut m = Map::new();
    m.insert("name", name);
    m.insert("kind", h.kind());
    match h {
        Hole::Choice(list) => {
            m.insert(
                "choices",
                Value::Array(list.iter().map(|c| Value::from(c.as_str())).collect()),
            );
        }
        Hole::PosSet(cols) => {
            m.insert(
                "choices",
                Value::Array(cols.iter().map(|c| Value::from(c.as_str())).collect()),
            );
        }
        Hole::ValueList(extra) if !extra.is_empty() => {
            m.insert(
                "literals",
                Value::Array(extra.iter().map(|c| Value::from(c.as_str())).collect()),
            );
        }
        _ => {}
    }
    Value::Object(m)
}

fn ops() -> Vec<Value> {
    let reg = statements();
    let mut out = Vec::new();
    for (name, write) in table_ops() {
        let mut calls = Vec::new();
        for st in reg.iter().filter(|s| s.id == name) {
            let mut c = Map::new();
            c.insert("stmt", name);
            if let Some(v) = &st.variant {
                c.insert("variant", v.as_str());
            }
            c.insert("sha256", st.sha256());
            if st.kind == StmtKind::Proc {
                c.insert("proc", true);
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
        out.push(op(
            name,
            if write { "write" } else { "read" },
            !write,
            calls,
        ));
    }
    out
}

fn op(name: &str, kind: &str, idempotent: bool, calls: Vec<Value>) -> Value {
    let parts: Vec<&str> = name.split('.').collect();
    let mut m = Map::new();
    m.insert("name", name);
    m.insert("module", "hotellink");
    m.insert("family", parts[0]);
    m.insert("area", parts[1]);
    m.insert("verb", parts[2]);
    m.insert("sub", parts[3]);
    m.insert("contract_ver", 1i64);
    m.insert("kind", kind);
    m.insert("target", "FO");
    m.insert("target_db", FAMILY);
    m.insert("timeout_ms", 60_000i64);
    m.insert("idempotent", idempotent);
    m.insert("calls", Value::Array(calls));
    Value::Object(m)
}

/// The `module_ops` entries of the hotellink module, compact JSON.
pub fn registry_ops_json() -> String {
    dl_json::to_string(&Value::Array(ops()))
}

/// The names of the hotellink ops: the `azolo-hotellink` profile.
pub fn registry_op_names() -> Vec<String> {
    ops()
        .iter()
        .filter_map(|o| o.get("name").and_then(Value::as_str).map(str::to_owned))
        .collect()
}
