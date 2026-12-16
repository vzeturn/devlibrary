//! The SMILE_POS batches of the discount verbs (RT-2107 slice 1). POS WIN writes a discount on the client side, not in a
//! vendor procedure, so these batches follow its code path (SMILE POS Win.exe IL, `frmCheck.DiscountByCode`,
//! `frmDiscountAdv.Discount`, `mdlMain.Glob_Add_Trn`, `frmCheck.cmdVoid_Click`) and the vendor `UpdateTmpInvoice`:
//! - guard: open check, no tender (`TrnCode >= 200`: "Payment exists, cannot apply discount!"), a `DiscountCode` row;
//! - the discountable sale lines: `TrnCode` 100, no `RefundRef`, no `DscRef`, not the target of a `RefundRef`, whose class
//!   has a `DiscountDtl` row for the RVC, the check's meal period (0 reads as 1) and the code (POS WIN's inner join,
//!   also for a typed value, whose rate then replaces the row's), grouped by class; a code with no `DiscountDtl` row at
//!   all for the RVC is unrestricted (every class, every meal period; RT-3091, owner 2026-12-15)
//!   with the `IClassDef` tax links;
//! - per class: `ROUND(sum * rate, 0)` of BaseSub, BaseTax, BaseSrc, BaseSTax (tax, service and special tax 0 when
//!   `GlobPara DiscountNoTax` = 1); an amount gives the blended rate amount / class totals and its rounding residue goes to
//!   the first class's service column (frmCheck custom amount; on its subtotal under DiscountNoTax, where the amount is
//!   spread over the subtotals, or when the service discount would go below 0); a class above its own total is refused
//!   ("Discount Amount > Class Amount!");
//! - one negative line per class (`TrnCode` from `TransactionCode`, 110 preferred: the close's PostToSmile reads discounts
//!   as `TrnCode` 110 with `ItemCode` = the code), `DscRef` of the class's lines set to it, the lines after the first
//!   naming it in `Rsv1` (POS WIN's child-of-line link), then `UpdateTmpInvoice`.
//!
//! Every guard runs before the first write, so a refusal writes nothing. The tests in `commands::tests::discount` pin the
//! guards; `tests/commands_discount_sql.rs` runs both batches on SQL Server.

/// Whether a discount line names the line (`DscRef`): POS WIN refuses its void ("Please void Discount on this item
/// first!"), so `order.item_void` reads it beside the C# `FindLine` text (kept byte for byte).
pub const LINE_DISCOUNTED: &str = "SELECT CASE WHEN ISNULL(DscRef, 0) <> 0 THEN 1 ELSE 0 END FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND TrnSeq = @TrnSeq AND RVC = @RVCNo;";

/// `order.discount_apply`. Status row: `IsOut`, `Reason`, `TrnSeq` (first line written), `Amount` (sum written,
/// negative, `BaseTTL` units), `CheckTotal` (`tmpInvoice.TotalBase`).
pub const DISCOUNT_APPLY: &str = r#"SET NOCOUNT ON;

DECLARE @DA_Status INT, @DA_Meal INT, @DA_IYear INT, @DA_IMonth INT, @DA_IDay INT;
SELECT @DA_Status = Status, @DA_Meal = MealPeriod, @DA_IYear = IYear, @DA_IMonth = IMonth, @DA_IDay = IDay
FROM dbo.tmpInvoice WITH (UPDLOCK, HOLDLOCK) WHERE CheckNo = @CheckNo AND RVC = @RVCNo;
IF ISNULL(@DA_Status, 0) <> 1
BEGIN SELECT 1 AS IsOut, 'check_not_open' AS Reason, CAST(0 AS BIGINT) AS TrnSeq, CAST(0 AS DECIMAL(18,2)) AS Amount, CAST(0 AS DECIMAL(18,2)) AS CheckTotal; RETURN; END;
-- frmCheck: a check with no meal period reads the period 1 rows ('If MyPeriod = 0 Then MyPeriod = 1').
IF ISNULL(@DA_Meal, 0) = 0 SET @DA_Meal = 1;

