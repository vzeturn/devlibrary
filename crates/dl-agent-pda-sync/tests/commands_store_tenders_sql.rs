//! RT-2107: the store tenders a `site_sync` PDA posts through `order.tender_add` and the money card debit
//! (`moneycard.pay` / `moneycard.payvoid`, RT-1959 S033d ported from apps/sql-sync-agent) on SQL Server as the
//! `pda_sync` login the real bootstrap creates, on the SMILE_POS fixture of `live_support` (RT-2107 test POS).
//!
//! The fixture has no money card tables and no tender columns of `tmpPayment` / `PaymentMode`: the setup adds them with
//! the vendor types the cloud's reopen tests assume (INFERRED, not read from a real SMILE_POS) and grants the money card
//! tables as script 220 does (the bootstrap ran before they existed). Expected values are the cloud's: one negative tender
//! line with the payment type as ItemCode/TrnDesc and the reference in `Rsv1`, one `tmpPayment` row of the amount; a store
//! without the PaymentMode row refuses `tender_not_configured` and writes nothing.
//!
//! Gated on `PDA_SYNC_TEST_SQL`; run with `--test-threads=1` (the `pda_sync` login is server-wide).

mod live_support;

use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, MoneyCardTopUpPayload, MoneyCardTopUpResult, OrderCheckOpenPayload,
    OrderCheckResult, OrderTenderAddPayload, SyncCommand, check_aggregate,
    money_card_reasons as mc, money_card_types as card, money_command_reasons as money,
    money_command_types as m, order_aggregate, order_command_types as o,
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
    AccountID varchar(30) NULL, AccountStatus int NULL);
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

fn tender(check: i64, payment_type: &str, amount: i64, reference: &str) -> SyncCommand {
    let p = OrderTenderAddPayload {
        rvc_no: RVC,
        check_no: check,
        cashier: CLERK.into(),
        payment_type: payment_type.into(),
        amount: Decimal::from(amount),
        tendered: Decimal::from(amount),
        reference: Some(reference.into()),
        card_type: None,
        bill_no: None,
        trn_code: None,
        trn_sub: None,
    };
    command(
        m::TENDER_ADD,
        p.to_element(),
        &check_aggregate::key(RVC, check),
        None,
    )
}

fn pay(type_: &str, check: i64, amount: i64) -> SyncCommand {
    let p = MoneyCardTopUpPayload {
        rvc_no: RVC,
        card_no: CARD.into(),
        amount: Decimal::from(amount),
        clerk: CLERK.into(),
        check_no: Some(check),
    };
    command(
        type_,
        p.to_element(),
        &MoneyCardTopUpPayload::aggregate_key(CARD),
        None,
    )
}

/// The tender lines: TrnCode, ItemCode, TrnDesc, BaseTTL, Rsv1.
fn tender_lines(live: &Live, check: i64) -> Vec<String> {
    live.rows(
        "SELECT TrnCode, ItemCode, TrnDesc, CAST(BaseTTL AS decimal(18,0)), Rsv1 \
         FROM dbo.tmpTrn WHERE CheckNo = @c AND TrnCode >= 200 ORDER BY TrnSeq",
        &[Param::new("c", check)],
    )
}

/// The payment rows: PmtCode, PmtRef, AmountBase (only cash writes one, as POS WIN's frmPayCash does).
fn payments(live: &Live, check: i64) -> Vec<String> {
    live.rows(
        "SELECT PmtCode, PmtRef, CAST(AmountBase AS decimal(18,0)) FROM dbo.tmpPayment WHERE CheckNo = @c \
         ORDER BY PaymentNo",
        &[Param::new("c", check)],
    )
}

/// The card rows of the check: TrnType, TrnAmount, CheckNo.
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

fn total(live: &Live, check: i64) -> String {
    live.one(
        "SELECT CAST(TotalBase AS decimal(18,0)) FROM dbo.tmpInvoice WHERE CheckNo = @c",
        &[Param::new("c", check)],
    )
}

#[test]
fn a_money_card_tender_debits_the_card_on_the_check_then_posts_the_tender_line() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);

    // The cloud's order (SiteOrderVerbs.AddMoneyCardTenderAsync): moneycard.pay, then order.tender_add MONEYCARD.
    let debit = live.once(&pay(card::PAY, check, 115_500));
    assert_eq!(debit.status, CommandStatus::Applied, "{:?}", debit.reason);
    let booked = MoneyCardTopUpResult::from_value(debit.result.as_ref().unwrap()).unwrap();
    assert_eq!(
        (booked.trn_type, booked.balance),
        (301, Decimal::from(84_500i64))
    );
    assert_eq!(card_rows(&live, check), [format!("301|-115500|{check}")]);

    let r = live.applied(&tender(check, "MONEYCARD", 115_500, CARD));
    assert!(r.trn_seq.is_some_and(|s| s > 0), "the posted tender line");
    assert_eq!(
        tender_lines(&live, check),
        [format!("720|MONEYCARD|MONEYCARD|-115500|{CARD}")]
    );
    assert_eq!(payments(&live, check), Vec::<String>::new());
    assert_eq!(total(&live, check), "0");
    assert_eq!(
        live.one(
            "SELECT PaymentMode + '|' + PaymentInfo FROM dbo.tmpInvoice WHERE CheckNo = @c",
            &[Param::new("c", check)]
        ),
        format!("MONEYCARD|{CARD}")
    );
}

