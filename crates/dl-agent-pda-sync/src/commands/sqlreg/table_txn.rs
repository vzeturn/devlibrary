//! The statements of the `txn.*` verbs, the Front Office batch post, the A/R post and corrections
//! and the two reads `pos.stock_balance` and `pos.order_residue` (RT-2017 R6b), admitted on the
//! command's own connection and transaction like the money verbs of R6a (`super::super::guard`).
//!
//! Every text is the module's own constant or builder output. A statement the module composes
//! from a live table (the snapshot's column lists, the shift update, an `IN` list over a site's
//! database) is registered as a template with typed holes: the table and key columns as a choice
//! of the allow-listed names, a database name as one bracketed plain name, the column, value and
//! `SET` lists as items of the builder's own forms over bracketed columns and numbered `@p`
//! parameters. Those parameters are typed by the live column, so such a statement accepts them
//! undeclared (`open`); every declared one is still checked. A verb log row that carries the
//! command id (a uniqueidentifier, which a registry statement cannot declare) is open the same way.

use dl_agent_ops::stmt::Hole;

use super::super::super::txn_value::{TxnInsertValue, TxnLiveColumn};
use super::super::super::{
    batches as b, pos_stock, sql_ar_correction as ac, sql_ar_post_invoice as ap,
    sql_fo_post_batch as fp, sql_order_residue as res, sql_stock_text as st, sql_txn as t,
    sql_txn_counters as k, sql_txn_room_charge as rc,
};
use super::{BO, D, FO, POS, PROBE, c, d, fo_db, on_db, w, with};
use crate::contracts::wire::{txn_counter_names, txn_scopes};

const TABLE: &str = "PdaRegistryProbeTable";
const KEY: &str = "PdaRegistryProbeKey";
const COLUMN: &str = "PdaRegistryProbeColumn";

fn bracket(names: &[&str]) -> Vec<String> {
    names.iter().map(|n| format!("[{n}]")).collect()
}

/// A builder's text with each probe replaced by its hole token.
fn holes(built: &str, map: &[(&str, &str)]) -> String {
    let mut text = built.to_owned();
    for (from, to) in map {
        assert!(text.contains(from), "the builder must emit {from}");
        text = text.replace(from, to);
    }
    text
}

fn probe_row() -> Vec<TxnInsertValue> {
    vec![TxnInsertValue {
        column: TxnLiveColumn::new(COLUMN, "int", 4, 10, 0),
        value: None,
        tcvn3: false,
    }]
}

/// The tables a snapshot replaces: the bill tables and the shift's money rows.
fn replaced_tables() -> Vec<String> {
    let mut v: Vec<&str> = txn_scopes::BILL_TABLES.to_vec();
    v.push("ShiftMoney");
    bracket(&v)
}

/// The tables an aggregate is read back from: every table the verbs write.
fn read_tables() -> Vec<String> {
    let mut v: Vec<&str> = txn_scopes::BILL_TABLES.to_vec();
    v.extend(txn_scopes::SHIFT_TABLES);
    v.push(txn_scopes::CASH_LOG_TABLE);
    bracket(&v)
}

fn scope_columns() -> Vec<String> {
    bracket(&[
        txn_scopes::BILL_SCOPE_COLUMN,
        txn_scopes::SHIFT_SCOPE_COLUMN,
        txn_scopes::CASH_LOG_KEY_COLUMN,
    ])
}

fn columns() -> Hole {
    Hole::Items(vec!["{c}".into()])
}

fn values() -> Hole {
    Hole::Items(vec!["{p}".into(), "dbo.Unicode2TCVN({p})".into()])
}

