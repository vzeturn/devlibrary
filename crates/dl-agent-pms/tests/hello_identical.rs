//! The pms-site hello is byte-identical to what it was before the ops engine moved to
//! dl-agent-ops (RT-2055 R1): same op list, same frame bytes.

use dl_agent_pms::ops::Manifest;
use dl_agent_pms::wire::{self, Frame, Hello};

fn hello_bytes() -> String {
    let ops = Manifest::load().unwrap().implemented_ops();
    wire::to_json(&Frame::Hello(Hello {
        protocol: wire::PROTOCOL_VERSION,
        agent_version: "dl-agent-0.0.0".to_owned(),
        schema_version: wire::SCHEMA_VERSION_UNKNOWN,
        contract_max: 7,
        ops: Some(ops),
    }))
}

/// sha256 of the frame above, captured on origin/main before the extraction
/// (devlibrary 603d461) with the same program.
const HELLO_SHA256: &str = "ab6aeee498ed801fcdfdc27f6e4b7bf2bccb87f07d1cd96445304f397fbcabaa";
/// sha256 of the op list joined by newlines, same capture.
const OPS_SHA256: &str = "cd8d4c0e5f9e0afc7a77272ceca54a3f8f668655eeffb2cc32d50ecd0090a68a";
/// How many ops the hello advertises, same capture.
const OPS_COUNT: usize = 589;

#[test]
fn the_pms_hello_frame_is_byte_identical() {
    let h = hello_bytes();
    assert_eq!(
        dl_agent_pms::sha256_hex(h.as_bytes()),
        HELLO_SHA256,
        "{}",
        &h[..h.len().min(200)]
    );
}

#[test]
fn the_pms_hello_op_list_is_unchanged() {
    let ops = Manifest::load().unwrap().implemented_ops();
    assert_eq!(ops.len(), OPS_COUNT);
    assert_eq!(
        dl_agent_pms::sha256_hex(ops.join("\n").as_bytes()),
        OPS_SHA256
    );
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
    };
    assert_eq!(dl_agent_pms::ops::TARGET_DBS, dl_agent_ops::ops::TARGET_DBS);
    assert_eq!(dl_agent_pms::db::DB_FO, dl_agent_ops::db::DB_FO);
}