#[test]
fn a_money_card_payment_is_given_back_at_most_once_and_a_short_card_writes_nothing() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);

    live.refused(&pay(card::PAY, check, 200_001), mc::INSUFFICIENT);
    assert!(
        card_rows(&live, check).is_empty(),
        "a refused debit books nothing"
    );
    assert_eq!(balance(&live), "200000");

    assert_eq!(
        live.once(&pay(card::PAY, check, 50_000)).status,
        CommandStatus::Applied
    );
    // The tender line was removed (or its tender_add failed): the cloud gives the debit back.
    assert_eq!(
        live.once(&pay(card::PAYVOID, check, 50_000)).status,
        CommandStatus::Applied
    );
    assert_eq!(
        card_rows(&live, check),
        [format!("301|-50000|{check}"), format!("301|50000|{check}")]
    );
    assert_eq!(balance(&live), "200000");
    live.refused(&pay(card::PAYVOID, check, 1), mc::NOTHING_TO_REVERSE);

    live.admin(
        "UPDATE dbo.tmpInvoice SET Status = 2 WHERE CheckNo = @c",
        &[Param::new("c", check)],
    );
    live.refused(&pay(card::PAY, check, 1_000), mc::CHECK_NOT_OPEN);
    assert_eq!(card_rows(&live, check).len(), 2, "nothing more written");
}

#[test]
fn a_member_points_tender_posts_the_store_points_mode_with_the_member_as_the_reference() {
    // RT-3050 / RT-2975: POS WIN has no points redeem write (docs/pos-win-verbs/member-points.md); the points payment is the
    // store's own PaymentMode row, written by the existing order.tender_add (no new verb, no new SQL).
    let Some(live) = Live::start() else { return };
    let check = check(&live);

    live.applied(&tender(check, "POINTS", 115_500, "M-0001"));
    assert_eq!(
        tender_lines(&live, check),
        ["750|POINTS|POINTS|-115500|M-0001"]
    );
    assert!(
        payments(&live, check).is_empty(),
        "only cash writes a payment row"
    );
    assert_eq!(total(&live, check), "0");
}

#[test]
fn a_voucher_and_a_qr_transfer_post_their_store_mode_with_the_serial_as_the_reference() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);

    // POS WIN allows a second tender after a non-cash one only in cash (tender lock), so the voucher goes first, then cash.
    live.applied(&tender(check, "VOUCHER", 50_000, "VC-0042"));
    live.refused(
        &tender(check, "QR", 10_000, "FT2612060001"),
        money::TENDER_LOCKED,
    );
    live.applied(&tender(check, "CASH", 65_500, "R-1"));
    assert_eq!(
        tender_lines(&live, check),
        [
            "730|VOUCHER|VOUCHER|-50000|VC-0042",
            "200|0|Cash Payment|-65500|"
        ]
    );
    assert_eq!(payments(&live, check), ["200|R-1|65500"]);
    assert_eq!(total(&live, check), "0");

    let qr_check = check_again(&live);
    live.applied(&tender(qr_check, "QR", 115_500, "FT2612060001"));
    assert_eq!(
        tender_lines(&live, qr_check),
        ["740|QR|QR|-115500|FT2612060001"]
    );
    assert!(payments(&live, qr_check).is_empty());
}

#[test]
fn a_store_without_the_voucher_or_qr_payment_mode_refuses_and_writes_nothing() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);
    live.admin(
        "DELETE FROM dbo.PaymentMode WHERE PType IN ('VOUCHER', 'QR')",
        &[],
    );
    let count = || {
        live.one(
            "SELECT CAST((SELECT COUNT(*) FROM dbo.tmpTrn WHERE CheckNo = @c) AS varchar(10)) + '/' \
             + CAST((SELECT COUNT(*) FROM dbo.tmpPayment WHERE CheckNo = @c) AS varchar(10))",
            &[Param::new("c", check)],
        )
    };
    let before = count();
    live.refused(
        &tender(check, "VOUCHER", 50_000, "VC-0042"),
        money::TENDER_NOT_CONFIGURED,
    );
    live.refused(
        &tender(check, "QR", 50_000, "FT1"),
        money::TENDER_NOT_CONFIGURED,
    );
    assert_eq!(count(), before, "nothing written by any refusal");
    assert_eq!(total(&live, check), "115500");
}

/// A second open check on the same fixture (same sale line).
fn check_again(live: &Live) -> i64 {
    let open = OrderCheckOpenPayload {
        rvc_no: RVC,
        table_no: "T2".into(),
        num_guest: 1,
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
    live.admin(
        "INSERT dbo.tmpTrn (NYear, NMonth, NDay, TrnSeq, CheckNo, TrnTime, Cashier, TrnCode, TrnSub, ItemCode, TrnDesc, \
         ItemPrice, BaseSub, BaseTax, BaseSrc, BaseSTax, BaseTTL, TrnBase, TrnQty, RVC, Status, ClassCode, OrderNo, OrgCrCode) \
         VALUES (2026, 12, 6, @a, @check, GETDATE(), 'clerk', 100, 0, 'CF01', 'Coffee', 100000, 100000, 10500, 5000, 0, \
         115500, 115500, 1, 25, 0, 1, 2, 1); EXEC dbo.UpdateTmpInvoice @check;",
        &[Param::new("check", no), Param::new("a", SEQ + 2)],
    );
    no
}
