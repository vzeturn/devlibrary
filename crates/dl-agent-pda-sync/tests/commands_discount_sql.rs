//! RT-2107 slice 1: `order.discount_apply` / `order.discount_remove` on SQL Server as the `pda_sync` login the real
//! bootstrap creates, on the SMILE_POS fixture of `live_support`. The fixture's `UpdateTmpInvoice` is a stub, so the test
//! installs the totals part of the vendor procedure (the branch without `TaxByIClass`: line `TrnBase`/`BaseTTL`, then the
//! header sums) and seeds the discount configuration POS WIN reads (`DiscountCode`, `DiscountDtl`, `IClassDef`,
//! `TransactionCode`). Expected values are POS WIN's `DiscountByCode` arithmetic worked by hand: per class
//! `ROUND(sum * rate, 0)` of BaseSub, BaseTax, BaseSrc, BaseSTax, an amount's residue on the first class's service column.
//!
//! Gated on `PDA_SYNC_TEST_SQL`; run with `--test-threads=1` (the `pda_sync` login is server-wide).

mod live_support;

use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, OrderCheckOpenPayload, OrderCheckResult, OrderDiscountApplyPayload,
    OrderDiscountApplyResult, OrderDiscountRemovePayload, OrderDiscountRemoveResult,
    OrderItemVoidPayload, SyncCommand, check_aggregate, discount_command_reasons as reason,
    money_command_types as m, order_aggregate, order_command_reasons as order,
    order_command_types as o,
};
use dl_decimal::Decimal;
use dl_tds::Param;
use live_support::orders::{CLERK, Live, command, dec};

const RVC: i32 = 25;
const SEQ: i64 = RVC as i64 * 100_000_000 + 500_000;
const A: i64 = SEQ + 1;
const B: i64 = SEQ + 2;
const C: i64 = SEQ + 3;

/// The discount configuration and the vendor totals of `UpdateTmpInvoice` (no `TaxByIClass`).
const SETUP: &str = r#"
IF OBJECT_ID(N'dbo.DiscountCode', N'U') IS NULL CREATE TABLE dbo.DiscountCode (DscCode nvarchar(20) NULL);
IF OBJECT_ID(N'dbo.DiscountDtl', N'U') IS NULL CREATE TABLE dbo.DiscountDtl (DscCode varchar(20) NULL);
IF OBJECT_ID(N'dbo.IClassDef', N'U') IS NULL CREATE TABLE dbo.IClassDef (ClsCode int NULL);
IF OBJECT_ID(N'dbo.TransactionCode', N'U') IS NULL CREATE TABLE dbo.TransactionCode (TrnCode int NULL);
IF OBJECT_ID(N'dbo.TrnActivities', N'U') IS NULL CREATE TABLE dbo.TrnActivities (tTime datetime NULL);
DECLARE @cols TABLE (t sysname, c sysname, ty nvarchar(40));
INSERT @cols VALUES
 ('DiscountCode','DscName','nvarchar(100)'), ('DiscountCode','RVC','int'), ('DiscountCode','DscByAmount','bit'),
 ('DiscountCode','DscOnTotal','bit'), ('DiscountCode','DscAmount','decimal(18,0)'), ('DiscountCode','isOpen','bit'),
 ('DiscountCode','isVoucher','int'), ('DiscountCode','RequireStaff','int'), ('DiscountCode','isAuto','bit'),
 ('DiscountDtl','ClsCode','varchar(50)'), ('DiscountDtl','RVC','int'), ('DiscountDtl','MealPeriod','int'),
 ('DiscountDtl','DisCount','varchar(20)'), ('DiscountDtl','LinkCode','varchar(20)'),
 ('IClassDef','ClsName','nvarchar(50)'), ('IClassDef','TaxClass','int'), ('IClassDef','SurChgCls','int'),
 ('IClassDef','STaxClass','int'),
 ('TransactionCode','TrnSubCode','int'), ('TransactionCode','TrnType','int'), ('TransactionCode','TrnName','nvarchar(50)'),
 ('TrnActivities','RVC','int'), ('TrnActivities','Cashier','varchar(30)'), ('TrnActivities','CheckNo','numeric(18,0)'),
 ('TrnActivities','ToCheckNo','numeric(18,0)'), ('TrnActivities','TrnNo','numeric(18,0)'), ('TrnActivities','ActCode','int'),
 ('TrnActivities','ActName','varchar(30)'), ('TrnActivities','TrnAmount','money');