-- frmCheck.cmdDiscount_Click: 'Payment exists, cannot apply discount!'.
IF EXISTS (SELECT 1 FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND TrnCode >= 200)
BEGIN SELECT 1 AS IsOut, 'bill_has_payment' AS Reason, CAST(0 AS BIGINT) AS TrnSeq, CAST(0 AS DECIMAL(18,2)) AS Amount, CAST(0 AS DECIMAL(18,2)) AS CheckTotal; RETURN; END;

DECLARE @DA_Found BIT = 0, @DA_DscName NVARCHAR(100), @DA_ByAmount BIT, @DA_DscAmount DECIMAL(18,2), @DA_IsOpen BIT,
        @DA_IsVoucher INT, @DA_RequireStaff INT;
SELECT TOP 1 @DA_Found = 1, @DA_DscName = DscName, @DA_ByAmount = ISNULL(DscByAmount, 0), @DA_DscAmount = ISNULL(DscAmount, 0),
       @DA_IsOpen = ISNULL(isOpen, 0), @DA_IsVoucher = ISNULL(isVoucher, 0), @DA_RequireStaff = ISNULL(RequireStaff, 0)
FROM dbo.DiscountCode WHERE DscCode = @DscCode
ORDER BY CASE WHEN RVC = @RVCNo THEN 0 ELSE 1 END;
IF @DA_Found = 0
BEGIN SELECT 1 AS IsOut, 'discount_code_unknown' AS Reason, CAST(0 AS BIGINT) AS TrnSeq, CAST(0 AS DECIMAL(18,2)) AS Amount, CAST(0 AS DECIMAL(18,2)) AS CheckTotal; RETURN; END;
-- frmCheck.InitDsc lists IsOpen = 1 codes only; a voucher code needs the voucher receipt and a staff code the FOC staff pick.
IF @DA_IsOpen = 0 OR @DA_IsVoucher <> 0 OR @DA_RequireStaff <> 0
BEGIN SELECT 1 AS IsOut, 'discount_not_allowed' AS Reason, CAST(0 AS BIGINT) AS TrnSeq, CAST(0 AS DECIMAL(18,2)) AS Amount, CAST(0 AS DECIMAL(18,2)) AS CheckTotal; RETURN; END;

IF @TargetTrnSeq IS NOT NULL
BEGIN
    DECLARE @DA_TCode INT, @DA_TRefundRef NUMERIC(18,0), @DA_TRefund INT, @DA_TDscRef NUMERIC(18,0);
    SELECT @DA_TCode = TrnCode, @DA_TRefundRef = ISNULL(RefundRef, 0), @DA_TRefund = ISNULL(Refund, 0), @DA_TDscRef = ISNULL(DscRef, 0)
    FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND TrnSeq = @TargetTrnSeq;
    IF @DA_TCode IS NULL OR @DA_TCode <> 100
    BEGIN SELECT 1 AS IsOut, 'line_not_found' AS Reason, CAST(0 AS BIGINT) AS TrnSeq, CAST(0 AS DECIMAL(18,2)) AS Amount, CAST(0 AS DECIMAL(18,2)) AS CheckTotal; RETURN; END;
    IF @DA_TRefundRef <> 0 OR @DA_TRefund <> 0
       OR EXISTS (SELECT 1 FROM dbo.tmpTrnInfo WHERE CheckNo = @CheckNo AND TrnNo = @TargetTrnSeq AND ISNULL(Void, 0) = 1)
    BEGIN SELECT 1 AS IsOut, 'line_voided' AS Reason, CAST(0 AS BIGINT) AS TrnSeq, CAST(0 AS DECIMAL(18,2)) AS Amount, CAST(0 AS DECIMAL(18,2)) AS CheckTotal; RETURN; END;
    -- frmItemDiscount: 'Cannot make more discount for this item.'; an item discount or a partial void references it by RefundRef.
    IF @DA_TDscRef <> 0 OR EXISTS (SELECT 1 FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND ISNULL(RefundRef, 0) = @TargetTrnSeq)
    BEGIN SELECT 1 AS IsOut, 'discount_not_allowed' AS Reason, CAST(0 AS BIGINT) AS TrnSeq, CAST(0 AS DECIMAL(18,2)) AS Amount, CAST(0 AS DECIMAL(18,2)) AS CheckTotal; RETURN; END;