fn snapshot() -> Vec<D> {
    let delete = t::delete_sql(TABLE, KEY).expect("probe names");
    let select = t::select_sql(TABLE, KEY, "{list}").expect("probe names");
    let insert = t::insert_sql(TABLE, &probe_row()).expect("probe names");
    let identity = t::insert_identity_sql(TABLE, &probe_row()).expect("probe names");
    let update = t::update_sql(TABLE, KEY, &probe_row()).expect("probe names");
    let tk = |s: &str| {
        holes(
            s,
            &[
                (&format!("[{TABLE}]"), "{table}"),
                (&format!("[{KEY}]"), "{key}"),
            ],
        )
    };
    let tv = |s: &str| {
        holes(
            s,
            &[
                (&format!("[{TABLE}]"), "{table}"),
                (&format!("([{COLUMN}])"), "({cols})"),
                ("(@p0)", "({vals})"),
            ],
        )
    };
    let shift_tables = Hole::Choice(bracket(&t::SHIFT_WRITE_TABLES));
    vec![
        d(
            "pos.outlet.get.tableColumns",
            POS,
            vec![c(t::COLUMNS_SQL, "Table:nvarchar")],
        ),
        d(
            "pos.check.get.appliedVersion",
            POS,
            vec![
                c(t::LOCK_SQL, "Key:nvarchar").v("version"),
                c(t::LOCK_STATE_SQL, "Key:nvarchar").v("state"),
            ],
        ),
        w(
            "pos.check.save.appliedVersion",
            POS,
            vec![
                c(t::SAVE_SQL, "Key:nvarchar Version:bigint Hash:varchar")
                    .open()
                    .v("plain"),
                c(
                    t::SAVE_KEYED_SQL,
                    "Key:nvarchar Version:bigint Hash:varchar StoreKey:bigint?",
                )
                .open()
                .v("keyed"),
            ],
        ),
        // The snapshot savepoint (rolled back on a key conflict so the command log row commits).
        w(
            "pos.check.hold.snapshot",
            POS,
            vec![
                c(format!("SAVE TRANSACTION {};", t::SAVEPOINT), "").v("save"),
                c(format!("ROLLBACK TRANSACTION {};", t::SAVEPOINT), "").v("rollback"),
            ],
        ),
        w(
            "pos.check.remove.snapshotRows",
            POS,
            vec![
                c(tk(&delete), "Scope:bigint")
                    .h("table", Hole::Choice(replaced_tables()))
                    .h("key", Hole::Choice(scope_columns())),
            ],
        ),
        w(
            "pos.check.add.snapshotRow",
            POS,
            vec![
                c(tv(&insert), "")
                    .h("table", Hole::Choice(replaced_tables()))
                    .h("cols", columns())
                    .h("vals", values())
                    .open(),
            ],
        ),
        d(
            "pos.check.list.snapshotRows",
            POS,
            vec![
                c(tk(&select), "Scope:bigint")
                    .h(
                        "list",
                        Hole::Items(vec![
                            "{c}".into(),
                            "CONVERT(varbinary(max), {c}) AS {c}".into(),
                        ]),
                    )
                    .h("table", Hole::Choice(read_tables()))
                    .h("key", Hole::Choice(scope_columns())),
            ],
        ),
        w(
            "pos.shift.add.row",
            POS,
            vec![
                c(tv(&identity), "")
                    .h("table", shift_tables.clone())
                    .h("cols", columns())
                    .h("vals", values())
                    .open(),
            ],
        ),
        w(
            "pos.shift.update.row",
            POS,
            vec![
                c(
                    holes(
                        &update,
                        &[
                            (&format!("[{TABLE}]"), "{table}"),
                            (&format!("[{COLUMN}] = @p0"), "{set}"),
                            (&format!("[{KEY}]"), "{key}"),
                        ],
                    ),
                    "Key:bigint",
                )
                .h("table", shift_tables)
                .h(
                    "set",
                    Hole::Items(vec![
                        "{c} = {p}".into(),
                        "{c} = dbo.Unicode2TCVN({p})".into(),
                    ]),
                )
                .h("key", Hole::Choice(bracket(&t::SHIFT_KEY_COLUMNS)))
                .open(),
            ],
        ),
    ]
}

