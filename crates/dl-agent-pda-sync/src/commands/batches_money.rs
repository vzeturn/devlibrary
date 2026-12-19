//! The legacy SMILE_POS batches of the money verbs (`Commands/OrderCommandSql.BatchesMoney.cs`,
//! ADR 0174 and ADR 0179), ported verbatim from the C# source (each `@"..."` literal with `""`
//! read as `"`); POS WIN parity is the contract, and the tests in `commands::tests::money` hold
//! the guards of every constant. The close's PostToSmile folio post is the shared block
//! [`super::batches_folio`] (RT-1766: the reopen posts the same block negated).

use super::batches_folio::post_to_smile;

/// C# `OrderCommandSql.TenderAdd`, verbatim.
pub const TENDER_ADD: &str = r#"SET NOCOUNT ON;

DECLARE @AP_Status INT;
SELECT @AP_Status = Status FROM dbo.tmpInvoice WITH (UPDLOCK, HOLDLOCK) WHERE CheckNo = @CheckNo AND RVC = @RVCNo;
IF @AP_Status IS NULL BEGIN SELECT 1 AS IsOut, 'check_not_found' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
IF @AP_Status <> 1 BEGIN SELECT 1 AS IsOut, 'bill_not_open' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

-- Guard 3 (tender lock) is NOT applied to CASH / C.CARD: SMILE allows split tenders for these two types only.
IF UPPER(@PaymentType) NOT IN ('CASH', 'C.CARD') AND EXISTS (
    SELECT 1 FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND RVC = @RVCNo AND TrnCode >= 200 AND TrnCode <> 810
)
BEGIN SELECT 1 AS IsOut, 'tender_locked' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

-- Guard 1 (Bill Number), before any write.
DECLARE @BillNoAlways BIT, @BillNoCash BIT, @BillNoLength INT;
SELECT @BillNoAlways = CASE WHEN ParaStr = '1' THEN 1 ELSE 0 END FROM dbo.GlobPara WHERE ParaName = 'BillNoAlways';
SELECT @BillNoCash   = CASE WHEN ParaStr = '1' THEN 1 ELSE 0 END FROM dbo.GlobPara WHERE ParaName = 'BillNoCash';
SELECT @BillNoLength = CASE WHEN ParaStr = '' THEN 0 WHEN ParaStr NOT LIKE '%[^0-9]%' AND LEN(ParaStr) <= 9 THEN CAST(ParaStr AS INT) END FROM dbo.GlobPara WHERE ParaName = 'BillNoLength';

DECLARE @RequireBillNo BIT = CASE
    WHEN ISNULL(@BillNoAlways, 0) = 1 THEN 1
    WHEN ISNULL(@BillNoCash, 0) = 1 AND UPPER(@PaymentType) IN ('CASH', 'C.CARD') THEN 1
    ELSE 0 END;

IF @RequireBillNo = 1
BEGIN
    IF ISNULL(@BillNo, '') = ''
    BEGIN SELECT 1 AS IsOut, 'bill_number_invalid' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

    IF ISNULL(@BillNoLength, 0) > 0
    BEGIN
        IF LEN(@BillNo) <> @BillNoLength
        BEGIN SELECT 1 AS IsOut, 'bill_number_invalid' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

        IF EXISTS (SELECT 1 FROM dbo.TaxTable WHERE BillNo = @BillNo)
        BEGIN SELECT 1 AS IsOut, 'bill_number_in_use' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
    END;
END;

-- TrnCode from dbo.PaymentMode, no fallback (SMILE: 'Please setup Payment Trn Code!'); joined on PType.
DECLARE @TrnCode DECIMAL(18,0);
DECLARE @TrnSub  DECIMAL(18,0) = 0;
DECLARE @AP_PmtCode INT, @AP_PmtCrCode INT = 1, @AP_PMode VARCHAR(30), @AP_PType VARCHAR(20);
SELECT TOP 1
    @TrnCode      = COALESCE(NULLIF(pm.TrnCode, 0), NULLIF(pm.ZeroPayment, 0)),
    @TrnSub       = ISNULL(pm.TrnSub, 0),
    @AP_PMode     = LTRIM(RTRIM(pm.PMode)),
    @AP_PType     = NULLIF(LTRIM(RTRIM(CONVERT(VARCHAR(20), pm.TrnCode))), '')
FROM dbo.PaymentMode pm
WHERE LTRIM(RTRIM(pm.PType)) = LTRIM(RTRIM(@PaymentType));
-- RT-1297: the cloud sends the code of its payment-mode config (@CfgTrnCode): POS Win sites may keep PaymentMode.TrnCode = 0
-- (POS Win posts 200/400/900 itself). It wins when it is a settlement code of this store, else the tender is refused.
IF @CfgTrnCode IS NOT NULL
BEGIN
    IF NOT EXISTS (SELECT 1 FROM dbo.TransactionCode WHERE TrnCode = @CfgTrnCode AND TrnType >= 100)
    BEGIN SELECT 1 AS IsOut, 'tender_not_configured' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
    SET @TrnCode = @CfgTrnCode;
    SET @TrnSub  = ISNULL(@CfgTrnSub, 0);
END;
SET @AP_PmtCode = @TrnCode;

IF @TrnCode IS NULL
BEGIN SELECT 1 AS IsOut, 'tender_not_configured' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

IF @TrnCode = 400 AND @CardType IS NULL
BEGIN SELECT 1 AS IsOut, 'invalid_card_type' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

DECLARE @AP_IYear INT, @AP_IMonth INT, @AP_IDay INT;
SELECT @AP_IYear = IYear, @AP_IMonth = IMonth, @AP_IDay = IDay FROM dbo.tmpInvoice WHERE CheckNo = @CheckNo AND RVC = @RVCNo;

DECLARE @AP_BaseDecDiv NUMERIC(18,2);
SELECT @AP_BaseDecDiv = DecDiv FROM dbo.CurrencyDef WHERE CrCode = 1;
IF ISNULL(@AP_BaseDecDiv, 0) = 0 SET @AP_BaseDecDiv = 1;

DECLARE @AP_Amount NUMERIC(16,0) = -ROUND(@Amount * @AP_BaseDecDiv, 0);

