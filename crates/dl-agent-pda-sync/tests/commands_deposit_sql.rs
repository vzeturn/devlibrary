//! RT-3816: `order.tender_deposit` on SQL Server as the `pda_sync` login the real bootstrap creates, on the SMILE_POS
//! fixture of `live_support` (setup as `commands_foc_sql`). One negative tender line with the deposit PaymentMode's
//! TrnCode/ItemCode (non-cash branch of `TENDER_ADD`), the header marked with the mode; every refusal (unknown or closed
//! check, no deposit mode, a tender code below 200, more than the check owes) writes nothing.
//!
//! Gated on `PDA_SYNC_TEST_SQL`; run with `--test-threads=1` (the `pda_sync` login is server-wide).

mod live_support;

use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    OrderCheckOpenPayload, OrderCheckResult, OrderTenderDepositPayload, SyncCommand,
    check_aggregate, money_command_reasons as money, money_command_types as m, order_aggregate,
    order_command_reasons as order, order_command_types as o, pos_verb_reasons as pos,
};
use dl_decimal::Decimal;
use dl_tds::Param;
use live_support::orders::{CLERK, Live, command};

const RVC: i32 = 25;
const SEQ: i64 = RVC as i64 * 100_000_000 + 600_000;

const SETUP: &str = r#"
IF OBJECT_ID(N'dbo.TransactionCode', N'U') IS NULL CREATE TABLE dbo.TransactionCode (TrnCode int NULL);
IF OBJECT_ID(N'dbo.PaymentMode', N'U') IS NULL CREATE TABLE dbo.PaymentMode (PMode varchar(30) NULL);
DECLARE @cols TABLE (t sysname, c sysname, ty nvarchar(40));
INSERT @cols VALUES ('TransactionCode','TrnSubCode','int'), ('TransactionCode','TrnType','int'),
 ('PaymentMode','PMode','varchar(30)'), ('PaymentMode','PNo','int'), ('PaymentMode','PType','varchar(20)'), ('PaymentMode','TrnCode','int'),
 ('PaymentMode','TrnSub','int'), ('PaymentMode','ZeroPayment','int'),
 ('CurrencyDef','DecDiv','numeric(18,2)'),
 ('tmpInvoice','PaymentType','varchar(20)'), ('tmpInvoice','PaymentInfo','varchar(100)');
DECLARE @sql nvarchar(max) = N'';
SELECT @sql = @sql + N'ALTER TABLE dbo.' + QUOTENAME(t) + N' ADD ' + QUOTENAME(c) + N' ' + ty + N' NULL;'
FROM @cols WHERE COL_LENGTH(N'dbo.' + t, c) IS NULL;
EXEC (@sql);
-- The vendor type (the catalog-shaped fixture may carry a numeric one).
ALTER TABLE dbo.tmpInvoice ALTER COLUMN PaymentType varchar(20) NULL;
"#;

const UPDATE_TMP_INVOICE: &str = r#"CREATE OR ALTER PROCEDURE dbo.UpdateTmpInvoice @CheckNo numeric(18,0)
AS
BEGIN
    SET NOCOUNT ON;
    UPDATE tmpInvoice SET TotalBase = COALESCE(TTL, 0)
    FROM (SELECT SUM(BaseTTL) AS TTL FROM TmpTrn WHERE CheckNo = @CheckNo) SInv WHERE CheckNo = @CheckNo;
END"#;

/// The deposit mode (PNo 31, any-case PMode) on TrnCode 250, and a sale line of 115 500 on the check.
const SEED: &str = r#"
DELETE FROM dbo.TransactionCode;
DELETE FROM dbo.PaymentMode;
IF NOT EXISTS (SELECT 1 FROM dbo.CurrencyDef WHERE CrCode = 1) INSERT dbo.CurrencyDef (CrCode, DecDiv) VALUES (1, 1);
UPDATE dbo.CurrencyDef SET DecDiv = 1 WHERE CrCode = 1;
INSERT dbo.PaymentMode (PMode, PType, TrnCode, TrnSub, PNo) VALUES ('Deposit', 'DEPOSIT', 250, 0, 31);
INSERT dbo.TransactionCode (TrnCode, TrnSubCode, TrnType) VALUES (100, 0, 0), (250, 0, 100), (260, 0, 100);
INSERT dbo.tmpTrn (NYear, NMonth, NDay, TrnSeq, CheckNo, TrnTime, Cashier, TrnCode, TrnSub, ItemCode, TrnDesc, ItemPrice,
    BaseSub, BaseTax, BaseSrc, BaseSTax, BaseTTL, TrnBase, TrnQty, RVC, Status, ClassCode, OrderNo, OrgCrCode)
