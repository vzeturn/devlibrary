//! `order.check_void_closed` (RT-2107): the batch held by its guards and its POS WIN statement order (the live replay
//! against SQL Server is tests/commands_void_closed_sql.rs).

use dl_tds::ParamValue;

use super::sql::{bound, free, param};
use crate::commands::batches_void_closed::CHECK_VOID_CLOSED;
use crate::commands::params as p;
use crate::contracts::wire::{
    OrderCheckVoidClosedPayload, money_command_reasons as r, order_command_reasons,
    void_closed_command_reasons as v,
};

const SQL: &str = CHECK_VOID_CLOSED;

fn at(needle: &str) -> usize {
    SQL.find(needle)
        .unwrap_or_else(|| panic!("{needle} is not in the batch"))
}

#[test]
fn the_void_batch_is_bound_exactly_its_free_parameters() {
    let params = p::check_void_closed_parameters(&OrderCheckVoidClosedPayload {
        rvc_no: 3,
        check_no: 7001,
        cashier: "mgr-1".into(),
        reason: "  Khách hủy bàn  ".into(),
    });
    assert_eq!(bound(&params), free(SQL, true));
    assert_eq!(param(&params, "CheckNo"), &ParamValue::I64(Some(7001)));
    assert_eq!(param(&params, "RVCNo"), &ParamValue::I32(Some(3)));
    assert_eq!(
        param(&params, "Cashier"),
        &ParamValue::String(Some("mgr-1".into()))
    );
    assert_eq!(
        param(&params, "Reason"),
        &ParamValue::String(Some("Khách hủy bàn".into()))
    );
}

#[test]
fn every_refusal_comes_before_the_savepoint_and_the_first_write() {
    let save = at("SAVE TRANSACTION VC_Void;");
    for reason in [
        r::FOLIO_REVERSE_REQUIRED,
        r::CHECK_NOT_CLOSED,
        order_command_reasons::CHECK_NOT_FOUND,
        v::SCHEMA_UNSUPPORTED,
        v::REOPEN_NOT_ALLOWED,
        v::PERMISSION_DENIED,
        v::CHECK_NOT_CURRENT_DAY,
        v::FOOD_COURT_UNSUPPORTED,
        v::SHIFT4_CARD_VOID,
        v::MONEY_CARD_REMOTE,
        v::AR_DB_UNREACHABLE,
        v::MEMBER_DB_UNREACHABLE,
    ] {
        assert!(
            at(&format!("'{reason}'")) < save,
            "{reason} before the savepoint"
        );
    }
    let first_write = ["DELETE ", "INSERT ", "UPDATE "]
        .iter()
        .filter_map(|w| SQL.find(w))
        .min()
        .unwrap();
    assert!(save < first_write, "the savepoint comes before every write");
    // The only dynamic statement before the savepoint reads WSPara (Shift4), it writes nothing.
    let first_exec = SQL.find("EXEC ").unwrap();
    if first_exec < save {
        assert!(SQL[first_exec..save].contains("SELECT @VC_Hit = COUNT(*) FROM dbo.WSPara"));
    }
}

#[test]
fn the_void_checks_pos_win_permissions_and_switches() {
    for needle in [
        "'PT_ReOpen'",
        "'PT_CanVoid'",
        "'AllowReOpenChk'",
        "'MCardURL'",
        "'CCInterface'",
        "'FoodCourtMode'",
        "'ARNotPostToDB'",
    ] {
        assert!(SQL.contains(needle), "{needle}");
    }
}

#[test]
fn the_void_replays_reopen_then_lines_payments_first_then_hide_check() {
    // ReOpenCheck (the reopen's own text), its FO reversal, then cmdVoid_Click per line, then HideCheck.
    let log = at("ReOpenLog");
    let post = at("PostInterfaceTransactionToFolio");
    let void = at("INSERT INTO dbo.VoidTrn");
    let activity = at("TrnActivities");
    let cxl = at("INSERT INTO dbo.InvoiceCxl");
    let header = at("DELETE FROM dbo.tmpInvoice WHERE CheckNo = @CheckNo;");
    assert!(at("SAVE TRANSACTION VC_Void;") < log);
    assert!(log < post && post < void && void < activity && activity < cxl && cxl < header);
    assert!(SQL.contains("@PS_Sign INT = -1"));
    // Payments (> 110 but not 190) first, then 190, discounts (110), items (100), newest first.
    assert!(SQL.contains(
        "ORDER BY CASE WHEN t.TrnCode > 110 AND t.TrnCode <> 190 THEN 0 WHEN t.TrnCode = 190 THEN 1 WHEN t.TrnCode = 110 THEN 2 ELSE 3 END"
    ));
    assert!(SQL.contains("'Z_CANCEL'"));
    assert!(SQL.contains("'VOID'"));
}

#[test]
fn a_late_refusal_rolls_back_to_the_savepoint() {
    let save = at("SAVE TRANSACTION VC_Void;");
    let rollback = at("ROLLBACK TRANSACTION VC_Void;");
    assert!(save < rollback);
    assert!(at(&format!("'{}'", v::VOID_LINES_LEFT)) > save);
    assert!(SQL.contains("SELECT 0 AS IsOut, 'ok' AS Reason"));
}
