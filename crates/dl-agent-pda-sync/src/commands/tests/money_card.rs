//! The money card SQL (RT-1558 S033b, ADR 0208): every value is a parameter, the gates run
//! first, the writes lock the card and read identities back, the vendor texts are kept and
//! the credit-card columns are never read.

use super::super::money_card::holder_name_bytes;
use super::super::sql_money_card::*;
use super::sql::{bound, free};
use crate::contracts::mapping::tcvn3;
use crate::contracts::wire::{
    MoneyCardBalancePayload, MoneyCardIssuePayload, MoneyCardTopUpPayload,
};
use dl_decimal::Decimal;
use dl_tds::{Param, ParamValue};

fn param<'a>(params: &'a [Param], name: &str) -> &'a ParamValue {
    params
        .iter()
        .find(|p| p.name() == name)
        .map(Param::value)
        .unwrap_or_else(|| panic!("{name} is bound"))
}

fn issue(holder: Option<&str>) -> MoneyCardIssuePayload {
    MoneyCardIssuePayload {
        card_no: " MC0001 ".into(),
        holder_name: holder.map(str::to_owned),
        clerk: " C07 ".into(),
    }
}

#[test]
fn each_batch_is_bound_exactly_its_free_parameters() {
    let i = issue(Some("Nguyễn An"));
    assert_eq!(
        free(&issue_sql(), true),
        bound(&issue_parameters(&i).unwrap())
    );
    let t = MoneyCardTopUpPayload {
        rvc_no: 3,
        card_no: "MC0001".into(),
        amount: Decimal::from(500_000i64),
        clerk: "C07".into(),
        check_no: Some(77),
    };
    assert_eq!(free(&top_up_sql(), true), bound(&top_up_parameters(&t)));
    for reverse in [false, true] {
        assert_eq!(free(&pay_sql(), true), bound(&pay_parameters(&t, reverse)));
    }
    let b = MoneyCardBalancePayload {
        card_no: "MC0001".into(),
        limit: 20,
        before: None,
    };
    assert_eq!(free(&balance_sql(), true), bound(&balance_parameters(&b)));
    assert!(matches!(
        param(&balance_parameters(&b), "Before"),
        ParamValue::I64(None)
    ));
}

#[test]
fn every_batch_starts_with_the_table_and_globpara_gates() {
    for sql in [issue_sql(), top_up_sql(), pay_sql(), balance_sql()] {
        assert!(sql.starts_with(GATES_SQL));
    }
    for has in [
        "OBJECT_ID(N'dbo.MoneyCardAccount', N'U') IS NULL",
        "OBJECT_ID(N'dbo.MoneyCardTrn', N'U') IS NULL",
        "'moneycard_tables_missing'",
        "ParaName = 'MoneyCardMode'",
        "'moneycard_mode_off'",
        "ParaName = 'MCardURL'",
        "'moneycard_remote_mode'",
    ] {
        assert!(GATES_SQL.contains(has), "{has}");
    }
}