-- POS WIN cash (frmPayCash 101427 Add_Trn(200, 0, ..., "Cash Payment", ...) + Add_Pmt 101026-101071): TrnSub 0, ItemCode '0',
-- TrnQty 0, TrnOrg 0, OrgCrCode 0, TrnPref = -pref * gPrefDecDiv, tmpPayment PmtDesc = gBaseCur (CurrencyDef CrCode 1),
-- AmountPref = pref. Pref (102703-102719): CurrencyDef CrPref = 1, ExRate 0 = 1, DivideBase = divide; no row = base.
DECLARE @AP_IsCash BIT = CASE WHEN @TrnCode = 200 THEN 1 ELSE 0 END;
DECLARE @AP_BaseCur VARCHAR(30) = (SELECT TOP 1 RTRIM(CrSymbol) FROM dbo.CurrencyDef WHERE CrCode = 1);
DECLARE @AP_PrefRate FLOAT, @AP_PrefDecNo INT, @AP_PrefDecDiv NUMERIC(18,2), @AP_PrefDiv BIT;
SELECT TOP 1 @AP_PrefRate = NULLIF(CAST(ExRate AS FLOAT), 0), @AP_PrefDecNo = DecNo, @AP_PrefDecDiv = NULLIF(DecDiv, 0),
       @AP_PrefDiv = CASE WHEN ISNULL(CAST(DivideBase AS INT), 0) <> 0 THEN 1 ELSE 0 END
FROM dbo.CurrencyDef WHERE CrPref = 1;
DECLARE @AP_Pref NUMERIC(18,4) = ROUND(CASE WHEN @AP_PrefDiv = 1 THEN @Amount / ISNULL(@AP_PrefRate, 1)
                                            ELSE @Amount * ISNULL(@AP_PrefRate, 1) END, ISNULL(@AP_PrefDecNo, 4));

DECLARE @AP_NewSeq TABLE (v BIGINT);
DECLARE @AP_ParaStr BIGINT;
INSERT INTO @AP_NewSeq (v) EXEC dbo.GetRVCSeqNumber 'LastTrn', @RVCNo, @Cashier, '';
SELECT @AP_ParaStr = v FROM @AP_NewSeq;

DECLARE @AP_TrnSeq NUMERIC(11,0) = CAST(@RVCNo AS BIGINT) * 100000000 + @AP_ParaStr;

DECLARE @AP_ItemCode VARCHAR(12) = CASE
    WHEN @AP_IsCash = 1 THEN '0'
    WHEN @TrnCode = 400 THEN CAST(@CardType AS VARCHAR(12))
    WHEN UPPER(@PaymentType) IN ('FOC', 'PAYMENT') THEN '0'
    ELSE LEFT(@PaymentType, 12) END;

-- POS WIN card (101518-101547) and PAYMENT (101614-101636) lines: the description is the payment info, no quantity, no
-- currency, TrnPref like cash and Rsv1 empty (Rsv1 links child lines to their parent). Other tenders are unchanged.
DECLARE @AP_IsInfo BIT = CASE WHEN @TrnCode = 400 OR UPPER(@PaymentType) = 'PAYMENT' THEN 1 ELSE 0 END;
DECLARE @AP_Desc VARCHAR(255) = CASE WHEN @AP_IsCash = 1 THEN 'Cash Payment'
    WHEN @AP_IsInfo = 1 THEN LEFT(ISNULL(dbo.Unicode2TCVN(@Reference), ''), 50) ELSE LEFT(RTRIM(@PaymentType), 255) END;

INSERT INTO dbo.tmpTrn
    (NYear, NMonth, NDay, TrnSeq, CheckNo, TrnTime, Cashier, TrnCode, TrnSub,
     ItemCode, TrnDesc, ItemPrice, BaseSub, BaseTax, BaseTTL, TrnOrg, TrnBase, TrnPref,
     TrnQty, RVC, OrgCrCode, NewTrn, Refund, Status, OrderNo, OrgCheck, Rsv1,
     TaxNo, SrcNo, STaxNo, BaseSrc, BaseSTax, ClassCode, GroupCode, OrgPrice, AuthorCashier,
     StsCode1, StsCode2, StsCode3, StsCode4, Rsv2, Rsv3, Rsv4)
VALUES
    (@AP_IYear, @AP_IMonth, @AP_IDay, @AP_TrnSeq, @CheckNo, GETDATE(), @Cashier, @TrnCode,
     CASE WHEN @AP_IsCash = 1 THEN 0 ELSE @TrnSub END,
     @AP_ItemCode, @AP_Desc, 0, 0, 0, @AP_Amount, CASE WHEN @AP_IsCash = 1 THEN 0 ELSE @AP_Amount END, @AP_Amount,
     CASE WHEN @AP_IsCash = 1 OR @AP_IsInfo = 1 THEN -ROUND(@AP_Pref * ISNULL(@AP_PrefDecDiv, 1), 0) ELSE 0 END,
     CASE WHEN @AP_IsCash = 1 OR @AP_IsInfo = 1 THEN 0 ELSE 1 END, @RVCNo,
     CASE WHEN @AP_IsCash = 1 OR @AP_IsInfo = 1 THEN 0 ELSE 1 END, 1, 0, 1, 0, @CheckNo,
     CASE WHEN @AP_IsCash = 1 OR @AP_IsInfo = 1 THEN '' ELSE LEFT(ISNULL(dbo.Unicode2TCVN(@Reference), ''), 50) END,
     0, 0, 0, 0, 0, 0, 0, 0, '', '', '', '', '', '', '', '');

-- Only cash writes a payment row: frmPayCash calls Add_Pmt (101434-101447) in the cash branch alone;
-- the card (101518-101547) and other tenders (101598-101636) are a tmpTrn line only.
IF @AP_IsCash = 1
BEGIN
DECLARE @AP_NewPay TABLE (v BIGINT);
DECLARE @AP_PaymentNo BIGINT;
INSERT INTO @AP_NewPay(v) EXEC dbo.GetRVCSeqNumber 'LastPayment', @RVCNo, @Cashier, '';
-- mdlMain.GetTrnSeq 161585: the payment number is gRVCNo * 100000000 + SeqNum, as the line's TrnSeq.
SELECT @AP_PaymentNo = CAST(@RVCNo AS BIGINT) * 100000000 + v FROM @AP_NewPay;

INSERT INTO dbo.tmpPayment
    (PaymentNo, TrnNo, CheckNo, PayTime, Cashier, PmtCode, PmtApp, CrCode,
     PmtDesc, PmtRef, AmountORG, AmountBase, AmountPref, RVC, Status, PYear, PMonth, PDay)
VALUES
    (@AP_PaymentNo, @AP_TrnSeq, @CheckNo, GETDATE(), @Cashier, @AP_PmtCode, 1, @AP_PmtCrCode,
     CASE WHEN @AP_IsCash = 1 AND @AP_BaseCur IS NOT NULL THEN LEFT(@AP_BaseCur, 30) ELSE LEFT(RTRIM(@PaymentType), 30) END,
     LEFT(ISNULL(@Reference, N''), 30),
     ROUND(@Tendered * @AP_BaseDecDiv, 0), ROUND(@Tendered * @AP_BaseDecDiv, 0),
     CASE WHEN @AP_IsCash = 1 THEN @AP_Pref ELSE 0 END,
     @RVCNo, 1, @AP_IYear, @AP_IMonth, @AP_IDay);
