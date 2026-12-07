//! The pms-site hello on the wire (RT-2055 R1, phase 4): without the extension its bytes are the old frame, so a cloud
//! that never advertised `hello_ext` sees exactly what it always saw; the op list is the registry's (new names plus,
//! inside the alias window, the old names).

use dl_agent_pms::ops::Manifest;
use dl_agent_pms::registry::Registry;
use dl_agent_pms::wire::{self, Frame, Hello, HelloExt};

fn hello(ops: Vec<String>, ext: Option<HelloExt>) -> String {
    wire::to_json(&Frame::Hello(Hello {
        protocol: wire::PROTOCOL_VERSION,
        agent_version: "dl-agent-0.0.0".to_owned(),
        schema_version: wire::SCHEMA_VERSION_UNKNOWN,
        contract_max: 7,
        ops: Some(ops),
        ext,
    }))
}

#[test]
fn the_hello_without_the_extension_is_the_old_frame() {
    assert_eq!(
        hello(
            vec!["fo.hotel.get.date@1".into(), "fo.hotelDate.get@1".into()],
            None
        ),
        r#"{"type":"hello","protocol":1,"agent_version":"dl-agent-0.0.0","schema_version":0,"contract_max":7,"ops":["fo.hotel.get.date@1","fo.hotelDate.get@1"]}"#
    );
}

#[test]
fn the_extension_adds_exactly_three_keys_after_ops() {
    let ext = HelloExt {
        profile: Some("smile-pms".into()),
        registry_hash: "ab".repeat(32),
        registry_ver: 1,
    };
    let with = hello(vec!["fo.hotel.get.date@1".into()], Some(ext.clone()));
    let without = hello(vec!["fo.hotel.get.date@1".into()], None);
    let base = without.strip_suffix('}').unwrap();
    assert_eq!(
        with,
        format!(
            r#"{base},"profile":"smile-pms","registry_hash":"{}","registry_ver":1}}"#,
            ext.registry_hash
        )
    );
    // The agent decodes what it sends (strict key set, validated).
    let back = wire::decode_json(with.as_bytes()).unwrap();
    assert!(matches!(back, Frame::Hello(h) if h.ext == Some(ext)));
    // No profile: the key is left out.
    let none = hello(
        vec![],
        Some(HelloExt {
            profile: None,
            registry_hash: "ab".repeat(32),
            registry_ver: 1,
        }),
    );
    assert!(!none.contains("profile"), "{none}");
}

#[test]
fn the_hello_op_list_is_the_registrys() {
    let reg = Registry::load().unwrap();
    let all = reg.effective(None, &[]).unwrap();
    let ops = reg.hello_ops(&all);
    // 622 new names + every old name that still resolves (the 4 in-process ops are not advertised).
    assert_eq!(all.len(), 622);
    assert_eq!(ops.len(), 622 + reg.aliases().len());
    assert!(!ops.iter().any(|o| o.starts_with("pos.checkVersion.get@")));
    assert!(!ops.iter().any(|o| o.starts_with("fo.folioLogDef.")));
    // Every advertised name runs: the new ones through the manifest entry, the old ones through their alias.
    let m = Manifest::load().unwrap();
    for e in &ops {
        let name = e.split('@').next().unwrap();
        let canonical = reg.canonical(name);
        let manifest = reg
            .manifest_name(canonical)
            .unwrap_or_else(|| panic!("{e} has no manifest entry"));
        assert!(!m.lookup(manifest).unwrap().calls.is_empty(), "{e}");
    }
}

#[test]
fn the_old_module_paths_still_resolve_to_the_extracted_engine() {
    // Same types through both paths: a value built with one is accepted by the other.
    let _: dl_agent_ops::wire::Hello = Hello {
        protocol: 1,
        agent_version: String::new(),
        schema_version: 0,
        contract_max: 1,
        ops: None,
        ext: None,
    };
    assert_eq!(dl_agent_pms::ops::TARGET_DBS, dl_agent_ops::ops::TARGET_DBS);
    assert_eq!(dl_agent_pms::db::DB_FO, dl_agent_ops::db::DB_FO);
}
