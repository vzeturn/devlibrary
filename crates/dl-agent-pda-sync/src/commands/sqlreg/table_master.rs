//! The statements of `master.upsert` (every allow-listed entity but the cashier, which is in
//! `table_r6c.rs`) and of the stock write verbs `txn.stock_deplete`, `txn.stock_restore`,
//! `txn.stock_count`, `txn.stock_receipt` and `txn.stock_issue` (RT-2017 R6c), admitted on the
//! command's own connection and transaction (`super::super::guard`).
//!
//! A master entity's statements are constants of its allow-list entry; the row read is a template
//! whose column list is the live table's (bracketed columns, binary columns converted), and the
//! parameters follow the entity's key and writable columns. A stock text over the SMILE_BO
//! database is registered over a database placeholder; one that also carries a list sized by its
//! input (item codes, voucher lines, the vendor procedure's arguments) is a template with a typed
//! database hole and typed items.

use dl_agent_ops::stmt::{Hole, StmtParam, StmtParamType};

use super::super::super::master::{
    COLUMNS_SQL, CREATE_LOCK_SQL, ColumnKind, ENTITIES, KeyKind, MasterEntity,
};
use super::super::super::{sql_stock as ss, sql_stock_post as sp, sql_stock_text as st};
use super::{BO, C, D, POS, PROBE, c, d, on_db, typed, w, with};

/// The parameters of an entity's statements: its key parts, then (for a write) its writable
/// columns. A field an update may leave out is bound NULL (`keeps_missing`): such a text column
/// is then bound `varchar` while a sent one is `nvarchar`, so it stays undeclared (the text is
/// open) and every other column is declared nullable.
fn entity_params(e: &MasterEntity, write: bool) -> (Vec<StmtParam>, bool) {
    let mut v: Vec<StmtParam> = e
        .key
        .iter()
        .map(|k| {
            let typ = match k.kind {
                KeyKind::Outlet | KeyKind::Int => StmtParamType::Int,
                KeyKind::Str { .. } => StmtParamType::VarChar,
            };
            StmtParam::new(k.param, typ)
        })
        .collect();
    let mut open = false;
    if write {
        for col in e.writable {
            let typ = match col.kind {
                ColumnKind::Bool => StmtParamType::Bit,
                ColumnKind::Int { .. } => StmtParamType::Int,
                ColumnKind::Numeric { .. } => StmtParamType::Decimal,
                ColumnKind::Tcvn3Text | ColumnKind::Unicode => StmtParamType::NVarChar,
                ColumnKind::Text | ColumnKind::Link => {
                    if e.keeps_missing {
                        open = true;
                        continue;
                    }
                    StmtParamType::NVarChar
                }
            };
            let p = StmtParam::new(col.name, typ);
            v.push(if e.keeps_missing { p.null() } else { p });
        }
    }
    (v, open)
}

fn entity_call(text: &str, e: &MasterEntity, write: bool) -> C {
    let (params, open) = entity_params(e, write);
    let call = typed(text, params);
    if open { call.open() } else { call }
}

fn master() -> Vec<D> {
    let (mut rows, mut updates, mut inserts) = (Vec::new(), Vec::new(), Vec::new());
    let list = || {
        Hole::Items(vec![
            "{c}".into(),
            "CONVERT(varbinary(max), {c}) AS {c}".into(),
        ])
    };
    for e in ENTITIES {
        rows.push(
            entity_call(&e.select_sql("{list}", false), e, false)
                .h("list", list())
                .v(format!("{}.row", e.wire)),
        );
        updates.push(entity_call(e.update_sql, e, true).v(e.wire));
        if let Some(insert) = e.insert_sql {
            rows.push(
                entity_call(&e.select_sql("{list}", true), e, false)
                    .h("list", list())
                    .v(format!("{}.range", e.wire)),
            );
            inserts.push(entity_call(insert, e, true).v(e.wire));
        }
    }
    vec![
        d(
            "pos.outlet.get.masterColumns",
            POS,
            vec![c(COLUMNS_SQL, "Table:nvarchar")],
        ),
        w(
            "pos.outlet.hold.masterCreate",
            POS,
            vec![c(CREATE_LOCK_SQL, "Resource:nvarchar")],
        ),
        d("pos.outlet.get.masterRow", POS, rows),
        w("pos.outlet.update.masterRow", POS, updates),
        w("pos.outlet.create.masterRow", POS, inserts),
    ]
}

