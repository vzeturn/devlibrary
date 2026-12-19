//! RT-3820: `order.tender_foreign` on SQL Server as the `pda_sync` login, on the SMILE_POS fixture of `live_support`.
//! Foreign cash worth more than the amount due settles the bill: the tender line is the due, one change row (PmtCode 210)
//! holds the VND change (2 USD = 45 400 on a 30 000 bill -> change 15 400); an exact amount writes no change row; a
//! replay writes once.
//!
//! Gated on `PDA_SYNC_TEST_SQL`; run with `--test-threads=1` (the `pda_sync` login is server-wide).

mod live_support;

use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    OrderCheckOpenPayload, OrderCheckResult, OrderTenderForeignPayload, SyncCommand,
    check_aggregate, money_command_types as m, order_aggregate, order_command_types as o,
};
use dl_decimal::Decimal;
use dl_tds::Param;
use live_support::orders::{CLERK, Live, command};

const RVC: i32 = 25;
const SEQ: i64 = RVC as i64 * 100_000_000 + 700_000;

const SETUP: &str = r#"
IF OBJECT_ID(N'dbo.TransactionCode', N'U') IS NULL CREATE TABLE dbo.TransactionCode (TrnCode int NULL);
IF OBJECT_ID(N'dbo.PaymentMode', N'U') IS NULL CREATE TABLE dbo.PaymentMode (PMode varchar(30) NULL);
DECLARE @cols TABLE (t sysname, c sysname, ty nvarchar(40));
INSERT @cols VALUES ('TransactionCode','TrnSubCode','int'), ('TransactionCode','TrnType','int'),
 ('PaymentMode','PMode','varchar(30)'), ('PaymentMode','PNo','int'), ('PaymentMode','PType','varchar(20)'), ('PaymentMode','TrnCode','int'),
 ('PaymentMode','TrnSub','int'), ('PaymentMode','ZeroPayment','int'),
 ('CurrencyDef','DecDiv','numeric(18,2)'), ('CurrencyDef','CrSymbol','varchar(30)'), ('CurrencyDef','CrPref','int'),
 ('CurrencyDef','ExRate','numeric(18,6)'), ('CurrencyDef','DecNo','int'), ('CurrencyDef','DivideBase','int'),
('tmpPayment','PaymentNo','numeric(18,0)'), ('tmpPayment','TrnNo','numeric(18,0)'), ('tmpPayment','CheckNo','numeric(18,0)'), ('tmpPayment','PayTime','datetime'), ('tmpPayment','Cashier','varchar(30)'), ('tmpPayment','PmtCode','int'), ('tmpPayment','PmtApp','int'), ('tmpPayment','CrCode','int'), ('tmpPayment','PmtDesc','varchar(30)'), ('tmpPayment','PmtRef','varchar(100)'), ('tmpPayment','AmountORG','numeric(18,0)'), ('tmpPayment','AmountBase','numeric(18,0)'), ('tmpPayment','AmountPref','numeric(18,0)'), ('tmpPayment','RVC','int'), ('tmpPayment','Status','int'), ('tmpPayment','PYear','int'), ('tmpPayment','PMonth','int'), ('tmpPayment','PDay','int'),
  ('tmpInvoice','PaymentType','varchar(20)'), ('tmpInvoice','PaymentInfo','varchar(100)');
DECLARE @sql nvarchar(max) = N'';
SELECT @sql = @sql + N'ALTER TABLE dbo.' + QUOTENAME(t) + N' ADD ' + QUOTENAME(c) + N' ' + ty + N' NULL;'
FROM @cols WHERE COL_LENGTH(N'dbo.' + t, c) IS NULL;
EXEC (@sql);
ALTER TABLE dbo.tmpInvoice ALTER COLUMN PaymentType varchar(20) NULL;
"#;

const UPDATE_TMP_INVOICE: &str = r#"CREATE OR ALTER PROCEDURE dbo.UpdateTmpInvoice @CheckNo numeric(18,0)
AS
BEGIN
    SET NOCOUNT ON;
    UPDATE tmpInvoice SET TotalBase = COALESCE(TTL, 0)
    FROM (SELECT SUM(BaseTTL) AS TTL FROM TmpTrn WHERE CheckNo = @CheckNo) SInv WHERE CheckNo = @CheckNo;
