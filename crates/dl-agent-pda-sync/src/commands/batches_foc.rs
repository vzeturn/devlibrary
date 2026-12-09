//! The SMILE_POS batch of `order.foc_settle` (RT-2107 slice 6). It follows the tender batch
//! ([`super::batches_money::TENDER_ADD`], which already writes the FOC tender as ItemCode '0') with the FOC rules of the
//! cloud settle (`PgFocRepository.AddFocPaymentAsync`): the code must be a `TransactionCode` of `TrnType` 110, the amount
//! may not exceed what the check owes, the line description is `label[/note]`. Every guard runs before the first write, so a
//! refusal writes nothing. The staff allowance is not read here (the cloud decides it).

/// `order.foc_settle`. Status row: `IsOut`, `Reason`, `TrnSeq` (the tender line written).
pub const FOC_SETTLE: &str = r#"SET NOCOUNT ON;

DECLARE @FS_Status INT;
SELECT @FS_Status = Status FROM dbo.tmpInvoice WITH (UPDLOCK, HOLDLOCK) WHERE CheckNo = @CheckNo AND RVC = @RVCNo;
IF @FS_Status IS NULL BEGIN SELECT 1 AS IsOut, 'check_not_found' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
IF @FS_Status <> 1 BEGIN SELECT 1 AS IsOut, 'bill_not_open' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

-- A FOC is a non cash/card tender: another settlement on the check locks it (SMILE: "There already another payment!").
IF EXISTS (SELECT 1 FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND TrnCode >= 200 AND TrnCode <> 810)
BEGIN SELECT 1 AS IsOut, 'tender_locked' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

IF NOT EXISTS (SELECT 1 FROM dbo.TransactionCode WHERE TrnCode = @TrnCode AND TrnSubCode = @TrnSub AND TrnType = 110)
BEGIN SELECT 1 AS IsOut, 'foc_code_invalid' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

DECLARE @FS_BaseDecDiv NUMERIC(18,2);
SELECT @FS_BaseDecDiv = DecDiv FROM dbo.CurrencyDef WHERE CrCode = 1;
IF ISNULL(@FS_BaseDecDiv, 0) = 0 SET @FS_BaseDecDiv = 1;

DECLARE @FS_Amount NUMERIC(16,0) = ROUND(@Amount * @FS_BaseDecDiv, 0);
DECLARE @FS_Due NUMERIC(18,0) = (SELECT ISNULL(SUM(BaseTTL), 0) FROM dbo.tmpTrn WHERE CheckNo = @CheckNo);
IF @FS_Amount > @FS_Due
BEGIN SELECT 1 AS IsOut, 'foc_over_due' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

DECLARE @FS_IYear INT, @FS_IMonth INT, @FS_IDay INT;
SELECT @FS_IYear = IYear, @FS_IMonth = IMonth, @FS_IDay = IDay FROM dbo.tmpInvoice WHERE CheckNo = @CheckNo;

DECLARE @FS_PMode VARCHAR(30), @FS_PType VARCHAR(20);
SELECT TOP 1
    @FS_PMode = LTRIM(RTRIM(pm.PMode)),
    @FS_PType = NULLIF(LTRIM(RTRIM(CONVERT(VARCHAR(20), pm.TrnCode))), '')
FROM dbo.PaymentMode pm
WHERE UPPER(LTRIM(RTRIM(pm.PType))) = 'FOC' OR UPPER(LTRIM(RTRIM(pm.PMode))) = 'FOC';

DECLARE @FS_NewSeq TABLE (v BIGINT);
DECLARE @FS_ParaStr BIGINT;
INSERT INTO @FS_NewSeq (v) EXEC dbo.GetRVCSeqNumber 'LastTrn', @RVCNo, @Cashier, '';
SELECT @FS_ParaStr = v FROM @FS_NewSeq;

DECLARE @FS_TrnSeq NUMERIC(11,0) = CAST(@RVCNo AS BIGINT) * 100000000 + @FS_ParaStr;
DECLARE @FS_NegAmount NUMERIC(16,0) = -@FS_Amount;
DECLARE @FS_Desc NVARCHAR(100) = LEFT(CASE WHEN ISNULL(@Note, N'') = N'' THEN @Label ELSE @Label + N'/' + @Note END, 100);

INSERT INTO dbo.tmpTrn
    (NYear, NMonth, NDay, TrnSeq, CheckNo, TrnTime, Cashier, TrnCode, TrnSub,
     ItemCode, TrnDesc, ItemPrice, BaseSub, BaseTax, BaseTTL, TrnOrg, TrnBase, TrnPref,
     TrnQty, RVC, OrgCrCode, NewTrn, Refund, Status, OrderNo, OrgCheck, Rsv1)
VALUES
    (@FS_IYear, @FS_IMonth, @FS_IDay, @FS_TrnSeq, @CheckNo, GETDATE(), @Cashier, @TrnCode, @TrnSub,
     '0', LEFT(ISNULL(dbo.Unicode2TCVN(@FS_Desc), ''), 100), 0, 0, 0, @FS_NegAmount, @FS_NegAmount, @FS_NegAmount, 0,
     1, @RVCNo, 1, 1, 0, 1, 0, @CheckNo, LEFT(ISNULL(dbo.Unicode2TCVN(@Note), ''), 50));

DECLARE @FS_NewPay TABLE (v BIGINT);
DECLARE @FS_PaymentNo BIGINT;
INSERT INTO @FS_NewPay(v) EXEC dbo.GetRVCSeqNumber 'LastPayment', @RVCNo, @Cashier, '';
SELECT @FS_PaymentNo = v FROM @FS_NewPay;

INSERT INTO dbo.tmpPayment
    (PaymentNo, TrnNo, CheckNo, PayTime, Cashier, PmtCode, PmtApp, CrCode,
     PmtDesc, PmtRef, AmountORG, AmountBase, AmountPref, RVC, Status, PYear, PMonth, PDay)
VALUES
    (@FS_PaymentNo, @FS_TrnSeq, @CheckNo, GETDATE(), @Cashier, @TrnCode, 1, 1,
     'FOC', LEFT(ISNULL(@Note, N''), 30),
     @FS_Amount, @FS_Amount, 0,
     @RVCNo, 1, @FS_IYear, @FS_IMonth, @FS_IDay);

UPDATE dbo.tmpInvoice
   SET PaymentMode = ISNULL(@FS_PMode, 'FOC'),
       PaymentType = CASE WHEN ISNULL(@FS_PType, '') <> '' THEN @FS_PType ELSE PaymentType END,
       PaymentInfo = LEFT(ISNULL(@Note, N''), 50)
 WHERE CheckNo = @CheckNo;

-- POS WIN: gTaxByIClass ? UpdateTmpInvoice : UpdateSUMTmpInvoice (frmCheck.HideCheck 17099, GlobPara TaxByIClass 161451)
IF ISNULL(TRY_CONVERT(FLOAT, (SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = 'TaxByIClass')), 0) = 0
    AND OBJECT_ID(N'dbo.UpdateSUMTmpInvoice', N'P') IS NOT NULL
    AND HAS_PERMS_BY_NAME(N'dbo.UpdateSUMTmpInvoice', N'OBJECT', N'EXECUTE') = 1
    EXEC dbo.UpdateSUMTmpInvoice @CheckNo;
ELSE
    EXEC dbo.UpdateTmpInvoice @CheckNo;

SELECT 0 AS IsOut, 'ok' AS Reason, CAST(@FS_TrnSeq AS BIGINT) AS TrnSeq;"#;
