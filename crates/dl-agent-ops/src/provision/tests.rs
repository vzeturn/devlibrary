use std::sync::Arc;

use dl_tds::fake::{FakeServer, Script};

use super::*;
use crate::db::Pool;
use crate::exec::{Executor, SqlExecutor};
use crate::wire::Op;

fn op() -> ProvisionOp {
    ProvisionOp::new(
        "fo.ciBundle.install",
        "SMILE_FO",
        "srCI.bundle",
        vec![
            ProvisionScript::new("srCI_a", "CREATE PROCEDURE srCI_a AS SELECT 1"),
            ProvisionScript::new("srCI_b", "CREATE PROCEDURE srCI_b AS SELECT 2"),
        ],
    )
    .unwrap()
}

fn exec_on(srv: &FakeServer) -> ProvisionExecutor {
    let port = srv.addr().port();
    let cfg: dl_tds::Config =
        format!("Server=127.0.0.1,{port};Encrypt=false;Connect Timeout=5;User ID=sa;Password=p")
            .parse()
            .unwrap();
    let mut pools = Pools::new();
    pools.insert("SMILE_FO".into(), Arc::new(Pool::new("SMILE_FO", cfg, 1)));
    ProvisionExecutor { pools }
}

fn hash_row(hash: &str) -> Vec<u8> {
    fn utf16(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }
    let mut t = vec![0x81, 1, 0];
    t.extend_from_slice(&[0, 0, 0, 0, 1, 0, 0xE7, 40, 0, 9, 4, 0xD0, 0, 52, 4]);
    t.extend_from_slice(&utf16("Hash"));
    t.push(0xD1);
    t.extend_from_slice(&((hash.len() * 2) as u16).to_le_bytes());
    t.extend_from_slice(&utf16(hash));
    t.extend_from_slice(&[0xFD, 0x10, 0, 0xC1, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
    t
}

#[test]
fn validation_refuses_bad_ops() {
    let s = || vec![ProvisionScript::new("a", "SELECT 1")];
    assert!(ProvisionOp::new("x", "MM_PMS", "m", s()).is_err());
    assert!(ProvisionOp::new("x", "SMILE_FO", "m", vec![]).is_err());
    assert!(ProvisionOp::new("x", "SMILE_FO", "bad name", s()).is_err());
    assert!(ProvisionOp::new("x", "SMILE_FO", "", s()).is_err());
    assert!(ProvisionOp::new("x", "SMILE_FO", "m", vec![ProvisionScript::new("a", " ")]).is_err());
    let dup = vec![
        ProvisionScript::new("a", "SELECT 1"),
        ProvisionScript::new("a", "SELECT 2"),
    ];
    assert!(ProvisionOp::new("x", "SMILE_FO", "m", dup).is_err());
}

#[test]
fn the_marker_hash_follows_every_script_text_and_order() {
    let a = op();
    assert_eq!(a.marker_hash(), op().marker_hash());
    let mut edited = op();
    edited.scripts[1].text.push(' ');
    assert_ne!(a.marker_hash(), edited.marker_hash());
    let mut reordered = op();
    reordered.scripts.reverse();
    assert_ne!(a.marker_hash(), reordered.marker_hash());
    // Line endings do not change a pin.
    let crlf = ProvisionScript::new("a", "A\r\nB");
    let lf = ProvisionScript::new("a", "A\nB");
    assert_eq!(crlf.sha256(), lf.sha256());
}

#[test]
fn the_pin_file_lists_every_script_sorted() {
    let f = pin_file(&[op()]);
    let lines: Vec<&str> = f.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].starts_with("fo.ciBundle.install\tsrCI_a\tSMILE_FO\t"));
    assert!(lines[1].starts_with("fo.ciBundle.install\tsrCI_b\tSMILE_FO\t"));
}

#[test]
fn a_current_marker_installs_nothing() {
    let o = op();
    let srv = FakeServer::start(Script {
        never_encrypt: true,
        responses: vec![hash_row(&o.marker_hash())],
        ..Script::default()
    })
    .unwrap();
    let ex = exec_on(&srv);
    assert_eq!(ex.apply(&Ctx::background(), &o).unwrap(), Applied::Current);
    assert_eq!(srv.attempts()[0].requests, 1, "only the marker read");
}

#[test]
fn a_stale_marker_runs_every_script_then_writes_the_marker_in_one_transaction() {
    let o = op();
    let srv = FakeServer::start(Script {
        never_encrypt: true,
        responses: vec![hash_row("stale")],
        ..Script::default()
    })
    .unwrap();
    let ex = exec_on(&srv);
    assert_eq!(
        ex.apply(&Ctx::background(), &o).unwrap(),
        Applied::Installed { scripts: 2 }
    );
    // read, begin, 2 scripts, marker write, commit.
    assert_eq!(srv.attempts()[0].requests, 6);
}

#[test]
fn no_privileged_pool_is_a_clear_error() {
    let ex = ProvisionExecutor {
        pools: Pools::new(),
    };
    let e = ex.apply(&Ctx::background(), &op()).unwrap_err();
    assert!(matches!(e, ApplyError::NoConnection(_)), "{e}");
}

#[test]
fn a_wire_frame_cannot_reach_a_provision_op() {
    // The op executor knows only manifest ops; a provision name is an unknown op.
    let ex = SqlExecutor {
        manifest: Arc::new(crate::ops::Manifest::load().unwrap()),
        dbs: Pools::new(),
        limits: crate::exec::Limits::default(),
        log: crate::log::Logger::discard(),
    };
    let frame = Op {
        id: "0b7f6c1e-1d2a-4c3b-9e2f-1a2b3c4d5e6f".into(),
        op: "fo.ciBundle.install".into(),
        contract_ver: 1,
        target_db: "SMILE_FO".into(),
        args: dl_json::Value::Null,
        request_key: None,
        expected_stamp: None,
        deadline_ms: 5000,
        replay: None,
    };
    let r = ex.execute(&Ctx::background(), &frame);
    assert_eq!(r.status, crate::wire::STATUS_REJECTED);
    assert_eq!(r.error.unwrap().message, "unknown_op");
}

#[test]
fn a_forced_apply_reinstalls_behind_a_current_marker() {
    let o = op();
    let srv = FakeServer::start(Script {
        never_encrypt: true,
        responses: vec![hash_row(&o.marker_hash())],
        ..Script::default()
    })
    .unwrap();
    let ex = exec_on(&srv);
    assert_eq!(
        ex.apply_forced(&Ctx::background(), &o).unwrap(),
        Applied::Installed { scripts: 2 }
    );
    // No marker read: begin, 2 scripts, marker write, commit.
    assert_eq!(srv.attempts()[0].requests, 5);
}