fn counters() -> Vec<D> {
    let mut in_use = Vec::new();
    for name in txn_counter_names::ALL {
        for (table, column, by_rvc, raw) in k::backing(name) {
            let text = k::in_use_sql(table, column, *by_rvc, *raw).expect("a fixed table");
            // The read of a table not kept per RVC never reads @Rvc, which the module still
            // sends: that text is open and leaves @Rvc undeclared (RT-2017 R6b review).
            let call = if text.contains("@Rvc") {
                c(text, "Rvc:int Prefix:bigint")
            } else {
                c(text, "Prefix:bigint").open()
            };
            in_use.push(call.v(*table));
        }
    }
    vec![
        d(
            "pos.outlet.get.counterObject",
            POS,
            vec![c(k::OWN_OBJECT_SQL, "Object:nvarchar")],
        ),
        w(
            "pos.outlet.open.counter",
            POS,
            vec![c(k::LOCK_SQL, "Rvc:int Name:varchar")],
        ),
        w(
            "pos.outlet.change.counter",
            POS,
            vec![c(k::RAISE_SQL, "Rvc:int Name:varchar Value:bigint")],
        ),
        d("pos.check.get.counterInUse", POS, in_use),
    ]
}

fn room_charge() -> Vec<D> {
    let reverse = holes(
        &rc::reverse_sql(PROBE, 1),
        &[(&format!("[{PROBE}]"), "{fo}"), ("@Id0", "{ids}")],
    );
    vec![
        d(
            "pos.outlet.get.roomChargeLink",
            POS,
            vec![c(rc::LINK_SQL, "Rvc:int TrnCode:int TrnSub:int")],
        ),
        d(
            "fo.folio.list.postable",
            FO,
            vec![
                with(on_db(&fo_db(rc::FOLIOS_BY_ROOM_SQL), "fo"), "Room:varchar").v("room"),
                with(
                    on_db(&fo_db(rc::FOLIO_BY_NUMBER_SQL), "fo"),
                    "FolioNum:bigint",
                )
                .v("number"),
            ],
        ),
        d(
            "fo.transaction.list.active",
            FO,
            vec![with(
                on_db(&fo_db(rc::ACTIVE_SQL), "fo"),
                "FolioNum:bigint Ref:varchar",
            )],
        ),
        w(
            "fo.transaction.post.roomCharge",
            FO,
            vec![with(
                on_db(&fo_db(rc::POST_SQL), "fo"),
                "FolioNum:varchar TrnCode:varchar TrnSub:varchar Ref:varchar Amount:decimal \
                 MealPeriod:int Comment:nvarchar Clerk:varchar At:datetime2 Sts8:varchar",
            )],
        ),
        w(
            "fo.transaction.unpost.roomCharge",
            FO,
            vec![
                c(reverse, "Comment:nvarchar Id#:bigint")
                    .h("fo", Hole::Db)
                    .h("ids", Hole::ParamList),
            ],
        ),
    ]
}

fn fo_post() -> Vec<D> {
    vec![
        d(
            "pos.payment.get.folioPostLog",
            POS,
            vec![c(fp::LOCK_LOG_SQL, "Key:varchar")],
        ),
        w(
            "pos.payment.save.folioPostLog",
            POS,
            vec![
                c(
                    fp::SAVE_LOG_SQL,
                    "Key:varchar Outcome:varchar FolioNum:bigint BalanceCode:varchar Lines:int \
                 Total:decimal Reverses:varchar?",
                )
                .open(),
            ],
        ),
        d(
            "fo.hotel.get.baseDecimals",
            FO,
            vec![on_db(&fo_db(fp::DECIMALS_SQL), "fo")],
        ),
        d(
            "fo.folio.get.status",
            FO,
            vec![with(on_db(&fo_db(fp::FOLIO_SQL), "fo"), "FolioNum:bigint")],
        ),
        d(
            "fo.folio.get.credit",
            FO,
            vec![with(on_db(&fo_db(fp::CREDIT_SQL), "fo"), "FolioNum:bigint")],
        ),
        d(
            "fo.folio.get.balanceCode",
            FO,
            vec![with(
                on_db(&fo_db(fp::BALANCE_CODE_SQL), "fo"),
                "Code:varchar",
            )],
        ),
        w(
            "fo.transaction.post.interfaceLine",
            FO,
            vec![with(
                on_db(&fo_db(fp::POST_SQL), "fo"),
                "FolioNum:varchar Bal:varchar Major:varchar Minor:varchar Ref:varchar \
                 Amount:decimal Sub:decimal Tax:decimal TaxCode:varchar Srv:decimal \
                 SrvCode:varchar Count:int Meal:int Comment:nvarchar Org:decimal OrgCur:varchar \
                 At:datetime2 ExRate:decimal S1:varchar S2:varchar S3:varchar S4:varchar \
                 S5:varchar S6:varchar S7:varchar S8:varchar STax:decimal? STaxCode:varchar",
            )],
        ),
    ]
}

