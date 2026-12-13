//! The statements of the remaining write verbs of RT-2017 R6c, admitted on the command's own
//! connection and transaction like the money verbs of R6a and the txn verbs of R6b
//! (`super::super::guard`): the non-money order verbs (`order.check_open`, `order.item_post`,
//! `order.send`, `order.item_void`, `order.covers`, `order.combo_post`, `order.item_note`,
//! `order.item_qty`), the table verbs (`order.table_change`, `order.table_transfer`,
//! `order.check_merge`, `order.items_move`, `order.check_split`, `order.check_cancel_empty`,
//! `order.po_number`), `kds.line_state`, `reservation.save`, `reservation.cancel`, the meal check
//! write-back, the tip group snapshot and the cashier of `master.upsert`. The other master
//! entities and the stock verbs are in `table_master.rs`.
//!
//! Every text is the module's own constant or builder output; the lists a builder sizes from its
//! input (the schema probe, the tip group rows, the cashier's outlets) are templates with typed
//! holes.

use dl_agent_ops::stmt::Hole;
use dl_tds::{Param, ParamValue};

use super::super::super::{
    batches as b, batches_discount, schema_guard, sql_cashier as ca, sql_check_admin as ck,
    sql_line_edit as le, sql_meal_check as mc, sql_order as o, sql_store, sql_table as t,
    sql_text as q, sql_tip_group as tg,
};
use super::{C, D, POS, PROBE, built, c, d, on_db_built, w};
use crate::contracts::wire::{self as p, table_command_types};
use crate::staff::source::CashierColumns;

/// The order verbs: open, post, send, void, covers, combo and the line edits.
fn order() -> Vec<D> {
    let line = "RVCNo:int CheckNo:bigint TrnSeq:bigint";
    vec![
        d(
            "pos.menu.get.itemExists",
            POS,
            vec![c(q::ITEM_EXISTS, "ItemCode:nvarchar")],
        ),
        w(
            "pos.check.open.bill",
            POS,
            vec![built(
                b::OPEN_CHECK,
                &o::open_parameters(&p::OrderCheckOpenPayload::default()),
            )],
        ),
        d("pos.check.get.line", POS, vec![c(q::FIND_LINE, line)]),
        d(
            "pos.check.get.lineDiscounted",
            POS,
            vec![c(batches_discount::LINE_DISCOUNTED, line)],
        ),
        d(
            "pos.check.get.lineEditFacts",
            POS,
            vec![c(le::LINE_EDIT_FACTS, line)],
        ),
        d(
            "pos.check.get.lineNote",
            POS,
            vec![c(le::LINE_NOTE, "TrnSeq:bigint")],
        ),
        w(
            "pos.check.change.owner",
            POS,
            vec![built(
                ck::CHANGE_OWNER,
                &ck::check_owner_parameters(&p::OrderCheckOwnerPayload::default()),
            )],
        ),
        w(
            "pos.check.change.lock",
            POS,
            vec![built(
                ck::CHECK_LOCK,
                &ck::check_lock_parameters(&p::OrderCheckLockPayload::default()),
            )],
        ),
        w(
            "pos.check.change.lineNote",
            POS,
            vec![built(le::SET_NOTE, &le::set_note_parameters(0, ""))],
        ),
        w(
            "pos.check.change.lineQty",
            POS,
            vec![built(
                le::SET_QTY,
                &le::set_qty_parameters(0, 0, 0, Default::default(), ""),
            )],
        ),
        w(
            "pos.check.add.item",
            POS,
            vec![built(
                b::POST_ITEM,
                &o::post_parameters(&p::OrderItemPostPayload::default()),
            )],
        ),
        d(
            "pos.check.list.unsentLines",
            POS,
            vec![c(b::PENDING_SEND_SEQS, "RVCNo:int CheckNo:bigint")],
        ),
        w(
            "pos.check.send.order",
            POS,
            vec![built(
                b::SEND_ORDER,
                &o::send_parameters(&p::OrderSendPayload::default()),
            )],
        ),
        w(
            "pos.check.remove.line",
            POS,
            vec![
                built(
                    b::VOID_AUDIT,
                    &o::void_audit_parameters(&p::OrderItemVoidPayload::default()),
                )
                .v("audit"),
                built(
                    b::VOID_UNSENT,
                    &o::void_unsent_parameters(&p::OrderItemVoidPayload::default()),
                )
                .v("unsent"),
                built(
                    b::VOID_SENT,
                    &o::void_parameters(&p::OrderItemVoidPayload::default()),
                )
                .v("sent"),
            ],
        ),
        w(
            "pos.check.change.covers",
            POS,
            vec![built(
                b::SET_COVERS,
                &o::covers_parameters(&p::OrderCoversPayload::default()),
            )],
        ),
        w(
            "pos.check.add.combo",
            POS,
            vec![built(
                b::POST_COMBO,
                &o::combo_parameters(&p::OrderComboPostPayload::default()),
            )],
        ),
    ]
}