DECLARE @sql nvarchar(max) = N'';
SELECT @sql = @sql + N'ALTER TABLE dbo.' + QUOTENAME(t) + N' ADD ' + QUOTENAME(c) + N' ' + ty + N' NULL;'
FROM @cols WHERE COL_LENGTH(N'dbo.' + t, c) IS NULL;
EXEC (@sql);
"#;

const SEED: &str = r#"
DELETE FROM dbo.DiscountCode; DELETE FROM dbo.DiscountDtl; DELETE FROM dbo.IClassDef; DELETE FROM dbo.TransactionCode;
INSERT dbo.DiscountCode (DscCode, DscName, RVC, DscByAmount, DscOnTotal, DscAmount, isOpen, isVoucher, RequireStaff, isAuto) VALUES
 (N'D10', N'Giam 10', 25, 0, 0, 10, 1, 0, 0, 0), (N'AMT', N'Giam tien', 25, 1, 1, 20000, 1, 0, 0, 0),
 (N'VCH', N'Voucher', 25, 0, 0, 10, 1, 1, 0, 0), (N'NOCLS', N'No class', 25, 0, 0, 10, 1, 0, 0, 0),
 (N'FREE10', N'Free 10', 25, 0, 0, 10, 1, 0, 0, 0), (N'FREEAMT', N'Free amount', 25, 1, 1, 20000, 1, 0, 0, 0);
INSERT dbo.DiscountDtl (DscCode, ClsCode, RVC, MealPeriod, DisCount) VALUES
 ('D10', '1', 25, @meal, '10'), ('D10', '2', 25, @meal, '20'), ('AMT', '1', 25, @meal, '0'), ('AMT', '2', 25, @meal, '0'),
 ('VCH', '1', 25, @meal, '10'), ('NOCLS', '9', 25, @meal, '10');
INSERT dbo.IClassDef (ClsCode, ClsName, TaxClass, SurChgCls, STaxClass) VALUES (1, N'Food', 1, 1, 1), (2, N'Bev', 2, 1, 1);
INSERT dbo.TransactionCode (TrnCode, TrnSubCode, TrnType, TrnName) VALUES (100, 0, 0, N'SALE'), (110, 0, 1, N'DISCOUNT');
INSERT dbo.tmpTrn (NYear, NMonth, NDay, TrnSeq, CheckNo, TrnTime, Cashier, TrnCode, TrnSub, ItemCode, TrnDesc, ItemPrice,
    BaseSub, BaseTax, BaseSrc, BaseSTax, BaseTTL, TrnBase, TrnQty, RVC, Status, ClassCode, TaxNo, SrcNo, STaxNo, OrgCrCode)
VALUES
 (2026, 11, 14, @a, @check, GETDATE(), 'clerk', 100, 0, 'CF01', 'Coffee', 100000, 100000, 10500, 5000, 0, 115500, 115500, 1, 25, 0, 1, 1, 1, 1, 1),
 (2026, 11, 14, @b, @check, GETDATE(), 'clerk', 100, 0, 'CK01', 'Cake', 50000, 50000, 5250, 2500, 0, 57750, 57750, 1, 25, 0, 1, 1, 1, 1, 1),
 (2026, 11, 14, @c, @check, GETDATE(), 'clerk', 100, 0, 'CF01', 'Coffee', 30000, 30000, 3150, 1500, 0, 34650, 34650, 1, 25, 0, 2, 2, 1, 1, 1);
EXEC dbo.UpdateTmpInvoice @check;
"#;