END;

DECLARE @DA_Lines TABLE (TrnSeq NUMERIC(18,0) PRIMARY KEY, ClassCode INT, BaseSub MONEY, BaseTax MONEY, BaseSrc MONEY,
                         BaseSTax MONEY, BaseTTL MONEY);
INSERT INTO @DA_Lines (TrnSeq, ClassCode, BaseSub, BaseTax, BaseSrc, BaseSTax, BaseTTL)
SELECT tn.TrnSeq, tn.ClassCode, ISNULL(tn.BaseSub, 0), ISNULL(tn.BaseTax, 0), ISNULL(tn.BaseSrc, 0), ISNULL(tn.BaseSTax, 0),
       ISNULL(tn.BaseTTL, 0)
FROM dbo.tmpTrn tn
WHERE tn.CheckNo = @CheckNo AND tn.TrnCode = 100
  AND ISNULL(tn.RefundRef, 0) = 0 AND ISNULL(tn.DscRef, 0) = 0
  AND NOT EXISTS (SELECT 1 FROM dbo.tmpTrn r WHERE r.CheckNo = @CheckNo AND ISNULL(r.RefundRef, 0) = tn.TrnSeq)
  AND NOT EXISTS (SELECT 1 FROM dbo.tmpTrnInfo i WHERE i.CheckNo = @CheckNo AND i.TrnNo = tn.TrnSeq AND ISNULL(i.Void, 0) = 1)
  AND (@TargetTrnSeq IS NULL OR tn.TrnSeq = @TargetTrnSeq);

DECLARE @DA_Cls TABLE (Ord INT IDENTITY(1,1) PRIMARY KEY, ClassCode INT, TaxNo INT, SrcNo INT, STaxNo INT, DtlRate DECIMAL(19,10),
                       Rate DECIMAL(19,10), Sub MONEY, Tax MONEY, Src MONEY, STax MONEY, TTL MONEY,
                       DSub MONEY, DTax MONEY, DSrc MONEY, DSTax MONEY);
-- RT-3091 (owner 2026-12-15): a code with no DiscountDtl row for this outlet at all applies to every discountable class
-- of every meal period; one with rows is restricted to those rows (class + meal period), as POS WIN's inner join.
DECLARE @DA_Restricted BIT = CASE WHEN EXISTS (SELECT 1 FROM dbo.DiscountDtl WHERE RVC = @RVCNo AND DscCode = @DscCode) THEN 1 ELSE 0 END;
INSERT INTO @DA_Cls (ClassCode, TaxNo, SrcNo, STaxNo, DtlRate, Sub, Tax, Src, STax, TTL)
SELECT l.ClassCode, ic.TaxClass, ic.SurChgCls, ic.STaxClass, MAX(d.DtlRate),
       SUM(l.BaseSub), SUM(l.BaseTax), SUM(l.BaseSrc), SUM(l.BaseSTax), SUM(l.BaseTTL)
FROM @DA_Lines l
JOIN dbo.IClassDef ic ON ic.ClsCode = l.ClassCode
LEFT JOIN (SELECT x.ClsCode, MAX(x.Rate) AS DtlRate
      FROM (SELECT CASE WHEN v.s = '' THEN 0 WHEN v.s NOT LIKE '%[^0-9]%' AND LEN(v.s) <= 9 THEN CAST(v.s AS INT) END AS ClsCode, CAST(DisCount AS DECIMAL(19,10)) AS Rate
            FROM dbo.DiscountDtl CROSS APPLY (SELECT LTRIM(RTRIM(ClsCode)) AS s) v
            WHERE RVC = @RVCNo AND MealPeriod = @DA_Meal AND DscCode = @DscCode) x
      GROUP BY x.ClsCode) d ON d.ClsCode = l.ClassCode
WHERE @DA_Restricted = 0 OR d.ClsCode IS NOT NULL
GROUP BY l.ClassCode, ic.TaxClass, ic.SurChgCls, ic.STaxClass
ORDER BY l.ClassCode;
IF NOT EXISTS (SELECT 1 FROM @DA_Cls)
BEGIN SELECT 1 AS IsOut, 'discount_not_allowed' AS Reason, CAST(0 AS BIGINT) AS TrnSeq, CAST(0 AS DECIMAL(18,2)) AS Amount, CAST(0 AS DECIMAL(18,2)) AS CheckTotal; RETURN; END;