VALUES (2026, 11, 14, @a, @check, GETDATE(), 'clerk', 100, 0, 'CF01', 'Coffee', 100000, 100000, 10500, 5000, 0, 115500,
    115500, 1, 25, 0, 1, 2, 1);
EXEC dbo.UpdateTmpInvoice @check;
"#;

fn check(live: &Live) -> i64 {
    live.admin(SETUP, &[]);
    live.admin(UPDATE_TMP_INVOICE, &[]);
    let open = OrderCheckOpenPayload {
        rvc_no: RVC,
        table_no: "T1".into(),
        num_guest: 2,
        cashier: CLERK.into(),
    };
    let r = live.run(&command(
        o::CHECK_OPEN,
        open.to_element(),
        &order_aggregate::open(RVC, dl_uuid::Uuid::new_v4()),
        None,
    ));
    let no = OrderCheckResult::result_from(r.result.as_ref())
        .expect("an opened check")
        .check_no;
    live.admin(SEED, &[Param::new("check", no), Param::new("a", SEQ + 1)]);
    no
}

fn cmd(check: i64, amount: i64, trn_code: Option<i32>) -> SyncCommand {
    let p = OrderTenderDepositPayload {
        rvc_no: RVC,
        check_no: check,
        cashier: CLERK.into(),
        amount: Decimal::from(amount),
        reference: Some("DEP-1".into()),
        trn_code,
        trn_sub: trn_code.map(|_| 0),
    };
    command(
        m::TENDER_DEPOSIT,
        p.to_element(),
        &check_aggregate::key(RVC, check),
        None,
    )
}

fn total(live: &Live, check: i64) -> String {
    live.one(
        "SELECT CAST(TotalBase AS decimal(18,0)) FROM dbo.tmpInvoice WHERE CheckNo = @c",
        &[Param::new("c", check)],
    )
}

/// The tender lines: TrnCode, TrnSub, ItemCode, BaseTTL.
fn tenders(live: &Live, check: i64) -> Vec<String> {
    live.rows(
        "SELECT TrnCode, TrnSub, ItemCode, CAST(BaseTTL AS decimal(18,0)) FROM dbo.tmpTrn \
         WHERE CheckNo = @c AND TrnCode >= 200 ORDER BY TrnSeq",
        &[Param::new("c", check)],
    )
}

#[test]
fn a_deposit_posts_one_negative_tender_line_and_marks_the_header() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);

    let r = live.applied(&cmd(check, 50_000, None));
    assert!(r.trn_seq.is_some_and(|s| s > 0), "the posted tender line");
    assert_eq!(tenders(&live, check), ["250|0|DEPOSIT|-50000"]);
    assert_eq!(total(&live, check), "65500");
    assert_eq!(
        live.one(
            "SELECT PaymentMode + '|' + PaymentInfo FROM dbo.tmpInvoice WHERE CheckNo = @c",
            &[Param::new("c", check)]
        ),
        "Deposit|DEP-1"
    );
}

#[test]
fn a_configured_code_wins_and_refusals_write_nothing() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);
    let count = || {
        live.one(
            "SELECT CAST(COUNT(*) AS varchar(10)) FROM dbo.tmpTrn WHERE CheckNo = @c",
            &[Param::new("c", check)],
        )
    };
    let before = count();

    live.refused(&cmd(99_999_999, 1_000, None), order::CHECK_NOT_FOUND);
    live.refused(&cmd(check, 115_501, None), pos::AMOUNT_EXCEEDS_DUE);
    live.refused(&cmd(check, 1_000, Some(150)), money::TENDER_NOT_CONFIGURED);
    live.admin("UPDATE dbo.PaymentMode SET TrnCode = 150", &[]);
    live.refused(&cmd(check, 1_000, None), money::TENDER_NOT_CONFIGURED);
    live.admin("DELETE FROM dbo.PaymentMode", &[]);
    live.refused(&cmd(check, 1_000, None), money::TENDER_NOT_CONFIGURED);
    live.admin(
        "UPDATE dbo.tmpInvoice SET Status = 2 WHERE CheckNo = @c",
        &[Param::new("c", check)],
    );
    live.refused(&cmd(check, 1_000, None), order::BILL_NOT_OPEN);
    assert_eq!(count(), before, "nothing written by any refusal");
}