const UPDATE_TMP_INVOICE: &str = r#"CREATE OR ALTER PROCEDURE dbo.UpdateTmpInvoice @CheckNo numeric(18,0)
AS
BEGIN
    SET NOCOUNT ON;
    UPDATE tmpTrn SET TrnBase = COALESCE(BaseSub,0) + COALESCE(BaseTax,0) + COALESCE(BaseSrc,0) + COALESCE(BaseSTax,0)
    WHERE CheckNo = @CheckNo AND TrnCode < 200;
    UPDATE tmpTrn SET BaseTTL = TrnBase, TrnOrg = 0 WHERE CheckNo = @CheckNo AND TrnCode < 200;
    UPDATE tmpInvoice SET SurCharge = COALESCE(TTLSrc,0), STaxTotal = COALESCE(TTLSTax,0), TaxTotal = COALESCE(TTLTax,0)
    FROM (SELECT SUM(BaseSrc) AS TTLSrc, SUM(BaseSTax) AS TTLSTax, SUM(BaseTax) AS TTLTax FROM TmpTrn WHERE CheckNo = @CheckNo) SInv
    WHERE CheckNo = @CheckNo;
    UPDATE tmpInvoice SET SubTotal = COALESCE(TTLAmount,0)
    FROM (SELECT TTLAmount = SUM(BaseSub) FROM TmpTrn WHERE TrnCode = 100 AND CheckNo = @CheckNo) SInv WHERE CheckNo = @CheckNo;
    UPDATE tmpInvoice SET Discount = COALESCE(TTLAmount,0)
    FROM (SELECT TTLAmount = SUM(BaseSub) FROM TmpTrn WHERE TrnCode > 100 AND TrnCode < 190 AND CheckNo = @CheckNo) SInv
    WHERE CheckNo = @CheckNo;
    UPDATE tmpInvoice SET BeforeTax = SubTotal + Discount + SurCharge + STaxTotal WHERE CheckNo = @CheckNo;
    UPDATE tmpInvoice SET TotalPaid = COALESCE(TTLAmount,0)
    FROM (SELECT TTLAmount = SUM(TrnBase) FROM TmpTrn WHERE TrnCode >= 200 AND CheckNo = @CheckNo) SInv WHERE CheckNo = @CheckNo;
    UPDATE tmpInvoice SET TotalBase = COALESCE(BeforeTax,0) + COALESCE(TaxTotal,0) WHERE CheckNo = @CheckNo;
END"#;

/// An open check of RVC 25 holding A (food 115 500), B (food 57 750) and C (bev 34 650): 207 900.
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
    let meal: i32 = live
        .one(
            "SELECT ISNULL(MealPeriod, 0) FROM dbo.tmpInvoice WHERE CheckNo = @c",
            &[Param::new("c", no)],
        )
        .parse()
        .unwrap();
    live.admin(
        SEED,
        &[
            Param::new("check", no),
            Param::new("meal", meal),
            Param::new("a", A),
            Param::new("b", B),
            Param::new("c", C),
        ],
    );
    assert_eq!(total(live, no), "207900");
    no
}

fn total(live: &Live, check: i64) -> String {
    live.one(
        "SELECT CAST(TotalBase AS decimal(18,0)) FROM dbo.tmpInvoice WHERE CheckNo = @c",
        &[Param::new("c", check)],
    )
}

fn header(live: &Live, check: i64) -> String {
    live.one(
        "SELECT CAST(SubTotal AS decimal(18,0)), CAST(Discount AS decimal(18,0)), CAST(SurCharge AS decimal(18,0)), \
         CAST(TaxTotal AS decimal(18,0)), CAST(BeforeTax AS decimal(18,0)), CAST(TotalBase AS decimal(18,0)) \
         FROM dbo.tmpInvoice WHERE CheckNo = @c",
        &[Param::new("c", check)],
    )
}

/// The discount lines: code, class, BaseSub, BaseTax, BaseSrc, BaseSTax, BaseTTL, TrnBase.
fn discount_lines(live: &Live, check: i64) -> Vec<String> {
    live.rows(
        "SELECT TrnCode, ItemCode, ClassCode, CAST(BaseSub AS decimal(18,0)), CAST(BaseTax AS decimal(18,0)), \
         CAST(BaseSrc AS decimal(18,0)), CAST(BaseSTax AS decimal(18,0)), CAST(BaseTTL AS decimal(18,0)), \
         CAST(TrnBase AS decimal(18,0)) FROM dbo.tmpTrn WHERE CheckNo = @c AND TrnCode > 100 AND TrnCode < 190 ORDER BY TrnSeq",
        &[Param::new("c", check)],
    )
}

fn dsc_ref(live: &Live, seq: i64) -> String {
    live.one(
        "SELECT CAST(ISNULL(DscRef, 0) AS bigint) FROM dbo.tmpTrn WHERE TrnSeq = @s",
        &[Param::new("s", seq)],
    )
}

