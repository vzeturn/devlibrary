//! RT-3818: the PDA gift-card tender `order.tender_giftcard` on SQL Server as the `pda_sync` login, on the SMILE_POS
//! fixture of `live_support` with the money card tables of `commands_store_tenders_sql`. One tender line (720 'GC') and one
//! card debit (301) are written and the card balance decreases; an amount over the balance is refused
//! `giftcard_insufficient` and writes 0 rows; a replay of the same command writes once.
//!
//! Gated on `PDA_SYNC_TEST_SQL`; run with `--test-threads=1` (the `pda_sync` login is server-wide).

mod live_support;

use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, OrderCheckOpenPayload, OrderCheckResult, OrderTenderGiftcardPayload,
    SyncCommand, check_aggregate, money_command_types as m, order_aggregate,
    order_command_types as o,
};
use dl_decimal::Decimal;
use dl_tds::Param;
use live_support::orders::{CLERK, Live, command};

const RVC: i32 = 25;
const SEQ: i64 = RVC as i64 * 100_000_000 + 700_000;
const CARD: &str = "MC2107";

const SETUP: &str = r#"
IF OBJECT_ID(N'dbo.PaymentMode', N'U') IS NULL CREATE TABLE dbo.PaymentMode (PMode varchar(30) NULL);
IF OBJECT_ID(N'dbo.TransactionCode', N'U') IS NULL CREATE TABLE dbo.TransactionCode (TrnCode int NULL);
-- The bill number guard of the batch names these columns (it runs only when GlobPara asks for a bill number).
IF OBJECT_ID(N'dbo.TaxTable', N'U') IS NULL CREATE TABLE dbo.TaxTable (BillNo varchar(30) NULL);
IF OBJECT_ID(N'dbo.tmpTaxTable', N'U') IS NULL CREATE TABLE dbo.tmpTaxTable (TCheckNo bigint NULL);
DECLARE @cols TABLE (t sysname, c sysname, ty nvarchar(40));
INSERT @cols VALUES ('TaxTable','BillNo','varchar(30)'), ('tmpTaxTable','TCheckNo','bigint'),
 ('tmpTaxTable','BillNo','varchar(30)'), ('TransactionCode','TrnSubCode','int'), ('TransactionCode','TrnType','int'),
 ('TransactionCode','TrnName','nvarchar(50)'), ('PaymentMode','PMode','varchar(30)'), ('PaymentMode','PType','varchar(20)'),
 ('PaymentMode','TrnCode','int'), ('PaymentMode','TrnSub','int'), ('PaymentMode','ZeroPayment','int'),
 ('tmpInvoice','PaymentType','varchar(20)'), ('tmpInvoice','PaymentInfo','varchar(100)'),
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
-- The catalog shape types PaymentNo int; a POS WIN number is RVC * 100000000 + seq (numeric(11,0) in the vendor schema).
IF EXISTS (SELECT 1 FROM sys.columns WHERE object_id = OBJECT_ID(N'dbo.tmpPayment') AND name = N'PaymentNo' AND system_type_id = 56)
    ALTER TABLE dbo.tmpPayment ALTER COLUMN PaymentNo bigint NULL;
-- The catalog shape gives MoneyCardTrn only its synced columns (and MoneyCardAccount not at all): both are rebuilt with the
-- vendor columns the money card batches use (identity keys, as POS WIN's tables), empty.
IF OBJECT_ID(N'dbo.MoneyCardTrn', N'U') IS NOT NULL DROP TABLE dbo.MoneyCardTrn;
IF OBJECT_ID(N'dbo.MoneyCardAccount', N'U') IS NOT NULL DROP TABLE dbo.MoneyCardAccount;
CREATE TABLE dbo.MoneyCardAccount (AccountNo bigint IDENTITY(1,1) NOT NULL, CardID varchar(30) NULL,
    AccountID varchar(30) NULL, AccountStatus int NULL,
    CloseTime datetime NULL, CloseBy varchar(10) NULL, CloseOnShift int NULL);
CREATE TABLE dbo.MoneyCardTrn (TrnSeq bigint IDENTITY(1,1) NOT NULL, TrnType int NULL, RVC int NULL, CheckNo bigint NULL,
    Notes varchar(50) NULL, TrnAmount decimal(19,4) NULL, TrnTime datetime NULL, TrnDate datetime NULL,
    Cashier varchar(20) NULL, ShiftNo int NULL, AccountID varchar(30) NULL);
-- What script 220 grants on the two tables (SELECT and INSERT; the pay batch writes no UPDATE).
GRANT SELECT, INSERT ON OBJECT::dbo.MoneyCardAccount TO [pda_sync];
GRANT SELECT, INSERT ON OBJECT::dbo.MoneyCardTrn TO [pda_sync];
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
DELETE FROM dbo.GlobPara WHERE ParaName IN ('MoneyCardMode', 'MCardURL');
INSERT dbo.GlobPara (RVC, ParaName, ParaStr) VALUES (0, 'MoneyCardMode', '1');
INSERT dbo.PaymentMode (PMode, PType, TrnCode, TrnSub, ZeroPayment) VALUES ('CASH', 'CASH', 200, 0, 0),
 ('MONEYCARD', 'MONEYCARD', 720, 0, 0), ('VOUCHER', 'VOUCHER', 730, 0, 0), ('QR', 'QR', 740, 0, 0),
 ('POINTS', 'POINTS', 750, 0, 0);
INSERT dbo.TransactionCode (TrnCode, TrnSubCode, TrnType, TrnName) VALUES (100, 0, 0, N'SALE'), (200, 0, 100, N'CASH'),
 (720, 0, 100, N'MONEYCARD'), (730, 0, 100, N'VOUCHER'), (740, 0, 100, N'QR'), (750, 0, 100, N'POINTS');
INSERT dbo.tmpTrn (NYear, NMonth, NDay, TrnSeq, CheckNo, TrnTime, Cashier, TrnCode, TrnSub, ItemCode, TrnDesc, ItemPrice,
    BaseSub, BaseTax, BaseSrc, BaseSTax, BaseTTL, TrnBase, TrnQty, RVC, Status, ClassCode, OrderNo, OrgCrCode)
VALUES (2026, 12, 6, @a, @check, GETDATE(), 'clerk', 100, 0, 'CF01', 'Coffee', 100000, 100000, 10500, 5000, 0, 115500,
    115500, 1, 25, 0, 1, 2, 1);
IF NOT EXISTS (SELECT 1 FROM dbo.Para WHERE RVC = 25 AND ParaName = 'LastPayment')
    INSERT dbo.Para (RVC, ParaName, ParaStr) VALUES (25, 'LastPayment', '0');
EXEC dbo.UpdateTmpInvoice @check;
"#;

/// An open check of RVC 25 holding one sale line of 115 500, with the money card `CARD` holding 200 000.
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
    live.admin(
        "DELETE FROM dbo.MoneyCardTrn; DELETE FROM dbo.MoneyCardAccount;          INSERT dbo.MoneyCardAccount (CardID, AccountID, AccountStatus) VALUES (@card, 'GC2107', 0);          INSERT dbo.MoneyCardTrn (TrnType, RVC, CheckNo, Notes, TrnAmount, TrnTime, TrnDate, Cashier, ShiftNo, AccountID)          VALUES (101, 25, 0, '0', 200000, GETDATE(), GETDATE(), 'clerk', 1, 'GC2107');",
        &[Param::new("card", CARD)],
    );
    no
}