fn ar() -> Vec<D> {
    vec![
        d(
            "pos.payment.get.arPostLog",
            POS,
            vec![c(ap::LOCK_LOG_SQL, "Key:varchar")],
        ),
        w(
            "pos.payment.save.arPostLog",
            POS,
            vec![
                c(
                    ap::SAVE_LOG_SQL,
                    "Key:varchar Outcome:varchar AccountNo:bigint Amount:decimal Invoice:bigint? \
                 Database:varchar? Reference:nvarchar Reverses:varchar?",
                )
                .open(),
            ],
        ),
        d(
            "pos.outlet.get.arNotPosted",
            POS,
            vec![c(ap::NOT_POSTED_SQL, "Rvc:int")],
        ),
        d(
            "bo.ar.get.clientAccount",
            BO,
            vec![with(on_db(&fo_db(ap::ACCOUNT_SQL), "ar"), "Account:bigint")],
        ),
        d(
            "bo.ar.get.invoiceSchema",
            BO,
            vec![on_db(&fo_db(ap::SCHEMA_SQL), "ar")],
        ),
        w(
            "bo.ar.post.invoice",
            BO,
            vec![with(
                on_db(&fo_db(ap::INVOICE_SQL), "ar"),
                "Account:bigint Amount:decimal Ref:varchar Clerk:varchar",
            )],
        ),
        w(
            "bo.ar.delete.invoice",
            BO,
            vec![with(
                on_db(&fo_db(ap::DELETE_SQL), "ar"),
                "Inv:bigint Account:bigint",
            )],
        ),
        w(
            "bo.ar.rebalance.account",
            BO,
            vec![with(on_db(&fo_db(ap::RECALC_SQL), "ar"), "Account:bigint")],
        ),
        // txn.ar_unapply / txn.ar_folio_transfer (RT-1772)
        d(
            "pos.payment.get.arCorrectionLog",
            POS,
            vec![c(ac::LOCK_LOG_SQL, "Key:varchar")],
        ),
        w(
            "pos.payment.save.arCorrectionLog",
            POS,
            vec![
                c(
                    ac::SAVE_LOG_SQL,
                    "Key:varchar Kind:varchar Outcome:varchar AccountNo:bigint ToAccountNo:bigint? \
                 InvoiceNum:bigint PaymentNum:bigint? Amount:decimal Rows:bigint \
                 Database:varchar? Reverses:varchar? Reason:nvarchar Actor:nvarchar \
                 Approver:nvarchar?",
                )
                .open(),
            ],
        ),
        d(
            "bo.ar.get.correctionSchema",
            BO,
            vec![on_db(&fo_db(ac::SCHEMA_SQL), "ar")],
        ),
        d(
            "bo.ar.get.application",
            BO,
            vec![with(
                on_db(&fo_db(ac::APPLICATION_SQL), "ar"),
                "Account:bigint Invoice:bigint Payment:bigint",
            )],
        ),
        w(
            "bo.ar.remove.application",
            BO,
            vec![with(
                on_db(&fo_db(ac::DELETE_APPLICATION_SQL), "ar"),
                "Account:bigint Invoice:bigint Payment:bigint",
            )],
        ),
        d(
            "bo.ar.get.invoiceHolding",
            BO,
            vec![with(
                on_db(&fo_db(ac::INVOICE_SQL), "ar"),
                "Invoice:bigint Account:bigint",
            )],
        ),
        w(
            "bo.ar.change.invoiceAccount",
            BO,
            vec![with(
                on_db(&fo_db(ac::MOVE_SQL), "ar"),
                "Invoice:bigint From:bigint To:bigint",
            )],
        ),
    ]
}