fn apply_cmd(
    live: &Live,
    check: i64,
    f: impl FnOnce(&mut OrderDiscountApplyPayload),
) -> SyncCommand {
    let mut p = OrderDiscountApplyPayload {
        rvc_no: RVC,
        check_no: check,
        target_trn_seq: None,
        dsc_code: "D10".into(),
        percent: None,
        amount: None,
        reason: None,
        cashier: CLERK.into(),
        workstation: Some("WS01".into()),
        state_fingerprint: live.seen(check),
    };
    f(&mut p);
    command(
        m::DISCOUNT_APPLY,
        p.to_element(),
        &check_aggregate::key(RVC, check),
        None,
    )
}

fn remove_cmd(live: &Live, check: i64, seq: i64) -> SyncCommand {
    let p = OrderDiscountRemovePayload {
        rvc_no: RVC,
        check_no: check,
        trn_seq: seq,
        cashier: CLERK.into(),
        state_fingerprint: live.seen(check),
    };
    command(
        m::DISCOUNT_REMOVE,
        p.to_element(),
        &check_aggregate::key(RVC, check),
        None,
    )
}

fn void_cmd(live: &Live, check: i64, seq: i64) -> SyncCommand {
    let p = OrderItemVoidPayload {
        rvc_no: RVC,
        check_no: check,
        trn_seq: seq,
        cashier: CLERK.into(),
        sent: false,
        reason: None,
        author_cashier: None,
    };
    command(
        o::ITEM_VOID,
        p.to_element(),
        &check_aggregate::key(RVC, check),
        Some(&live.seen(check)),
    )
}

fn count(live: &Live, sql: &str, check: i64) -> String {
    live.one(sql, &[Param::new("c", check)])
}

fn applied(live: &Live, c: &SyncCommand) -> OrderDiscountApplyResult {
    let r = live.once(c);
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    OrderDiscountApplyResult::from_element(r.result.as_ref().unwrap()).unwrap()
}

