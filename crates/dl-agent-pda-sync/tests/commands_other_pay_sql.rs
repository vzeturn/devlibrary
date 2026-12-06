//! RT-2107 S5: `order.tip_add` / `order.rounding_set` on SQL Server as the `pda_sync` login the real bootstrap creates,
//! on the SMILE_POS fixture of `live_support`. The fixture's `UpdateTmpInvoice` is a stub, so the test installs the
//! line totals part of the vendor procedure and seeds the TrnCode 800 / 810 `TransactionCode` rows. Expected values
//! are the cloud's `AddTipAsync` / `SetRoundingAdjustmentAsync` arithmetic (tip +amount, rounding -amount, both
//! scaled by the base `DecDiv`, the rounding line replaced on every call).
//!
//! Gated on `PDA_SYNC_TEST_SQL`; run with `--test-threads=1` (the `pda_sync` login is server-wide).

mod live_support;

use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, OrderCheckOpenPayload, OrderCheckResult, OrderRoundingSetPayload,
    OrderTipAddPayload, SyncCommand, check_aggregate, money_command_reasons as reason,
    money_command_types as m, order_aggregate, order_command_reasons as order,
    order_command_types as o,
};
use dl_decimal::Decimal;
use dl_tds::Param;
use live_support::orders::{CLERK, Live, command};

const RVC: i32 = 25;
const SEQ: i64 = RVC as i64 * 100_000_000 + 600_000;

const SETUP: &str = r#"
IF OBJECT_ID(N'dbo.TransactionCode', N'U') IS NULL CREATE TABLE dbo.TransactionCode (TrnCode int NULL);
DECLARE @cols TABLE (t sysname, c sysname, ty nvarchar(40));
-- tmpPayment.CheckNo: the catalog-shaped fixture lists no tmpPayment column; the test reads it to prove no payment.
INSERT @cols VALUES ('TransactionCode','TrnSubCode','int'), ('TransactionCode','TrnType','int'),
 ('TransactionCode','TrnName','nvarchar(50)'), ('tmpPayment','CheckNo','bigint');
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
INSERT dbo.TransactionCode (TrnCode, TrnSubCode, TrnType, TrnName) VALUES (100, 0, 0, N'SALE'), (800, 0, 100, N'TIP'),
 (810, 0, 100, N'ROUNDING');
INSERT dbo.tmpTrn (NYear, NMonth, NDay, TrnSeq, CheckNo, TrnTime, Cashier, TrnCode, TrnSub, ItemCode, TrnDesc, ItemPrice,
    BaseSub, BaseTax, BaseSrc, BaseSTax, BaseTTL, TrnBase, TrnQty, RVC, Status, ClassCode, OrderNo, OrgCrCode)
VALUES (2026, 11, 14, @a, @check, GETDATE(), 'clerk', 100, 0, 'CF01', 'Coffee', 100000, 100000, 10500, 5000, 0, 115500,
    115500, 1, 25, 0, 1, 2, 1);
EXEC dbo.UpdateTmpInvoice @check;
"#;

/// An open check of RVC 25 (the fixture seeds its `Para` counters) holding one sale line of 115 500 in order round 2.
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

fn total(live: &Live, check: i64) -> String {
    live.one(
        "SELECT CAST(TotalBase AS decimal(18,0)) FROM dbo.tmpInvoice WHERE CheckNo = @c",
        &[Param::new("c", check)],
    )
}

/// The lines of one code: ItemCode, BaseTTL, TrnOrg, TrnBase, OrderNo.
fn lines(live: &Live, check: i64, code: i32) -> Vec<String> {
    live.rows(
        "SELECT ItemCode, CAST(BaseTTL AS decimal(18,0)), CAST(TrnOrg AS decimal(18,0)), CAST(TrnBase AS decimal(18,0)), \
         OrderNo FROM dbo.tmpTrn WHERE CheckNo = @c AND TrnCode = @k ORDER BY TrnSeq",
        &[Param::new("c", check), Param::new("k", code)],
    )
}