END"#;

/// A cash mode, VND (1) and USD (2), and a sale line of 30 000 on the check (a 30 000 bill).
const SEED: &str = r#"
DELETE FROM dbo.TransactionCode;
DELETE FROM dbo.PaymentMode;
DELETE FROM dbo.CurrencyDef WHERE CrCode IN (1, 2);
INSERT dbo.CurrencyDef (CrCode, DecDiv, CrSymbol, CrPref, ExRate, DecNo, DivideBase) VALUES (1, 1, 'VND', 0, 1, 0, 0), (2, 1, 'USD', 0, 1, 0, 0);
INSERT dbo.PaymentMode (PMode, PType, TrnCode, TrnSub, PNo) VALUES ('Cash', 'CASH', 200, 0, 1);
INSERT dbo.TransactionCode (TrnCode, TrnSubCode, TrnType) VALUES (100, 0, 0), (200, 0, 100);
INSERT dbo.tmpTrn (NYear, NMonth, NDay, TrnSeq, CheckNo, TrnTime, Cashier, TrnCode, TrnSub, ItemCode, TrnDesc, ItemPrice,
    BaseSub, BaseTax, BaseSrc, BaseSTax, BaseTTL, TrnBase, TrnQty, RVC, Status, ClassCode, OrderNo, OrgCrCode)
VALUES (2026, 11, 14, @a, @check, GETDATE(), 'clerk', 100, 0, 'CF01', 'Coffee', 30000, 30000, 0, 0, 0, 30000,
    30000, 1, 25, 0, 1, 2, 1);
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

fn cmd(check: i64, pay_base: i64, usd: i64, change_base: i64) -> SyncCommand {
    let p = OrderTenderForeignPayload {
        rvc_no: RVC,
        check_no: check,
        cashier: CLERK.into(),
        cr_code: 2,
        pay_base: Decimal::from(pay_base),
        foreign_amount: Decimal::from(usd),
        change_base: Decimal::from(change_base),
        ex_rate: Decimal::from(22_700),
        reference: None,
    };
    command(
        m::TENDER_FOREIGN,
        p.to_element(),
        &check_aggregate::key(RVC, check),
        None,
    )
}

/// The tender and change rows: TrnCode, BaseTTL.
fn trn(live: &Live, check: i64) -> Vec<String> {
    live.rows(
        "SELECT CAST(TrnCode AS varchar(10)) + '|' + CAST(CAST(BaseTTL AS decimal(18,0)) AS varchar(20)) FROM dbo.tmpTrn \
         WHERE CheckNo = @c AND TrnCode >= 200 ORDER BY TrnSeq",
        &[Param::new("c", check)],
    )
}

/// The payments: PmtCode, CrCode, AmountBase.
fn pay(live: &Live, check: i64) -> Vec<String> {
    live.rows(
        "SELECT CAST(PmtCode AS varchar(10)) + '|' + CAST(CrCode AS varchar(10)) + '|' + CAST(CAST(AmountBase AS decimal(18,0)) AS varchar(20)) \
         FROM dbo.tmpPayment WHERE CheckNo = @c ORDER BY PaymentNo",
        &[Param::new("c", check)],
    )
}

#[test]
fn foreign_cash_above_the_due_closes_the_bill_with_the_vnd_change_and_a_replay_writes_once() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);
    // 2 USD = 45 400 VND on a 30 000 bill: change 15 400.
    live.applied(&cmd(check, 45_400, 2, 0));
    assert_eq!(trn(&live, check), vec!["200|-30000"]);
    let rows = pay(&live, check);
    assert!(rows.contains(&"210|1|-15400".to_string()), "{rows:?}");
    assert!(
        rows.iter().any(|r| r.starts_with("200|2|45400")),
        "{rows:?}"
    );
    live.run(&cmd(check, 45_400, 2, 0));
    assert_eq!(trn(&live, check).len(), 1, "a replay writes once");
    assert_eq!(pay(&live, check), rows);
}

#[test]
fn an_exact_foreign_amount_writes_no_change_row() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);
    live.applied(&cmd(check, 30_000, 1, 0));
    assert_eq!(trn(&live, check), vec!["200|-30000"]);
    let rows = pay(&live, check);
    assert!(!rows.iter().any(|r| r.starts_with("210|")), "{rows:?}");
}