END;

-- POS WIN header: cash sets PaymentMode only (101449); a card PaymentType is the card type (101542-101545), a
-- PAYMENT tender's is its button text (101634-101635).
UPDATE dbo.tmpInvoice
   SET PaymentMode = ISNULL(@AP_PMode, @PaymentType),
       PaymentType = CASE WHEN @AP_IsCash = 1 THEN PaymentType
                          WHEN @TrnCode = 400 THEN @AP_ItemCode
                          WHEN UPPER(@PaymentType) = 'PAYMENT' THEN UPPER(ISNULL(@AP_PMode, @PaymentType))
                          WHEN ISNULL(@AP_PType, '') <> '' THEN @AP_PType ELSE PaymentType END,
       PaymentInfo = CASE WHEN @AP_IsCash = 1 THEN PaymentInfo ELSE LEFT(ISNULL(@Reference, N''), 50) END
 WHERE CheckNo = @CheckNo AND RVC = @RVCNo;

IF @RequireBillNo = 1 AND ISNULL(@BillNo, '') <> ''
BEGIN
    IF EXISTS (SELECT 1 FROM dbo.tmpTaxTable WHERE TCheckNo = @CheckNo)
        UPDATE dbo.tmpTaxTable SET BillNo = @BillNo WHERE TCheckNo = @CheckNo;
    ELSE
        INSERT INTO dbo.tmpTaxTable (TCheckNo, BillNo) VALUES (@CheckNo, @BillNo);
END;

-- POS WIN (Glob_Add_Trn) re-totals with UpdateSUMTmpInvoice while TaxByIClass is off: UpdateTmpInvoice re-prices the
-- lines and takes a LastTrn number. A store that has not granted the procedure yet keeps UpdateTmpInvoice.
IF ISNULL((SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = 'TaxByIClass'), '0') IN ('', '0')
   AND HAS_PERMS_BY_NAME(N'dbo.UpdateSUMTmpInvoice', N'OBJECT', N'EXECUTE') = 1
    EXEC dbo.UpdateSUMTmpInvoice @CheckNo;
ELSE
    EXEC dbo.UpdateTmpInvoice @CheckNo;

SELECT 0 AS IsOut, 'ok' AS Reason, CAST(@AP_TrnSeq AS BIGINT) AS TrnSeq;"#;

/// C# `OrderCommandSql.TenderRemove`, verbatim.
pub const TENDER_REMOVE: &str = r#"SET NOCOUNT ON;

DECLARE @RP_Status INT;
SELECT @RP_Status = Status FROM dbo.tmpInvoice WITH (UPDLOCK, HOLDLOCK) WHERE CheckNo = @CheckNo AND RVC = @RVCNo;
IF @RP_Status IS NULL BEGIN SELECT 1 AS IsOut, 'check_not_found' AS Reason; RETURN; END;
IF @RP_Status <> 1 BEGIN SELECT 1 AS IsOut, 'bill_not_open' AS Reason; RETURN; END;

IF NOT EXISTS (
    SELECT 1 FROM dbo.tmpTrn t
    WHERE t.TrnSeq = @TrnSeq AND t.CheckNo = @CheckNo AND t.RVC = @RVCNo
      AND (t.TrnCode IN (SELECT COALESCE(NULLIF(pm.TrnCode, 0), NULLIF(pm.ZeroPayment, 0)) FROM dbo.PaymentMode pm)
           OR t.TrnCode IN (SELECT tc.TrnCode FROM dbo.TransactionCode tc WHERE tc.TrnType >= 100 AND tc.TrnCode NOT IN (800, 810)))
)
BEGIN SELECT 1 AS IsOut, 'tender_not_found' AS Reason; RETURN; END;

-- The audit row of frmCheck.cmdVoid_Click (frmCheck.cs:6240-6242): the voided payment line.
-- // lint:allow-tracked-write: INSERT INTO TrnActivities -- the POS transaction audit log.
INSERT INTO dbo.TrnActivities (tTime, RVC, Cashier, CheckNo, ToCheckNo, TrnNo, ActCode, ActName, TrnAmount)
SELECT GETDATE(), @RVCNo, @Cashier, CheckNo, CheckNo, TrnSeq, 9, 'VOID', BaseTTL
  FROM dbo.tmpTrn WHERE TrnSeq = @TrnSeq AND CheckNo = @CheckNo AND RVC = @RVCNo;

DELETE FROM dbo.tmpPayment WHERE TrnNo = @TrnSeq AND CheckNo = @CheckNo AND RVC = @RVCNo;
DELETE FROM dbo.tmpTrn WHERE TrnSeq = @TrnSeq AND CheckNo = @CheckNo AND RVC = @RVCNo;

-- ADR 0179: the room-charge line goes, the room, folio and payment mode it set on the header go with it (no FO reversal: the post is at close).
IF NOT EXISTS (SELECT 1 FROM dbo.tmpTrn tn JOIN dbo.TransactionCode tc ON tn.TrnCode = tc.TrnCode AND tn.TrnSub = tc.TrnSubCode
               WHERE tc.TrnType = 106 AND tn.CheckNo = @CheckNo AND tn.RVC = @RVCNo)
   AND EXISTS (SELECT 1 FROM dbo.tmpInvoice WHERE CheckNo = @CheckNo AND RVC = @RVCNo AND ISNULL(FolioNum, 0) <> 0)
    UPDATE dbo.tmpInvoice SET RoomCode = N'', FolioNum = 0, PaymentMode = NULL, PaymentType = NULL, PaymentInfo = NULL WHERE CheckNo = @CheckNo AND RVC = @RVCNo;

-- POS WIN (frmCheck.cmdVoid_Click, frmCheck.cs:6287-6288) re-totals with UpdateSUMTmpInvoice while TaxByIClass is
-- off: UpdateTmpInvoice re-prices and takes a LastTrn number. A store that has not granted it keeps the old proc.
IF ISNULL((SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = 'TaxByIClass'), '0') IN ('', '0')
   AND HAS_PERMS_BY_NAME(N'dbo.UpdateSUMTmpInvoice', N'OBJECT', N'EXECUTE') = 1
    EXEC dbo.UpdateSUMTmpInvoice @CheckNo;
ELSE
    EXEC dbo.UpdateTmpInvoice @CheckNo;

SELECT 0 AS IsOut, 'ok' AS Reason;"#;