DECLARE @DA_DecDiv NUMERIC(18,2);
SELECT @DA_DecDiv = DecDiv FROM dbo.CurrencyDef WHERE CrCode = 1;
IF ISNULL(@DA_DecDiv, 0) = 0 SET @DA_DecDiv = 1;

DECLARE @DA_NoTax BIT = 0;
SELECT TOP 1 @DA_NoTax = CASE WHEN LTRIM(RTRIM(ISNULL(ParaStr, ''))) IN ('', '0') THEN 0 ELSE 1 END
FROM dbo.GlobPara WHERE ParaName = 'DiscountNoTax' ORDER BY CASE WHEN RVC = @RVCNo THEN 0 ELSE 1 END;

-- The amount in BaseTTL units: the payload's, else the code's own when it is an amount code; NULL = a rate.
DECLARE @DA_AmountUnits MONEY = CASE
    WHEN @Amount IS NOT NULL THEN ROUND(@Amount * @DA_DecDiv, 0)
    WHEN @Percent IS NULL AND @DA_ByAmount = 1 THEN ROUND(@DA_DscAmount * @DA_DecDiv, 0)
    ELSE NULL END;
IF @Percent IS NULL AND @Amount IS NULL AND @DA_ByAmount = 1 AND ISNULL(@DA_AmountUnits, 0) <= 0
BEGIN SELECT 1 AS IsOut, 'discount_not_allowed' AS Reason, CAST(0 AS BIGINT) AS TrnSeq, CAST(0 AS DECIMAL(18,2)) AS Amount, CAST(0 AS DECIMAL(18,2)) AS CheckTotal; RETURN; END;

IF @Percent IS NOT NULL
    UPDATE @DA_Cls SET Rate = @Percent / 100;
ELSE IF @DA_AmountUnits IS NULL
BEGIN
    -- The code's own per-class rate (DiscountDtl.DisCount, or the code's DscAmount percent when it has no rows); a class at 0 is not discounted.
    UPDATE @DA_Cls SET Rate = ISNULL(DtlRate, CASE WHEN @DA_ByAmount = 0 THEN @DA_DscAmount END) / 100;
    DELETE FROM @DA_Cls WHERE ISNULL(Rate, 0) <= 0;
    IF NOT EXISTS (SELECT 1 FROM @DA_Cls)
    BEGIN SELECT 1 AS IsOut, 'discount_not_allowed' AS Reason, CAST(0 AS BIGINT) AS TrnSeq, CAST(0 AS DECIMAL(18,2)) AS Amount, CAST(0 AS DECIMAL(18,2)) AS CheckTotal; RETURN; END;
END
ELSE
BEGIN
    -- DiscountNoTax: the discount comes off the subtotal only, so an amount is spread over the class subtotals.
    DECLARE @DA_Base MONEY = (SELECT SUM(CASE WHEN @DA_NoTax = 1 THEN Sub ELSE TTL END) FROM @DA_Cls);
    IF @DA_AmountUnits > ISNULL(@DA_Base, 0)
    BEGIN SELECT 1 AS IsOut, 'discount_exceeds_line' AS Reason, CAST(0 AS BIGINT) AS TrnSeq, CAST(0 AS DECIMAL(18,2)) AS Amount, CAST(0 AS DECIMAL(18,2)) AS CheckTotal; RETURN; END;
    -- DECIMAL(19,4) on both sides keeps the quotient's scale (a DECIMAL(38,10) / MONEY division is cut to 6 places).
    UPDATE @DA_Cls SET Rate = CAST(@DA_AmountUnits AS DECIMAL(19,4)) / CAST(@DA_Base AS DECIMAL(19,4));
END;

