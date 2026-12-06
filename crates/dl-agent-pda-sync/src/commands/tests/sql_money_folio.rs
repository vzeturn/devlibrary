//! The close's PostToSmile folio post and the reopen's reversal of it (RT-1558 S028, RT-1766
//! S085): ports of the PDA repo agent's tests of the shared `batches_folio` block. These batches
//! evolved past the C# text, so they are held here by their guards, not byte for byte.

use dl_tds::ParamValue;

use super::sql::{bound, free, has_word, param};
use crate::commands::batches_folio::CHECK_REOPEN;
use crate::commands::batches_money as b;
use crate::commands::params as p;
use crate::contracts::wire::{
    OrderCheckReopenPayload, money_command_reasons as r, order_command_reasons,
};

#[test]
fn the_close_posts_the_room_charge_to_the_folio_and_fails_closed() {
    assert!(b::CHECK_CLOSE.contains("PostInterfaceTransactionToFolio"));
    assert!(b::CHECK_CLOSE.contains("folio_post_required"));
    assert!(has_word(b::CHECK_CLOSE, &["ROLLBACK", "SAVE"]));
    assert!(!has_word(
        b::ROOM_CHARGE_ADD,
        &["PostInterfaceTransactionToFolio"]
    ));
}

/// The first position of `'reason'` in `sql`.
fn reason_at(sql: &str, reason: &str) -> usize {
    sql.find(&format!("'{reason}'"))
        .unwrap_or_else(|| panic!("no '{reason}'"))
}

#[test]
fn the_room_charge_guards_the_folio_as_the_pms_post_guard_before_it_writes() {
    // RT-1558 S028, MM_PosFolioPostGuard (POS-TND-06): NoPost, checked out, over the limit.
    let sql = b::ROOM_CHARGE_ADD;
    let first_write = sql.find("EXEC dbo.UpdateTmpInvoice").unwrap();
    for reason in [
        r::ROOM_NO_POST,
        r::FOLIO_CLOSED,
        r::FOLIO_MISMATCH,
        r::OVER_CREDIT_LIMIT,
    ] {
        assert!(
            reason_at(sql, reason) < first_write,
            "{reason} before the first write"
        );
    }
    assert!(sql.contains("ISNULL(FolioStatus, 0) NOT IN (2, 6) AND FolioNum = @RC_Folio"));
    assert!(sql.contains("ISNULL(MAX(CreditLimit), 0)"));
    assert!(
        sql.contains(
            ".dbo.FolioTransaction WHERE FolioNum = @RC_Key AND FolioBalanceCode = ''A'';"
        )
    );
    assert!(sql.contains("IF @RC_Limit > 0 AND @Amount > 0 AND @RC_Owed + @Amount > @RC_Limit"));
}

#[test]
fn the_close_guards_the_folio_and_its_credit_limit_before_the_first_post() {
    let sql = b::CHECK_CLOSE;
    let post = sql.find("SAVE TRANSACTION PS_Post;").unwrap();
    for reason in [r::ROOM_NO_POST, r::FOLIO_CLOSED, r::OVER_CREDIT_LIMIT] {
        assert!(reason_at(sql, reason) < post, "{reason} before the post");
    }
    assert!(sql.contains("@PS_Why VARCHAR(40) = 'folio_post_required'"));
    assert!(sql.contains("SELECT 1 AS IsOut, @PS_Why AS Reason"));
    assert!(!sql.contains("SELECT 1 AS IsOut, 'folio_post_required' AS Reason"));
    assert!(sql.contains("@PS_Limit = ISNULL(MAX(CreditLimit), 0) FROM ' + @PS_FO + N'Folio WHERE FolioStatus IN (2, 6)"));
    assert!(
        sql.contains("FolioTransaction WHERE FolioNum = @PS_Key AND FolioBalanceCode = ''A'';")
    );
    assert!(sql.contains("SELECT @PS_Total = ISNULL(SUM(Amount), 0) FROM @PS_Post;"));
    assert!(sql.contains("IF @PS_Owed + @PS_Total > @PS_Limit"));
}

// ---- order.check_reopen (RT-1766 S085)

#[test]
fn the_reopen_batch_is_bound_exactly_its_free_parameters() {
    let params = p::check_reopen_parameters(&OrderCheckReopenPayload {
        rvc_no: 3,
        check_no: 7001,
        cashier: "mgr-1".into(),
    });
    assert_eq!(bound(&params), free(CHECK_REOPEN, true));
    assert_eq!(param(&params, "CheckNo"), &ParamValue::I64(Some(7001)));
    assert_eq!(param(&params, "RVCNo"), &ParamValue::I32(Some(3)));
    assert_eq!(
        param(&params, "ReopenBy"),
        &ParamValue::String(Some("mgr-1".into()))
    );
}

#[test]
fn the_reopen_refuses_an_open_or_unknown_bill_before_its_savepoint() {
    let sql = CHECK_REOPEN;
    let save = sql.find("SAVE TRANSACTION RO_Reopen;").unwrap();
    for reason in [
        r::FOLIO_REVERSE_REQUIRED,
        r::CHECK_NOT_CLOSED,
        order_command_reasons::CHECK_NOT_FOUND,
    ] {
        assert!(
            reason_at(sql, reason) < save,
            "{reason} before the savepoint"
        );
    }
    let first_write = ["DELETE ", "INSERT ", "UPDATE ", "EXEC "]
        .iter()
        .filter_map(|w| sql.find(w))
        .min()
        .unwrap();
    assert!(save < first_write, "the savepoint comes before every write");
}

