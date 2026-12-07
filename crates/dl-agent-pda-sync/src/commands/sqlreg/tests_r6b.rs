//! RT-2017 R6b: every statement the txn, FO post, A/R and the two read verbs send, built by the
//! module's own builders with realistic inputs, is admitted; edits are refused.

use dl_decimal::Decimal;
use dl_tds::{Param, ParamValue};
use dl_uuid::Uuid;

use super::super::fo_post_batch::FoPostCall;
use super::super::txn_room_charge::FoPostLine;
use super::super::txn_value::{TxnInsertValue, TxnLiveColumn};
use super::super::{
    batches as b, pos_stock, sql_ar_correction as ac, sql_ar_post_invoice as ap,
    sql_fo_post_batch as fp, sql_order_residue as res, sql_stock_text as st, sql_txn as t,
    sql_txn_counters as k, sql_txn_room_charge as rc,
};
use super::{Db, Reader};
use crate::contracts::time::{DateTime, DateTimeKind, UNIX_EPOCH_TICKS};
use crate::contracts::wire::{TxnFoPostLine, txn_counter_names};
use crate::util::ctx::Ctx;

fn check(text: &str, params: &[Param]) -> Result<(), String> {
    Db::check(None)
        .read(text, params, &Ctx::background())
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn ok(text: &str, params: &[Param]) {
    if let Err(e) = check(text, params) {
        panic!("{e}: {}", text.chars().take(100).collect::<String>());
    }
}

fn refused(text: &str, params: &[Param]) {
    assert!(
        check(text, params).is_err(),
        "admitted: {}",
        text.chars().take(100).collect::<String>()
    );
}

/// Runs `f` in a checked scope whose database hole `hole` is `db` (the verb resolved it).
fn on(hole: &str, db: &str, f: impl FnOnce()) {
    super::guard::scoped(false, None, || {
        super::guard::choose_db(hole, db);
        f();
    });
}

fn key(v: &str) -> Param {
    Param::new("Key", v.to_owned())
}

fn vc(name: &str, v: &str) -> Param {
    Param::new(name, ParamValue::VarChar(Some(v.to_owned())))
}

fn big(name: &str, v: i64) -> Param {
    Param::new(name, ParamValue::I64(Some(v)))
}

fn at() -> DateTime {
    DateTime::from_ticks(UNIX_EPOCH_TICKS + 1, DateTimeKind::Unspecified).expect("a time")
}

fn row(cols: &[(&str, bool)]) -> Vec<TxnInsertValue> {
    cols.iter()
        .map(|(name, tcvn3)| TxnInsertValue {
            column: TxnLiveColumn::new(name, "varchar", 50, 0, 0),
            value: None,
            tcvn3: *tcvn3,
        })
        .collect()
}

fn ps(n: usize) -> Vec<Param> {
    (0..n)
        .map(|i| Param::new(&format!("p{i}"), ParamValue::VarChar(Some("x".into()))))
        .collect()
}

#[test]
fn every_txn_statement_resolves() {
    ok(
        t::COLUMNS_SQL,
        &[Param::new("Table", "dbo.CashierShift".to_owned())],
    );
    ok(t::LOCK_SQL, &[key("txn:bill:1")]);
    ok(t::LOCK_STATE_SQL, &[key("txn:shift:1")]);
    let save = |store: Option<Option<i64>>| {
        let mut p = vec![
            key("txn:bill:1"),
            big("Version", 3),
            vc("Hash", "abc"),
            Param::new("CommandId", Uuid::new_v4()),
        ];
        if let Some(s) = store {
            p.push(Param::new("StoreKey", ParamValue::I64(s)));
        }
        p
    };
    ok(t::SAVE_SQL, &save(None));
    ok(t::SAVE_KEYED_SQL, &save(Some(None)));
    ok(t::SAVE_KEYED_SQL, &save(Some(Some(9))));
    ok(&format!("SAVE TRANSACTION {};", t::SAVEPOINT), &[]);
    ok(&format!("ROLLBACK TRANSACTION {};", t::SAVEPOINT), &[]);
    for table in [
        "TmpInvoice",
        "TmpTrn",
        "TmpPayment",
        "Invoice",
        "Trn",
        "Payment",
        "ShiftMoney",
    ] {
        let scope = if table == "ShiftMoney" {
            "ShiftNo"
        } else {
            "CheckNo"
        };
        ok(&t::delete_sql(table, scope).unwrap(), &[big("Scope", 1)]);
        let r = row(&[("CheckNo", false), ("ItemName", true), ("Qty", false)]);
        ok(&t::insert_sql(table, &r).unwrap(), &ps(3));
        ok(
            &t::select_sql(
                table,
                scope,
                "[CheckNo], CONVERT(varbinary(max), [ItemName]) AS [ItemName]",
            )
            .unwrap(),
            &[big("Scope", 1)],
        );
    }
    for table in t::SHIFT_WRITE_TABLES {
        let r = row(&[("RVCNo", false), ("ShiftNotes", true)]);
        ok(&t::insert_identity_sql(table, &r).unwrap(), &ps(2));
        let mut p = ps(2);
        p.push(big("Key", 7));
        ok(&t::update_sql(table, "ShiftNo", &r).unwrap(), &p);
    }
    ok(
        &t::select_sql("DailyCashLog", "TrnSeq", "[TrnSeq], [TrnAmount]").unwrap(),
        &[big("Scope", 1)],
    );
    // Outside the allow-list, an edited list or a wrong key type never reaches the server.
    refused(
        &t::delete_sql("Para", "CheckNo").unwrap(),
        &[big("Scope", 1)],
    );
    refused(&t::delete_sql("Trn", "RVC").unwrap(), &[big("Scope", 1)]);
    refused(
        &t::delete_sql("Trn", "CheckNo").unwrap(),
        &[Param::new("Scope", 1i32)],
    );
    refused(
        &t::update_sql("TmpTrn", "ShiftNo", &row(&[("A", false)])).unwrap(),
        &ps(1),
    );
    refused(
        &t::select_sql("Trn", "CheckNo", "[A], (SELECT 1) AS [B]").unwrap(),
        &[big("Scope", 1)],
    );
    refused(
        "INSERT INTO dbo.[Trn] ([A]) VALUES (@p0); DELETE FROM dbo.Para;",
        &ps(1),
    );
}

#[test]
fn every_counter_statement_resolves() {
    ok(
        k::OWN_OBJECT_SQL,
        &[Param::new("Object", "LastCheck5".to_owned())],
    );
    let kp = || vec![Param::new("Rvc", 5i32), vc("Name", "LastCheck")];
    ok(k::LOCK_SQL, &kp());
    let mut raise = kp();
    raise.push(big("Value", 500_000_001));
    ok(k::RAISE_SQL, &raise);
    for name in txn_counter_names::ALL {
        for (table, column, by_rvc, raw) in k::backing(name) {
            ok(
                &k::in_use_sql(table, column, *by_rvc, *raw).unwrap(),
                &[Param::new("Rvc", 5i32), big("Prefix", 500_000_000)],
            );
        }
    }
}

#[test]
fn every_room_charge_statement_resolves() {
    ok(
        rc::LINK_SQL,
        &[
            Param::new("Rvc", 5i32),
            Param::new("TrnCode", 106i32),
            Param::new("TrnSub", 1i32),
        ],
    );
    for db in ["SMILE_FO", "CT_Demo_FO"] {
        ok(&rc::fo(rc::FOLIOS_BY_ROOM_SQL, db), &[vc("Room", "101")]);
        ok(&rc::fo(rc::FOLIO_BY_NUMBER_SQL, db), &[big("FolioNum", 9)]);
        ok(
            &rc::fo(rc::ACTIVE_SQL, db),
            &[big("FolioNum", 9), vc("Ref", "B1")],
        );
        let line = FoPostLine {
            folio_num: 9,
            transaction_code: 1,
            transaction_sub_code: 6,
            ref_number: "B1".into(),
            amount: Decimal::from(100),
            meal_period: 1,
            comment: "c".into(),
            clerk_id: "PDA".into(),
            transaction_time: at(),
            sts_code8: "5".into(),
        };
        ok(
            &rc::fo(rc::POST_SQL, db),
            &rc::post_parameters(&line).unwrap(),
        );
        for n in [1usize, 3] {
            let mut p: Vec<Param> = (0..n)
                .map(|i| big(&format!("Id{i}"), 10 + i as i64))
                .collect();
            p.push(Param::new("Comment", "void".to_owned()));
            on("fo", db, || ok(&rc::reverse_sql(db, n), &p));
        }
    }
    let p = [big("Id0", 1), Param::new("Comment", "void".to_owned())];
    on("fo", "SMILE_FO", || {
        refused(&rc::reverse_sql("srv].[SMILE_FO", 1), &p);
        refused(
            &rc::reverse_sql("SMILE_FO", 1).replace("(@Id0)", "(1)"),
            &p[1..],
        );
        // A valid database name that is not the one the verb resolved (RT-2017 R6b review).
        refused(&rc::reverse_sql("CT_Demo_FO", 1), &p);
    });
    // No database resolved: the hole takes nothing.
    refused(&rc::reverse_sql("SMILE_FO", 1), &p);
}

#[test]
fn every_fo_post_and_ar_statement_resolves() {
    ok(fp::LOCK_LOG_SQL, &[vc("Key", "fo:1:2:1")]);
    ok(
        fp::SAVE_LOG_SQL,
        &[
            vc("Key", "fo:1:2:1"),
            vc("Outcome", "posted"),
            big("FolioNum", 9),
            vc("BalanceCode", "A"),
            Param::new("Lines", ParamValue::I32(Some(2))),
            Param::new("Total", ParamValue::Decimal(Some(Decimal::from(10)))),
            Param::new("Reverses", ParamValue::VarChar(None)),
            Param::new("CommandId", Uuid::new_v4()),
        ],
    );
    let line = TxnFoPostLine {
        sts_codes: vec![String::new(); 8],
        ..TxnFoPostLine::default()
    };
    let call = FoPostCall {
        folio_num: 9,
        balance_code: "A",
        line: &line,
        at: at(),
    };
    for db in ["SMILE_FO", "CT_Demo_FO"] {
        ok(&rc::fo(fp::DECIMALS_SQL, db), &[]);
        ok(&rc::fo(fp::FOLIO_SQL, db), &[big("FolioNum", 9)]);
        ok(&rc::fo(fp::CREDIT_SQL, db), &[big("FolioNum", 9)]);
        ok(&rc::fo(fp::BALANCE_CODE_SQL, db), &[vc("Code", "A")]);
        ok(&rc::fo(fp::HOTEL_DATE_SQL, db), &[]);
        ok(
            &rc::fo(fp::POST_SQL, db),
            &fp::post_parameters(&call).unwrap(),
        );
    }
    ok(ap::LOCK_LOG_SQL, &[vc("Key", "ar:1:2:3")]);
    ok(
        ap::SAVE_LOG_SQL,
        &[
            vc("Key", "ar:1:2:3"),
            vc("Outcome", "posted"),
            big("AccountNo", 7),
            Param::new("Amount", ParamValue::Decimal(Some(Decimal::from(1)))),
            Param::new("Invoice", ParamValue::I64(None)),
            Param::new("Database", ParamValue::VarChar(None)),
            Param::new("Reference", "B1".to_owned()),
            Param::new("Reverses", ParamValue::VarChar(None)),
            Param::new("CommandId", Uuid::new_v4()),
        ],
    );
    ok(ap::NOT_POSTED_SQL, &[Param::new("Rvc", 5i32)]);
    for db in ["SMILE_BO", "CT_Demo_AR"] {
        ok(&rc::fo(ap::ACCOUNT_SQL, db), &[big("Account", 7)]);
        ok(&rc::fo(ap::SCHEMA_SQL, db), &[]);
        let inv = super::super::ar_post_invoice::ArInvoiceCall {
            account_no: 7,
            amount: Decimal::from(5),
            check_no: 1001,
            clerk: "PDA",
        };
        ok(&rc::fo(ap::INVOICE_SQL, db), &ap::invoice_parameters(&inv));
        ok(
            &rc::fo(ap::DELETE_SQL, db),
            &[big("Inv", 3), big("Account", 7)],
        );
        ok(&rc::fo(ap::RECALC_SQL, db), &[big("Account", 7)]);
        ok(&rc::fo(ac::SCHEMA_SQL, db), &[]);
        let app = [big("Account", 7), big("Invoice", 3), big("Payment", 4)];
        ok(&rc::fo(ac::APPLICATION_SQL, db), &app);
        ok(&rc::fo(ac::DELETE_APPLICATION_SQL, db), &app);
        ok(
            &rc::fo(ac::INVOICE_SQL, db),
            &[big("Invoice", 3), big("Account", 7)],
        );
        ok(
            &rc::fo(ac::MOVE_SQL, db),
            &[big("Invoice", 3), big("From", 7), big("To", 8)],
        );
    }
    ok(ac::LOCK_LOG_SQL, &[vc("Key", "arcorr:1:2")]);
    ok(
        ac::SAVE_LOG_SQL,
        &[
            vc("Key", "arcorr:1:2"),
            vc("Kind", "unapply"),
            vc("Outcome", "posted"),
            big("AccountNo", 7),
            Param::new("ToAccountNo", ParamValue::I64(None)),
            big("InvoiceNum", 3),
            Param::new("PaymentNum", ParamValue::I64(Some(4))),
            Param::new("Amount", ParamValue::Decimal(Some(Decimal::from(1)))),
            big("Rows", 1),
            Param::new("Database", ParamValue::VarChar(Some("SMILE_BO".into()))),
            Param::new("Reverses", ParamValue::VarChar(None)),
            Param::new("Reason", "typo".to_owned()),
            Param::new("Actor", "u1".to_owned()),
            Param::new("Approver", ParamValue::String(None)),
            Param::new("CommandId", Uuid::new_v4()),
        ],
    );
    refused(
        &rc::fo(ac::MOVE_SQL, "SMILE_BO"),
        &[big("Invoice", 3), big("From", 7)],
    );
}

#[test]
fn every_stock_balance_and_residue_statement_resolves() {
    ok(st::MAP_SQL, &[Param::new("StoreCode", 3i32)]);
    ok(
        st::DATABASE_ACCESS_SQL,
        &[Param::new("Name", "SMILE_BO".to_owned())],
    );
    for db in ["SMILE_BO", "CT_Demo_BO"] {
        let bo = |s: &str| s.replace("{0}", &format!("[{db}]"));
        ok(&bo(pos_stock::LEDGER_SQL), &[]);
        for n in [1usize, 3] {
            let ids: Vec<String> = (0..n).map(|i| format!("@R{i}")).collect();
            let p: Vec<Param> = (0..n).map(|i| Param::new(&format!("R{i}"), 3i32)).collect();
            let stores = bo(st::STORES_SQL).replace("{1}", &ids.join(", "));
            on("bo", db, || ok(&stores, &p));
            // Another database than the one resolved, or none resolved (RT-2017 R6b review).
            on("bo", "OTHER_BO", || refused(&stores, &p));
            refused(&stores, &p);
            let ids: Vec<String> = (0..n).map(|i| format!("@I{i}")).collect();
            let mut p = vec![Param::new("Rvc", 3i32)];
            p.extend((0..n).map(|i| vc(&format!("I{i}"), "A1")));
            let balances = bo(pos_stock::BALANCE_SQL).replace("{1}", &ids.join(", "));
            on("bo", db, || ok(&balances, &p));
            on("bo", "OTHER_BO", || refused(&balances, &p));
        }
    }
    let bo = pos_stock::BALANCE_SQL.replace("{0}", "[SMILE_BO]");
    on("bo", "SMILE_BO", || {
        refused(&bo.replace("{1}", "'A1'"), &[Param::new("Rvc", 3i32)]);
    });
    ok(res::APPLIED_LOG, &[]);
    ok(res::EMPTY_CHECKS, &[Param::new("MinAge", 30i32)]);
    for q in [
        res::ORPHAN_INFO,
        res::STALE_OPEN_LOGS,
        res::PDA_SEND_ORDER_EXISTS,
        res::ORPHAN_SEND_AUDITS,
    ] {
        ok(q, &[]);
    }
    let lock = || vec![Param::new("CheckNo", 1001i64), Param::new("RVCNo", 5i32)];
    let mut still = lock();
    still.push(Param::new("MinAge", 30i32));
    ok(res::STILL_EMPTY, &still);
    let mut cancel = lock();
    cancel.push(Param::new("CancelBy", "agent".to_owned()));
    ok(b::CANCEL_ORDER, &cancel);
    ok(
        res::DROP_INFO,
        &[Param::new("CheckNo", 1001i64), Param::new("TrnNo", 7i64)],
    );
    ok(res::CLOSE_OPEN_LOG, &lock());
}