UPDATE @DA_Cls SET
    DSub  = ROUND(Sub * Rate, 0),
    DTax  = CASE WHEN @DA_NoTax = 1 THEN 0 ELSE ROUND(Tax * Rate, 0) END,
    DSrc  = CASE WHEN @DA_NoTax = 1 THEN 0 ELSE ROUND(Src * Rate, 0) END,
    DSTax = CASE WHEN @DA_NoTax = 1 THEN 0 ELSE ROUND(STax * Rate, 0) END;

-- frmCheck custom amount: the rounding residue goes on the first class's service column; on its subtotal when the
-- discount is subtotal only (DiscountNoTax) or when the service discount would turn below 0.
IF @DA_AmountUnits IS NOT NULL
BEGIN
    DECLARE @DA_Gap MONEY = @DA_AmountUnits - (SELECT SUM(DSub + DTax + DSrc + DSTax) FROM @DA_Cls);
    UPDATE @DA_Cls SET
        DSrc = CASE WHEN @DA_NoTax = 0 AND DSrc + @DA_Gap >= 0 THEN DSrc + @DA_Gap ELSE DSrc END,
        DSub = CASE WHEN @DA_NoTax = 0 AND DSrc + @DA_Gap >= 0 THEN DSub ELSE DSub + @DA_Gap END
    WHERE Ord = (SELECT MIN(Ord) FROM @DA_Cls);
END;

IF EXISTS (SELECT 1 FROM @DA_Cls WHERE DSub > Sub OR DSub + DTax + DSrc + DSTax > TTL)
BEGIN SELECT 1 AS IsOut, 'discount_exceeds_line' AS Reason, CAST(0 AS BIGINT) AS TrnSeq, CAST(0 AS DECIMAL(18,2)) AS Amount, CAST(0 AS DECIMAL(18,2)) AS CheckTotal; RETURN; END;
IF NOT EXISTS (SELECT 1 FROM @DA_Cls WHERE DSub + DTax + DSrc + DSTax > 0)
BEGIN SELECT 1 AS IsOut, 'discount_not_allowed' AS Reason, CAST(0 AS BIGINT) AS TrnSeq, CAST(0 AS DECIMAL(18,2)) AS Amount, CAST(0 AS DECIMAL(18,2)) AS CheckTotal; RETURN; END;

-- The discount transaction code from the store's TransactionCode (101..189, sub 0), 110 first as POS WIN posts it.
DECLARE @DA_TrnCode INT;
SELECT TOP 1 @DA_TrnCode = TrnCode FROM dbo.TransactionCode
WHERE TrnCode BETWEEN 101 AND 189 AND ISNULL(TrnSubCode, 0) = 0
ORDER BY CASE WHEN TrnCode = 110 THEN 0 ELSE 1 END, TrnCode;
IF @DA_TrnCode IS NULL
BEGIN SELECT 1 AS IsOut, 'discount_not_allowed' AS Reason, CAST(0 AS BIGINT) AS TrnSeq, CAST(0 AS DECIMAL(18,2)) AS Amount, CAST(0 AS DECIMAL(18,2)) AS CheckTotal; RETURN; END;

DECLARE @DA_Desc VARCHAR(30) = LEFT(COALESCE(NULLIF(LTRIM(RTRIM(dbo.Unicode2TCVN(ISNULL(@Reason, N'')))), ''),
                                             NULLIF(LTRIM(RTRIM(CAST(@DA_DscName AS VARCHAR(100)))), ''), CAST(@DscCode AS VARCHAR(30))), 30);
DECLARE @DA_Seq TABLE (v BIGINT);
DECLARE @DA_Ord INT = 0, @DA_Class INT, @DA_TaxNo INT, @DA_SrcNo INT, @DA_STaxNo INT,
        @DA_DSub MONEY, @DA_DTax MONEY, @DA_DSrc MONEY, @DA_DSTax MONEY, @DA_Total MONEY,
        @DA_TrnSeq NUMERIC(11,0), @DA_First NUMERIC(11,0) = NULL, @DA_Written MONEY = 0;