#[test]
fn the_batches_keep_the_vendor_shape_and_never_read_the_credit_card_columns() {
    for has in [
        "ParaName = 'MoneyCardLen'",
        "WITH (UPDLOCK, HOLDLOCK)",
        "CONotes = 'Force Check Out to Open New'",
        "WHERE AccountStatus <> 9 AND CardID = @CardID",
        "VALUES (@CardID, 100)",
        "CAST(SCOPE_IDENTITY() AS BIGINT)",
        "(@MC_AccountNo + 17) * 100000 + @MC_AccountNo * 13 + 132678904567",
        "'GCARD' + RIGHT(REPLICATE('0', 13)",
        "AccName = 'Gift Card'",
        "'Gift Card Auto Created'",
        "ValidTo = '29990101'",
        "AccountType = 'GCARD', AccountStatus = 0",
        "'moneycard_exists'",
        "'moneycard_card_format'",
    ] {
        assert!(ISSUE_SQL.contains(has), "issue: {has}");
    }
    for has in [
        "WITH (UPDLOCK, HOLDLOCK)",
        "THEN 102 ELSE 101 END",
        "VALUES (@MC_TrnType, @RVCNo, @CheckNo, '0', @Amount, @MC_Now, @MC_TrnDate, @Clerk, @MC_Shift, @MC_AccountID)",
        "ParaName IN ('CurYear', 'CurMonth', 'CurDay')",
        "FROM dbo.MealPeriod mp",
        "CAST(SCOPE_IDENTITY() AS BIGINT)",
        "'moneycard_not_found'",
        "'moneycard_not_active'",
        "FROM dbo.tmpInvoice WHERE CheckNo = @CheckNo AND RVC = @RVCNo AND Status = 1",
        "'moneycard_check_not_open'",
    ] {
        assert!(TOPUP_SQL.contains(has), "top-up: {has}");
    }
    for has in [
        "WITH (UPDLOCK, HOLDLOCK)",
        "FROM dbo.tmpInvoice WHERE CheckNo = @CheckNo AND RVC = @RVCNo AND Status = 1",
        "VALUES (301, @RVCNo, @CheckNo, '0', CASE WHEN @Reverse = 1 THEN @Amount ELSE -@Amount END",
        "TrnType = 301",
        "ParaName IN ('CurYear', 'CurMonth', 'CurDay')",
        "FROM dbo.MealPeriod mp",
        "CAST(SCOPE_IDENTITY() AS BIGINT)",
        "'moneycard_check_required'",
        "'moneycard_check_not_open'",
        "'moneycard_not_found'",
        "'moneycard_not_active'",
        "'moneycard_insufficient'",
        "'moneycard_nothing_to_reverse'",
    ] {
        assert!(PAY_SQL.contains(has), "pay: {has}");
    }
    assert!(BALANCE_SQL.contains("TOP (@Limit)"));
    assert!(BALANCE_SQL.contains("@Before IS NULL OR e.TrnSeq < @Before"));
    assert!(BALANCE_SQL.contains("ORDER BY e.TrnSeq DESC"));
    for never in ["INSERT", "UPDATE", "DELETE", "UPDLOCK"] {
        assert!(!BALANCE_SQL.contains(never), "balance: {never}");
    }
    for sql in [issue_sql(), top_up_sql(), pay_sql(), balance_sql()] {
        for never in [
            "CCardNo",
            "CCardHolder",
            "CCardExpDate",
            "IDENTITY_INSERT",
            "ALTER ",
            "BEGIN TRAN",
            "COMMIT",
        ] {
            assert!(!sql.contains(never), "{never}");
        }
    }
}

#[test]
fn the_issue_binds_the_trimmed_card_and_the_holder_name_as_tcvn3_bytes() {
    let p = issue_parameters(&issue(Some(" Nguyễn An "))).unwrap();
    assert!(matches!(param(&p, "RVCNo"), ParamValue::I32(Some(0))));
    assert!(matches!(param(&p, "CardID"), ParamValue::VarChar(Some(c)) if c == "MC0001"));
    let ParamValue::Bytes(Some(bytes)) = param(&p, "AccNotes") else {
        panic!("AccNotes is bytes");
    };
    assert_eq!(tcvn3::decode(bytes), "Nguyễn An");
    assert_ne!(bytes.as_slice(), "Nguyễn An".as_bytes());

    for blank in [None, Some("  ")] {
        let p = issue_parameters(&issue(blank)).unwrap();
        assert!(matches!(param(&p, "AccNotes"), ParamValue::Bytes(None)));
    }
    assert!(holder_name_bytes(&issue(Some("Lý 李"))).is_err());
    assert!(issue_parameters(&issue(Some("Lý 李"))).is_err());
}

#[test]
fn the_vendor_default_notes_read_as_no_holder_name() {
    assert_eq!(holder_from_notes(None), None);
    assert_eq!(holder_from_notes(Some(b"  ")), None);
    assert_eq!(holder_from_notes(Some(DEFAULT_NOTES.as_bytes())), None);
    let bytes = crate::commands::master::encode_tcvn3("Trần Bình").unwrap();
    assert_eq!(
        holder_from_notes(Some(&bytes)).as_deref(),
        Some("Trần Bình")
    );
}
