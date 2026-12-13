//! RT-2107 S6: `order.foc_settle` on SQL Server as the `pda_sync` login the real bootstrap creates, on the SMILE_POS
//! fixture of `live_support` (RT-2107 test POS run). The fixture's `UpdateTmpInvoice` is a stub, so the test installs the
//! line totals part of the vendor procedure (as `commands_other_pay_sql`) and seeds a `TrnType` 110 `TransactionCode`.
//! Expected values are the cloud settle's (`PgFocRepository.AddFocPaymentAsync`): one negative tender line with ItemCode
//! '0' and the description `label/note`, no `tmpPayment` row, the check owing the rest; every refusal
//! (unknown or closed check, a code that is not a FOC, more than the check owes, a second settlement) writes nothing.
//!
//! Gated on `PDA_SYNC_TEST_SQL`; run with `--test-threads=1` (the `pda_sync` login is server-wide).

mod live_support;

use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    OrderCheckOpenPayload, OrderCheckResult, OrderFocSettlePayload, SyncCommand, check_aggregate,
    foc_command_reasons as foc, money_command_reasons as money, money_command_types as m,
    order_aggregate, order_command_reasons as order, order_command_types as o,
};
use dl_decimal::Decimal;
use dl_tds::Param;
use live_support::orders::{CLERK, Live, command};

const RVC: i32 = 25;
const SEQ: i64 = RVC as i64 * 100_000_000 + 600_000;

const SETUP: &str = r#"
-- POS WIN keeps the FOC label here (frmPayment.cs:6984); the vendor column is text, the catalog-shaped one may not be.
IF COL_LENGTH(N'dbo.tmpInvoice', N'PaymentType') IS NOT NULL ALTER TABLE dbo.tmpInvoice ALTER COLUMN PaymentType varchar(20) NULL;
IF OBJECT_ID(N'dbo.TransactionCode', N'U') IS NULL CREATE TABLE dbo.TransactionCode (TrnCode int NULL);
DECLARE @cols TABLE (t sysname, c sysname, ty nvarchar(40));
-- The vendor columns the FOC batch writes or reads that the catalog-shaped fixture lacks (tmpPayment and PaymentMode
-- are catalog tables with no listed columns there).
IF OBJECT_ID(N'dbo.PaymentMode', N'U') IS NULL CREATE TABLE dbo.PaymentMode (PMode varchar(30) NULL);
INSERT @cols VALUES ('TransactionCode','TrnSubCode','int'), ('TransactionCode','TrnType','int'),
 ('TransactionCode','TrnName','nvarchar(50)'), ('PaymentMode','PMode','varchar(30)'), ('PaymentMode','PType','varchar(20)'),
 ('PaymentMode','TrnCode','int'), ('tmpInvoice','PaymentType','varchar(20)'), ('tmpInvoice','PaymentInfo','varchar(100)'),
 ('tmpPayment','PaymentNo','bigint'), ('tmpPayment','TrnNo','numeric(11,0)'), ('tmpPayment','CheckNo','bigint'),
 ('tmpPayment','PayTime','datetime'), ('tmpPayment','Cashier','varchar(10)'), ('tmpPayment','PmtCode','int'),
 ('tmpPayment','PmtApp','int'), ('tmpPayment','CrCode','int'), ('tmpPayment','PmtDesc','varchar(30)'),
 ('tmpPayment','PmtRef','nvarchar(30)'), ('tmpPayment','AmountORG','numeric(18,2)'), ('tmpPayment','AmountBase','numeric(18,2)'),
 ('tmpPayment','AmountPref','numeric(18,2)'), ('tmpPayment','RVC','int'), ('tmpPayment','Status','int'),
 ('tmpPayment','PYear','int'), ('tmpPayment','PMonth','int'), ('tmpPayment','PDay','int');
DECLARE @sql nvarchar(max) = N'';
SELECT @sql = @sql + N'ALTER TABLE dbo.' + QUOTENAME(t) + N' ADD ' + QUOTENAME(c) + N' ' + ty + N' NULL;'
FROM @cols WHERE COL_LENGTH(N'dbo.' + t, c) IS NULL;
EXEC (@sql);
"#;

const UPDATE_TMP_INVOICE: &str = r#"CREATE OR ALTER PROCEDURE dbo.UpdateTmpInvoice @CheckNo numeric(18,0)
AS
BEGIN
    SET NOCOUNT ON;
    UPDATE tmpInvoice SET TotalBase = COALESCE(TTL, 0)
    FROM (SELECT SUM(BaseTTL) AS TTL FROM TmpTrn WHERE CheckNo = @CheckNo) SInv WHERE CheckNo = @CheckNo;
END"#;

const SEED: &str = r#"
DELETE FROM dbo.TransactionCode;
DELETE FROM dbo.PaymentMode;
INSERT dbo.PaymentMode (PMode, PType, TrnCode) VALUES ('FOC', 'FOC', 510);
INSERT dbo.TransactionCode (TrnCode, TrnSubCode, TrnType, TrnName) VALUES (100, 0, 0, N'SALE'), (510, 1, 110, N'FOC'),
 (800, 0, 100, N'TIP');