#[test]
fn line_then_bill_discount_then_remove_match_pos_win() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);

    // Line discount 10 % on A: 10 000 / 1 050 / 500 / 0 = 11 550.
    let line = applied(
        &live,
        &apply_cmd(&live, check, |p| {
            p.target_trn_seq = Some(A);
            p.percent = Some(Decimal::from(10));
        }),
    );
    assert_eq!(line.amount, dec("-11550"));
    assert_eq!(line.check_total, dec("196350"));
    assert_eq!(dsc_ref(&live, A), line.trn_seq.to_string());
    assert_eq!(
        discount_lines(&live, check),
        ["110|D10|1|-10000|-1050|-500|0|-11550|-11550"]
    );
    assert_eq!(
        live.one(
            "SELECT TrnDesc FROM dbo.tmpTrn WHERE TrnSeq = @s",
            &[Param::new("s", line.trn_seq)]
        ),
        "Giam 10"
    );
    // SubTotal 180 000, Discount -10 000, service 8 500, tax 17 850, before tax 178 500, total 196 350.
    assert_eq!(
        header(&live, check),
        "180000|-10000|8500|17850|178500|196350"
    );
    // POS WIN refuses the void of a discounted item ("Please void Discount on this item first!"); nothing written.
    live.refused(&void_cmd(&live, check, A), order::DISCOUNT_ON_LINE);
    assert_eq!(total(&live, check), "196350");
    assert_eq!(dsc_ref(&live, A), line.trn_seq.to_string());

    // Whole bill with the code's own rates (food 10 %, bev 20 %): A is already discounted, so B and C only.
    let bill = applied(&live, &apply_cmd(&live, check, |_| {}));
    assert_eq!(bill.amount, dec("-12705"));
    assert_eq!(bill.check_total, dec("183645"));
    let lines = discount_lines(&live, check);
    assert_eq!(
        lines,
        [
            "110|D10|1|-10000|-1050|-500|0|-11550|-11550",
            "110|D10|1|-5000|-525|-250|0|-5775|-5775",
            "110|D10|2|-6000|-630|-300|0|-6930|-6930",
        ]
    );
    assert_eq!(dsc_ref(&live, B), bill.trn_seq.to_string());
    let bev_line: i64 = dsc_ref(&live, C).parse().unwrap();
    assert_ne!(bev_line, 0);
    // The bev line of the whole-bill discount names the first line in Rsv1; the first names nothing ('', as POS WIN Glob_Add_Trn writes it).
    assert_eq!(
        live.one(
            "SELECT ISNULL(Rsv1, '-') FROM dbo.tmpTrn WHERE TrnSeq = @s",
            &[Param::new("s", bev_line)]
        ),
        bill.trn_seq.to_string()
    );
    assert_eq!(
        live.one(
            "SELECT ISNULL(Rsv1, '-') FROM dbo.tmpTrn WHERE TrnSeq = @s",
            &[Param::new("s", bill.trn_seq)]
        ),
        ""
    );
    assert_eq!(dsc_ref(&live, A), line.trn_seq.to_string());

    // Nothing left to discount.
    live.refused(
        &apply_cmd(&live, check, |_| {}),
        reason::DISCOUNT_NOT_ALLOWED,
    );

    // Remove the line discount: A free again, the total back up by 11 550. The line was never printed and
    // the check never reopened, so POS WIN writes no VoidTrn row; only the activity is logged.
    let r = live.once(&remove_cmd(&live, check, line.trn_seq));
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    let removed = OrderDiscountRemoveResult::from_element(r.result.as_ref().unwrap()).unwrap();
    assert_eq!(removed.check_total, dec("195195"));
    assert_eq!(dsc_ref(&live, A), "0");
    assert_eq!(discount_lines(&live, check).len(), 2);
    assert_eq!(
        live.one(
            "SELECT COUNT(*) FROM dbo.VoidTrn WHERE TrnSeq = @s",
            &[Param::new("s", line.trn_seq)]
        ),
        "0"
    );
    assert_eq!(
        live.one(
            "SELECT COUNT(*) FROM dbo.TrnActivities WHERE TrnNo = @s AND ActCode = 9",
            &[Param::new("s", line.trn_seq)]
        ),
        "1"
    );
    assert_eq!(total(&live, check), "195195");

    // Remove the whole-bill discount by its second line: both class lines go, each with a VOID activity.
    // Marked as printed first, so both are archived in VoidTrn.
    for seq in [bill.trn_seq, bev_line] {
        live.admin(
            "INSERT INTO dbo.tmpTrnInfo (CheckNo, TrnNo, PToCheck) VALUES (@c, @s, 1)",
            &[Param::new("c", check), Param::new("s", seq)],
        );
    }
    let r = live.once(&remove_cmd(&live, check, bev_line));
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    let removed = OrderDiscountRemoveResult::from_element(r.result.as_ref().unwrap()).unwrap();
    assert_eq!(removed.check_total, dec("207900"));
    assert!(discount_lines(&live, check).is_empty());
    assert_eq!(
        (dsc_ref(&live, B), dsc_ref(&live, C)),
        ("0".into(), "0".into())
    );
    assert_eq!(
        count(
            &live,
            "SELECT COUNT(*) FROM dbo.VoidTrn WHERE CheckNo = @c",
            check
        ),
        "2"
    );
    assert_eq!(
        count(
            &live,
            "SELECT COUNT(*) FROM dbo.TrnActivities WHERE CheckNo = @c AND ActCode = 9",
            check
        ),
        "3"
    );
    assert_eq!(header(&live, check), "180000|0|9000|18900|189000|207900");

    // A voided item without a discount still voids.
    let r = live.once(&void_cmd(&live, check, C));
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
}

#[test]
fn an_amount_spreads_over_the_classes_with_its_residue_on_the_first() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);
    // 10 001 / 207 900 = 0.0481048581: food 7 216 / 758 / 361 (residue -1 -> 360), bev 1 443 / 152 / 72.
    let bill = applied(
        &live,
        &apply_cmd(&live, check, |p| {
            p.dsc_code = "AMT".into();
            p.amount = Some(Decimal::from(10_001));
        }),
    );
    assert_eq!(bill.amount, dec("-10001"));
    assert_eq!(bill.check_total, dec("197899"));
    assert_eq!(
        discount_lines(&live, check),
        [
            "110|AMT|1|-7216|-758|-360|0|-8334|-8334",
            "110|AMT|2|-1443|-152|-72|0|-1667|-1667",
        ]
    );
}