fn reads() -> Vec<D> {
    let bo_db = |s: &str| s.replace("{0}", &format!("[{PROBE}]"));
    let list = |s: &str| {
        holes(
            &bo_db(s),
            &[(&format!("[{PROBE}]"), "{bo}"), ("{1}", "{ids}")],
        )
    };
    vec![
        // pos.stock_balance
        d(
            "pos.outlet.get.stockMap",
            POS,
            vec![c(st::MAP_SQL, "StoreCode:int")],
        ),
        d(
            "pos.outlet.get.stockDatabaseAccess",
            POS,
            vec![c(st::DATABASE_ACCESS_SQL, "Name:nvarchar")],
        ),
        d(
            "bo.inventory.get.ledger",
            BO,
            vec![on_db(&bo_db(pos_stock::LEDGER_SQL), "bo")],
        ),
        d(
            "bo.inventory.get.stores",
            BO,
            vec![
                c(list(st::STORES_SQL), "R#:int")
                    .h("bo", Hole::Db)
                    .h("ids", Hole::ParamList),
            ],
        ),
        d(
            "bo.inventory.list.balances",
            BO,
            vec![
                c(list(pos_stock::BALANCE_SQL), "Rvc:int I#:varchar")
                    .h("bo", Hole::Db)
                    .h("ids", Hole::ParamList),
            ],
        ),
        // pos.order_residue
        d(
            "pos.check.list.residue",
            POS,
            vec![
                c(res::APPLIED_LOG, "").v("applied"),
                c(res::EMPTY_CHECKS, "MinAge:int").v("emptyChecks"),
                c(res::ORPHAN_INFO, "").v("orphanInfo"),
                c(res::STALE_OPEN_LOGS, "").v("staleOpenLogs"),
                c(res::PDA_SEND_ORDER_EXISTS, "").v("sendOrderTable"),
                c(res::ORPHAN_SEND_AUDITS, "").v("orphanSendAudits"),
                c(res::STILL_EMPTY, "CheckNo:bigint RVCNo:int MinAge:int").v("stillEmpty"),
            ],
        ),
        w(
            "pos.check.cancel.emptyCheck",
            POS,
            vec![
                // pos.order_residue --apply
                c(
                    b::CANCEL_ORDER,
                    "CheckNo:bigint RVCNo:int CancelBy:nvarchar",
                )
                .v("residue"),
                // order.check_cancel_empty: the rows POS WIN HideCheck leaves (RT-2195)
                c(
                    b::CANCEL_EMPTY_ORDER,
                    "CheckNo:bigint RVCNo:int CancelBy:nvarchar",
                )
                .v("hideCheck"),
            ],
        ),
        w(
            "pos.check.remove.orphanInfo",
            POS,
            vec![c(res::DROP_INFO, "CheckNo:bigint TrnNo:bigint")],
        ),
        w(
            "pos.check.close.openLog",
            POS,
            vec![c(res::CLOSE_OPEN_LOG, "CheckNo:bigint RVCNo:int")],
        ),
    ]
}

/// The R6b statements, by verb group.
pub(super) fn defs() -> Vec<D> {
    let mut v = snapshot();
    v.extend(counters());
    v.extend(room_charge());
    v.extend(fo_post());
    v.extend(ar());
    v.extend(reads());
    v
}

/// The template texts of R6b (statements with holes), for the variant pins.
#[cfg(test)]
pub(crate) fn templates() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for def in defs() {
        for call in &def.calls {
            if !call.holes.is_empty() {
                let key = match &call.variant {
                    Some(v) => format!("sqlreg.{}#{v}", def.op),
                    None => format!("sqlreg.{}", def.op),
                };
                out.push((key, call.text.clone()));
            }
        }
    }
    out
}
