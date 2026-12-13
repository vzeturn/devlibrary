//! RT-2017 R6c: every statement the remaining write verbs send, built by the module's own builders
//! with realistic inputs, is admitted; edits, unregistered tables and lists are refused.

use dl_decimal::Decimal;
use dl_tds::{Param, ParamValue};

use super::super::master::{ColumnKind, ENTITIES, KeyKind, statement_params};
use super::super::{
    batches as b, batches_discount, schema_guard, sql_cashier as ca, sql_check_admin as ck,
    sql_line_edit as le, sql_meal_check as mc, sql_order as o, sql_stock as ss,
    sql_stock_post as sp, sql_stock_text as st, sql_store, sql_table as t, sql_text as q,
    sql_tip_group as tg,
};
use super::{Db, R6C_VERBS, Reader, covered};
use crate::contracts::wire::{self as p, TipGroupRow, table_command_types};
use crate::staff::source::CashierColumns;
use crate::util::ctx::Ctx;

fn check(text: &str, params: &[Param]) -> Result<(), String> {
    Db::check(None)
        .read(text, params, &Ctx::background())
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn ok(text: &str, params: &[Param]) {
    if let Err(e) = check(text, params) {
        panic!("{e}: {}", text.chars().take(120).collect::<String>());
    }
}

fn refused(text: &str, params: &[Param]) {
    assert!(
        check(text, params).is_err(),
        "admitted: {}",
        text.chars().take(120).collect::<String>()
    );
}

fn on(hole: &str, dbs: &[&str], f: impl FnOnce()) {
    super::guard::scoped(false, None, || {
        for db in dbs {
            super::guard::choose_db(hole, db);
        }
        f();
    });
}

fn vc(name: &str, v: &str) -> Param {
    Param::new(name, ParamValue::VarChar(Some(v.to_owned())))
}

fn nv(name: &str, v: &str) -> Param {
    Param::new(name, v.to_owned())
}

fn day() -> dl_time::Date {
    dl_time::Date::new(2026, 11, 24).unwrap()
}

fn dec(s: &str) -> Decimal {
    s.parse().unwrap()
}

#[test]
fn every_r6c_verb_is_covered_and_no_command_verb_is_left() {
    for v in R6C_VERBS {
        assert!(covered(v), "{v}");
    }
    // Every verb the executor dispatches is covered, but the read verbs of R5 (they run through
    // their own registry reader) and the legacy export (its own read connection).
    let reads = [
        "fo.inhouse_search",
        "fo.ar_search",
        "fo.guest_picture",
        "fo.hotel_date",
        "fo.meal_package",
        "fo.meal_groups",
        "pos.po_number_read",
        "pos.revenue_summary",
        "pos.bill_list",
        "legacy.export",
    ];
    for v in super::super::executor::runnable_order_types() {
        assert!(
            covered(&v) || reads.contains(&v.as_str()),
            "{v} runs legacy-only"
        );
    }
}

#[test]
fn every_order_statement_resolves() {
    let open = p::OrderCheckOpenPayload {
        rvc_no: 4,
        table_no: "T1".into(),
        num_guest: 2,
        cashier: "AN".into(),
    };
    ok(b::OPEN_CHECK, &o::open_parameters(&open));
    ok(q::ITEM_EXISTS, &[nv("ItemCode", "A1")]);
    let line = [
        Param::new("RVCNo", 4i32),
        Param::new("CheckNo", 9001i64),
        Param::new("TrnSeq", 3i64),
    ];
    ok(q::FIND_LINE, &line);
    ok(batches_discount::LINE_DISCOUNTED, &line);
    ok(le::LINE_EDIT_FACTS, &line);
    ok(le::LINE_NOTE, &[Param::new("TrnSeq", 3i64)]);
    ok(le::SET_NOTE, &le::set_note_parameters(3, "no ice"));
    ok(
        le::SET_QTY,
        &le::set_qty_parameters(4, 9001, 3, dl_decimal::Decimal::from(2), "TST"),
    );
    ok(
        ck::CHANGE_OWNER,
        &ck::check_owner_parameters(&p::OrderCheckOwnerPayload {
            rvc_no: 4,
            check_no: 9001,
            new_owner: "AN".into(),
            cashier: "MG".into(),
        }),
    );
    ok(
        ck::CHECK_LOCK,
        &ck::check_lock_parameters(&p::OrderCheckLockPayload {
            rvc_no: 4,
            check_no: 9001,
            mode: "force".into(),
            cashier: "MG".into(),
            workstation: Some("PDA-03".into()),
        }),
    );
    let post = p::OrderItemPostPayload {
        rvc_no: 4,
        check_no: 9001,
        cashier: "AN".into(),
        item_code: "A1".into(),
        qty: dec("2"),
        price: dec("15000"),
        note: Some("hot".into()),
        open_name: Some("Open item".into()),
        ..p::OrderItemPostPayload::default()
    };
    ok(b::POST_ITEM, &o::post_parameters(&post));
    ok(
        b::PENDING_SEND_SEQS,
        &[Param::new("RVCNo", 4i32), Param::new("CheckNo", 9001i64)],
    );
    let send = p::OrderSendPayload {
        rvc_no: 4,
        check_no: 9001,
        cashier: "AN".into(),
        pda_handled: Some(true),
        ..p::OrderSendPayload::default()
    };
    ok(b::SEND_ORDER, &o::send_parameters(&send));
    let void = p::OrderItemVoidPayload {
        rvc_no: 4,
        check_no: 9001,
        trn_seq: 3,
        cashier: "AN".into(),
        reason: Some("wrong".into()),
        author_cashier: Some("MG".into()),
        ..p::OrderItemVoidPayload::default()
    };
    ok(b::VOID_UNSENT, &o::void_unsent_parameters(&void));
    ok(b::VOID_SENT, &o::void_parameters(&void));
    ok(
        b::SET_COVERS,
        &o::covers_parameters(&p::OrderCoversPayload {
            rvc_no: 4,
            check_no: 9001,
            num_guest: 3,
            num_child: 1,
            cashier: "AN".into(),
        }),
    );
    let combo = p::OrderComboPostPayload {
        rvc_no: 4,
        check_no: 9001,
        cashier: "AN".into(),
        combo_code: "C1".into(),
        qty: dec("1"),
        price: dec("90000"),
        ..p::OrderComboPostPayload::default()
    };
    ok(b::POST_COMBO, &o::combo_parameters(&combo));
    // A changed batch is refused.
    refused(
        &b::POST_ITEM.replace("SET NOCOUNT ON;", "SET NOCOUNT OFF;"),
        &o::post_parameters(&post),
    );
}

#[test]
fn every_table_statement_resolves() {
    for verb in table_command_types::ALL {
        let Some(cols) = schema_guard::columns(verb) else {
            continue;
        };
        ok(
            &q::missing_columns_sql(cols.len()),
            &t::missing_columns_parameters(cols),
        );
    }
    // A probe of a length no verb has is not registered.
    refused(
        &q::missing_columns_sql(40),
        &(0..40)
            .flat_map(|i| [nv(&format!("t{i}"), "T"), nv(&format!("c{i}"), "C")])
            .collect::<Vec<_>>(),
    );
    let lock = t::lock_parameters(4, 9001);
    ok(b::LOCK_CHECK, &lock);
    ok(q::MONEY_FACTS, &lock);
    ok(b::MOVE_SOURCE_LINES, &lock);
    ok(
        q::EMPTY_BILL_FACTS,
        &t::empty_bill_facts_parameters(4, 9001, "2026-11-24 08:00:00"),
    );
    ok(
        q::SET_PO_NUMBER,
        &t::po_number_parameters(&p::OrderPoNumberPayload {
            rvc_no: 4,
            check_no: 9001,
            po_number: Some("PO-1".into()),
        }),
    );
    ok(
        b::TABLE_INFO,
        &t::table_info_parameters(&p::OrderTableChangePayload {
            rvc_no: 4,
            check_no: 9001,
            table_no: "T2".into(),
            num_guest: 2,
            ..p::OrderTableChangePayload::default()
        }),
    );
    let transfer = p::OrderTableTransferPayload {
        rvc_no: 4,
        check_no: 9001,
        to_table_no: " T3 ".into(),
        ..p::OrderTableTransferPayload::default()
    };
    ok(
        b::TRANSFER_HEADER,
        &t::transfer_header_parameters(&transfer),
    );
    ok(
        b::TRANSFER_LINE_INFO,
        &t::transfer_line_info_parameters(&transfer),
    );
    let merge = p::OrderCheckMergePayload {
        rvc_no: 4,
        target_check_no: 9001,
        source_check_no: 9002,
        cashier: "AN".into(),
        ..p::OrderCheckMergePayload::default()
    };
    ok(b::MERGE_LINES, &t::merge_lines_parameters(&merge));
    ok(b::MERGE_LINE_INFO, &t::merge_line_info_parameters(&merge));
    ok(b::CANCEL_ORDER, &t::cancel_parameters(&merge));
    ok(b::RE_CALC_BILL, &[Param::new("CheckNo", 9001i64)]);
    let mv = p::OrderItemsMovePayload {
        rvc_no: 4,
        from_check_no: 9001,
        to_check_no: 9002,
        trn_seqs: vec![3, 4],
        cashier: "AN".into(),
        ..p::OrderItemsMovePayload::default()
    };
    ok(b::MOVE_GROUP_LINES, &t::move_group_parameters(&mv, 3));
    ok(b::MOVE_GROUP_TAKES, &t::move_group_parameters(&mv, 3));
    ok(b::MOVE_LINE, &t::move_line_parameters(&mv, 3));
    ok(b::MOVE_LINE_INFO, &t::move_line_info_parameters(&mv, 3));
    ok(b::LOG_TRN_MOVE, &t::log_trn_move_parameters(&mv, &[3, 4]));
    for sql in ["SAVE", "ROLLBACK"] {
        ok(&format!("{sql} TRANSACTION {};", q::AUDIT_SAVEPOINT), &[]);
    }
    ok(
        b::CANCEL_EMPTY_ORDER,
        &t::cancel_empty_parameters(&p::OrderCheckCancelEmptyPayload {
            rvc_no: 4,
            check_no: 9001,
            cashier: "AN".into(),
            ..p::OrderCheckCancelEmptyPayload::default()
        }),
    );
}

#[test]
fn every_kds_and_reservation_statement_resolves() {
    ok(
        q::OPEN_CHECK_BELONGS,
        &[Param::new("CheckNo", 9001i64), nv("Rvc", "4")],
    );
    ok(q::KDS_ACCEPT_COLUMNS, &[]);
    let line = [Param::new("CheckNo", 9001i64), Param::new("TrnNo", 3i64)];
    ok(
        q::KDS_ACCEPT,
        &[line[0].clone(), line[1].clone(), nv("Cashier", "AN")],
    );
    for sql in [q::KDS_UNACCEPT, q::KDS_DONE, q::KDS_UNDONE] {
        ok(sql, &line);
    }
    let r = p::ReservationSavePayload {
        rvc_no: 4,
        guest_info: "Nguyen".into(),
        table_num: "T1".into(),
        booker: Some("Lan".into()),
        ..p::ReservationSavePayload::default()
    };
    ok(
        q::INSERT_RESERVATION,
        &sql_store::reservation_parameters(&r).unwrap(),
    );
    ok(
        q::DELETE_RESERVATION,
        &[Param::new("Id", 12i32), nv("Rvc", "4")],
    );
}

#[test]
fn every_meal_and_tip_statement_resolves() {
    ok(mc::TABLE_SQL, &[]);
    let meal = p::PosMealCheckPostPayload {
        rvc: 4,
        meal_date: "2026-11-24".into(),
        meal_period: 1,
        folio_num: 5001,
        package_code: "BF".into(),
        qty: 2,
        trn_code: 12,
        trn_sub: 1,
        clerk: "AN".into(),
        ..p::PosMealCheckPostPayload::default()
    };
    for db in ["SMILE_FO", "CT_Demo_FO"] {
        ok(&mc::insert_statement(db), &mc::insert_parameters(&meal));
    }
    ok(
        mc::DELETE_SQL,
        &[
            Param::new("Seq", 7i64),
            Param::new("Rvc", 4i32),
            Param::new("FolioNum", 5001i64),
        ],
    );
    ok(tg::TABLE_SQL, &[]);
    ok(tg::DELETE_SQL, &[]);
    for n in [1usize, 3] {
        let rows: Vec<TipGroupRow> = (0..n)
            .map(|i| TipGroupRow {
                item_class: i32::try_from(i).unwrap() + 1,
                tip_class: "Bar".into(),
            })
            .collect();
        ok(&tg::insert_statement(n), &tg::insert_parameters(&rows));
    }
    // A literal where a parameter stands is refused.
    refused(
        "INSERT INTO dbo.TipGroup (IClass, TipClass, TipRate) VALUES (@C0, 'Bar', NULL);",
        &[Param::new("C0", 1i32)],
    );
}

#[test]
fn every_cashier_statement_resolves() {
    let key = || vc("Key", "AN");
    ok(ca::SCHEMA_SQL, &[]);
    ok(ca::RVC_SQL, &[key()]);
    let mut perm = vec![key()];
    perm.extend((0..5).map(|i| vc(&format!("f{i}"), "F")));
    ok(ca::PERMISSION_SQL, &perm);
    for has_is_disable in [false, true] {
        ok(
            &ca::pin_taken_sql(has_is_disable),
            &[
                key(),
                Param::new("Pin", ParamValue::String(Some("1234".into()))),
            ],
        );
        for has_security in [false, true] {
            for full_name_is_unicode in [false, true] {
                let cols = CashierColumns {
                    has_is_disable,
                    has_security,
                    full_name_is_unicode,
                };
                ok(&ca::clerk_select_sql(cols), &[key()]);
                let mut w = vec![
                    key(),
                    Param::new("Name", ParamValue::String(Some("An".into()))),
                ];
                if has_is_disable {
                    w.push(Param::new("IsDisable", ParamValue::Bool(Some(false))));
                }
                if has_security {
                    w.push(Param::new("Security", ParamValue::I32(Some(2))));
                }
                ok(&ca::update_sql(cols, false), &w);
                w.push(vc("Pin", "1234"));
                ok(&ca::update_sql(cols, true), &w);
                ok(&ca::insert_sql(cols), &w);
            }
        }
    }
    ok(ca::DELETE_ALL_RVCS_SQL, &[key()]);
    for n in [1usize, 3] {
        let mut ps = vec![key()];
        ps.extend((0..n).map(|i| Param::new(&format!("r{i}"), ParamValue::I32(Some(4)))));
        ok(&ca::delete_rvcs_sql(n), &ps);
    }
    refused(&ca::DELETE_RVCS_SQL.replace("@rvcs", "4"), &[key()]);
    ok(
        ca::INSERT_RVC_SQL,
        &[key(), Param::new("Rvc", ParamValue::I32(Some(4)))],
    );
    ok(
        ca::PERMISSION_UPSERT_SQL,
        &[
            key(),
            vc("Function", "F"),
            Param::new("Allowed", ParamValue::Bool(Some(true))),
        ],
    );
}

/// A valid payload value of a master column.
fn value(kind: ColumnKind) -> String {
    match kind {
        ColumnKind::Bool => "1".into(),
        ColumnKind::Int { min, .. } => min.max(0).to_string(),
        ColumnKind::Numeric { .. } => "1".into(),
        _ => "A".into(),
    }
}

#[test]
fn every_master_statement_resolves() {
    ok(
        super::super::master::COLUMNS_SQL,
        &[nv("Table", "dbo.IClassDef")],
    );
    ok(
        super::super::master::CREATE_LOCK_SQL,
        &[nv("Resource", "pda-master-create:dbo.IClassDef")],
    );
    for e in ENTITIES {
        let parts: Vec<&str> = e
            .key
            .iter()
            .map(|k| match k.kind {
                KeyKind::Outlet | KeyKind::Int => "1",
                KeyKind::Str { .. } => "A",
            })
            .collect();
        let key = e
            .parse_key(&parts.join(":"))
            .unwrap_or_else(|| panic!("{}: a key", e.wire));
        let full: Vec<(String, String)> = e
            .writable
            .iter()
            .map(|c| (c.name.to_owned(), value(c.kind)))
            .collect();
        let values: Vec<(&str, &str)> =
            full.iter().map(|(n, v)| (n.as_str(), v.as_str())).collect();
        let params = statement_params(e, &key, &values).expect("the parameters");
        let keys = &params[..e.key.len()];
        for for_create in [false, true] {
            if for_create && e.insert_sql.is_none() {
                continue;
            }
            let select = e.select_sql("[A], CONVERT(varbinary(max), [B]) AS [B]", for_create);
            ok(&select, keys);
            refused(&e.select_sql("[A], (SELECT 1) AS [B]", for_create), keys);
        }
        ok(e.update_sql, &params);
        if let Some(insert) = e.insert_sql {
            ok(insert, &params);
        }
        if e.keeps_missing {
            // A field the editor left out of an update is bound NULL.
            let params = statement_params(e, &key, &[]).expect("the parameters");
            ok(e.update_sql, &params);
        }
    }
}

#[test]
fn every_stock_statement_resolves() {
    let held = [
        nv("Key", "stock:4:9001"),
        vc("Item", "A1"),
        Param::new("Store", 3i32),
        Param::new("Qty", dec("1.5000")),
        Param::new("Day", ParamValue::Date(Some(day()))),
    ];
    ok(st::HELD_SQL, &held[..1]);
    ok(st::SAVE_HELD_SQL, &held[..1]);
    ok(st::INSERT_HELD_SQL, &held);
    ok(
        ss::SAVE_APPLIED_SQL,
        &[
            nv("Key", "stock:4:9001"),
            Param::new("Version", 1i64),
            vc("Hash", "h"),
            Param::new("CommandId", dl_uuid::Uuid::from_u128(1)),
            Param::new("StoreKey", Option::<i64>::None),
        ],
    );
    for db in ["SMILE_BO", "CT_Demo_BO"] {
        let bo = |s: &str| s.replace("{0}", &format!("[{db}]"));
        for s in [
            st::READY_SQL,
            st::COUNT_READY_SQL,
            st::RECEIPT_READY_SQL,
            st::VOUCHER_TYPES_SQL,
            st::RECEIPT_VOUCHER_TYPE_SQL,
            st::SX_PROFILE_SQL,
            st::RECEIPT_PROFILE_SQL,
            st::SETTINGS_SQL,
            st::POST_PARAMETERS_SQL,
            st::RECEIPT_POST_PARAMETERS_SQL,
        ] {
            ok(&bo(s), &[]);
        }
        ok(&bo(st::STORE_TYPE_SQL), &[Param::new("Rvc", 3i32)]);
        ok(&bo(st::UNPOSTABLE_SQL), &[Param::new("VSeq", 7i64)]);
        ok(&bo(st::ISSUE_READ_SQL), &[Param::new("VSeq", 7i64)]);
        ok(&bo(st::COUNT_READ_SQL), &[Param::new("Session", 7i64)]);
        ok(&bo(st::RECEIPT_READ_SQL), &[Param::new("Seq", 7i64)]);
        ok(
            &bo(st::COUNT_TARGET_SQL),
            &[
                Param::new("Store", 3i32),
                Param::new("Loc", 5i32),
                vc("Dept", "D1"),
            ],
        );
        for n in [1usize, 3] {
            let items: Vec<Param> = (0..n).map(|i| vc(&format!("I{i}"), "A1")).collect();
            let unknown = ss::unknown_items_text(db, n);
            on("bo", &[db], || ok(&unknown, &items));
            on("bo", &["OTHER_BO", db], || ok(&unknown, &items));
            on("bo", &["OTHER_BO"], || refused(&unknown, &items));
            let mut target = vec![Param::new("Store", 3i32), Param::new("Vendor", 77i64)];
            target.extend(items.iter().cloned());
            on("bo", &[db], || ok(&ss::receipt_target_text(db, n), &target));
            let mut lines = Vec::new();
            for i in 0..n {
                lines.push(vc(&format!("C{i}"), "A1"));
                lines.push(Param::new(&format!("Q{i}"), dec("1.0000")));
            }
            let mut voucher = vec![
                Param::new("JType", ParamValue::VarChar(None)),
                nv("LockPrefix", "Pda_TxnStockVNo:x:"),
                Param::new("P", 202611i32),
                Param::new("VDate", ParamValue::DateTime(Some(day().midnight()))),
                vc("VDesc", "bill"),
                Param::new("TrnSub", 50i32),
                vc("VRef", "9001"),
                vc("User", "AN"),
                Param::new("StoreRvc", 3i32),
                Param::new("WithRvc", 5i32),
                Param::new("Dept", ParamValue::VarChar(None)),
            ];
            voucher.extend(lines.iter().cloned());
            on("bo", &[db], || ok(&sp::voucher_text(db, n), &voucher));
            let mut count = voucher.clone();
            count.retain(|x| !matches!(x.name(), "TrnSub" | "VRef" | "Dept"));
            count.push(vc("Dept", "D1"));
            on("bo", &[db], || ok(&sp::count_text(db, n), &count));
            let mut receipt = vec![
                nv("LockPrefix", "Pda_TxnStockVNo:x:"),
                vc("Init", "PNK"),
                Param::new("Width", 4i32),
                Param::new("P", 202611i32),
                Param::new("VDate", ParamValue::DateTime(Some(day().midnight()))),
                vc("VDesc", "r"),
                vc("VRef", "r"),
                vc("User", "AN"),
                Param::new("StoreRvc", 3i32),
                Param::new("Vendor", 77i64),
            ];
            for i in 0..n {
                receipt.push(vc(&format!("C{i}"), "A1"));
                receipt.push(Param::new(&format!("Q{i}"), dec("1.0000")));
                receipt.push(Param::new(&format!("U{i}"), dec("2.0000")));
            }
            on("bo", &[db], || ok(&sp::receipt_text(db, n), &receipt));
        }
        let post = [Param::new("VSeq", 7i64), vc("User", "AN")];
        for args in [
            "@VSeq = @VSeq",
            "@vSeq = @VSeq, @IsSale = 0, @UserName = @User",
        ] {
            on("bo", &[db], || ok(&sp::post_text(db, args), &post));
        }
        on("bo", &[db], || {
            refused(&sp::post_text(db, "@VSeq = @VSeq; DROP TABLE x"), &post);
            refused(&sp::post_text(db, "@VSeq = 1"), &post);
        });
    }
}