INSERT dbo.tmpTrn (NYear, NMonth, NDay, TrnSeq, CheckNo, TrnTime, Cashier, TrnCode, TrnSub, ItemCode, TrnDesc, ItemPrice,
    BaseSub, BaseTax, BaseSrc, BaseSTax, BaseTTL, TrnBase, TrnQty, RVC, Status, ClassCode, OrderNo, OrgCrCode)
VALUES (2026, 11, 14, @a, @check, GETDATE(), 'clerk', 100, 0, 'CF01', 'Coffee', 100000, 100000, 10500, 5000, 0, 115500,
    115500, 1, 25, 0, 1, 2, 1);
IF NOT EXISTS (SELECT 1 FROM dbo.Para WHERE RVC = 25 AND ParaName = 'LastPayment')
    INSERT dbo.Para (RVC, ParaName, ParaStr) VALUES (25, 'LastPayment', '0');
EXEC dbo.UpdateTmpInvoice @check;
"#;

/// An open check of RVC 25 (the fixture seeds its `Para` counters; `LastPayment` added here) holding one sale line
/// of 115 500.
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

fn foc_cmd(check: i64, trn_sub: i32, amount: i64) -> SyncCommand {
    let p = OrderFocSettlePayload {
        rvc_no: RVC,
        check_no: check,
        cashier: CLERK.into(),
        trn_code: 510,
        trn_sub,
        amount: Decimal::from(amount),
        label: "OFFICE CHECK".into(),
        note: Some("GM".into()),
    };
    command(
        m::FOC_SETTLE,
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

/// The FOC lines: ItemCode, TrnDesc, BaseTTL, TrnBase, TrnSub.
fn foc_lines(live: &Live, check: i64) -> Vec<String> {
    live.rows(
        "SELECT ItemCode, TrnDesc, CAST(BaseTTL AS decimal(18,0)), CAST(TrnBase AS decimal(18,0)), TrnSub \
         FROM dbo.tmpTrn WHERE CheckNo = @c AND TrnCode = 510 ORDER BY TrnSeq",
        &[Param::new("c", check)],
    )
}

/// The payments: PmtCode, PmtDesc, AmountBase.
fn payments(live: &Live, check: i64) -> Vec<String> {
    live.rows(
        "SELECT PmtCode, PmtDesc, CAST(AmountBase AS decimal(18,0)) FROM dbo.tmpPayment WHERE CheckNo = @c \
         ORDER BY PaymentNo",
        &[Param::new("c", check)],
    )
}

#[test]
fn a_full_foc_writes_one_tender_line_no_payment_and_settles_the_check() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);
    assert_eq!(total(&live, check), "115500");

    let r = live.applied(&foc_cmd(check, 1, 115_500));
    assert!(r.trn_seq.is_some_and(|s| s > 0), "the posted FOC line");
    assert_eq!(
        foc_lines(&live, check),
        ["0|OFFICE CHECK/GM|-115500|-115500|1"]
    );
    // POS WIN writes no payment row for a FOC (Add_Pmt is called for cash only).
    assert!(payments(&live, check).is_empty());
    assert_eq!(
        live.one(
            "SELECT PaymentType FROM dbo.tmpInvoice WHERE CheckNo = @c",
            &[Param::new("c", check)]
        ),
        "OFFICE CHECK"
    );
    assert_eq!(total(&live, check), "0");
    assert_eq!(
        live.one(
            "SELECT PaymentMode FROM dbo.tmpInvoice WHERE CheckNo = @c",
            &[Param::new("c", check)]
        ),
        "FOC"
    );
}

#[test]
fn a_partial_foc_leaves_the_rest_owed_and_locks_a_second_settlement() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);

    live.applied(&foc_cmd(check, 1, 50_000));
    assert_eq!(
        foc_lines(&live, check),
        ["0|OFFICE CHECK/GM|-50000|-50000|1"]
    );
    assert_eq!(total(&live, check), "65500");

    // POS WIN: "There already another payment!" — a second settlement is refused, nothing written.
    live.refused(&foc_cmd(check, 1, 10_000), money::TENDER_LOCKED);
    assert_eq!(foc_lines(&live, check).len(), 1);
    assert!(payments(&live, check).is_empty());
    assert_eq!(total(&live, check), "65500");
}

#[test]
fn every_refusal_writes_nothing() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);
    let count = || {
        live.one(
            "SELECT CAST((SELECT COUNT(*) FROM dbo.tmpTrn WHERE CheckNo = @c) AS varchar(10)) + '/' \
             + CAST((SELECT COUNT(*) FROM dbo.tmpPayment WHERE CheckNo = @c) AS varchar(10))",
            &[Param::new("c", check)],
        )
    };
    let before = count();

    live.refused(&foc_cmd(99_999_999, 1, 1_000), order::CHECK_NOT_FOUND);
    live.refused(&foc_cmd(check, 2, 1_000), foc::FOC_CODE_INVALID);
    live.refused(&foc_cmd(check, 1, 115_501), foc::FOC_OVER_DUE);
    live.admin(
        "UPDATE dbo.tmpInvoice SET Status = 2 WHERE CheckNo = @c",
        &[Param::new("c", check)],
    );
    live.refused(&foc_cmd(check, 1, 1_000), order::BILL_NOT_OPEN);
    assert_eq!(count(), before, "nothing written by any refusal");
    assert_eq!(total(&live, check), "115500");
}