WHILE 1 = 1
BEGIN
    SELECT TOP 1 @DA_Ord = Ord, @DA_Class = ClassCode, @DA_TaxNo = TaxNo, @DA_SrcNo = SrcNo, @DA_STaxNo = STaxNo,
           @DA_DSub = DSub, @DA_DTax = DTax, @DA_DSrc = DSrc, @DA_DSTax = DSTax
    FROM @DA_Cls WHERE Ord > @DA_Ord AND DSub + DTax + DSrc + DSTax > 0 ORDER BY Ord;
    IF @@ROWCOUNT = 0 BREAK;
    SET @DA_Total = @DA_DSub + @DA_DTax + @DA_DSrc + @DA_DSTax;

    DELETE FROM @DA_Seq;
    INSERT INTO @DA_Seq (v) EXEC dbo.GetRVCSeqNumber 'LastTrn', @RVCNo, @Cashier, '';
    SET @DA_TrnSeq = CAST(@RVCNo AS BIGINT) * 100000000 + (SELECT v FROM @DA_Seq);

    -- mdlMain.Glob_Add_Trn(TrnCode, 0, DscCode, ClassCode, ...): the column list of POS WIN's discount line.
    INSERT INTO dbo.tmpTrn
        (TrnSeq, CheckNo, OrgCheck, NewTrn, TrnTime, Cashier, TrnCode, TrnSub, ItemCode, ClassCode, GroupCode,
         ItemPrice, TrnDesc, OrgCrCode, TaxNo, SrcNo, STaxNo, TrnQty, TrnOrg, TrnBase, BaseSub, BaseTax, BaseSTax, BaseSrc, BaseTTL,
         NDay, NMonth, NYear, Refund, RVC, Status, OrderNo, TrnPref, OrgPrice, AuthorCashier, Rsv1,
         StsCode1, StsCode2, StsCode3, StsCode4, Rsv2, Rsv3, Rsv4)
    VALUES
        (@DA_TrnSeq, @CheckNo, @CheckNo, 1, GETDATE(), @Cashier, @DA_TrnCode, 0, LEFT(@DscCode, 30), @DA_Class, 0,
         0, @DA_Desc, 1, @DA_TaxNo, ISNULL(@DA_SrcNo, 0), ISNULL(@DA_STaxNo, 0), 1, -@DA_Total, -@DA_Total, -@DA_DSub, -@DA_DTax, -@DA_DSTax, -@DA_DSrc, -@DA_Total,
         @DA_IDay, @DA_IMonth, @DA_IYear, 0, @RVCNo, 1, 0, 0, 0, '',
         -- A whole-bill discount is one line per class: the later lines name the first in Rsv1, POS WIN's
         -- child-of-line link (cmdVoid_Click voids the lines whose Rsv1 is the voided TrnSeq with it).
         CASE WHEN @DA_First IS NULL THEN '' ELSE CAST(@DA_First AS VARCHAR(50)) END,
         '', '', '', '', '', '', '');

    UPDATE dbo.tmpTrn SET DscRef = @DA_TrnSeq
    WHERE CheckNo = @CheckNo AND TrnCode = 100 AND TrnSeq IN (SELECT TrnSeq FROM @DA_Lines WHERE ClassCode = @DA_Class);

    IF @DA_First IS NULL SET @DA_First = @DA_TrnSeq;
    SET @DA_Written = @DA_Written - @DA_Total;
END;

-- POS WIN (Glob_Add_Trn) re-totals with UpdateSUMTmpInvoice while TaxByIClass is off: UpdateTmpInvoice re-prices the
-- lines and takes a LastTrn number. A store that has not granted the procedure yet keeps UpdateTmpInvoice.
IF ISNULL((SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = 'TaxByIClass'), '0') IN ('', '0')
   AND HAS_PERMS_BY_NAME(N'dbo.UpdateSUMTmpInvoice', N'OBJECT', N'EXECUTE') = 1
    EXEC dbo.UpdateSUMTmpInvoice @CheckNo;
ELSE
    EXEC dbo.UpdateTmpInvoice @CheckNo;

SELECT 0 AS IsOut, 'ok' AS Reason, CAST(@DA_First AS BIGINT) AS TrnSeq, CAST(@DA_Written AS DECIMAL(18,2)) AS Amount,
       CAST(ISNULL((SELECT TotalBase FROM dbo.tmpInvoice WHERE CheckNo = @CheckNo), 0) AS DECIMAL(18,2)) AS CheckTotal;"#;