/// C# `OrderCommandSql.CheckClose`, verbatim.
pub const CHECK_CLOSE: &str = concat!(
    r#"SET NOCOUNT ON;

IF NOT EXISTS (SELECT 1 FROM dbo.tmpInvoice WITH (UPDLOCK, HOLDLOCK) WHERE CheckNo = @CheckNo AND RVC = @RVCNo)
BEGIN
    IF EXISTS (SELECT 1 FROM dbo.Invoice WHERE CheckNo = @CheckNo AND RVC = @RVCNo)
        SELECT TOP 1 2 AS IsOut, 'already_closed' AS Reason,
               CAST(ISNULL((SELECT TOP 1 Sub2 FROM dbo.TaxTable WHERE TCheckNo = @CheckNo), 0) AS BIGINT) AS CloseNo,
               CAST(ISNULL(SubTotal, 0) AS DECIMAL(18,2)) AS SubTotal, CAST(ISNULL(TotalPaid, 0) AS DECIMAL(18,2)) AS TotalPaid
        FROM dbo.Invoice WHERE CheckNo = @CheckNo AND RVC = @RVCNo;
    ELSE
        SELECT 1 AS IsOut, 'check_not_found' AS Reason, CAST(0 AS BIGINT) AS CloseNo, CAST(0 AS DECIMAL(18,2)) AS SubTotal,
               CAST(0 AS DECIMAL(18,2)) AS TotalPaid;
    RETURN;
END;

IF EXISTS (SELECT 1 FROM dbo.tmpInvoice WHERE CheckNo = @CheckNo AND RVC = @RVCNo AND Status <> 1)
BEGIN
    SELECT 1 AS IsOut, 'bill_not_open' AS Reason, CAST(0 AS BIGINT) AS CloseNo, CAST(0 AS DECIMAL(18,2)) AS SubTotal,
           CAST(0 AS DECIMAL(18,2)) AS TotalPaid;
    RETURN;
END;

-- POS WIN does not re-price at close (mdlMain.CloseCheck 163426-163654): with TaxByIClass off only the header sums are
-- refreshed (UpdateSUMTmpInvoice), so the close takes no LastTrn number and leaves the lines as the tenders wrote them.
IF ISNULL((SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = 'TaxByIClass'), '0') IN ('', '0')
   AND HAS_PERMS_BY_NAME(N'dbo.UpdateSUMTmpInvoice', N'OBJECT', N'EXECUTE') = 1
    EXEC dbo.UpdateSUMTmpInvoice @CheckNo;
ELSE
    EXEC dbo.UpdateTmpInvoice @CheckNo;

DECLARE @Close_Now DATETIME = GETDATE();

-- The tax row and the Close activity carry the outlet's business date (Para), not the wall clock (as check_open).
DECLARE @Close_Year INT, @Close_Month INT, @Close_Day INT;
SELECT @Close_Year  = MAX(CASE WHEN ParaName = 'CurYear'  THEN CASE WHEN v.s = '' THEN 0 WHEN v.s NOT LIKE '%[^0-9]%' AND LEN(v.s) <= 9 THEN CAST(v.s AS INT) END END),
       @Close_Month = MAX(CASE WHEN ParaName = 'CurMonth' THEN CASE WHEN v.s = '' THEN 0 WHEN v.s NOT LIKE '%[^0-9]%' AND LEN(v.s) <= 9 THEN CAST(v.s AS INT) END END),
       @Close_Day   = MAX(CASE WHEN ParaName = 'CurDay'   THEN CASE WHEN v.s = '' THEN 0 WHEN v.s NOT LIKE '%[^0-9]%' AND LEN(v.s) <= 9 THEN CAST(v.s AS INT) END END)
FROM dbo.Para CROSS APPLY (SELECT LTRIM(RTRIM(ParaStr)) AS s) v
WHERE RVC = @RVCNo AND ParaName IN ('CurYear', 'CurMonth', 'CurDay');

SET @Close_Year  = ISNULL(@Close_Year,  DATEPART(YEAR,  @Close_Now));
SET @Close_Month = ISNULL(@Close_Month, DATEPART(MONTH, @Close_Now));
SET @Close_Day   = ISNULL(@Close_Day,   DATEPART(DAY,   @Close_Now));

-- Guard 2 (SMILE parity): a bill closes iff SUM(BaseTTL) = 0 exactly (items positive, tenders and 810 rounding negative).
DECLARE @Close_Balance NUMERIC(18,2) = (SELECT ISNULL(SUM(BaseTTL), 0) FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND RVC = @RVCNo);
IF @Close_Balance <> 0
BEGIN
    SELECT 1 AS IsOut, CASE WHEN @Close_Balance > 0 THEN 'not_balanced_underpaid' ELSE 'not_balanced_overpaid' END AS Reason,
           CAST(0 AS BIGINT) AS CloseNo, CAST(0 AS DECIMAL(18,2)) AS SubTotal, CAST(0 AS DECIMAL(18,2)) AS TotalPaid;
    RETURN;
END;

-- PostToSmile (ADR 0179, RT-1297): POS WIN's mdlMain.PostToSmile (mdlMain.cs:1252-1633), run in the close transaction before the bill
-- moves to the permanent tables, as POS WIN does (BeginTransaction, PostToSmile, ProcessMbrPoint, CloseCheck, Commit). Gate, as POS WIN:
-- dbo.Para InterfaceType = 1 and InterfaceDB set for the RVC, and the check's payment mode has PaymentMode.Interface = 1; a check
-- with a room-charge line (TrnType 106) whose gate is off is refused, never closed without its post. Folio, in POS WIN's order: the
-- TrnType 106 line (ItemCode = folio, StsCode2 = balance code; the line itself is not posted), the first TrnLinkByRVC.LinkFolio,
-- the city-ledger folio (GlobPara CityLedgerFolio), PaymentMode.IntFolio. Posted: the TrnLinkByRVC lines (TrnType 110, 190, 104, 107
-- and TrnCode 800, 810, 710), credit-card lines, the tender currencies, the revenue by RVCLinkCode and the discounts by DiscountDtl;
-- the lines must sum to zero (POS WIN: 'Unbalance Interface!'). Every post goes through the vendor procedure
-- PostInterfaceTransactionToFolio of the Front Office database named by Para InterfaceDB (checked against ^[A-Za-z0-9_]+$,
-- HAS_DBACCESS = 1 and bracketed: the only text interpolated), with named parameters. A failed post rolls back to a savepoint and
-- answers folio_post_required (a status row, the close then writes nothing); a missing grant is re-raised so the agent answers
-- sql_grants_missing. Not carried over from the PDA-original procedure: the PostToSmileEnabled switch and the GuestID argument.
-- Before the first post the folio is guarded as the PMS MM_PosFolioPostGuard (POS-TND-06, RT-1558 S028): not FolioStatus 2 or 6
-- (2 for the room-charge line's folio) answers folio_closed, NoPostFlag answers room_no_post, and posts that lift the folio's
-- active ('A') balance above a positive CreditLimit answer room_charge_over_credit_limit (POS WIN: 'Bill is over Credit Limit!').
DECLARE @PS_Fail BIT = 0, @PS_Why VARCHAR(40) = 'folio_post_required', @PS_Sign INT = 1;
"#,
    post_to_smile!(),
    r#"
IF @PS_Fail = 1
BEGIN
    SELECT 1 AS IsOut, @PS_Why AS Reason, CAST(0 AS BIGINT) AS CloseNo, CAST(0 AS DECIMAL(18,2)) AS SubTotal,
           CAST(0 AS DECIMAL(18,2)) AS TotalPaid;
    RETURN;
END;

INSERT INTO dbo.Trn
    (NYear, NMonth, NDay, TrnSeq, CheckNo, TrnTime, Cashier, TrnCode, TrnSub, ItemCode,
     TrnDesc, ItemPrice, BaseSub, BaseTax, BaseTTL, TaxNo, TrnOrg, TrnBase, TrnPref, TrnQty,
     RVC, OrgCrCode, NewTrn, Refund, Status, ClassCode, GroupCode, StsCode1, StsCode2,
     StsCode3, StsCode4, BaseSrc, SrcNo, MealPeriod, ShiftPeriod, BaseSTax, STaxNo, OrderNo,
     OrgCheck, SubR, SrcR, STaxR, TaxR, TotalR, OrgPrice, Rsv1, Rsv2, Rsv3, Rsv4, AuthorCashier)
SELECT
     NYear, NMonth, NDay, TrnSeq, CheckNo, TrnTime, Cashier, TrnCode, TrnSub, ItemCode,
     TrnDesc, ItemPrice, BaseSub, BaseTax, BaseTTL, TaxNo, TrnOrg, TrnBase, TrnPref, TrnQty,
     RVC, OrgCrCode, NewTrn, Refund, Status, ClassCode, GroupCode, StsCode1, StsCode2,
     StsCode3, StsCode4, BaseSrc, SrcNo, MealPeriod, ShiftPeriod, BaseSTax, STaxNo, OrderNo,
     OrgCheck, SubR, SrcR, STaxR, TaxR, TotalR, OrgPrice, Rsv1, Rsv2, Rsv3, Rsv4, AuthorCashier
FROM dbo.tmpTrn
WHERE CheckNo = @CheckNo AND RVC = @RVCNo;

INSERT INTO dbo.Invoice
    (CheckNo, IYear, IMonth, IDay, OpenTime, OpenBy, CloseTime, CloseBy, SubTotal, Discount,
     SurCharge, BeforeTax, TaxTotal, TotalBase, TotalPref, TotalPaid, ClientCode, InvStatus,
     RVC, Status, WSID, TableNo, SubTableNo, NGuest, NChild, ExRate, RoomCode, FolioNum,
     PaymentMode, PaymentType, MemberID, MemberSubID, OrderTime, STaxTotal,
     ISubR, ISrcR, ISTaxR, ITaxR, ITotalR,
     PONumber, InvType, MealPeriod, ShiftPeriod, CardNumber, StsCode1, StsCode2, StsCode3, StsCode4,
     StsCode5, StsCode6, StsCode7, StsCode8, LastChgCashier, PaymentInfo)
SELECT
     CheckNo, IYear, IMonth, IDay, OpenTime, OpenBy, @Close_Now, @CloseBy, SubTotal, Discount,
     SurCharge, BeforeTax, TaxTotal, TotalBase, TotalPref, TotalPaid, ClientCode, 0,
     RVC, 1, WSID, TableNo, SubTableNo, NGuest, NChild, ExRate, RoomCode, FolioNum,
     PaymentMode, PaymentType, MemberID, MemberSubID, OrderTime, STaxTotal,
     ISubR, ISrcR, ISTaxR, ITaxR, ITotalR,
     PONumber, InvType, MealPeriod, ShiftPeriod, CardNumber, StsCode1, StsCode2, StsCode3, StsCode4,
     StsCode5, StsCode6, StsCode7, StsCode8, LastChgCashier, PaymentInfo
FROM dbo.tmpInvoice
WHERE CheckNo = @CheckNo AND RVC = @RVCNo;

DECLARE @Close_CloseNo BIGINT = 0;
IF OBJECT_ID('dbo.tmpTaxTable') IS NOT NULL
BEGIN
    DECLARE @Close_ExistingSub2 NUMERIC(18,0);
    DECLARE @Close_HasTaxRow BIT = 0;

    SELECT @Close_ExistingSub2 = Sub2, @Close_HasTaxRow = 1 FROM dbo.tmpTaxTable WHERE TCheckNo = @CheckNo;
    SET @Close_CloseNo = ISNULL(@Close_ExistingSub2, 0);

    IF @Close_HasTaxRow = 0 OR ISNULL(@Close_ExistingSub2, 0) = 0
    BEGIN
        DECLARE @Close_CloseSeq TABLE (v BIGINT);
        INSERT INTO @Close_CloseSeq (v) EXEC dbo.GetRVCSeqNumber 'CloseNumber', @RVCNo, @CloseBy, '';

        SET @Close_CloseNo = CAST(@RVCNo AS BIGINT) * CAST(100000000 AS BIGINT) + (SELECT TOP 1 v FROM @Close_CloseSeq);

        IF @Close_HasTaxRow = 0
            INSERT INTO dbo.tmpTaxTable (RVC, TCheckNo, Sub2) VALUES (@RVCNo, @CheckNo, @Close_CloseNo);
        ELSE
            UPDATE dbo.tmpTaxTable SET Sub2 = @Close_CloseNo WHERE TCheckNo = @CheckNo;
    END;
END;

IF OBJECT_ID('dbo.tmpPayment') IS NOT NULL AND OBJECT_ID('dbo.Payment') IS NOT NULL
    INSERT INTO dbo.Payment  SELECT * FROM dbo.tmpPayment WHERE CheckNo  = @CheckNo AND RVC = @RVCNo;

IF OBJECT_ID('dbo.tmpARInv') IS NOT NULL AND OBJECT_ID('dbo.ARInv') IS NOT NULL
    INSERT INTO dbo.ARInv    SELECT * FROM dbo.tmpARInv   WHERE CheckNo  = @CheckNo;

IF OBJECT_ID('dbo.tmpCCInv') IS NOT NULL AND OBJECT_ID('dbo.CCInv') IS NOT NULL
    INSERT INTO dbo.CCInv    SELECT * FROM dbo.tmpCCInv   WHERE CheckNo  = @CheckNo;

IF OBJECT_ID('dbo.tmpTaxTable') IS NOT NULL
    UPDATE dbo.tmpTaxTable SET TYear = @Close_Year, TMonth = @Close_Month, TDay = @Close_Day WHERE TCheckNo = @CheckNo;

IF OBJECT_ID('dbo.tmpTaxTable') IS NOT NULL AND OBJECT_ID('dbo.TaxTable') IS NOT NULL
    INSERT INTO dbo.TaxTable SELECT * FROM dbo.tmpTaxTable WHERE TCheckNo = @CheckNo;

-- ProcessMbrPoint (mdlMain.cs:2036-2130): loyalty points on close, gated by GlobPara.MemberControl.
IF OBJECT_ID('dbo.MemberPoint') IS NOT NULL
   AND ISNULL((SELECT ParaStr FROM dbo.GlobPara WHERE ParaName = 'MemberControl'), '0') = '1'
BEGIN
    DECLARE @MbrPt_MemberID VARCHAR(30) = (SELECT MemberID FROM dbo.tmpInvoice WHERE CheckNo = @CheckNo AND RVC = @RVCNo);

    IF @MbrPt_MemberID IS NOT NULL AND LTRIM(RTRIM(@MbrPt_MemberID)) <> ''
    BEGIN
        DECLARE @MbrPt_BaseDecDiv NUMERIC(18,2);
        SELECT @MbrPt_BaseDecDiv = DecDiv FROM dbo.CurrencyDef WHERE CrCode = 1;
        IF ISNULL(@MbrPt_BaseDecDiv, 0) = 0 SET @MbrPt_BaseDecDiv = 1;

        DECLARE @MbrPt_IncSrc BIT = CASE WHEN ISNULL(
            (SELECT ParaStr FROM dbo.GlobPara WHERE ParaName = 'MBRPointIncSrc'), '0') <> '0' THEN 1 ELSE 0 END;

        DECLARE @MbrPt_Amount NUMERIC(18,2) = (
            SELECT (ISNULL(I.SubTotal,0) + ISNULL(I.Discount,0)
                    + CASE WHEN @MbrPt_IncSrc = 1 THEN ISNULL(I.SurCharge,0) ELSE 0 END) / @MbrPt_BaseDecDiv
            FROM dbo.tmpInvoice I
            JOIN dbo.PaymentMode P ON I.PaymentMode = P.PMode
            WHERE I.CheckNo = @CheckNo AND I.RVC = @RVCNo AND P.MbrPoint = 1);

        IF ISNULL(@MbrPt_Amount, 0) <> 0
        BEGIN
            DECLARE @MbrPt_PolicyAmount NUMERIC(18,2), @MbrPt_PolicyPoint NUMERIC(18,2);
            SELECT @MbrPt_PolicyAmount = P.Amount, @MbrPt_PolicyPoint = P.Point
            FROM dbo.MemberList M
            JOIN dbo.MBRPointPolicy P ON M.MemberType = P.MType
            WHERE ISNULL(P.IsCancel,0) = 0
              AND GETDATE() BETWEEN P.ValidFrom AND P.ValidTo
              AND P.PType = 'POS' AND M.MemberSubID = 0 AND M.MemberID = @MbrPt_MemberID;

            IF ISNULL(@MbrPt_PolicyAmount, 0) <> 0 AND ISNULL(@MbrPt_PolicyPoint, 0) <> 0
                INSERT INTO dbo.MemberPoint (PType, PApp, RefNo, MemberID, Amount, Point, UserID, PTime, PDate, PDesc, IsQpoint)
                VALUES (0, 'POS', @CheckNo, @MbrPt_MemberID, @MbrPt_Amount,
                        ROUND(@MbrPt_Amount / @MbrPt_PolicyAmount * @MbrPt_PolicyPoint, 2),
                        @CloseBy, GETDATE(), GETDATE(), N'Close Bill', 0);
        END;
    END;
END;

DECLARE @Close_SubTotal DECIMAL(18,2), @Close_TotalPaid DECIMAL(18,2);
SELECT @Close_SubTotal = ISNULL(SubTotal, 0), @Close_TotalPaid = ISNULL(TotalPaid, 0) FROM dbo.tmpInvoice WHERE CheckNo = @CheckNo AND RVC = @RVCNo;

DELETE FROM dbo.tmpTrnInfo     WHERE CheckNo  = @CheckNo;
DELETE FROM dbo.tmpInvoiceInfo WHERE CheckNo  = @CheckNo;
DELETE FROM dbo.tmpTrn         WHERE CheckNo  = @CheckNo AND RVC = @RVCNo;
IF OBJECT_ID('dbo.tmpPayment')  IS NOT NULL DELETE FROM dbo.tmpPayment  WHERE CheckNo  = @CheckNo AND RVC = @RVCNo;
IF OBJECT_ID('dbo.tmpARInv')    IS NOT NULL DELETE FROM dbo.tmpARInv    WHERE CheckNo  = @CheckNo;
IF OBJECT_ID('dbo.tmpCCInv')    IS NOT NULL DELETE FROM dbo.tmpCCInv    WHERE CheckNo  = @CheckNo;
IF OBJECT_ID('dbo.tmpTaxTable') IS NOT NULL DELETE FROM dbo.tmpTaxTable WHERE TCheckNo = @CheckNo;
DELETE FROM dbo.tmpInvoice     WHERE CheckNo  = @CheckNo AND RVC = @RVCNo;

IF OBJECT_ID('dbo.CheckActivities') IS NOT NULL
    AND HAS_PERMS_BY_NAME('dbo.CheckActivities', 'OBJECT', 'INSERT') = 1
    INSERT INTO dbo.CheckActivities (AYear, AMonth, ADay, sTime, RVC, Cashier, CheckNo, Activity, ActCode)
    VALUES (@Close_Year, @Close_Month, @Close_Day, @Close_Now, @RVCNo, @CloseBy, @CheckNo, 'Close', 9);

UPDATE dbo.checkopenlog
    SET isOpen = 0, CloseTime = @Close_Now, LastAction = @Close_Now
    WHERE CheckNo = @CheckNo AND RVC = @RVCNo;

SELECT 0 AS IsOut, 'ok' AS Reason, @Close_CloseNo AS CloseNo, @Close_SubTotal AS SubTotal, @Close_TotalPaid AS TotalPaid;"#
);

/// C# `OrderCommandSql.RoomChargeAdd`, verbatim.
pub const ROOM_CHARGE_ADD: &str = r#"SET NOCOUNT ON;

DECLARE @RC_Status INT;
SELECT @RC_Status = Status FROM dbo.tmpInvoice WITH (UPDLOCK, HOLDLOCK) WHERE CheckNo = @CheckNo AND RVC = @RVCNo;
IF @RC_Status IS NULL BEGIN SELECT 1 AS IsOut, 'check_not_found' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
IF @RC_Status <> 1 BEGIN SELECT 1 AS IsOut, 'bill_not_open' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

-- Tender lock: a room charge is the only settlement of its check.
IF EXISTS (SELECT 1 FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND RVC = @RVCNo AND TrnCode >= 200 AND TrnCode <> 810)
   OR EXISTS (SELECT 1 FROM dbo.tmpTrn tn JOIN dbo.TransactionCode tc ON tn.TrnCode = tc.TrnCode AND tn.TrnSub = tc.TrnSubCode
              WHERE tc.TrnType = 106 AND tn.CheckNo = @CheckNo AND tn.RVC = @RVCNo)
BEGIN SELECT 1 AS IsOut, 'tender_locked' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

-- The room-charge TransactionCode (TrnType 106): the cloud's code when this store has it, else the store's own (900 first).
DECLARE @RC_TrnCode DECIMAL(18,0), @RC_TrnSub DECIMAL(18,0) = 0;
IF @CfgTrnCode IS NOT NULL
    SELECT TOP 1 @RC_TrnCode = TrnCode, @RC_TrnSub = TrnSubCode FROM dbo.TransactionCode
    WHERE TrnCode = @CfgTrnCode AND TrnSubCode = ISNULL(@CfgTrnSub, 0) AND TrnType = 106;
ELSE
    SELECT TOP 1 @RC_TrnCode = TrnCode, @RC_TrnSub = TrnSubCode FROM dbo.TransactionCode
    WHERE TrnType = 106 ORDER BY CASE WHEN TrnCode = 900 THEN 0 ELSE 1 END, TrnCode, TrnSubCode;
IF @RC_TrnCode IS NULL
BEGIN SELECT 1 AS IsOut, 'tender_not_configured' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

-- The ROOM CHARGE payment mode: it names the header's PaymentMode and must be an interface mode (Interface = 1).
DECLARE @RC_PMode VARCHAR(30), @RC_PType VARCHAR(20), @RC_Iface INT;
SELECT TOP 1 @RC_PMode = LTRIM(RTRIM(pm.PMode)), @RC_PType = NULLIF(LTRIM(RTRIM(CONVERT(VARCHAR(20), pm.TrnCode))), ''), @RC_Iface = ISNULL(pm.Interface, 0)
FROM dbo.PaymentMode pm
WHERE UPPER(LTRIM(RTRIM(pm.PType))) IN ('ROOM CHARGE', 'ROOM') OR UPPER(LTRIM(RTRIM(pm.PMode))) IN ('ROOM CHARGE', 'ROOM')
ORDER BY CASE WHEN UPPER(LTRIM(RTRIM(pm.PType))) = 'ROOM CHARGE' THEN 0 ELSE 1 END;
IF @RC_PMode IS NULL
BEGIN SELECT 1 AS IsOut, 'tender_not_configured' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

-- Fail closed: the interface (Para InterfaceType = 1, InterfaceDB, PaymentMode.Interface = 1) must be configured and reachable.
DECLARE @RC_IfType INT, @RC_FODB VARCHAR(128);
SELECT TOP 1 @RC_IfType = CASE WHEN LTRIM(RTRIM(ParaStr)) = '' THEN 0 WHEN LTRIM(RTRIM(ParaStr)) NOT LIKE '%[^0-9]%' AND LEN(LTRIM(RTRIM(ParaStr))) <= 9 THEN CAST(LTRIM(RTRIM(ParaStr)) AS INT) END FROM dbo.Para WHERE ParaName = 'InterfaceType' AND RVC = @RVCNo;
SELECT TOP 1 @RC_FODB = LEFT(LTRIM(RTRIM(ParaStr)), 128) FROM dbo.Para WHERE ParaName = 'InterfaceDB' AND RVC = @RVCNo;
IF ISNULL(@RC_IfType, 0) <> 1 OR ISNULL(@RC_Iface, 0) <> 1 OR ISNULL(@RC_FODB, '') = ''
   OR @RC_FODB LIKE '%[^A-Za-z0-9_]%' OR ISNULL(HAS_DBACCESS(@RC_FODB), 0) <> 1
BEGIN SELECT 1 AS IsOut, 'folio_post_required' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

-- The folio, re-validated in the Front Office database (SELECTs only): an in-house (FolioStatus 2), postable (NoPostFlag 0) folio of the room.
DECLARE @RC_Sql NVARCHAR(MAX), @RC_Room NVARCHAR(10) = @RoomNo;
-- A given folio of the room that is NoPost answers room_no_post, one checked out (not FolioStatus 2 or 6) folio_closed (RT-1558 S028).
DECLARE @RC_Live INT = 0, @RC_NoPost INT = 0, @RC_Pick FLOAT = 0, @RC_Given INT = 0, @RC_GivenAny INT = 0, @RC_Folio FLOAT = 0;
DECLARE @RC_GivenNoPost INT = 0, @RC_GivenClosed INT = 0;
SET @RC_Sql = N'SELECT @RC_Live = SUM(CASE WHEN FolioStatus = 2 AND COALESCE(NoPostFlag, 0) = 0 THEN 1 ELSE 0 END), '
    + N'@RC_NoPost = SUM(CASE WHEN FolioStatus = 2 AND COALESCE(NoPostFlag, 0) <> 0 THEN 1 ELSE 0 END), '
    + N'@RC_Pick = ISNULL(MIN(CASE WHEN FolioStatus = 2 AND COALESCE(NoPostFlag, 0) = 0 THEN FolioNum END), 0), '
    + N'@RC_Given = SUM(CASE WHEN FolioStatus = 2 AND COALESCE(NoPostFlag, 0) = 0 AND FolioNum = @RC_Folio THEN 1 ELSE 0 END), '
    + N'@RC_GivenNoPost = SUM(CASE WHEN FolioStatus = 2 AND COALESCE(NoPostFlag, 0) <> 0 AND FolioNum = @RC_Folio THEN 1 ELSE 0 END), '
    + N'@RC_GivenClosed = SUM(CASE WHEN ISNULL(FolioStatus, 0) NOT IN (2, 6) AND FolioNum = @RC_Folio THEN 1 ELSE 0 END) '
    + N'FROM ' + QUOTENAME(@RC_FODB) + N'.dbo.Folio WHERE LTRIM(RTRIM(RoomCode)) = @RC_Room;'
    + N' SELECT @RC_GivenAny = COUNT(*) FROM ' + QUOTENAME(@RC_FODB) + N'.dbo.Folio WHERE FolioNum = @RC_Folio;';
SET @RC_Folio = @FolioNum;
EXEC sp_executesql @RC_Sql,
    N'@RC_Room NVARCHAR(10), @RC_Folio FLOAT, @RC_Live INT OUTPUT, @RC_NoPost INT OUTPUT, @RC_Pick FLOAT OUTPUT, @RC_Given INT OUTPUT, @RC_GivenNoPost INT OUTPUT, @RC_GivenClosed INT OUTPUT, @RC_GivenAny INT OUTPUT',
    @RC_Room = @RC_Room, @RC_Folio = @RC_Folio, @RC_Live = @RC_Live OUTPUT, @RC_NoPost = @RC_NoPost OUTPUT, @RC_Pick = @RC_Pick OUTPUT,
    @RC_Given = @RC_Given OUTPUT, @RC_GivenNoPost = @RC_GivenNoPost OUTPUT, @RC_GivenClosed = @RC_GivenClosed OUTPUT, @RC_GivenAny = @RC_GivenAny OUTPUT;
SET @RC_Live = ISNULL(@RC_Live, 0); SET @RC_NoPost = ISNULL(@RC_NoPost, 0); SET @RC_Given = ISNULL(@RC_Given, 0);
SET @RC_GivenNoPost = ISNULL(@RC_GivenNoPost, 0); SET @RC_GivenClosed = ISNULL(@RC_GivenClosed, 0);

IF @RC_Live = 0 AND @RC_NoPost > 0
BEGIN SELECT 1 AS IsOut, 'room_no_post' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
IF @FolioNum = 0
BEGIN
    IF @RC_Live = 0 BEGIN SELECT 1 AS IsOut, 'room_not_in_house' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
    IF @RC_Live > 1 BEGIN SELECT 1 AS IsOut, 'folio_ambiguous' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
    SET @RC_Folio = @RC_Pick;
END
ELSE IF @RC_Given = 0
BEGIN
    SELECT 1 AS IsOut, CASE WHEN @RC_GivenNoPost > 0 THEN 'room_no_post' WHEN @RC_GivenClosed > 0 THEN 'folio_closed'
                            WHEN @RC_GivenAny > 0 THEN 'folio_mismatch' ELSE 'room_not_in_house' END AS Reason, CAST(0 AS BIGINT) AS TrnSeq;
    RETURN;
END;

-- MM_PosFolioPostGuard (POS-TND-06, RT-1558 S028): a folio with a positive CreditLimit takes no charge that lifts its active ('A')
-- balance above the limit (POS WIN: 'Bill is over Credit Limit!'); the close checks it again for what it posts.
DECLARE @RC_Limit NUMERIC(28,2) = 0, @RC_Owed NUMERIC(28,2) = 0, @RC_Key BIGINT = CONVERT(BIGINT, @RC_Folio);
SET @RC_Sql = N'SELECT @RC_Limit = ISNULL(MAX(CreditLimit), 0) FROM ' + QUOTENAME(@RC_FODB) + N'.dbo.Folio WHERE FolioNum = @RC_Folio;'
    + N' SELECT @RC_Owed = ISNULL(SUM(TransactionAmount), 0) FROM ' + QUOTENAME(@RC_FODB) + N'.dbo.FolioTransaction WHERE FolioNum = @RC_Key AND FolioBalanceCode = ''A'';';
EXEC sp_executesql @RC_Sql, N'@RC_Folio FLOAT, @RC_Key BIGINT, @RC_Limit NUMERIC(28,2) OUTPUT, @RC_Owed NUMERIC(28,2) OUTPUT',
    @RC_Folio = @RC_Folio, @RC_Key = @RC_Key, @RC_Limit = @RC_Limit OUTPUT, @RC_Owed = @RC_Owed OUTPUT;
IF @RC_Limit > 0 AND @Amount > 0 AND @RC_Owed + @Amount > @RC_Limit
BEGIN SELECT 1 AS IsOut, 'room_charge_over_credit_limit' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

DECLARE @RC_BaseDecDiv NUMERIC(18,2);
SELECT @RC_BaseDecDiv = DecDiv FROM dbo.CurrencyDef WHERE CrCode = 1;
IF ISNULL(@RC_BaseDecDiv, 0) = 0 SET @RC_BaseDecDiv = 1;

DECLARE @RC_Amount NUMERIC(16,0) = -ROUND(@Amount * @RC_BaseDecDiv, 0);
EXEC dbo.UpdateTmpInvoice @CheckNo;
IF -@RC_Amount > ISNULL((SELECT SUM(BaseTTL) FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND RVC = @RVCNo), 0)
BEGIN SELECT 1 AS IsOut, 'room_charge_above_balance' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

DECLARE @RC_IYear INT, @RC_IMonth INT, @RC_IDay INT;
SELECT @RC_IYear = IYear, @RC_IMonth = IMonth, @RC_IDay = IDay FROM dbo.tmpInvoice WHERE CheckNo = @CheckNo AND RVC = @RVCNo;

DECLARE @RC_NewSeq TABLE (v BIGINT);
DECLARE @RC_ParaStr BIGINT;
INSERT INTO @RC_NewSeq (v) EXEC dbo.GetRVCSeqNumber 'LastTrn', @RVCNo, @Cashier, '';
SELECT @RC_ParaStr = v FROM @RC_NewSeq;
DECLARE @RC_TrnSeq NUMERIC(11,0) = CAST(@RVCNo AS BIGINT) * 100000000 + @RC_ParaStr;

INSERT INTO dbo.tmpTrn
    (NYear, NMonth, NDay, TrnSeq, CheckNo, TrnTime, Cashier, TrnCode, TrnSub,
     ItemCode, TrnDesc, ItemPrice, BaseSub, BaseTax, BaseTTL, TrnOrg, TrnBase, TrnPref,
     TrnQty, RVC, OrgCrCode, NewTrn, Refund, Status, OrderNo, OrgCheck, StsCode2, Rsv1)
VALUES
    (@RC_IYear, @RC_IMonth, @RC_IDay, @RC_TrnSeq, @CheckNo, GETDATE(), @Cashier, @RC_TrnCode, @RC_TrnSub,
     CONVERT(VARCHAR(12), CONVERT(BIGINT, @RC_Folio)), LEFT(@RC_PMode, 255), 0, 0, 0, @RC_Amount, @RC_Amount, @RC_Amount, 0,
     1, @RVCNo, 1, 1, 0, 1, 0, @CheckNo, 'A', LEFT(ISNULL(dbo.Unicode2TCVN(@Reference), ''), 50));

UPDATE dbo.tmpInvoice
   SET RoomCode = @RC_Room,
       FolioNum = @RC_Folio,
       PaymentMode = @RC_PMode,
       PaymentType = CASE WHEN ISNULL(@RC_PType, '') <> '' THEN @RC_PType ELSE PaymentType END,
       PaymentInfo = LEFT(ISNULL(@Reference, N''), 50)
 WHERE CheckNo = @CheckNo AND RVC = @RVCNo;

EXEC dbo.UpdateTmpInvoice @CheckNo;

SELECT 0 AS IsOut, 'ok' AS Reason, CAST(@RC_TrnSeq AS BIGINT) AS TrnSeq;"#;
