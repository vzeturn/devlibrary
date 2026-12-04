//! The transaction scope against the scripted TDS server.

use std::sync::Arc;

use dl_tds::fake::{FakeServer, Script};

use super::*;
use crate::db::{Pool, Pools};
use crate::log::Logger;
use crate::ops::Manifest;
use crate::stmt::{StmtParamType, StmtRegistry};

fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

const DONE: [u8; 5] = [0xFD, 0x10, 0, 0xC1, 0];

fn done(count: u64) -> Vec<u8> {
    let mut t = DONE.to_vec();
    t.extend_from_slice(&count.to_le_bytes());
    t
}

/// A one-column INT result with the given rows.
fn int_set(name: &str, vals: &[u32]) -> Vec<u8> {
    let mut t = vec![0x81, 1, 0, 0, 0, 0, 0, 0, 0, 0x38, name.len() as u8];
    t.extend_from_slice(&utf16(name));
    for v in vals {
        t.push(0xD1);
        t.extend_from_slice(&v.to_le_bytes());
    }
    t.extend_from_slice(&done(vals.len() as u64));
    t
}

/// A (RequestHash nvarchar, Result nvarchar null) one-row result.
fn lookup_set(hash: &str, result: Option<&str>) -> Vec<u8> {
    let mut t = vec![0x81, 2, 0];
    for name in ["RequestHash", "Result"] {
        t.extend_from_slice(&[
            0,
            0,
            0,
            0,
            1,
            0,
            0xE7,
            40,
            0,
            9,
            4,
            0xD0,
            0,
            52,
            name.len() as u8,
        ]);
        t.extend_from_slice(&utf16(name));
    }
    t.push(0xD1);
    t.extend_from_slice(&((hash.len() * 2) as u16).to_le_bytes());
    t.extend_from_slice(&utf16(hash));
    match result {
        Some(r) => {
            t.extend_from_slice(&((r.len() * 2) as u16).to_le_bytes());
            t.extend_from_slice(&utf16(r));
        }
        None => t.extend_from_slice(&0xFFFFu16.to_le_bytes()),
    }
    t.extend_from_slice(&done(1));
    t
}

fn executor(srv: Option<&FakeServer>) -> SqlExecutor {
    let mut dbs = Pools::new();
    if let Some(srv) = srv {
        let port = srv.addr().port();
        let cfg: dl_tds::Config =
            format!("Server=127.0.0.1,{port};Encrypt=false;Connect Timeout=5;User ID=u;Password=p")
                .parse()
                .unwrap();
        dbs.insert("SMILE_FO".into(), Arc::new(Pool::new("SMILE_FO", cfg, 1)));
    }
    SqlExecutor {
        manifest: Arc::new(Manifest::load().unwrap()),
        dbs,
        limits: Limits::default(),
        log: Logger::discard(),
    }
}

fn registry() -> StmtRegistry {
    let mut r = StmtRegistry::new();
    r.add(
        Stmt::new(
            "mbr.folio.get",
            "SMILE_FO",
            "SELECT FolioNum FROM Folio WHERE FolioNum = @n",
        )
        .param(StmtParam::new("n", StmtParamType::VarChar).size(10)),
    )
    .unwrap();
    r.add(
        Stmt::new(
            "mbr.folio.set",
            "SMILE_FO",
            "UPDATE Folio SET Note = @note WHERE FolioNum = @n",
        )
        .param(StmtParam::new("n", StmtParamType::VarChar).size(10))
        .param(StmtParam::new("note", StmtParamType::Xml).null())
        .no_rows(),
    )
    .unwrap();
    r.add(Stmt::new("pos.only", "SMILE_POS", "SELECT 1"))
        .unwrap();
    r
}

fn args(s: &str) -> Map {
    crate::json::parse_object(s.as_bytes()).unwrap()
}

fn server(responses: Vec<Vec<u8>>) -> FakeServer {
    FakeServer::start(Script {
        never_encrypt: true,
        responses,
        ..Script::default()
    })
    .unwrap()
}