#[test]
fn the_reopen_reverses_with_the_close_block_negated_and_rolls_back_on_any_refusal() {
    // One PostToSmile text for both verbs (batches_folio::post_to_smile!), only the sign differs.
    assert!(
        b::CHECK_CLOSE.contains("@PS_Why VARCHAR(40) = 'folio_post_required', @PS_Sign INT = 1;")
    );
    assert!(
        CHECK_REOPEN.contains("@PS_Why VARCHAR(40) = 'folio_reverse_required', @PS_Sign INT = -1;")
    );
    for sql in [b::CHECK_CLOSE, CHECK_REOPEN] {
        assert!(sql.contains("PostInterfaceTransactionToFolio"));
        assert!(sql.contains("@PS_Amount = Amount * @PS_Sign"));
        assert!(sql.contains("@PS_Count = Cnt * @PS_Sign"));
    }
    // The credit limit guards a charge, never its reversal.
    assert!(CHECK_REOPEN.contains("IF @PS_Sign = 1 AND @PS_Limit > 0 AND @PS_Total > 0"));
    for reason in [
        r::ROOM_NO_POST,
        r::FOLIO_CLOSED,
        r::FOLIO_POST_MISSING,
        r::MEAL_PERIOD_UNKNOWN,
    ] {
        assert!(CHECK_REOPEN.contains(&format!("'{reason}'")), "{reason}");
    }
    assert!(CHECK_REOPEN.contains("ROLLBACK TRANSACTION RO_Reopen;"));
    assert!(CHECK_REOPEN.contains("SELECT 1 AS IsOut, @PS_Why AS Reason"));
    // The rows go back before the reversal reads them, as POS WIN's ChkVoid post reads the
    // permanent rows it then restores.
    let moved = CHECK_REOPEN.find("tmpTrnInfo").unwrap();
    let post = CHECK_REOPEN.find("SAVE TRANSACTION PS_Post;").unwrap();
    assert!(moved < post);
}

#[test]
fn the_reopen_reverses_only_the_close_post_the_folio_holds_with_its_meal_period() {
    // The close's rows on the folio are found before the revenue links are read, and their
    // meal period is the one posted with: tmpTrn.MealPeriod is the guest/seat number.
    let found = CHECK_REOPEN
        .find("WHERE FolioNum = @PS_Key AND RefNumber = @PS_Ref;")
        .unwrap();
    let revenue = CHECK_REOPEN.find("-- The revenue by RVCLinkCode").unwrap();
    assert!(found < revenue);
    assert!(CHECK_REOPEN.contains("SET @PS_Meal = @PS_PostMeal;"));
    assert!(!CHECK_REOPEN.contains("MAX(MealPeriod)"));
    assert!(
        CHECK_REOPEN.contains("IF @PS_Sign = -1 AND ROUND(@PS_Posted, 2) <> ROUND(@PS_Total, 2)")
    );
    assert!(CHECK_REOPEN.contains("UPDATE dbo.tmpInvoice SET MealPeriod = @PS_Meal"));
}

#[test]
fn the_reopen_deletes_the_member_award_rows_as_pos_win_under_both_gates() {
    // POS WIN (mdlMain.cs:2148) deletes the award rows of the bill in gMemberData under CardMember; the PDA close's own
    // award (MemberControl) goes from this database. No negating rows are written any more (spec Risk 2).
    let pda_gate = "ParaName = 'MemberControl'), '0') = '1'";
    assert!(CHECK_REOPEN.contains(pda_gate));
    assert!(CHECK_REOPEN.contains("WHERE ParaName = 'CardMember'"));
    assert!(CHECK_REOPEN.contains("WHERE ParaName = 'MBRDatabase'"));
    assert!(CHECK_REOPEN.contains("'member_db_unreachable'"));
    assert!(CHECK_REOPEN.contains("PApp = ''POS'' AND PType = 0 AND RefNo = @MP_Ref"));
    assert!(CHECK_REOPEN.contains(
        "DELETE FROM dbo.MemberPoint WHERE PApp = 'POS' AND PType = 0 AND RefNo = @MP_Ref;"
    ));
    assert!(!CHECK_REOPEN.contains("-m.Amount, -m.Point"));
    assert!(!CHECK_REOPEN.contains("INSERT INTO dbo.MemberPoint"));
    // The member database is resolved before the savepoint (a refusal writes nothing) and the rows go only once the
    // folio reversal stood.
    let gate = CHECK_REOPEN.find("'member_db_unreachable'").unwrap();
    let save = CHECK_REOPEN.find("SAVE TRANSACTION RO_Reopen;").unwrap();
    assert!(gate < save);
    let delete = CHECK_REOPEN.find("DELETE FROM dbo.MemberPoint").unwrap();
    let rollback = CHECK_REOPEN
        .find("ROLLBACK TRANSACTION RO_Reopen;")
        .unwrap();
    assert!(rollback < delete);
}

#[test]
fn the_reopen_writes_the_reopen_log_and_reverses_with_the_pos_win_fo_switch() {
    // ReOpenCheck R3: one ReOpenLog row of the closed header, written after the savepoint.
    let log = CHECK_REOPEN.find("INSERT INTO dbo.ReOpenLog (").unwrap();
    let save = CHECK_REOPEN.find("SAVE TRANSACTION RO_Reopen;").unwrap();
    assert!(save < log);
    assert!(CHECK_REOPEN.contains("ReOpenBy"));
    // The reversal follows RVC Para InterfaceDB (default SMILE_FO), not InterfaceType, and the guest count alternates
    // per revenue row as POS WIN's ChkVoid post does.
    assert!(CHECK_REOPEN.contains("SET @PS_FODB = 'SMILE_FO';"));
    assert!(CHECK_REOPEN.contains("(ISNULL(@PS_IfType, 0) = 1 OR @PS_Sign = -1)"));
    assert!(CHECK_REOPEN.contains("SET @PS_CntSign = -@PS_CntSign;"));
}