#[test]
fn under_discount_no_tax_an_amount_comes_off_the_subtotals_with_its_residue_there() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);
    live.admin(
        "DELETE FROM dbo.GlobPara WHERE ParaName = 'DiscountNoTax';          INSERT dbo.GlobPara (RVC, ParaName, ParaStr) VALUES (25, 'DiscountNoTax', '1')",
        &[],
    );
    // 3 / 180 000 of the subtotals: food 2.5 -> 3, bev 0.5 -> 1, residue -1 on the food subtotal (never on service).
    let bill = applied(
        &live,
        &apply_cmd(&live, check, |p| {
            p.dsc_code = "AMT".into();
            p.amount = Some(Decimal::from(3));
        }),
    );
    live.admin(
        "DELETE FROM dbo.GlobPara WHERE ParaName = 'DiscountNoTax'",
        &[],
    );
    assert_eq!(bill.amount, dec("-3"));
    assert_eq!(
        discount_lines(&live, check),
        ["110|AMT|1|-2|0|0|0|-2|-2", "110|AMT|2|-1|0|0|0|-1|-1"]
    );
    assert_eq!(bill.check_total, dec("207897"));
}

#[test]
fn every_refusal_writes_nothing() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);
    let lines = || {
        live.one(
            "SELECT COUNT(*) FROM dbo.tmpTrn WHERE CheckNo = @c",
            &[Param::new("c", check)],
        )
    };
    let before = lines();
    let refused = |c: SyncCommand, why: &str| {
        live.refused(&c, why);
        assert_eq!(lines(), before, "{why}: nothing written");
        assert_eq!(total(&live, check), "207900", "{why}");
    };

    let mut gone = apply_cmd(&live, check, |_| {});
    let mut p = OrderDiscountApplyPayload::from_element(&gone.payload).unwrap();
    p.check_no = 99_999_999;
    gone.payload = p.to_element();
    refused(gone, reason::CHECK_NOT_OPEN);
    refused(
        apply_cmd(&live, check, |p| {
            p.state_fingerprint = "cs1:00000000000000000000000000000000".into();
        }),
        reason::STATE_CHANGED,
    );
    refused(
        apply_cmd(&live, check, |p| p.dsc_code = "NOPE".into()),
        reason::DISCOUNT_CODE_UNKNOWN,
    );
    refused(
        apply_cmd(&live, check, |p| p.dsc_code = "VCH".into()),
        reason::DISCOUNT_NOT_ALLOWED,
    );
    refused(
        apply_cmd(&live, check, |p| p.dsc_code = "NOCLS".into()),
        reason::DISCOUNT_NOT_ALLOWED,
    );
    refused(
        apply_cmd(&live, check, |p| p.target_trn_seq = Some(SEQ + 99)),
        reason::LINE_NOT_FOUND,
    );
    refused(
        apply_cmd(&live, check, |p| {
            p.dsc_code = "AMT".into();
            p.amount = Some(Decimal::from(207_901));
        }),
        reason::DISCOUNT_EXCEEDS_LINE,
    );
    refused(remove_cmd(&live, check, A), reason::LINE_NOT_FOUND);
    // A line in the discount TrnCode range whose ItemCode is no DiscountCode is not a discount line.
    live.admin(
        "INSERT dbo.tmpTrn (TrnSeq, CheckNo, TrnCode, TrnSub, ItemCode, BaseSub, BaseTTL, TrnBase, TrnQty, RVC, ClassCode)          VALUES (@s, @c, 150, 0, 'XTRA', 0, 0, 0, 1, 25, 1)",
        &[Param::new("s", SEQ + 6), Param::new("c", check)],
    );
    let with_extra = lines();
    live.refused(&remove_cmd(&live, check, SEQ + 6), reason::LINE_NOT_FOUND);
    assert_eq!(lines(), with_extra);
    live.admin(
        "DELETE FROM dbo.tmpTrn WHERE TrnSeq = @s",
        &[Param::new("s", SEQ + 6)],
    );

    // A void row against A (POS WIN's refund line): A is no longer discountable and the void row itself is voided.
    live.admin(
        "INSERT dbo.tmpTrn (TrnSeq, CheckNo, TrnCode, TrnSub, ItemCode, BaseSub, BaseTTL, TrnBase, TrnQty, RVC, ClassCode, RefundRef, Refund) \
         VALUES (@s, @c, 100, 0, 'CF01', 0, 0, 0, 0, 25, 1, @a, 1)",
        &[Param::new("s", SEQ + 4), Param::new("c", check), Param::new("a", A)],
    );
    let before_void = lines();
    let refused_now = |c: SyncCommand, why: &str| {
        live.refused(&c, why);
        assert_eq!(lines(), before_void, "{why}: nothing written");
    };
    refused_now(
        apply_cmd(&live, check, |p| p.target_trn_seq = Some(SEQ + 4)),
        reason::LINE_VOIDED,
    );
    refused_now(
        apply_cmd(&live, check, |p| p.target_trn_seq = Some(A)),
        reason::DISCOUNT_NOT_ALLOWED,
    );

    // A tender on the check: POS WIN refuses a discount and its removal ('Payment exists' / 'Please void Payments first!').
    let held = applied(&live, &apply_cmd(&live, check, |_| {}));
    live.admin(
        "INSERT dbo.tmpTrn (TrnSeq, CheckNo, TrnCode, TrnSub, ItemCode, BaseSub, BaseTTL, TrnBase, TrnQty, RVC) \
         VALUES (@s, @c, 200, 0, 'CASH', 0, -1000, -1000, 1, 25)",
        &[Param::new("s", SEQ + 5), Param::new("c", check)],
    );
    let before_pay = lines();
    for c in [
        apply_cmd(&live, check, |_| {}),
        remove_cmd(&live, check, held.trn_seq),
    ] {
        live.refused(&c, reason::BILL_HAS_PAYMENT);
        assert_eq!(lines(), before_pay);
    }
}