const ALLOWED: [&str; 2] = ["mbr.folio.get", "mbr.folio.set"];

#[test]
fn a_write_runs_its_statements_in_one_transaction_and_commits() {
    // begin, get, set, commit
    let srv = server(vec![
        Vec::new(),
        int_set("FolioNum", &[7]),
        Vec::new(),
        Vec::new(),
    ]);
    let ex = executor(Some(&srv));
    let reg = registry();
    let spec = TxSpec::new("fo.mbrFolio.update", "SMILE_FO", TxKind::Write, &ALLOWED);
    let out = ex
        .tx(&Ctx::background(), &reg, &spec, None, |tx| {
            let got = tx.stmt("mbr.folio.get", &args(r#"{"n":"101"}"#))?;
            assert_eq!(got.rowcounts, [1]);
            tx.stmt("mbr.folio.set", &args(r#"{"n":"101","note":"<a/>"}"#))?;
            Ok(tx.trace().to_vec())
        })
        .unwrap();
    assert_eq!(
        out,
        TxOutcome::Done(vec!["mbr.folio.get".to_owned(), "mbr.folio.set".to_owned()])
    );
    assert_eq!(srv.attempts()[0].requests, 4, "begin, get, set, commit");
}

#[test]
fn a_read_is_rolled_back_not_committed() {
    let srv = server(vec![Vec::new(), int_set("FolioNum", &[7])]);
    let ex = executor(Some(&srv));
    let reg = registry();
    let allowed = ["mbr.folio.get"];
    let spec = TxSpec::new("fo.mbrFolio.get", "SMILE_FO", TxKind::Read, &allowed);
    ex.tx(&Ctx::background(), &reg, &spec, None, |tx| {
        tx.stmt("mbr.folio.get", &args(r#"{"n":"101"}"#))
            .map(|_| ())
    })
    .unwrap();
    assert_eq!(srv.attempts()[0].requests, 3, "begin, get, rollback");
}

#[test]
fn the_closure_cannot_run_what_the_spec_does_not_allow() {
    let srv = server(Vec::new());
    let ex = executor(Some(&srv));
    let reg = registry();
    let allowed = ["mbr.folio.get"];
    let spec = TxSpec::new("fo.x", "SMILE_FO", TxKind::Write, &allowed);
    let err = ex
        .tx(&Ctx::background(), &reg, &spec, None, |tx| {
            tx.stmt("mbr.folio.set", &args(r#"{"n":"1"}"#)).map(|_| ())
        })
        .unwrap_err();
    assert!(matches!(err, TxError::NotAllowed(_)), "{err}");
    // The error rolled back: begin, rollback.
    assert_eq!(srv.attempts()[0].requests, 2);
}

#[test]
fn a_bad_arg_is_refused_before_the_statement_is_sent_and_never_echoed() {
    let srv = server(Vec::new());
    let ex = executor(Some(&srv));
    let reg = registry();
    let spec = TxSpec::new("fo.x", "SMILE_FO", TxKind::Write, &ALLOWED);
    for (bad, want) in [
        ("{}", "n: required"),
        (r#"{"n":5}"#, "n: varchar expects a string"),
        (
            r#"{"n":"SECRET-123456789"}"#,
            "n: varchar longer than 10 characters",
        ),
        (
            r#"{"n":"1","x":"SECRET"}"#,
            "x: not an argument of mbr.folio.get",
        ),
    ] {
        let err = ex
            .tx(&Ctx::background(), &reg, &spec, None, |tx| {
                tx.stmt("mbr.folio.get", &args(bad)).map(|_| ())
            })
            .unwrap_err();
        let TxError::BadArgs(m) = &err else {
            panic!("{err}")
        };
        assert_eq!(m, want);
        assert!(!err.to_string().contains("SECRET-"), "{err}");
    }
}

#[test]
fn the_spec_is_checked_before_any_connection() {
    let ex = executor(None);
    let reg = registry();
    let c = Ctx::background();
    let log = TxnLog::new("L", "K", "H").unwrap();
    let key = TxnKey {
        key: "k",
        request_hash: "h",
    };
    let ok = |s: &TxSpec<'_>, k| ex.tx(&c, &reg, s, k, |_| Ok(())).unwrap_err().to_string();

    let none: [&str; 0] = [];
    assert!(
        ok(&TxSpec::new("x", "SMILE_FO", TxKind::Write, &none), None)
            .contains("allows no statement")
    );
    assert!(
        ok(&TxSpec::new("x", "MM_PMS", TxKind::Write, &ALLOWED), None)
            .contains("not a SMILE database")
    );
    assert!(
        ok(
            &TxSpec::new("x", "SMILE_FO", TxKind::Write, &["nope"]),
            None
        )
        .contains("not registered")
    );
    assert!(
        ok(
            &TxSpec::new("x", "SMILE_FO", TxKind::Write, &["pos.only"]),
            None
        )
        .contains("belongs to SMILE_POS")
    );
    let mut s = TxSpec::new("x", "SMILE_FO", TxKind::Write, &ALLOWED);
    s.lock_timeout_ms = 0;
    assert!(ok(&s, None).contains("lock_timeout_ms"));
    let mut s = TxSpec::new("x", "SMILE_FO", TxKind::Write, &ALLOWED);
    s.deadlock_priority = Some(11);
    assert!(ok(&s, None).contains("deadlock_priority"));
    let mut s = TxSpec::new("x", "SMILE_FO", TxKind::Write, &ALLOWED);
    s.txn_log = Some(&log);
    assert!(ok(&s, None).contains("needs a key"));
    assert!(
        ok(
            &TxSpec::new("x", "SMILE_FO", TxKind::Write, &ALLOWED),
            Some(&key)
        )
        .contains("needs a txn_log")
    );
    let mut s = TxSpec::new("x", "SMILE_FO", TxKind::Read, &ALLOWED);
    s.txn_log = Some(&log);
    assert!(ok(&s, Some(&key)).contains("a read has no txn_log"));
    // A valid spec without a configured pool says so.
    assert!(
        ok(&TxSpec::new("x", "SMILE_FO", TxKind::Write, &ALLOWED), None)
            .contains("no connection configured")
    );
}

#[test]
fn a_fresh_key_is_logged_in_the_same_transaction_as_the_write() {
    // begin, claim (new), set, store result, commit
    let srv = server(vec![
        Vec::new(),
        int_set("Claimed", &[1]),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    ]);
    let ex = executor(Some(&srv));
    let reg = registry();
    let log = TxnLog::new("Pda_SyncCommandLog", "CommandId", "RequestHash")
        .unwrap()
        .with_result("ResultJson")
        .unwrap();
    let mut spec = TxSpec::new("pos.txn.close", "SMILE_FO", TxKind::Write, &ALLOWED);
    spec.txn_log = Some(&log);
    let key = TxnKey {
        key: "cmd-1",
        request_hash: "h1",
    };
    let out = ex
        .tx(&Ctx::background(), &reg, &spec, Some(&key), |tx| {
            tx.stmt("mbr.folio.set", &args(r#"{"n":"1"}"#))?;
            tx.set_log_result("{\"ok\":true}");
            Ok(())
        })
        .unwrap();
    assert_eq!(out, TxOutcome::Done(()));
    assert_eq!(
        srv.attempts()[0].requests,
        5,
        "begin, claim, set, store, commit"
    );
}

#[test]
fn a_known_key_with_the_same_request_replays_without_running_the_closure() {
    // begin, claim (known), lookup, rollback
    let srv = server(vec![
        Vec::new(),
        int_set("Claimed", &[0]),
        lookup_set("h1", Some("{\"ok\":true}")),
    ]);
    let ex = executor(Some(&srv));
    let reg = registry();
    let log = TxnLog::new("L", "K", "H")
        .unwrap()
        .with_result("R")
        .unwrap();
    let mut spec = TxSpec::new("pos.txn.close", "SMILE_FO", TxKind::Write, &ALLOWED);
    spec.txn_log = Some(&log);
    let key = TxnKey {
        key: "cmd-1",
        request_hash: "h1",
    };
    let mut ran = false;
    let out = ex
        .tx(&Ctx::background(), &reg, &spec, Some(&key), |_| {
            ran = true;
            Ok(())
        })
        .unwrap();
    assert!(!ran, "a replay must not run the business statements");
    assert_eq!(out, TxOutcome::Replayed(Some("{\"ok\":true}".into())));
    assert_eq!(
        srv.attempts()[0].requests,
        4,
        "begin, claim, lookup, rollback"
    );
}

#[test]
fn a_known_key_with_another_request_is_a_conflict() {
    let srv = server(vec![
        Vec::new(),
        int_set("Claimed", &[0]),
        lookup_set("other", None),
    ]);
    let ex = executor(Some(&srv));
    let reg = registry();
    let log = TxnLog::new("L", "K", "H").unwrap();
    let mut spec = TxSpec::new("pos.txn.close", "SMILE_FO", TxKind::Write, &ALLOWED);
    spec.txn_log = Some(&log);
    let key = TxnKey {
        key: "cmd-1",
        request_hash: "h1",
    };
    let err = ex
        .tx(&Ctx::background(), &reg, &spec, Some(&key), |_| Ok(()))
        .unwrap_err();
    assert!(matches!(err, TxError::Conflict), "{err}");
}

#[test]
fn a_business_abort_rolls_the_log_row_back_with_the_write() {
    // begin, claim (new), set, then the closure aborts: rollback, never COMMIT.
    let srv = server(vec![Vec::new(), int_set("Claimed", &[1]), Vec::new()]);
    let ex = executor(Some(&srv));
    let reg = registry();
    let log = TxnLog::new("L", "K", "H").unwrap();
    let mut spec = TxSpec::new("pos.txn.close", "SMILE_FO", TxKind::Write, &ALLOWED);
    spec.txn_log = Some(&log);
    let key = TxnKey {
        key: "cmd-1",
        request_hash: "h1",
    };
    let err = ex
        .tx(&Ctx::background(), &reg, &spec, Some(&key), |tx| {
            tx.stmt("mbr.folio.set", &args(r#"{"n":"1"}"#))?;
            Err::<(), _>(TxError::Abort("check closed".into()))
        })
        .unwrap_err();
    assert!(matches!(err, TxError::Abort(_)));
    assert_eq!(srv.attempts()[0].requests, 4, "begin, claim, set, rollback");
}

#[test]
fn a_dynamic_database_name_is_validated_per_statement() {
    let mut r = StmtRegistry::new();
    r.add(
        Stmt::new(
            "einv.pic",
            "SMILE_FO",
            "SELECT Pic FROM {PictureDb}.dbo.Picture",
        )
        .dynamic_db("PictureDb"),
    )
    .unwrap();
    let srv = server(vec![Vec::new(), int_set("Pic", &[1])]);
    let ex = executor(Some(&srv));
    let allowed = ["einv.pic"];
    let spec = TxSpec::new("fo.einv.pic", "SMILE_FO", TxKind::Read, &allowed);
    let err = ex
        .tx(&Ctx::background(), &r, &spec, None, |tx| {
            tx.set_db_name("PictureDb", "x]; DROP TABLE y;--");
            tx.stmt("einv.pic", &Map::new()).map(|_| ())
        })
        .unwrap_err();
    assert!(matches!(err, TxError::BadArgs(_)), "{err}");
}

#[test]
fn xml_and_datetime_bind_through_the_shared_binder() {
    let st = Stmt::new("a", "SMILE_FO", "SELECT @x, @d")
        .param(StmtParam::new("x", StmtParamType::Xml))
        .param(StmtParam::new("d", StmtParamType::DateTime).null());
    let p = bind_stmt(
        &st,
        &args(r#"{"x":"<r/>","d":"2026-12-04T10:00:00+07:00"}"#),
    )
    .unwrap();
    assert_eq!(p.len(), 2);
    let p = bind_stmt(&st, &args(r#"{"x":"<r/>"}"#)).unwrap();
    assert_eq!(p.len(), 2, "a missing nullable arg binds a typed null");
    assert!(bind_stmt(&st, &args(r#"{"x":"<r/>","d":"yesterday"}"#)).is_err());
}

#[test]
fn prepare_shows_what_the_statement_binds_and_stmt_raw_hands_back_the_driver_results() {
    let mut reg = registry();
    reg.add(
        Stmt::new(
            "fo.x.get.sized",
            "SMILE_FO",
            "EXEC {sp} @Mode = @Mode, @Small = @Small, @Big = @Big, @Id = @Id",
        )
        .dynamic_proc("sp")
        .param(StmtParam::new("Mode", StmtParamType::TinyInt))
        .param(StmtParam::new("Small", StmtParamType::SmallInt))
        .param(StmtParam::new("Big", StmtParamType::BigInt))
        .param(StmtParam::new("Id", StmtParamType::Int).null()),
    )
    .unwrap();
    let srv = server(vec![Vec::new(), int_set("n", &[5]), Vec::new()]);
    let ex = executor(Some(&srv));
    let allowed = ["fo.x.get.sized"];
    let spec = TxSpec::new("fo.x.get.sized", "SMILE_FO", TxKind::Read, &allowed);
    let a = args(r#"{"Mode":1,"Small":-3,"Big":9000000000}"#);
    let out = ex
        .tx(&Ctx::background(), &reg, &spec, None, |tx| {
            tx.set_proc_name("sp", "dbo.Site_Proc");
            let (text, params) = tx.prepare("fo.x.get.sized", None, &a)?;
            assert_eq!(
                text,
                "EXEC dbo.Site_Proc @Mode = @Mode, @Small = @Small, @Big = @Big, @Id = @Id"
            );
            // Each integer keeps its own width, as the modules bound it.
            let decl: Vec<String> = params.iter().map(|p| p.declaration()).collect();
            assert_eq!(decl, ["tinyint", "smallint", "bigint", "int"]);
            assert!(tx.trace().is_empty(), "prepare sends nothing");
            let r = tx.stmt_raw("fo.x.get.sized", None, &a)?;
            Ok((r.rows().len(), tx.trace().to_vec()))
        })
        .unwrap();
    assert_eq!(out, TxOutcome::Done((1, vec!["fo.x.get.sized".to_owned()])));
}

#[test]
fn a_pool_with_a_connector_opens_its_sessions_through_it() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let srv = server(vec![Vec::new(), int_set("FolioNum", &[7]), Vec::new()]);
    let port = srv.addr().port();
    let cfg: dl_tds::Config =
        format!("Server=127.0.0.1,{port};Encrypt=false;Connect Timeout=5;User ID=u;Password=p")
            .parse()
            .unwrap();
    let opened = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&opened);
    let connector: crate::db::Connector = Arc::new(move |c: &dl_tds::Config| {
        count.fetch_add(1, Ordering::SeqCst);
        dl_tds::Client::connect(c)
    });
    let mut dbs = Pools::new();
    dbs.insert(
        "SMILE_FO".into(),
        Arc::new(Pool::with_connector("SMILE_FO", cfg, 1, connector)),
    );
    let ex = SqlExecutor {
        manifest: Arc::new(Manifest::load().unwrap()),
        dbs,
        limits: Limits::default(),
        log: Logger::discard(),
    };
    let reg = registry();
    let allowed = ["mbr.folio.get"];
    let spec = TxSpec::new("fo.x", "SMILE_FO", TxKind::Read, &allowed);
    ex.tx(&Ctx::background(), &reg, &spec, None, |tx| {
        tx.stmt("mbr.folio.get", &args(r#"{"n":"1"}"#)).map(|_| ())
    })
    .unwrap();
    assert_eq!(opened.load(Ordering::SeqCst), 1);
}
