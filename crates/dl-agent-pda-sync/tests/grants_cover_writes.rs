//! RT-1429: with the wide grant of RT-1425 gone (script 210 removed, script 270 narrows every store again), every
//! write the agent's commands run must be covered by an explicit narrow grant of scripts 050..260. Each row is one
//! write target of the SQL the commands ship: the verbs that write it, the permission and the object. A permission
//! counts when one line of a narrow script names the object and the permission (a `GRANT ... ON OBJECT::dbo.X`
//! statement or a `(N'X', N'PERM', ...)` row of a table-driven script).

use dl_agent_pda_sync::bootstrap::{STEPS, StepKind, read_script};

/// (commands that write it, permission, object).
const WRITES: &[(&str, &str, &str)] = &[
    ("kds.line_state", "UPDATE", "tmpTrnInfo"),
    // RT-2107: the discount line, the DscRef links, its removal with the void archive and the VOID activity.
    ("order.discount_apply", "INSERT", "tmpTrn"),
    (
        "order.discount_apply, order.discount_remove",
        "UPDATE",
        "tmpTrn",
    ),
    ("order.discount_remove", "DELETE", "tmpTrn"),
    ("order.discount_remove", "INSERT", "VoidTrn"),
    // RT-2195: the log row of a reopened bill.
    ("order.check_reopen", "INSERT", "ReOpenLog"),
    // RT-2195: the reopen moves the bill back to the tmp tables; the close dates the tax row.
    ("order.check_reopen", "INSERT", "tmpARInv"),
    ("order.check_reopen", "INSERT", "tmpCCInv"),
    ("order.check_reopen", "DELETE", "ARInv"),
    ("order.check_reopen", "DELETE", "CCInv"),
    ("order.check_reopen", "DELETE", "TaxTable"),
    ("order.check_reopen", "UPDATE", "tmpInvoice"),
    ("order.check_close", "UPDATE", "tmpTaxTable"),
    // RT-2107 S5: the tip line and the rounding line (replaced on every call) are plain tmpTrn writes.
    ("order.tip_add, order.rounding_set", "INSERT", "tmpTrn"),
    ("order.rounding_set", "DELETE", "tmpTrn"),
    ("order.discount_remove", "INSERT", "TrnActivities"),
    // RT-2107 slice 2: the note of a sent line in place (a re-post is the void and the post above).
    ("order.item_note", "DELETE", "CGTrn"),
    ("order.item_note", "INSERT", "CGTrn"),
    (
        "reservation.save, reservation.cancel",
        "INSERT",
        "TableReservation",
    ),
    (
        "reservation.save, reservation.cancel",
        "DELETE",
        "TableReservation",
    ),
    (
        "every command (command log)",
        "INSERT",
        "Pda_SyncCommandLog",
    ),
    (
        "every command (command log)",
        "UPDATE",
        "Pda_SyncCommandLog",
    ),
    ("master.upsert item_class", "UPDATE", "IClassDef"),
    (
        "master.upsert payment, tax, currency",
        "UPDATE",
        "PaymentMode",
    ),
    (
        "master.upsert payment, tax, currency",
        "UPDATE",
        "TaxClassDef",
    ),
    ("master.upsert payment, tax, currency", "UPDATE", "STaxDef"),
    (
        "master.upsert payment, tax, currency",
        "UPDATE",
        "CurrencyDef",
    ),
    ("master.upsert area", "INSERT", "TableArea"),
    ("master.upsert area", "UPDATE", "TableArea"),
    ("master.upsert table", "INSERT", "TableList"),
    ("master.upsert table", "UPDATE", "TableList"),
    ("master.upsert outlet, txn.counters", "UPDATE", "Para"),
    ("master.upsert outlet", "INSERT", "Para"),
    ("master.upsert item", "INSERT", "ItemDef"),
    ("master.upsert item", "UPDATE", "ItemDef"),
    ("master.upsert combo", "INSERT", "PkgDef"),
    ("master.upsert combo", "UPDATE", "PkgDef"),
    ("master.upsert group", "INSERT", "IGroupDef"),
    ("master.upsert group", "UPDATE", "IGroupDef"),
    ("master.upsert rvc_item_price", "UPDATE", "RVCItem"),
    ("master.upsert menu", "INSERT", "ItemMenu"),
    ("master.upsert menu", "UPDATE", "ItemMenu"),
    ("master.upsert menu", "INSERT", "RVCItemMenu"),
    ("master.upsert menu", "UPDATE", "RVCItemMenu"),
    ("master.upsert discount", "INSERT", "DiscountCode"),
    ("master.upsert discount", "UPDATE", "DiscountCode"),
    ("master.upsert meal period", "INSERT", "MealPeriod"),
    ("master.upsert meal period", "UPDATE", "MealPeriod"),
    ("master.upsert cashier", "INSERT", "CashierDef"),
    ("master.upsert cashier", "UPDATE", "CashierDef"),
    ("master.upsert cashier", "INSERT", "CashierRVC"),
    ("master.upsert cashier", "DELETE", "CashierRVC"),
    ("master.upsert cashier", "INSERT", "ClerkPermission"),
    ("master.upsert cashier", "UPDATE", "ClerkPermission"),
    ("master.upsert link codes", "UPDATE", "RVCLinkCode"),
    ("master.upsert link codes", "UPDATE", "TrnLinkByRVC"),
    ("master.upsert link codes", "UPDATE", "CCardDef"),
    ("master.upsert link codes", "UPDATE", "DiscountDtl"),
    ("master.upsert link codes", "UPDATE", "SurChgDef"),
    ("pos.po_number, t.po_number", "UPDATE", "tmpInvoice"),
    ("pos.order_residue", "DELETE", "tmpTrnInfo"),
    ("pos.order_residue", "UPDATE", "checkopenlog"),
    // RT-2107 gaps 2: the bill owner (OpenBy) and the bill lock (hold rows, override columns of a force).
    ("order.check_owner", "UPDATE", "tmpInvoice"),
    ("order.check_lock", "INSERT", "checkopenlog"),
    ("order.check_lock", "UPDATE", "checkopenlog"),
    ("pos.meal_check_post", "INSERT", "POSMealCheck"),
    ("pos.meal_check_post", "DELETE", "POSMealCheck"),
    ("moneycard.issue", "INSERT", "MoneyCardAccount"),
    ("moneycard.issue", "UPDATE", "MoneyCardAccount"),
    ("moneycard.topup", "INSERT", "MoneyCardTrn"),
    ("txn.* (applied marker)", "INSERT", "Pda_TxnApplied"),
    ("txn.* (applied marker)", "UPDATE", "Pda_TxnApplied"),
    (
        "txn.stock.deplete, txn.stock.restore",
        "INSERT",
        "Pda_TxnStockHeld",
    ),
    (
        "txn.stock.deplete, txn.stock.restore",
        "DELETE",
        "Pda_TxnStockHeld",
    ),
    ("txn.stock_count", "INSERT", "InvSession"),
    ("txn.stock_count", "INSERT", "InvSSDtl"),
    ("txn.stock_receipt", "INSERT", "tmpReceivingHeader"),
    ("txn.stock_receipt", "INSERT", "tmpReceivingDetail"),
    ("txn.stock_receipt", "EXECUTE", "RCVUpdateGL"),
    (
        "txn.stock_issue, txn.stock_count",
        "INSERT",
        "tmpINVVoucher",
    ),
    ("txn.stock_issue, txn.stock_count", "INSERT", "tmpINVTrn"),
    (
        "txn.stock_issue, txn.stock_count",
        "EXECUTE",
        "INVUpdateGLAvg",
    ),
    (
        "txn.shift_open, shift_close, cash_in, cash_out",
        "INSERT",
        "DailyCashLog",
    ),
    (
        "txn.room_charge, txn.room_charge_void",
        "INSERT",
        "FolioTransaction",
    ),
    (
        "txn.room_charge, txn.room_charge_void",
        "EXECUTE",
        "PostInterfaceTransactionToFolio",
    ),
    ("txn.fo_post_batch", "INSERT", "Pda_FoPostLog"),
    ("txn.ar_post_invoice", "INSERT", "Pda_ArPostLog"),
    ("txn.ar_post_invoice", "INSERT", "ARInvoicePayment"),
    ("txn.ar_post_invoice", "INSERT", "ARTransactionDetail"),
    ("txn.ar_post_invoice", "EXECUTE", "ARReCalculateBalance"),
];