/// RT-3091: `frmCheck` reads a check with no meal period as period 1 (`If MyPeriod = 0 Then MyPeriod = 1`), so the
/// `DiscountDtl` rows of period 1 apply to it.
#[test]
fn a_check_without_a_meal_period_reads_the_period_1_rows_like_pos_win() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);
    live.admin("UPDATE dbo.DiscountDtl SET MealPeriod = 1", &[]);
    live.admin(
        "UPDATE dbo.tmpInvoice SET MealPeriod = 0 WHERE CheckNo = @c",
        &[Param::new("c", check)],
    );
    let bill = applied(
        &live,
        &apply_cmd(&live, check, |p| p.percent = Some(Decimal::from(10))),
    );
    assert_eq!(bill.check_total, dec("187110"));
}

/// RT-3091: a code whose outlet rows carry rate 0 takes its value from the clerk (POS WIN's discount panel asks for it):
/// without one nothing is discounted, with a typed percent the rows only pick the classes.
#[test]
fn a_code_with_rate_0_rows_applies_only_with_a_typed_value() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);
    live.admin(
        "UPDATE dbo.DiscountDtl SET DisCount = '0' WHERE DscCode = 'D10'",
        &[],
    );
    live.refused(
        &apply_cmd(&live, check, |_| {}),
        reason::DISCOUNT_NOT_ALLOWED,
    );
    let bill = applied(
        &live,
        &apply_cmd(&live, check, |p| p.percent = Some(Decimal::from(10))),
    );
    assert_eq!(bill.check_total, dec("187110"));
}

/// RT-3091 (owner 2026-12-15): a code with no `DiscountDtl` row for the outlet applies to every class and meal period:
/// a percent code takes its own rate from `DscAmount`, an amount code spreads its amount, and a code restricted to other
/// classes (NOCLS) is still refused.
#[test]
fn a_code_without_discount_dtl_rows_applies_to_every_class() {
    let Some(live) = Live::start() else { return };
    let check = check(&live);
    let bill = applied(
        &live,
        &apply_cmd(&live, check, |p| p.dsc_code = "FREE10".into()),
    );
    assert_eq!(bill.check_total, dec("187110"));
    // A fresh check (the first one's lines are discounted) on a meal period the code has no row for.
    let check = self::check(&live);
    live.admin(
        "UPDATE dbo.tmpInvoice SET MealPeriod = 7 WHERE CheckNo = @c",
        &[Param::new("c", check)],
    );
    let bill = applied(
        &live,
        &apply_cmd(&live, check, |p| p.dsc_code = "FREEAMT".into()),
    );
    assert_eq!(bill.amount, dec("-20000"));
}