/// `order.discount_remove` (frmCheck.cmdVoid_Click on a discount line): the whole discount (the named line, the first
/// line it names in `Rsv1` and every line naming that one) archived to `VoidTrn`, a `VOID` activity per line when the
/// build has `TrnActivities`, `DscRef` cleared on the lines they discounted, the lines deleted, then `UpdateTmpInvoice`.
/// Only a line whose `ItemCode` is a `DiscountCode` is a discount line. Status row: `IsOut`, `Reason`, `CheckTotal`.
pub const DISCOUNT_REMOVE: &str = r#"SET NOCOUNT ON;

DECLARE @DR_Status INT;
SELECT @DR_Status = Status FROM dbo.tmpInvoice WITH (UPDLOCK, HOLDLOCK) WHERE CheckNo = @CheckNo AND RVC = @RVCNo;
IF ISNULL(@DR_Status, 0) <> 1
BEGIN SELECT 1 AS IsOut, 'check_not_open' AS Reason, CAST(0 AS DECIMAL(18,2)) AS CheckTotal; RETURN; END;

DECLARE @DR_Root NUMERIC(18,0);
SELECT @DR_Root = CASE WHEN ISNULL(LTRIM(RTRIM(t.Rsv1)), '') = '' THEN t.TrnSeq
                       ELSE ISNULL(CASE WHEN LTRIM(RTRIM(t.Rsv1)) NOT LIKE '%[^0-9]%' AND LEN(LTRIM(RTRIM(t.Rsv1))) <= 18 THEN CAST(LTRIM(RTRIM(t.Rsv1)) AS NUMERIC(18,0)) END, t.TrnSeq) END
FROM dbo.tmpTrn t
WHERE t.CheckNo = @CheckNo AND t.TrnSeq = @TrnSeq AND t.TrnCode > 100 AND t.TrnCode < 190
  AND EXISTS (SELECT 1 FROM dbo.DiscountCode d WHERE d.DscCode = RTRIM(t.ItemCode));
IF @DR_Root IS NULL
BEGIN SELECT 1 AS IsOut, 'line_not_found' AS Reason, CAST(0 AS DECIMAL(18,2)) AS CheckTotal; RETURN; END;
DECLARE @DR_RootText VARCHAR(50) = CAST(@DR_Root AS VARCHAR(50));

-- frmCheck.cmdVoid_Click: 'Please void Payments first!'.
IF EXISTS (SELECT 1 FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND TrnCode >= 200)
BEGIN SELECT 1 AS IsOut, 'bill_has_payment' AS Reason, CAST(0 AS DECIMAL(18,2)) AS CheckTotal; RETURN; END;

-- frmCheck.cmdVoid_Click 16959-16966, 18187-18198, 18288-18296: a removed line reaches VoidTrn only
-- when the check was reopened (ReOpenLog) or the line was printed (tmpTrnInfo PToCheck / PToOrder).
DECLARE @DR_Reopened BIT = 0;
IF OBJECT_ID(N'dbo.ReOpenLog', N'U') IS NOT NULL
    IF EXISTS (SELECT 1 FROM dbo.ReOpenLog WHERE CheckNo = @CheckNo) SET @DR_Reopened = 1;

INSERT INTO dbo.VoidTrn
    (NYear, NMonth, NDay, TrnSeq, CheckNo, TrnTime, Cashier, TrnCode, TrnSub, ItemCode,
     TrnDesc, ItemPrice, BaseSub, BaseTax, BaseTTL, TaxNo, TrnOrg, TrnBase, TrnPref, TrnQty,
     RVC, OrgCrCode, NewTrn, Refund, RefundRef, AuthorCashier, Status, ClassCode, GroupCode,
     StsCode1, StsCode2, StsCode3, StsCode4, BaseSrc, SrcNo, MealPeriod, ShiftPeriod,
     Split, FromRVC, BaseSTax, STaxNo, OrderNo, OrgCheck, OrgPrice, DscRef, Rsv1, Rsv2, Rsv3, Rsv4)