/// Every narrow script (050..260) joined; script 270 is the narrowing itself and grants nothing.
fn narrow_scripts() -> Vec<String> {
    let all: Vec<String> = STEPS
        .iter()
        .filter(|s| s.kind != StepKind::Login && s.kind != StepKind::NarrowFullRw)
        .map(|s| read_script(s.resource_name).unwrap().to_owned())
        .collect();
    all.iter()
        .flat_map(|s| s.lines().map(str::to_owned).collect::<Vec<_>>())
        .collect()
}

#[test]
fn the_wide_grant_step_is_gone_and_the_narrowing_runs_last() {
    let ids: Vec<&str> = STEPS.iter().map(|s| s.id).collect();
    assert!(!ids.contains(&"full_rw_grants"));
    assert!(read_script("Sql.210_full_rw_grants.sql").is_none());
    assert_eq!(*ids.last().unwrap(), "narrow_full_rw");
    let step = STEPS[STEPS.len() - 1];
    assert_eq!(
        (step.kind, step.object_name, step.resource_name),
        (
            StepKind::NarrowFullRw,
            "pda_sync",
            "Sql.270_narrow_full_rw.sql"
        )
    );
}

#[test]
fn every_write_the_commands_run_has_an_explicit_narrow_grant() {
    let lines = narrow_scripts();
    let missing: Vec<String> = WRITES
        .iter()
        .filter(|(_, perm, obj)| {
            !lines.iter().any(|l| {
                let up = l.to_uppercase();
                l.contains(obj) && up.contains(perm) && !l.trim_start().starts_with("--")
            })
        })
        .map(|(cmd, perm, obj)| format!("{cmd}: {perm} {obj}"))
        .collect();
    assert!(
        missing.is_empty(),
        "writes without a narrow grant: {missing:#?}"
    );
}