/// The schema probe of every table verb: one text per length of its column list.
fn missing_columns() -> Vec<C> {
    let mut sizes: Vec<usize> = table_command_types::ALL
        .iter()
        .filter_map(|v| schema_guard::columns(v).map(<[_]>::len))
        .collect();
    sizes.sort_unstable();
    sizes.dedup();
    sizes
        .into_iter()
        .map(|n| c(q::missing_columns_sql(n), "t#:nvarchar c#:nvarchar").v(format!("n{n}")))
        .collect()
}

/// The table verbs: change, transfer, merge, move, split, cancel empty and the PO number.
fn tables() -> Vec<D> {
    let lock = "CheckNo:bigint RVCNo:int";
    let merge = p::OrderCheckMergePayload::default();
    let mv = p::OrderItemsMovePayload::default();
    vec![
        d("pos.check.get.missingColumns", POS, missing_columns()),
        d("pos.check.hold.bill", POS, vec![c(b::LOCK_CHECK, lock)]),
        d(
            "pos.check.get.moneyFacts",
            POS,
            vec![c(q::MONEY_FACTS, lock)],
        ),
        d(
            "pos.check.get.emptyBillFacts",
            POS,
            vec![c(
                q::EMPTY_BILL_FACTS,
                "CheckNo:bigint RVCNo:int OpenedBefore:nvarchar",
            )],
        ),
        w(
            "pos.check.change.poNumber",
            POS,
            vec![built(
                q::SET_PO_NUMBER,
                &t::po_number_parameters(&p::OrderPoNumberPayload::default()),
            )],
        ),
        w(
            "pos.check.change.table",
            POS,
            vec![built(
                b::TABLE_INFO,
                &t::table_info_parameters(&p::OrderTableChangePayload::default()),
            )],
        ),
        w(
            "pos.check.change.tableTransfer",
            POS,
            vec![
                built(
                    b::TRANSFER_HEADER,
                    &t::transfer_header_parameters(&p::OrderTableTransferPayload::default()),
                )
                .v("header"),
                built(
                    b::TRANSFER_LINE_INFO,
                    &t::transfer_line_info_parameters(&p::OrderTableTransferPayload::default()),
                )
                .v("lineInfo"),
            ],
        ),
        w(
            "pos.check.change.merge",
            POS,
            vec![
                built(b::MERGE_LINES, &t::merge_lines_parameters(&merge)).v("lines"),
                built(b::MERGE_LINE_INFO, &t::merge_line_info_parameters(&merge)).v("lineInfo"),
                built(b::MERGE_CLOSE_SOURCE, &t::merge_close_parameters(&merge)).v("closeSource"),
            ],
        ),
        d(
            "pos.check.list.itemLines",
            POS,
            vec![
                c(b::MOVE_SOURCE_LINES, lock),
                built(b::MOVE_GROUP_LINES, &t::move_group_parameters(&mv, 0)).v("group"),
                built(b::MOVE_GROUP_TAKES, &t::move_group_parameters(&mv, 0)).v("takes"),
            ],
        ),
        w(
            "pos.check.change.lineCheck",
            POS,
            vec![
                built(b::MOVE_LINE, &t::move_line_parameters(&mv, 0)).v("line"),
                built(b::MOVE_LINE_INFO, &t::move_line_info_parameters(&mv, 0)).v("lineInfo"),
            ],
        ),
        // The MOVE audit savepoint (rolled back when the audit fails, so the move still commits).
        w(
            "pos.check.hold.moveAudit",
            POS,
            vec![
                c(format!("SAVE TRANSACTION {};", q::AUDIT_SAVEPOINT), "").v("save"),
                c(format!("ROLLBACK TRANSACTION {};", q::AUDIT_SAVEPOINT), "").v("rollback"),
            ],
        ),
        w(
            "pos.check.audit.move",
            POS,
            vec![built(
                b::LOG_TRN_MOVE,
                &t::log_trn_move_parameters(&mv, &[1]),
            )],
        ),
        w(
            "pos.check.update.totals",
            POS,
            vec![c(b::RE_CALC_BILL, "CheckNo:bigint")],
        ),
    ]
}