fn tip_cmd(check: i64, amount: i64) -> SyncCommand {
    let p = OrderTipAddPayload {
        rvc_no: RVC,
        check_no: check,
        cashier: CLERK.into(),
        amount: Decimal::from(amount),
    };
    command(
        m::TIP_ADD,
        p.to_element(),
        &check_aggregate::key(RVC, check),
        None,
    )
}

fn round_cmd(check: i64, amount: Option<i64>) -> SyncCommand {
    let p = OrderRoundingSetPayload {
        rvc_no: RVC,
        check_no: check,
        cashier: CLERK.into(),
        amount: amount.map(Decimal::from),
    };
    command(
        m::ROUNDING_SET,
        p.to_element(),
        &check_aggregate::key(RVC, check),
        None,
    )
}

#[test]
fn a_tip_adds_a_positive_800_line_on_the_current_round_and_never_a_payment() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);
    assert_eq!(total(&live, check), "115500");

    let r = live.once(&tip_cmd(check, 50_000));
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    assert_eq!(lines(&live, check, 800), ["TIP|50000|50000|50000|2"]);
    assert_eq!(total(&live, check), "165500");
    assert_eq!(
        live.one(
            "SELECT COUNT(*) FROM dbo.tmpPayment WHERE CheckNo = @c",
            &[Param::new("c", check)]
        ),
        "0"
    );
    // A second tip is a second line (a tip adds, it never replaces).
    assert_eq!(
        live.once(&tip_cmd(check, 10_000)).status,
        CommandStatus::Applied
    );
    assert_eq!(lines(&live, check, 800).len(), 2);
    assert_eq!(total(&live, check), "175500");
}

#[test]
fn the_rounding_line_is_replaced_on_every_call_and_cleared_by_a_null_amount() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);

    assert_eq!(
        live.once(&round_cmd(check, Some(300))).status,
        CommandStatus::Applied
    );
    assert_eq!(lines(&live, check, 810), ["0|-300|-300|-300|0"]);
    assert_eq!(total(&live, check), "115200");

    assert_eq!(
        live.once(&round_cmd(check, Some(500))).status,
        CommandStatus::Applied
    );
    assert_eq!(lines(&live, check, 810), ["0|-500|-500|-500|0"]);
    assert_eq!(total(&live, check), "115000");

    let cleared = live.once(&round_cmd(check, None));
    assert_eq!(
        cleared.status,
        CommandStatus::Applied,
        "{:?}",
        cleared.reason
    );
    assert!(lines(&live, check, 810).is_empty());
    assert_eq!(total(&live, check), "115500");
}

#[test]
fn every_refusal_writes_nothing() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);
    let count = || {
        live.one(
            "SELECT COUNT(*) FROM dbo.tmpTrn WHERE CheckNo = @c",
            &[Param::new("c", check)],
        )
    };
    let before = count();

    live.refused(&tip_cmd(99_999_999, 1_000), order::CHECK_NOT_FOUND);
    live.refused(&round_cmd(99_999_999, Some(100)), order::CHECK_NOT_FOUND);
    live.admin(
        "UPDATE dbo.tmpInvoice SET Status = 2 WHERE CheckNo = @c",
        &[Param::new("c", check)],
    );
    live.refused(&tip_cmd(check, 1_000), order::BILL_NOT_OPEN);
    live.refused(&round_cmd(check, Some(100)), order::BILL_NOT_OPEN);
    live.admin(
        "UPDATE dbo.tmpInvoice SET Status = 1 WHERE CheckNo = @c; DELETE FROM dbo.TransactionCode WHERE TrnCode IN (800, 810)",
        &[Param::new("c", check)],
    );
    live.refused(&tip_cmd(check, 1_000), reason::TENDER_NOT_CONFIGURED);
    live.refused(&round_cmd(check, Some(100)), reason::TENDER_NOT_CONFIGURED);
    // A zero adjustment needs no code: it only clears.
    assert_eq!(
        live.once(&round_cmd(check, None)).status,
        CommandStatus::Applied
    );
    assert_eq!(count(), before, "nothing written by any refusal");
    assert_eq!(total(&live, check), "115500");
}