#[test]
fn the_narrowing_script_only_removes_and_is_guarded() {
    let full = read_script("Sql.270_narrow_full_rw.sql").unwrap();
    let sql = &full
        .lines()
        .filter(|l| !l.trim_start().starts_with("--"))
        .collect::<Vec<_>>()
        .join("\n");
    for word in [
        "GRANT ",
        "DENY ",
        "ADD MEMBER",
        "sp_addrolemember",
        "db_owner",
        "sysadmin",
        "DROP TABLE",
        "DELETE FROM dbo",
    ] {
        assert!(!sql.contains(word), "{word}");
    }
    // Every removal is guarded by the state it removes, so a repeat changes nothing.
    for role in ["db_datawriter", "db_datareader"] {
        assert!(sql.contains(&format!("r.name = N''{role}'' JOIN sys.database_principals u ON u.principal_id = m.member_principal_id AND u.name = N''pda_sync'') EXECUTE sys.sp_droprolemember N''{role}'', N''pda_sync'';")), "{role}");
    }
    assert!(!sql.contains("IS_ROLEMEMBER") && !sql.contains("ALTER ROLE"));
    assert!(sql.contains("REVOKE EXECUTE FROM [pda_sync]"));
    // The POS database keeps the db_datareader baseline of script 050 (it would re-add it): the reader drop is for FO and BO only.
    assert!(sql.contains("CASE WHEN @db = @pos THEN N''"));
    for db in ["SMILE_FO", "SMILE_BO"] {
        assert!(sql.contains(db));
    }
}
