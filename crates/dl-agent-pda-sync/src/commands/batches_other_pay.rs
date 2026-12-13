//! The SMILE_POS batches of the tip and rounding verbs (RT-2107 S5). POS WIN parity is the contract: a tip is one
//! positive TrnCode 800 line (ItemCode 'TIP'), the rounding adjustment the single negative TrnCode 810 line, both
//! written like the tender line of [`super::batches_money::TENDER_ADD`] (the same `tmpTrn` columns, the sequence
//! from `GetRVCSeqNumber 'LastTrn'`, the amount scaled by the base `CurrencyDef.DecDiv`), then the re-total POS WIN runs:
//! `UpdateSUMTmpInvoice` while `TaxByIClass` is off, else `UpdateTmpInvoice`.
//! Unverified against a real store: the line columns beyond the tender's, and a store with no 800 / 810
//! `TransactionCode` row (refused `tender_not_configured`, nothing written).

/// `order.tip_add`: one tip line of `@Amount` (base currency) on an open check. The status row is
/// `IsOut, Reason, TrnSeq`.
pub const TIP_ADD: &str = r#"SET NOCOUNT ON;

DECLARE @TP_Status INT;
SELECT @TP_Status = Status FROM dbo.tmpInvoice WITH (UPDLOCK, HOLDLOCK) WHERE CheckNo = @CheckNo AND RVC = @RVCNo;
IF @TP_Status IS NULL BEGIN SELECT 1 AS IsOut, 'check_not_found' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
IF @TP_Status <> 1 BEGIN SELECT 1 AS IsOut, 'bill_not_open' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

IF NOT EXISTS (SELECT 1 FROM dbo.TransactionCode WHERE TrnCode = 800)
BEGIN SELECT 1 AS IsOut, 'tender_not_configured' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

DECLARE @TP_IYear INT, @TP_IMonth INT, @TP_IDay INT;
SELECT @TP_IYear = IYear, @TP_IMonth = IMonth, @TP_IDay = IDay FROM dbo.tmpInvoice WHERE CheckNo = @CheckNo;

DECLARE @TP_BaseDecDiv NUMERIC(18,2);
SELECT @TP_BaseDecDiv = DecDiv FROM dbo.CurrencyDef WHERE CrCode = 1;
IF ISNULL(@TP_BaseDecDiv, 0) = 0 SET @TP_BaseDecDiv = 1;

DECLARE @TP_Amount NUMERIC(16,0) = ROUND(@Amount * @TP_BaseDecDiv, 0);
IF @TP_Amount <= 0
BEGIN SELECT 1 AS IsOut, 'invalid_amount' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

-- The order round the tip belongs to: the latest round of the check's sale lines (1 when it has none).
DECLARE @TP_Round INT = ISNULL((SELECT MAX(OrderNo) FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND TrnCode < 200), 1);
IF @TP_Round < 1 SET @TP_Round = 1;

DECLARE @TP_NewSeq TABLE (v BIGINT);
DECLARE @TP_ParaStr BIGINT;
INSERT INTO @TP_NewSeq (v) EXEC dbo.GetRVCSeqNumber 'LastTrn', @RVCNo, @Cashier, '';
SELECT @TP_ParaStr = v FROM @TP_NewSeq;

DECLARE @TP_TrnSeq NUMERIC(11,0) = CAST(@RVCNo AS BIGINT) * 100000000 + @TP_ParaStr;

INSERT INTO dbo.tmpTrn
    (NYear, NMonth, NDay, TrnSeq, CheckNo, TrnTime, Cashier, TrnCode, TrnSub,
     ItemCode, TrnDesc, ItemPrice, BaseSub, BaseTax, BaseTTL, TrnOrg, TrnBase, TrnPref,
     TrnQty, RVC, OrgCrCode, NewTrn, Refund, Status, OrderNo, OrgCheck, Rsv1)
VALUES
    (@TP_IYear, @TP_IMonth, @TP_IDay, @TP_TrnSeq, @CheckNo, GETDATE(), @Cashier, 800, 0,
     'TIP', 'Tip', 0, 0, 0, @TP_Amount, @TP_Amount, @TP_Amount, 0,
     1, @RVCNo, 1, 1, 0, 1, @TP_Round, @CheckNo, '');

-- POS WIN (Glob_Add_Trn) re-totals with UpdateSUMTmpInvoice while TaxByIClass is off: UpdateTmpInvoice re-prices the
-- lines and takes a LastTrn number. A store that has not granted the procedure yet keeps UpdateTmpInvoice.
IF ISNULL((SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = 'TaxByIClass'), '0') IN ('', '0')
   AND HAS_PERMS_BY_NAME(N'dbo.UpdateSUMTmpInvoice', N'OBJECT', N'EXECUTE') = 1
    EXEC dbo.UpdateSUMTmpInvoice @CheckNo;