SELECT
     NYear, NMonth, NDay, TrnSeq, CheckNo, GETDATE(), LEFT(@Cashier, 5), TrnCode, TrnSub, ItemCode,
     LEFT(TrnDesc, 30), ItemPrice, BaseSub, BaseTax, BaseTTL, TaxNo, TrnOrg, TrnBase, TrnPref, TrnQty,
     RVC, OrgCrCode, NewTrn, Refund, RefundRef, LEFT(@Cashier, 5), Status, ClassCode, GroupCode,
     '', StsCode2, CONVERT(VARCHAR(50), GETDATE()), StsCode4, BaseSrc, SrcNo, MealPeriod, ShiftPeriod,
     Split, FromRVC, BaseSTax, STaxNo, OrderNo, OrgCheck, OrgPrice, DscRef, Rsv1, Rsv2, Rsv3, Rsv4
FROM dbo.tmpTrn
WHERE CheckNo = @CheckNo AND TrnCode > 100 AND TrnCode < 190
  AND (TrnSeq IN (@TrnSeq, @DR_Root) OR RTRIM(ISNULL(Rsv1, '')) = @DR_RootText)
  AND (@DR_Reopened = 1
       OR EXISTS (SELECT 1 FROM dbo.tmpTrnInfo i WHERE i.TrnNo = tmpTrn.TrnSeq AND (i.PToCheck = 1 OR i.PToOrder = 1)));

IF OBJECT_ID(N'dbo.TrnActivities', N'U') IS NOT NULL
    EXEC sys.sp_executesql
        N'INSERT INTO dbo.TrnActivities (tTime, RVC, Cashier, CheckNo, ToCheckNo, TrnNo, ActCode, ActName, TrnAmount)
          SELECT GETDATE(), @RVCNo, @Cashier, CheckNo, CheckNo, TrnSeq, 9, ''VOID'', BaseTTL
          FROM dbo.tmpTrn
          WHERE CheckNo = @CheckNo AND TrnCode > 100 AND TrnCode < 190
            AND (TrnSeq IN (@TrnSeq, @DR_Root) OR RTRIM(ISNULL(Rsv1, '''')) = @DR_RootText);',
        N'@RVCNo INT, @Cashier NVARCHAR(10), @CheckNo NUMERIC(11,0), @TrnSeq NUMERIC(18,0), @DR_Root NUMERIC(18,0), @DR_RootText VARCHAR(50)',
        @RVCNo = @RVCNo, @Cashier = @Cashier, @CheckNo = @CheckNo, @TrnSeq = @TrnSeq, @DR_Root = @DR_Root, @DR_RootText = @DR_RootText;

DECLARE @DR_Lines TABLE (TrnSeq NUMERIC(18,0) PRIMARY KEY);
INSERT INTO @DR_Lines (TrnSeq)
SELECT TrnSeq FROM dbo.tmpTrn
WHERE CheckNo = @CheckNo AND TrnCode > 100 AND TrnCode < 190
  AND (TrnSeq IN (@TrnSeq, @DR_Root) OR RTRIM(ISNULL(Rsv1, '')) = @DR_RootText);
UPDATE dbo.tmpTrn SET DscRef = NULL WHERE CheckNo = @CheckNo AND DscRef IN (SELECT TrnSeq FROM @DR_Lines);
DELETE FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND TrnSeq IN (SELECT TrnSeq FROM @DR_Lines);

-- POS WIN (Glob_Add_Trn) re-totals with UpdateSUMTmpInvoice while TaxByIClass is off: UpdateTmpInvoice re-prices the
-- lines and takes a LastTrn number. A store that has not granted the procedure yet keeps UpdateTmpInvoice.
IF ISNULL((SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = 'TaxByIClass'), '0') IN ('', '0')
   AND HAS_PERMS_BY_NAME(N'dbo.UpdateSUMTmpInvoice', N'OBJECT', N'EXECUTE') = 1
    EXEC dbo.UpdateSUMTmpInvoice @CheckNo;
ELSE
    EXEC dbo.UpdateTmpInvoice @CheckNo;

SELECT 0 AS IsOut, 'ok' AS Reason,
       CAST(ISNULL((SELECT TotalBase FROM dbo.tmpInvoice WHERE CheckNo = @CheckNo), 0) AS DECIMAL(18,2)) AS CheckTotal;"#;