/// A SMILE_BO text with its `{0}` database over the probe name, as the builders write it.
fn bo_db(s: &str) -> String {
    s.replace("{0}", &format!("[{PROBE}]"))
}

/// A fixed SMILE_BO read over the database placeholder `{bo}`.
fn bo_read(s: &str, params: &'static str) -> C {
    with(on_db(&bo_db(s), "bo"), params)
}

/// A builder's SMILE_BO text with its probe database as the typed hole `{bo}` and `list` (the one
/// input-sized part of the text) as the hole `{rows}`.
fn bo_template(built: &str, list: &str, items: &[&str], params: &'static str) -> C {
    let probe = format!("[{PROBE}]");
    assert!(built.contains(&probe), "the builder must emit {probe}");
    assert!(built.contains(list), "the builder must emit {list}");
    let text = built.replace(&probe, "{bo}").replace(list, "{rows}");
    for token in ["{0}", "{1}", "{2}"] {
        assert!(!text.contains(token), "the builder left {token}");
    }
    c(text, params).h("bo", Hole::Db).h(
        "rows",
        Hole::Items(items.iter().map(|s| (*s).to_owned()).collect()),
    )
}

fn stock() -> Vec<D> {
    let voucher = "JType:varchar? LockPrefix:nvarchar P:int VDate:datetime2 VDesc:varchar \
                   TrnSub:int VRef:varchar User:varchar StoreRvc:int WithRvc:int Dept:varchar? \
                   C#:varchar Q#:decimal";
    let count = "JType:varchar? LockPrefix:nvarchar P:int VDate:datetime2 VDesc:varchar \
                 User:varchar StoreRvc:int WithRvc:int Dept:varchar C#:varchar Q#:decimal";
    let receipt = "LockPrefix:nvarchar Init:varchar Width:int P:int VDate:datetime2 VDesc:varchar \
                   VRef:varchar User:varchar StoreRvc:int Vendor:bigint C#:varchar Q#:decimal \
                   U#:decimal";
    let args = ["{a} = @VSeq", "{a} = 0", "{a} = @User"];
    vec![
        // The applied version and the held lines of the bill stock verbs (the version read is
        // R6b's `pos.check.get.appliedVersion#state`).
        w(
            "pos.check.save.stockApplied",
            POS,
            vec![
                c(
                    ss::SAVE_APPLIED_SQL,
                    "Key:nvarchar Version:bigint Hash:varchar StoreKey:bigint?",
                )
                .open(),
            ],
        ),
        d(
            "pos.check.list.stockHeld",
            POS,
            vec![c(st::HELD_SQL, "Key:nvarchar")],
        ),
        w(
            "pos.check.remove.stockHeld",
            POS,
            vec![c(st::SAVE_HELD_SQL, "Key:nvarchar")],
        ),
        w(
            "pos.check.add.stockHeld",
            POS,
            vec![c(
                st::INSERT_HELD_SQL,
                "Key:nvarchar Item:varchar Store:int Qty:decimal Day:date",
            )],
        ),
        // The SMILE_BO ledger checks.
        d(
            "bo.inventory.get.ledgerReady",
            BO,
            vec![
                bo_read(st::READY_SQL, "").v("voucher"),
                bo_read(st::COUNT_READY_SQL, "").v("count"),
                bo_read(st::RECEIPT_READY_SQL, "").v("receipt"),
            ],
        ),
        d(
            "bo.inventory.get.voucherTypes",
            BO,
            vec![
                bo_read(st::VOUCHER_TYPES_SQL, "").v("count"),
                bo_read(st::RECEIPT_VOUCHER_TYPE_SQL, "").v("receipt"),
            ],
        ),
        d(
            "bo.inventory.list.postProfile",
            BO,
            vec![
                bo_read(st::SX_PROFILE_SQL, "").v("issue"),
                bo_read(st::RECEIPT_PROFILE_SQL, "").v("receipt"),
            ],
        ),
        d(
            "bo.config.get.stockSettings",
            BO,
            vec![bo_read(st::SETTINGS_SQL, "")],
        ),
        d(
            "bo.inventory.get.postParameters",
            BO,
            vec![
                bo_read(st::POST_PARAMETERS_SQL, "").v("voucher"),
                bo_read(st::RECEIPT_POST_PARAMETERS_SQL, "").v("receipt"),
            ],
        ),
        d(
            "bo.inventory.list.unknownItems",
            BO,
            vec![bo_template(
                &ss::unknown_items_text(PROBE, 1),
                "(@I0)",
                &["({q})"],
                "I#:varchar",
            )],
        ),
        d(
            "bo.inventory.get.storeType",
            BO,
            vec![bo_read(st::STORE_TYPE_SQL, "Rvc:int")],
        ),
        // txn.stock_deplete / txn.stock_restore / txn.stock_issue: the voucher and its post.
        w(
            "bo.inventory.create.voucher",
            BO,
            vec![bo_template(
                &sp::voucher_text(PROBE, 1),
                "(0, @C0, @Q0)",
                &["({n}, {q}, {q})"],
                voucher,
            )],
        ),
        w(
            "bo.inventory.post.stockVoucher",
            BO,
            vec![bo_template(
                &sp::post_text(PROBE, "@VSeq = @VSeq"),
                "@VSeq = @VSeq",
                &args,
                "VSeq:bigint User:varchar",
            )],
        ),
        d(
            "bo.inventory.get.unpostable",
            BO,
            vec![bo_read(st::UNPOSTABLE_SQL, "VSeq:bigint")],
        ),
        d(
            "bo.inventory.get.issueVoucher",
            BO,
            vec![bo_read(st::ISSUE_READ_SQL, "VSeq:bigint")],
        ),
        // txn.stock_count
        d(
            "bo.inventory.get.countTarget",
            BO,
            vec![bo_read(
                st::COUNT_TARGET_SQL,
                "Store:int Loc:int Dept:varchar",
            )],
        ),
        w(
            "bo.inventory.create.countSession",
            BO,
            vec![bo_template(
                &sp::count_text(PROBE, 1),
                "(0, @C0, @Q0)",
                &["({n}, {q}, {q})"],
                count,
            )],
        ),
        d(
            "bo.inventory.get.countSessionLines",
            BO,
            vec![bo_read(st::COUNT_READ_SQL, "Session:bigint")],
        ),
        // txn.stock_receipt
        d(
            "bo.receiving.get.target",
            BO,
            vec![bo_template(
                &ss::receipt_target_text(PROBE, 1),
                "(@I0)",
                &["({q})"],
                "Store:int Vendor:bigint I#:varchar",
            )],
        ),
        w(
            "bo.receiving.post.receipt",
            BO,
            vec![bo_template(
                &sp::receipt_text(PROBE, 1),
                "(0, @C0, @Q0, @U0)",
                &["({n}, {q}, {q}, {q})"],
                receipt,
            )],
        ),
        d(
            "bo.receiving.get.receipt",
            BO,
            vec![bo_read(st::RECEIPT_READ_SQL, "Seq:bigint")],
        ),
    ]
}

/// The master and stock statements of R6c.
pub(super) fn defs() -> Vec<D> {
    let mut v = master();
    v.extend(stock());
    v
}
