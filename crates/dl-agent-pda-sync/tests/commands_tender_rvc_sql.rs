//! RT-3822: the tender batches filter every tmpInvoice / tmpTrn / tmpPayment read and write by RVC. The same check
//! number is open in two RVCs (a POS WIN store numbers checks per RVC); a deposit tender on RVC 25 must leave the
//! RVC 26 check's lines and total alone.
//!
//! Gated on `PDA_SYNC_TEST_SQL`; run with `--test-threads=1` (the `pda_sync` login is server-wide).

mod live_support;

use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    OrderCheckClosePayload, OrderCheckOpenPayload, OrderCheckResult, OrderTenderDepositPayload,
    OrderTenderRemovePayload, check_aggregate, money_command_types as m, order_aggregate,
    order_command_types as o,
};
use dl_decimal::Decimal;
use dl_tds::Param;
use live_support::orders::{CLERK, Live, command};

const RVC: i32 = 25;
const OTHER: i32 = 26;
const SEQ: i64 = RVC as i64 * 100_000_000 + 700_000;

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
ALTER TABLE dbo.tmpInvoice ALTER COLUMN PaymentType varchar(20) NULL;
"#;

/// The re-total procedure of a real store, as the deposit fixture: it sums by CheckNo only (as POS WIN's does).
const UPDATE_TMP_INVOICE: &str = r#"CREATE OR ALTER PROCEDURE dbo.UpdateTmpInvoice @CheckNo numeric(18,0)
AS
BEGIN
    SET NOCOUNT ON;
    UPDATE tmpInvoice SET TotalBase = COALESCE(TTL, 0)
    FROM (SELECT SUM(BaseTTL) AS TTL FROM TmpTrn WHERE CheckNo = @CheckNo) SInv WHERE CheckNo = @CheckNo;
END"#;

/// The deposit mode, a 115 500 sale on the RVC 25 check, and a second check of the same number in RVC 26 with one
/// 40 000 line (copies of the RVC 25 rows with the RVC and the amounts changed).
const SEED: &str = r#"
DELETE FROM dbo.TransactionCode;
DELETE FROM dbo.PaymentMode;
IF NOT EXISTS (SELECT 1 FROM dbo.CurrencyDef WHERE CrCode = 1) INSERT dbo.CurrencyDef (CrCode, DecDiv) VALUES (1, 1);
UPDATE dbo.CurrencyDef SET DecDiv = 1 WHERE CrCode = 1;
INSERT dbo.PaymentMode (PMode, PType, TrnCode, TrnSub, PNo) VALUES ('Deposit', 'DEPOSIT', 250, 0, 31);
INSERT dbo.TransactionCode (TrnCode, TrnSubCode, TrnType) VALUES (100, 0, 0), (250, 0, 100);
INSERT dbo.tmpTrn (NYear, NMonth, NDay, TrnSeq, CheckNo, TrnTime, Cashier, TrnCode, TrnSub, ItemCode, TrnDesc, ItemPrice,
    BaseSub, BaseTax, BaseSrc, BaseSTax, BaseTTL, TrnBase, TrnQty, RVC, Status, ClassCode, OrderNo, OrgCrCode)
VALUES (2026, 11, 14, @a, @check, GETDATE(), 'clerk', 100, 0, 'CF01', 'Coffee', 100000, 100000, 10500, 5000, 0, 115500,
    115500, 1, 25, 0, 1, 2, 1);
EXEC dbo.UpdateTmpInvoice @check;
DECLARE @pk sysname = (SELECT name FROM sys.key_constraints WHERE parent_object_id = OBJECT_ID(N'dbo.tmpInvoice') AND type = 'PK');
IF @pk IS NOT NULL EXEC (N'ALTER TABLE dbo.tmpInvoice DROP CONSTRAINT ' + @pk);
SELECT * INTO #inv FROM dbo.tmpInvoice WHERE CheckNo = @check AND RVC = 25;
UPDATE #inv SET RVC = 26;
INSERT dbo.tmpInvoice SELECT * FROM #inv;
INSERT dbo.tmpTrn (NYear, NMonth, NDay, TrnSeq, CheckNo, TrnTime, Cashier, TrnCode, TrnSub, ItemCode, TrnDesc, ItemPrice,
    BaseSub, BaseTax, BaseSrc, BaseSTax, BaseTTL, TrnBase, TrnQty, RVC, Status, ClassCode, OrderNo, OrgCrCode)