fn tender_giftcard(check: i64, amount: i64) -> SyncCommand {
    let p = OrderTenderGiftcardPayload {
        rvc_no: RVC,
        check_no: check,
        cashier: CLERK.into(),
        card_id: CARD.into(),
        amount: Decimal::from(amount),
        reference: Some("GC-1".into()),
    };
    command(
        m::TENDER_GIFTCARD,
        p.to_element(),
        &check_aggregate::key(RVC, check),
        None,
    )
}

fn gc_lines(live: &Live, check: i64) -> Vec<String> {
    live.rows(
        "SELECT TrnCode, ItemCode, CAST(BaseTTL AS decimal(18,0)) FROM dbo.tmpTrn \
         WHERE CheckNo = @c AND TrnCode >= 200 ORDER BY TrnSeq",
        &[Param::new("c", check)],
    )
}

fn card_rows(live: &Live, check: i64) -> Vec<String> {
    live.rows(
        "SELECT TrnType, CAST(TrnAmount AS decimal(18,0)), CheckNo FROM dbo.MoneyCardTrn WHERE CheckNo = @c ORDER BY TrnSeq",
        &[Param::new("c", check)],
    )
}

fn balance(live: &Live) -> String {
    live.one(
        "SELECT CAST(SUM(TrnAmount) AS decimal(18,0)) FROM dbo.MoneyCardTrn WHERE AccountID = 'GC2107'",
        &[],
    )
}

#[test]
fn a_gift_card_tender_writes_one_line_and_decreases_the_balance_and_a_replay_writes_once() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);
    assert_eq!(balance(&live), "200000");

    let c = tender_giftcard(check, 115_500);
    let r = live.applied(&c);
    assert!(r.trn_seq.is_some_and(|s| s > 0), "the posted tender line");
    assert_eq!(gc_lines(&live, check), ["720|GC|-115500"]);
    assert_eq!(card_rows(&live, check), [format!("301|-115500|{check}")]);
    assert_eq!(balance(&live), "84500");

    // The same command again: answered from the command log, nothing written.
    let again = live.run(&c);
    assert_eq!(again.status, CommandStatus::Applied, "{:?}", again.reason);
    assert_eq!(gc_lines(&live, check), ["720|GC|-115500"]);
    assert_eq!(card_rows(&live, check).len(), 1);
    assert_eq!(balance(&live), "84500");
}

#[test]
fn a_gift_card_tender_over_the_balance_is_refused_and_writes_nothing() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);
    // Lower the card to 50 000 so the 115 500 due is over the balance.
    live.admin(
        "INSERT dbo.MoneyCardTrn (TrnType, RVC, CheckNo, Notes, TrnAmount, TrnTime, TrnDate, Cashier, ShiftNo, AccountID) \
         VALUES (301, 25, 0, '0', -150000, GETDATE(), GETDATE(), 'clerk', 1, 'GC2107');",
        &[],
    );
    assert_eq!(balance(&live), "50000");
    let before = live.rows("SELECT TrnSeq FROM dbo.MoneyCardTrn", &[]).len();

    live.refused(&tender_giftcard(check, 115_500), "giftcard_insufficient");

    assert_eq!(gc_lines(&live, check), Vec::<String>::new());
    assert_eq!(
        live.rows("SELECT TrnSeq FROM dbo.MoneyCardTrn", &[]).len(),
        before
    );
    assert_eq!(balance(&live), "50000");
}