/// `kds.line_state`, `reservation.save`, `reservation.cancel`.
fn site() -> Vec<D> {
    let line = "CheckNo:bigint TrnNo:bigint";
    vec![
        d(
            "pos.check.get.inOutlet",
            POS,
            vec![c(q::OPEN_CHECK_BELONGS, "CheckNo:bigint Rvc:nvarchar")],
        ),
        d(
            "pos.check.get.kdsColumns",
            POS,
            vec![c(q::KDS_ACCEPT_COLUMNS, "")],
        ),
        w(
            "pos.check.change.kdsLine",
            POS,
            vec![
                c(
                    q::KDS_ACCEPT,
                    "CheckNo:bigint TrnNo:bigint Cashier:nvarchar",
                )
                .v("accept"),
                c(q::KDS_UNACCEPT, line).v("unaccept"),
                c(q::KDS_DONE, line).v("done"),
                c(q::KDS_UNDONE, line).v("undone"),
            ],
        ),
        w(
            "pos.outlet.save.tableReservation",
            POS,
            vec![built(
                q::INSERT_RESERVATION,
                &sql_store::reservation_parameters(&p::ReservationSavePayload::default())
                    .expect("the parameters of an empty reservation"),
            )],
        ),
        w(
            "pos.outlet.delete.tableReservation",
            POS,
            vec![c(q::DELETE_RESERVATION, "Id:int Rvc:nvarchar")],
        ),
    ]
}

/// The meal check write-back (`pos.meal_check_post`) and the tip group snapshot
/// (`pos.tip_group_sync`).
fn meal_and_tips() -> Vec<D> {
    let meal = p::PosMealCheckPostPayload::default();
    let one_row = tg::insert_statement(1);
    let row = "(@C0, @N0, NULL)";
    assert!(
        one_row.contains(row),
        "the tip group insert must emit {row}"
    );
    vec![
        d(
            "pos.outlet.get.mealCheckTable",
            POS,
            vec![c(mc::TABLE_SQL, "")],
        ),
        w(
            "pos.outlet.post.mealCheck",
            POS,
            vec![on_db_built(
                &mc::insert_statement(PROBE),
                "fo",
                &mc::insert_parameters(&meal),
            )],
        ),
        w(
            "pos.outlet.remove.mealCheck",
            POS,
            vec![built(
                mc::DELETE_SQL,
                &[
                    Param::new("Seq", 0i64),
                    Param::new("Rvc", meal.rvc),
                    Param::new("FolioNum", meal.folio_num),
                ],
            )],
        ),
        d(
            "pos.outlet.get.tipGroupTable",
            POS,
            vec![c(tg::TABLE_SQL, "")],
        ),
        w(
            "pos.outlet.remove.tipGroups",
            POS,
            vec![c(tg::DELETE_SQL, "")],
        ),
        w(
            "pos.outlet.add.tipGroups",
            POS,
            vec![
                c(one_row.replace(row, "{rows}"), "C#:int N#:varchar")
                    .h("rows", Hole::Items(vec!["({q}, {q}, NULL)".into()])),
            ],
        ),
    ]
}