VALUES (2026, 11, 14, @a + 1, @check, GETDATE(), 'clerk', 100, 0, 'CF02', 'Tea', 40000, 40000, 0, 0, 0, 40000,
    40000, 1, 26, 0, 1, 2, 1);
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

#[test]
fn a_tender_on_one_rvc_never_touches_the_same_check_number_of_another() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);
    let other = || {
        live.rows(
            "SELECT CAST(COUNT(*) AS varchar(10)) + '|' + CAST(SUM(BaseTTL) AS varchar(20)) FROM dbo.tmpTrn \
             WHERE CheckNo = @c AND RVC = @r",
            &[Param::new("c", check), Param::new("r", OTHER)],
        )
    };
    let before = other();
    let p = OrderTenderDepositPayload {
        rvc_no: RVC,
        check_no: check,
        cashier: CLERK.into(),
        amount: Decimal::from(50_000),
        reference: Some("DEP-1".into()),
        trn_code: None,
        trn_sub: None,
    };
    live.applied(&command(
        m::TENDER_DEPOSIT,
        p.to_element(),
        &check_aggregate::key(RVC, check),
        None,
    ));
    assert_eq!(other(), before, "the RVC 26 lines are untouched");
    assert_eq!(
        live.one(
            "SELECT ISNULL(PaymentMode, '-') FROM dbo.tmpInvoice WHERE CheckNo = @c AND RVC = @r",
            &[Param::new("c", check), Param::new("r", OTHER)]
        ),
        "-",
        "the RVC 26 header is not marked with the deposit mode"
    );
    assert_eq!(
        live.one(
            "SELECT PaymentMode FROM dbo.tmpInvoice WHERE CheckNo = @c AND RVC = @r",
            &[Param::new("c", check), Param::new("r", RVC)]
        ),
        "Deposit"
    );
}

/// RT-4010: removing the RVC 25 deposit and closing the RVC 25 check leave the same-numbered RVC 26 check open and whole.
#[test]
fn a_remove_and_a_close_on_one_rvc_never_touch_the_same_check_number_of_another() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);
    let other = || {
        live.rows(
            "SELECT CAST(COUNT(*) AS varchar(10)) + '|' + CAST(SUM(BaseTTL) AS varchar(20)) FROM dbo.tmpTrn \
             WHERE CheckNo = @c AND RVC = @r",
            &[Param::new("c", check), Param::new("r", OTHER)],
        )
    };
    let before = other();
    let dep = OrderTenderDepositPayload {
        rvc_no: RVC,
        check_no: check,
        cashier: CLERK.into(),
        amount: Decimal::from(50_000),
        reference: Some("DEP-2".into()),
        trn_code: None,
        trn_sub: None,
    };
    live.applied(&command(
        m::TENDER_DEPOSIT,
        dep.to_element(),
        &check_aggregate::key(RVC, check),
        None,
    ));
    let trn_seq: i64 = live
        .one(
            "SELECT CAST(MAX(TrnSeq) AS varchar(30)) FROM dbo.tmpTrn WHERE CheckNo = @c AND RVC = @r AND TrnCode = 250",
            &[Param::new("c", check), Param::new("r", RVC)],
        )
        .parse()
        .expect("the deposit line");
    let rm = OrderTenderRemovePayload {
        rvc_no: RVC,
        check_no: check,
        trn_seq,
        cashier: CLERK.into(),
    };
    live.applied(&command(
        m::TENDER_REMOVE,
        rm.to_element(),
        &check_aggregate::key(RVC, check),
        None,
    ));
    assert_eq!(other(), before, "the RVC 26 lines survive the remove");

    let close = OrderCheckClosePayload {
        rvc_no: RVC,
        check_no: check,
        cashier: CLERK.into(),
    };
    live.applied(&command(
        m::CHECK_CLOSE,
        close.to_element(),
        &check_aggregate::key(RVC, check),
        None,
    ));
    assert_eq!(other(), before, "the RVC 26 lines survive the close");
    assert_eq!(
        live.one(
            "SELECT CAST(COUNT(*) AS varchar(10)) FROM dbo.tmpInvoice WHERE CheckNo = @c AND RVC = @r",
            &[Param::new("c", check), Param::new("r", OTHER)]
        ),
        "1",
        "the RVC 26 header is still open"
    );
}