ELSE
    EXEC dbo.UpdateTmpInvoice @CheckNo;

SELECT 0 AS IsOut, 'ok' AS Reason, CAST(@TP_TrnSeq AS BIGINT) AS TrnSeq;"#;

/// `order.rounding_set`: replaces the check's TrnCode 810 line with a negative one of `@Amount` (base currency,
/// the signed adjustment as the cloud sends it); a NULL or zero `@Amount` just deletes it. The status row is
/// `IsOut, Reason, TrnSeq` (`TrnSeq` 0 when the line was cleared).
pub const ROUNDING_SET: &str = r#"SET NOCOUNT ON;

DECLARE @RS_Status INT;
SELECT @RS_Status = Status FROM dbo.tmpInvoice WITH (UPDLOCK, HOLDLOCK) WHERE CheckNo = @CheckNo AND RVC = @RVCNo;
IF @RS_Status IS NULL BEGIN SELECT 1 AS IsOut, 'check_not_found' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
IF @RS_Status <> 1 BEGIN SELECT 1 AS IsOut, 'bill_not_open' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

DECLARE @RS_BaseDecDiv NUMERIC(18,2);
SELECT @RS_BaseDecDiv = DecDiv FROM dbo.CurrencyDef WHERE CrCode = 1;
IF ISNULL(@RS_BaseDecDiv, 0) = 0 SET @RS_BaseDecDiv = 1;

DECLARE @RS_Adjust NUMERIC(16,0) = ISNULL(ROUND(@Amount * @RS_BaseDecDiv, 0), 0);

IF @RS_Adjust <> 0 AND NOT EXISTS (SELECT 1 FROM dbo.TransactionCode WHERE TrnCode = 810)
BEGIN SELECT 1 AS IsOut, 'tender_not_configured' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

DELETE FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND RVC = @RVCNo AND TrnCode = 810;

DECLARE @RS_TrnSeq NUMERIC(11,0) = 0;
IF @RS_Adjust <> 0
BEGIN
    DECLARE @RS_IYear INT, @RS_IMonth INT, @RS_IDay INT;
    SELECT @RS_IYear = IYear, @RS_IMonth = IMonth, @RS_IDay = IDay FROM dbo.tmpInvoice WHERE CheckNo = @CheckNo;

    DECLARE @RS_NewSeq TABLE (v BIGINT);
    DECLARE @RS_ParaStr BIGINT;
    INSERT INTO @RS_NewSeq (v) EXEC dbo.GetRVCSeqNumber 'LastTrn', @RVCNo, @Cashier, '';
    SELECT @RS_ParaStr = v FROM @RS_NewSeq;
    SET @RS_TrnSeq = CAST(@RVCNo AS BIGINT) * 100000000 + @RS_ParaStr;

    DECLARE @RS_Amount NUMERIC(16,0) = -@RS_Adjust;
    INSERT INTO dbo.tmpTrn
        (NYear, NMonth, NDay, TrnSeq, CheckNo, TrnTime, Cashier, TrnCode, TrnSub,
         ItemCode, TrnDesc, ItemPrice, BaseSub, BaseTax, BaseTTL, TrnOrg, TrnBase, TrnPref,
         TrnQty, RVC, OrgCrCode, NewTrn, Refund, Status, OrderNo, OrgCheck, Rsv1)
    VALUES
        (@RS_IYear, @RS_IMonth, @RS_IDay, @RS_TrnSeq, @CheckNo, GETDATE(), @Cashier, 810, 0,
         '0', 'Rounding Adjust', 0, 0, 0, @RS_Amount, @RS_Amount, @RS_Amount, 0,
         1, @RVCNo, 1, 1, 0, 1, 0, @CheckNo, '');
END;

-- POS WIN (Glob_Add_Trn) re-totals with UpdateSUMTmpInvoice while TaxByIClass is off: UpdateTmpInvoice re-prices the
-- lines and takes a LastTrn number. A store that has not granted the procedure yet keeps UpdateTmpInvoice.
IF ISNULL((SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = 'TaxByIClass'), '0') IN ('', '0')
   AND HAS_PERMS_BY_NAME(N'dbo.UpdateSUMTmpInvoice', N'OBJECT', N'EXECUTE') = 1
    EXEC dbo.UpdateSUMTmpInvoice @CheckNo;
ELSE
    EXEC dbo.UpdateTmpInvoice @CheckNo;

SELECT 0 AS IsOut, 'ok' AS Reason, CAST(@RS_TrnSeq AS BIGINT) AS TrnSeq;"#;