/// Every `CashierDef` shape the schema probe can find, with its variant name.
fn shapes() -> Vec<(String, CashierColumns)> {
    let mut v = Vec::new();
    for has_is_disable in [false, true] {
        for has_security in [false, true] {
            for full_name_is_unicode in [false, true] {
                let name = format!(
                    "d{}s{}u{}",
                    u8::from(has_is_disable),
                    u8::from(has_security),
                    u8::from(full_name_is_unicode)
                );
                v.push((
                    name,
                    CashierColumns {
                        has_is_disable,
                        has_security,
                        full_name_is_unicode,
                    },
                ));
            }
        }
    }
    v
}

fn vc(name: &str) -> Param {
    Param::new(name, ParamValue::VarChar(Some(String::new())))
}

/// The parameters the cashier write sends for `cols` (with the PIN or not).
fn cashier_write(cols: CashierColumns, pin: bool) -> Vec<Param> {
    let mut v = vec![
        vc("Key"),
        Param::new("Name", ParamValue::String(Some(String::new()))),
    ];
    if cols.has_is_disable {
        v.push(Param::new("IsDisable", ParamValue::Bool(Some(false))));
    }
    if cols.has_security {
        v.push(Param::new("Security", ParamValue::I32(Some(0))));
    }
    if pin {
        v.push(vc("Pin"));
    }
    v
}

/// `master.upsert` of the entity `cashier` (ADR 0150).
fn cashier() -> Vec<D> {
    let key = "Key:varchar";
    let (mut select, mut insert, mut update) = (Vec::new(), Vec::new(), Vec::new());
    for (name, cols) in shapes() {
        select.push(c(ca::clerk_select_sql(cols), key).v(name.clone()));
        insert.push(built(ca::insert_sql(cols), &cashier_write(cols, true)).v(name.clone()));
        for pin in [false, true] {
            update.push(
                built(ca::update_sql(cols, pin), &cashier_write(cols, pin))
                    .v(format!("{name}p{}", u8::from(pin))),
            );
        }
    }
    let one = ca::delete_rvcs_sql(1);
    assert!(one.contains("(@r0)"), "the outlet list must be (@r0)");
    vec![
        d("pos.cashier.get.schema", POS, vec![c(ca::SCHEMA_SQL, "")]),
        d("pos.cashier.get.clerk", POS, select),
        d("pos.cashier.list.outlets", POS, vec![c(ca::RVC_SQL, key)]),
        d(
            "pos.cashier.list.clerkPermissions",
            POS,
            vec![c(ca::PERMISSION_SQL, "Key:varchar f#:varchar")],
        ),
        d(
            "pos.cashier.get.pinTaken",
            POS,
            vec![
                c(ca::pin_taken_sql(false), "Key:varchar Pin:nvarchar").v("all"),
                c(ca::pin_taken_sql(true), "Key:varchar Pin:nvarchar").v("active"),
            ],
        ),
        w("pos.cashier.create.clerk", POS, insert),
        w("pos.cashier.update.clerk", POS, update),
        w(
            "pos.cashier.remove.outlets",
            POS,
            vec![
                c(ca::DELETE_ALL_RVCS_SQL, key).v("all"),
                c(one.replace("@r0", "{ids}"), "Key:varchar r#:int")
                    .h("ids", Hole::ParamList)
                    .v("others"),
            ],
        ),
        w(
            "pos.cashier.add.outlet",
            POS,
            vec![c(ca::INSERT_RVC_SQL, "Key:varchar Rvc:int")],
        ),
        w(
            "pos.cashier.save.permission",
            POS,
            vec![c(
                ca::PERMISSION_UPSERT_SQL,
                "Key:varchar Function:varchar Allowed:bit",
            )],
        ),
    ]
}

/// The R6c statements of this file, by verb group.
pub(super) fn defs() -> Vec<D> {
    let mut v = order();
    v.extend(tables());
    v.extend(site());
    v.extend(meal_and_tips());
    v.extend(cashier());
    v
}
