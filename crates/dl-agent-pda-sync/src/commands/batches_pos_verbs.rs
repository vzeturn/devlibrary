//! The SMILE_POS batches of the RT-2107 verbs that follow `order.foc_settle` (specs in docs/pos-win-verbs): gift card
//! tender, foreign currency tender, deposit settle and the member points read. Every guard runs before the first write,
//! so a refusal writes nothing; each batch ends with a status row `IsOut, Reason, TrnSeq` (the points read: `Points`).

/// `order.giftcard_tender`: MoneyCardTrn 301 (value out of the card), the 720 tender line and, when the card is spent to
/// zero on a zero-balance-checkout card, the account checkout; shared card account lookup and business clock as `TOPUP_SQL`.
pub const GIFTCARD_TENDER: &str = r#"SET NOCOUNT ON;
DECLARE @GC_Status INT;
SELECT @GC_Status = Status FROM dbo.tmpInvoice WITH (UPDLOCK, HOLDLOCK) WHERE CheckNo = @CheckNo AND RVC = @RVCNo;
IF @GC_Status IS NULL BEGIN SELECT 1 AS IsOut, 'check_not_found' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
IF @GC_Status <> 1 BEGIN SELECT 1 AS IsOut, 'bill_not_open' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
IF UPPER(LEFT(LTRIM(@CardID), 4)) = 'ROOM' BEGIN SELECT 1 AS IsOut, 'giftcard_is_room' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
IF EXISTS (SELECT 1 FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND RVC = @RVCNo AND TrnCode >= 200 AND TrnCode NOT IN (720, 800, 810))
BEGIN SELECT 1 AS IsOut, 'tender_locked' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
DECLARE @MC_AccountNo BIGINT, @MC_AccountID VARCHAR(30), @MC_Status INT;
SELECT TOP 1 @MC_AccountNo = CAST(AccountNo AS BIGINT),
       @MC_AccountID = LTRIM(RTRIM(ISNULL(AccountID, ''))), @MC_Status = ISNULL(AccountStatus, 0)
  FROM dbo.MoneyCardAccount WITH (UPDLOCK, HOLDLOCK)
 WHERE CardID = @CardID AND AccountStatus < 9
 ORDER BY AccountNo DESC;
IF @MC_AccountNo IS NULL BEGIN SELECT 1 AS IsOut, 'moneycard_not_found' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
IF @MC_Status <> 0 OR @MC_AccountID = '' BEGIN SELECT 1 AS IsOut, 'moneycard_not_active' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
DECLARE @GC_Balance NUMERIC(19,4) = ISNULL((SELECT SUM(TrnAmount) FROM dbo.MoneyCardTrn WHERE AccountID = @MC_AccountID), 0);
IF @GC_Balance <= 0 BEGIN SELECT 1 AS IsOut, 'giftcard_no_balance' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
IF @Amount > @GC_Balance BEGIN SELECT 1 AS IsOut, 'giftcard_insufficient' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
DECLARE @GC_BaseDecDiv NUMERIC(18,2);
SELECT @GC_BaseDecDiv = DecDiv FROM dbo.CurrencyDef WHERE CrCode = 1;
IF ISNULL(@GC_BaseDecDiv, 0) = 0 SET @GC_BaseDecDiv = 1;
DECLARE @GC_Amount NUMERIC(16,0) = ROUND(@Amount * @GC_BaseDecDiv, 0);
DECLARE @GC_Due NUMERIC(18,0) = (SELECT ISNULL(SUM(BaseTTL), 0) FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND RVC = @RVCNo);
IF @GC_Amount > @GC_Due BEGIN SELECT 1 AS IsOut, 'giftcard_over_due' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

DECLARE @GC_IYear INT, @GC_IMonth INT, @GC_IDay INT;
SELECT @GC_IYear = IYear, @GC_IMonth = IMonth, @GC_IDay = IDay FROM dbo.tmpInvoice WHERE CheckNo = @CheckNo AND RVC = @RVCNo;
DECLARE @MC_Now DATETIME = GETDATE();
DECLARE @MC_IYear INT, @MC_IMonth INT, @MC_IDay INT;
SELECT @MC_IYear  = MAX(CASE WHEN ParaName = 'CurYear'  THEN CASE WHEN v.s = '' THEN 0 WHEN v.s NOT LIKE '%[^0-9]%' AND LEN(v.s) <= 9 THEN CAST(v.s AS INT) END END),
       @MC_IMonth = MAX(CASE WHEN ParaName = 'CurMonth' THEN CASE WHEN v.s = '' THEN 0 WHEN v.s NOT LIKE '%[^0-9]%' AND LEN(v.s) <= 9 THEN CAST(v.s AS INT) END END),
       @MC_IDay   = MAX(CASE WHEN ParaName = 'CurDay'   THEN CASE WHEN v.s = '' THEN 0 WHEN v.s NOT LIKE '%[^0-9]%' AND LEN(v.s) <= 9 THEN CAST(v.s AS INT) END END)
  FROM dbo.Para CROSS APPLY (SELECT LTRIM(RTRIM(ParaStr)) AS s) v
 WHERE RVC = @RVCNo AND ParaName IN ('CurYear', 'CurMonth', 'CurDay');
DECLARE @MC_TrnDay VARCHAR(8) = RIGHT('0000' + CAST(@MC_IYear AS VARCHAR(4)), 4) + RIGHT('00' + CAST(@MC_IMonth AS VARCHAR(2)), 2)
    + RIGHT('00' + CAST(@MC_IDay AS VARCHAR(2)), 2);
DECLARE @MC_TrnDate DATETIME = CASE WHEN ISDATE(@MC_TrnDay) = 1 THEN CAST(@MC_TrnDay AS DATETIME) ELSE CAST(CAST(@MC_Now AS DATE) AS DATETIME) END;
DECLARE @MC_Shift INT = ISNULL(NULLIF((SELECT TOP 1 mp.MealNo FROM dbo.MealPeriod mp WHERE mp.RVCNo = @RVCNo AND ((DATEPART(HOUR,GETDATE())*100+DATEPART(MINUTE,GETDATE())) BETWEEN mp.FromTime AND mp.ToTime OR (mp.ToTime < mp.FromTime AND (DATEPART(HOUR,GETDATE())*100+DATEPART(MINUTE,GETDATE())) < mp.ToTime) OR (mp.ToTime < mp.FromTime AND (DATEPART(HOUR,GETDATE())*100+DATEPART(MINUTE,GETDATE())) > mp.FromTime)) ORDER BY mp.MealNo), 0), 1);
IF @MC_Shift IS NULL OR @MC_Shift <= 0 SET @MC_Shift = 1;
DECLARE @GC_NewSeq TABLE (v BIGINT);
DECLARE @GC_ParaStr BIGINT;
INSERT INTO @GC_NewSeq (v) EXEC dbo.GetRVCSeqNumber 'LastTrn', @RVCNo, @Cashier, '';
SELECT @GC_ParaStr = v FROM @GC_NewSeq;
DECLARE @GC_TrnSeq NUMERIC(11,0) = CAST(@RVCNo AS BIGINT) * 100000000 + @GC_ParaStr;
DECLARE @GC_NegAmount NUMERIC(16,0) = -@GC_Amount;
DECLARE @GC_Name NVARCHAR(40) = ISNULL(NULLIF(LTRIM(RTRIM(@Note)), N''),
    ISNULL(NULLIF((SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = 'MCardName'), ''), N'Gift Card'));
DECLARE @GC_Desc NVARCHAR(100) = LEFT(@GC_Name + N' *' + RIGHT(RTRIM(@CardID), 4), 100);

INSERT INTO dbo.MoneyCardTrn (TrnType, RVC, CheckNo, Notes, TrnAmount, TrnTime, TrnDate, Cashier, ShiftNo, AccountID)
VALUES (301, @RVCNo, @CheckNo, CAST(@GC_TrnSeq AS VARCHAR(20)), -@Amount, @MC_Now, @MC_TrnDate, @Cashier, @MC_Shift, @MC_AccountID);
-- mdlMoneyCard.LocalAddTrn 472-476 reads the new MoneyCardTrn identity back; frmMoneyCardPay.cmdOK_Click 1590 uses 1 when none.
DECLARE @MC_TrnSeq BIGINT = ISNULL(CAST(SCOPE_IDENTITY() AS BIGINT), 0);
IF @MC_TrnSeq = 0 SET @MC_TrnSeq = 1;
-- StsCode1 = card balance after the draw (cmdOK_Click 1594, nCardBalance - num as text, no trailing zeros).
DECLARE @GC_BalanceAfter VARCHAR(40) = REPLACE(RTRIM(REPLACE(REPLACE(RTRIM(REPLACE(
    CAST(CAST(@GC_Balance - @Amount AS NUMERIC(19,4)) AS VARCHAR(40)), '0', ' ')), ' ', '0'), '.', ' ')), ' ', '.');

-- The 720 line as frmMoneyCardPay.cmdOK_Click 1594 calls Add_Trn and mdlMain.Glob_Add_Trn 2407-2450 writes it:
-- TrnQty 0, OrgCrCode 0, APref 0, StsCode1 balance after, StsCode2 AccountID, StsCode4 '' (void reason only), Rsv3 identity.
INSERT INTO dbo.tmpTrn
    (TrnSeq, CheckNo, OrgCheck, NewTrn, TrnTime, Cashier, TrnCode, TrnSub, ItemCode, ClassCode, GroupCode,
     ItemPrice, TrnDesc, OrgCrCode, TaxNo, SrcNo, STaxNo, TrnQty, TrnOrg, TrnBase, BaseSub, BaseTax, BaseSTax, BaseSrc, BaseTTL,
     NDay, NMonth, NYear, Refund, RVC, Status, OrderNo, TrnPref, OrgPrice,
     StsCode1, StsCode2, StsCode3, StsCode4, AuthorCashier, Rsv1, Rsv2, Rsv3, Rsv4)
VALUES
    (@GC_TrnSeq, @CheckNo, @CheckNo, 1, GETDATE(), @Cashier, 720, 0, 'GC', 0, 0,
     0, LEFT(ISNULL(dbo.Unicode2TCVN(@GC_Desc), ''), 100), 0, 0, 0, 0, 0, @GC_NegAmount, @GC_NegAmount, 0, 0, 0, 0, @GC_NegAmount,
     @GC_IDay, @GC_IMonth, @GC_IYear, 0, @RVCNo, 1, 0, 0, 0,
     @GC_BalanceAfter, @MC_AccountID, '', '', '', '', '', CAST(@MC_TrnSeq AS VARCHAR(20)), '');

IF @Amount = @GC_Balance
   AND ISNULL((SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = 'MCardCOZeroBal'), '0') = '1'
    UPDATE dbo.MoneyCardAccount
       SET AccountStatus = 9, CloseTime = @MC_Now, CloseBy = @Cashier, CloseOnShift = @MC_Shift
     WHERE AccountNo = @MC_AccountNo;

-- mdlMain.Glob_Add_Trn 2452-2455 re-totals with UpdateSUMTmpInvoice while TaxByIClass is off, as TENDER_ADD:
-- UpdateTmpInvoice re-prices and takes a LastTrn number. A store that has not granted it keeps the old proc.
IF ISNULL((SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = 'TaxByIClass'), '0') IN ('', '0')
   AND HAS_PERMS_BY_NAME(N'dbo.UpdateSUMTmpInvoice', N'OBJECT', N'EXECUTE') = 1
    EXEC dbo.UpdateSUMTmpInvoice @CheckNo;
ELSE
    EXEC dbo.UpdateTmpInvoice @CheckNo;
SELECT 0 AS IsOut, 'ok' AS Reason, CAST(@GC_TrnSeq AS BIGINT) AS TrnSeq;"#;

/// `order.deposit_settle`: brings the 304 deposit rows of a check to the required amount (take or release).
pub const DEPOSIT_SETTLE: &str = r#"SET NOCOUNT ON;
DECLARE @DP_Status INT;
SELECT @DP_Status = Status FROM dbo.tmpInvoice WITH (UPDLOCK, HOLDLOCK) WHERE CheckNo = @CheckNo AND RVC = @RVCNo;
IF @DP_Status IS NULL BEGIN SELECT 1 AS IsOut, 'check_not_found' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
IF @DP_Status <> 1 BEGIN SELECT 1 AS IsOut, 'bill_not_open' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
DECLARE @MC_AccountNo BIGINT, @MC_AccountID VARCHAR(30), @MC_Status INT;
SELECT TOP 1 @MC_AccountNo = CAST(AccountNo AS BIGINT),
       @MC_AccountID = LTRIM(RTRIM(ISNULL(AccountID, ''))), @MC_Status = ISNULL(AccountStatus, 0)
  FROM dbo.MoneyCardAccount WITH (UPDLOCK, HOLDLOCK)
 WHERE CardID = @CardID AND AccountStatus < 9
 ORDER BY AccountNo DESC;
IF @MC_AccountNo IS NULL BEGIN SELECT 1 AS IsOut, 'moneycard_not_found' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
IF @MC_Status <> 0 OR @MC_AccountID = '' BEGIN SELECT 1 AS IsOut, 'moneycard_not_active' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
DECLARE @DP_Required NUMERIC(19,4) = ISNULL((SELECT SUM(t.TrnQty * i.ICost) FROM dbo.tmpTrn t
    JOIN dbo.ItemDef i ON i.ICode = t.ItemCode WHERE t.CheckNo = @CheckNo AND t.TrnCode = 100), 0);
DECLARE @DP_Taken NUMERIC(19,4) = -ISNULL((SELECT SUM(TrnAmount) FROM dbo.MoneyCardTrn
    WHERE TrnType = 304 AND CheckNo = @CheckNo AND RVC = @RVCNo AND AccountID = @MC_AccountID), 0);
DECLARE @DP_Delta NUMERIC(19,4) = @DP_Required - @DP_Taken;
DECLARE @DP_Limit NUMERIC(19,4), @DP_CardDeposit NUMERIC(19,4);
SELECT @DP_Limit = ISNULL(CreditLimit, 0), @DP_CardDeposit = ISNULL(CardDeposit, 0)
  FROM dbo.MoneyCardAccount WHERE AccountNo = @MC_AccountNo;
IF @DP_Delta > 0 AND
   @DP_Limit + ISNULL((SELECT SUM(TrnAmount) FROM dbo.MoneyCardTrn WHERE AccountID = @MC_AccountID), 0) - @DP_CardDeposit - @DP_Delta <= 0
BEGIN SELECT 1 AS IsOut, 'card_under_limit' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
DECLARE @MC_Now DATETIME = GETDATE();
DECLARE @MC_IYear INT, @MC_IMonth INT, @MC_IDay INT;
SELECT @MC_IYear  = MAX(CASE WHEN ParaName = 'CurYear'  THEN CASE WHEN v.s = '' THEN 0 WHEN v.s NOT LIKE '%[^0-9]%' AND LEN(v.s) <= 9 THEN CAST(v.s AS INT) END END),
       @MC_IMonth = MAX(CASE WHEN ParaName = 'CurMonth' THEN CASE WHEN v.s = '' THEN 0 WHEN v.s NOT LIKE '%[^0-9]%' AND LEN(v.s) <= 9 THEN CAST(v.s AS INT) END END),
       @MC_IDay   = MAX(CASE WHEN ParaName = 'CurDay'   THEN CASE WHEN v.s = '' THEN 0 WHEN v.s NOT LIKE '%[^0-9]%' AND LEN(v.s) <= 9 THEN CAST(v.s AS INT) END END)
  FROM dbo.Para CROSS APPLY (SELECT LTRIM(RTRIM(ParaStr)) AS s) v
 WHERE RVC = @RVCNo AND ParaName IN ('CurYear', 'CurMonth', 'CurDay');
DECLARE @MC_TrnDay VARCHAR(8) = RIGHT('0000' + CAST(@MC_IYear AS VARCHAR(4)), 4) + RIGHT('00' + CAST(@MC_IMonth AS VARCHAR(2)), 2)
    + RIGHT('00' + CAST(@MC_IDay AS VARCHAR(2)), 2);
DECLARE @MC_TrnDate DATETIME = CASE WHEN ISDATE(@MC_TrnDay) = 1 THEN CAST(@MC_TrnDay AS DATETIME) ELSE CAST(CAST(@MC_Now AS DATE) AS DATETIME) END;
DECLARE @MC_Shift INT = ISNULL(NULLIF((SELECT TOP 1 mp.MealNo FROM dbo.MealPeriod mp WHERE mp.RVCNo = @RVCNo AND ((DATEPART(HOUR,GETDATE())*100+DATEPART(MINUTE,GETDATE())) BETWEEN mp.FromTime AND mp.ToTime OR (mp.ToTime < mp.FromTime AND (DATEPART(HOUR,GETDATE())*100+DATEPART(MINUTE,GETDATE())) < mp.ToTime) OR (mp.ToTime < mp.FromTime AND (DATEPART(HOUR,GETDATE())*100+DATEPART(MINUTE,GETDATE())) > mp.FromTime)) ORDER BY mp.MealNo), 0), 1);
IF @MC_Shift IS NULL OR @MC_Shift <= 0 SET @MC_Shift = 1;
DECLARE @DP_TrnSeq BIGINT = 0;
IF @DP_Delta <> 0
BEGIN
    INSERT INTO dbo.MoneyCardTrn (TrnType, RVC, CheckNo, Notes, TrnAmount, TrnTime, TrnDate, Cashier, ShiftNo, AccountID)
    VALUES (304, @RVCNo, @CheckNo, CASE WHEN @DP_Delta > 0 THEN 'Deposit' ELSE 'Deposit Release' END,
            -@DP_Delta, GETDATE(), @MC_TrnDate, @Cashier, 0, @MC_AccountID);
    SET @DP_TrnSeq = CAST(SCOPE_IDENTITY() AS BIGINT);
END;
SELECT 0 AS IsOut, 'ok' AS Reason, @DP_TrnSeq AS TrnSeq;"#;

/// `order.currency_tender`: the cash tender line plus the tmpPayment base, foreign and change rows.
pub const CURRENCY_TENDER: &str = r#"SET NOCOUNT ON;
DECLARE @CT_Status INT;
SELECT @CT_Status = Status FROM dbo.tmpInvoice WITH (UPDLOCK, HOLDLOCK) WHERE CheckNo = @CheckNo AND RVC = @RVCNo;
IF @CT_Status IS NULL BEGIN SELECT 1 AS IsOut, 'check_not_found' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
IF @CT_Status <> 1 BEGIN SELECT 1 AS IsOut, 'bill_not_open' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
IF EXISTS (SELECT 1 FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND RVC = @RVCNo AND TrnCode >= 200 AND TrnCode <> 810)
BEGIN SELECT 1 AS IsOut, 'tender_locked' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
DECLARE @CT_PMode VARCHAR(30);
SELECT TOP 1 @CT_PMode = LTRIM(RTRIM(PMode))
  FROM dbo.PaymentMode WHERE UPPER(LTRIM(RTRIM(PType))) = 'CASH';
IF @CT_PMode IS NULL BEGIN SELECT 1 AS IsOut, 'tender_not_configured' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
DECLARE @CT_BaseDecDiv NUMERIC(18,2), @CT_BaseCur VARCHAR(30);
SELECT @CT_BaseDecDiv = DecDiv, @CT_BaseCur = RTRIM(CrSymbol) FROM dbo.CurrencyDef WHERE CrCode = 1;
IF ISNULL(@CT_BaseDecDiv, 0) = 0 SET @CT_BaseDecDiv = 1;
DECLARE @CT_FDecDiv NUMERIC(18,2), @CT_FCur VARCHAR(30);
SELECT @CT_FDecDiv = DecDiv, @CT_FCur = RTRIM(CrSymbol) FROM dbo.CurrencyDef WHERE CrCode = @CrCode AND CrCode <> 1;
IF NOT EXISTS (SELECT 1 FROM dbo.CurrencyDef WHERE CrCode = @CrCode AND CrCode <> 1) BEGIN SELECT 1 AS IsOut, 'currency_unknown' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
IF ISNULL(@CT_FDecDiv, 0) = 0 SET @CT_FDecDiv = 1;
DECLARE @CT_Pay NUMERIC(16,0) = ROUND(@PayBase * @CT_BaseDecDiv, 0);
DECLARE @CT_Cash NUMERIC(16,0) = ROUND(@BaseCash * @CT_BaseDecDiv, 0);
DECLARE @CT_FBase NUMERIC(16,0) = ROUND(@ForeignBase * @CT_BaseDecDiv, 0);
DECLARE @CT_Change NUMERIC(16,0) = ROUND(@ChangeBase * @CT_BaseDecDiv, 0);
DECLARE @CT_FOrg NUMERIC(16,0) = ROUND(@ForeignAmount * @CT_FDecDiv, 0);
IF @CT_Cash + @CT_FBase - @CT_Change <> @CT_Pay BEGIN SELECT 1 AS IsOut, 'tender_unbalanced' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
DECLARE @CT_Due NUMERIC(18,0) = (SELECT ISNULL(SUM(BaseTTL), 0) FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND RVC = @RVCNo);
-- RT-3820 (order.tender_foreign only): foreign cash worth more than the amount due settles the bill and the excess is the base change,
-- as POS WIN's foreign payment form (one foreign tmpPayment of the whole amount, one change row PmtCode 210, the tender line = the due).
DECLARE @CT_PayB NUMERIC(24,6) = @PayBase, @CT_ChangeB NUMERIC(24,6) = @ChangeBase;
IF @CapToDue = 1 AND @CT_Cash = 0 AND @CT_Change = 0 AND @CT_Pay > @CT_Due
BEGIN
    SET @CT_Change = @CT_Pay - @CT_Due;
    SET @CT_Pay = @CT_Due;
    SET @CT_PayB = CAST(@CT_Pay AS NUMERIC(24,6)) / @CT_BaseDecDiv;
    SET @CT_ChangeB = CAST(@CT_Change AS NUMERIC(24,6)) / @CT_BaseDecDiv;
END;
IF @CT_Pay > @CT_Due BEGIN SELECT 1 AS IsOut, 'tender_over_due' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

DECLARE @CT_IYear INT, @CT_IMonth INT, @CT_IDay INT;
SELECT @CT_IYear = IYear, @CT_IMonth = IMonth, @CT_IDay = IDay FROM dbo.tmpInvoice WHERE CheckNo = @CheckNo AND RVC = @RVCNo;
DECLARE @CT_NewSeq TABLE (v BIGINT);
DECLARE @CT_ParaStr BIGINT;
INSERT INTO @CT_NewSeq (v) EXEC dbo.GetRVCSeqNumber 'LastTrn', @RVCNo, @Cashier, '';
SELECT @CT_ParaStr = v FROM @CT_NewSeq;
DECLARE @CT_TrnSeq NUMERIC(11,0) = CAST(@RVCNo AS BIGINT) * 100000000 + @CT_ParaStr;
DECLARE @CT_Neg NUMERIC(16,0) = -@CT_Pay;
-- Pref amounts as TENDER_ADD (frmPayment 102703-102719): CurrencyDef CrPref = 1, ExRate 0 = 1, DivideBase = divide; no row = base.
DECLARE @CT_PrefRate FLOAT, @CT_PrefDecNo INT, @CT_PrefDecDiv NUMERIC(18,2), @CT_PrefDiv BIT;
SELECT TOP 1 @CT_PrefRate = NULLIF(CAST(ExRate AS FLOAT), 0), @CT_PrefDecNo = DecNo, @CT_PrefDecDiv = NULLIF(DecDiv, 0),
       @CT_PrefDiv = CASE WHEN ISNULL(CAST(DivideBase AS INT), 0) <> 0 THEN 1 ELSE 0 END
  FROM dbo.CurrencyDef WHERE CrPref = 1;
DECLARE @CT_PrefFactor FLOAT = CASE WHEN @CT_PrefDiv = 1 THEN 1 / ISNULL(@CT_PrefRate, 1) ELSE ISNULL(@CT_PrefRate, 1) END;
DECLARE @CT_PrefPay NUMERIC(16,0) = ROUND(ROUND(@CT_PayB * @CT_PrefFactor, ISNULL(@CT_PrefDecNo, 4)) * ISNULL(@CT_PrefDecDiv, 1), 0);
DECLARE @CT_PrefCash NUMERIC(16,0) = ROUND(ROUND(@BaseCash * @CT_PrefFactor, ISNULL(@CT_PrefDecNo, 4)) * ISNULL(@CT_PrefDecDiv, 1), 0);
DECLARE @CT_PrefForeign NUMERIC(16,0) = ROUND(ROUND(@ForeignBase * @CT_PrefFactor, ISNULL(@CT_PrefDecNo, 4)) * ISNULL(@CT_PrefDecDiv, 1), 0);
DECLARE @CT_PrefChange NUMERIC(16,0) = ROUND(ROUND(@CT_ChangeB * @CT_PrefFactor, ISNULL(@CT_PrefDecNo, 4)) * ISNULL(@CT_PrefDecDiv, 1), 0);

-- Column values the spec leaves to Add_Trn follow Glob_Add_Trn 163150-163205 (as TENDER_ADD writes them).
INSERT INTO dbo.tmpTrn
    (NYear, NMonth, NDay, TrnSeq, CheckNo, TrnTime, Cashier, TrnCode, TrnSub,
     ItemCode, TrnDesc, ItemPrice, BaseSub, BaseTax, BaseTTL, TrnOrg, TrnBase, TrnPref,
     TrnQty, RVC, OrgCrCode, NewTrn, Refund, Status, OrderNo, OrgCheck, Rsv1,
     TaxNo, SrcNo, STaxNo, BaseSrc, BaseSTax, ClassCode, GroupCode, OrgPrice, AuthorCashier,
     StsCode1, StsCode2, StsCode3, StsCode4, Rsv2, Rsv3, Rsv4)
VALUES
    (@CT_IYear, @CT_IMonth, @CT_IDay, @CT_TrnSeq, @CheckNo, GETDATE(), @Cashier, 200, 0,
     '0', 'Cash Payment', 0, 0, 0, @CT_Neg, @CT_Neg, @CT_Neg, -@CT_PrefPay,
     0, @RVCNo, 0, 1, 0, 1, 0, @CheckNo, '',
     0, 0, 0, 0, 0, 0, 0, 0, '', '', '', '', '', '', '', '');

DECLARE @CT_PayNo TABLE (v BIGINT);
DECLARE @CT_PaymentNo BIGINT;
IF @CT_Cash > 0
BEGIN
DELETE FROM @CT_PayNo;
INSERT INTO @CT_PayNo(v) EXEC dbo.GetRVCSeqNumber 'LastPayment', @RVCNo, @Cashier, '';
SELECT @CT_PaymentNo = CAST(@RVCNo AS BIGINT) * 100000000 + v FROM @CT_PayNo;
INSERT INTO dbo.tmpPayment (PaymentNo, TrnNo, CheckNo, PayTime, Cashier, PmtCode, PmtApp, CrCode,
     PmtDesc, PmtRef, AmountORG, AmountBase, AmountPref, RVC, Status, PYear, PMonth, PDay)
VALUES (@CT_PaymentNo, @CT_TrnSeq, @CheckNo, GETDATE(), @Cashier, 200, 1, 1,
     LEFT(@CT_BaseCur, 30), '', @CT_Cash, @CT_Cash, @CT_PrefCash, @RVCNo, 1, @CT_IYear, @CT_IMonth, @CT_IDay);
END;
IF 1 = 1
BEGIN
DELETE FROM @CT_PayNo;
INSERT INTO @CT_PayNo(v) EXEC dbo.GetRVCSeqNumber 'LastPayment', @RVCNo, @Cashier, '';
SELECT @CT_PaymentNo = CAST(@RVCNo AS BIGINT) * 100000000 + v FROM @CT_PayNo;
INSERT INTO dbo.tmpPayment (PaymentNo, TrnNo, CheckNo, PayTime, Cashier, PmtCode, PmtApp, CrCode,
     PmtDesc, PmtRef, AmountORG, AmountBase, AmountPref, RVC, Status, PYear, PMonth, PDay)
VALUES (@CT_PaymentNo, @CT_TrnSeq, @CheckNo, GETDATE(), @Cashier, 200, 1, @CrCode,
     LEFT(@CT_FCur, 30), '', @CT_FOrg, @CT_FBase, @CT_PrefForeign, @RVCNo, 1, @CT_IYear, @CT_IMonth, @CT_IDay);
END;
IF @CT_Change > 0
BEGIN
DELETE FROM @CT_PayNo;
INSERT INTO @CT_PayNo(v) EXEC dbo.GetRVCSeqNumber 'LastPayment', @RVCNo, @Cashier, '';
SELECT @CT_PaymentNo = CAST(@RVCNo AS BIGINT) * 100000000 + v FROM @CT_PayNo;
INSERT INTO dbo.tmpPayment (PaymentNo, TrnNo, CheckNo, PayTime, Cashier, PmtCode, PmtApp, CrCode,
     PmtDesc, PmtRef, AmountORG, AmountBase, AmountPref, RVC, Status, PYear, PMonth, PDay)
VALUES (@CT_PaymentNo, @CT_TrnSeq, @CheckNo, GETDATE(), @Cashier, 210, 1, 1,
     LEFT(@CT_BaseCur, 30), '', -@CT_Change, -@CT_Change, -@CT_PrefChange, @RVCNo, 1, @CT_IYear, @CT_IMonth, @CT_IDay);
END;
UPDATE dbo.tmpInvoice
   SET PaymentMode = @CT_PMode
 WHERE CheckNo = @CheckNo AND RVC = @RVCNo;
-- POS WIN (Glob_Add_Trn) re-totals with UpdateSUMTmpInvoice while TaxByIClass is off (as TENDER_ADD; RT-3222): UpdateTmpInvoice
-- re-prices the lines (*R columns 0.00 where POS WIN leaves NULL) and takes a LastTrn number. A store without the grant keeps UpdateTmpInvoice.
IF ISNULL((SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = 'TaxByIClass'), '0') IN ('', '0')
   AND HAS_PERMS_BY_NAME(N'dbo.UpdateSUMTmpInvoice', N'OBJECT', N'EXECUTE') = 1
    EXEC dbo.UpdateSUMTmpInvoice @CheckNo;
ELSE
    EXEC dbo.UpdateTmpInvoice @CheckNo;
SELECT 0 AS IsOut, 'ok' AS Reason, CAST(@CT_TrnSeq AS BIGINT) AS TrnSeq;"#;

/// `member.points_balance`: `SUM(MemberPoint.Point)` of a member (POS WIN `frmMemberInfo`); read only.
pub const POINTS_BALANCE: &str = r#"SET NOCOUNT ON;
IF OBJECT_ID('dbo.MemberPoint') IS NULL
BEGIN SELECT 1 AS IsOut, 'member_points_unavailable' AS Reason, CAST(0 AS DECIMAL(18,2)) AS Points; RETURN; END;
IF NOT EXISTS (SELECT 1 FROM dbo.MemberList WHERE MemberID = @MemberID AND MemberSubID = 0)
BEGIN SELECT 1 AS IsOut, 'member_not_found' AS Reason, CAST(0 AS DECIMAL(18,2)) AS Points; RETURN; END;
SELECT 0 AS IsOut, 'ok' AS Reason, CAST(ISNULL(SUM(Point), 0) AS DECIMAL(18,2)) AS Points
  FROM dbo.MemberPoint WHERE MemberID = @MemberID;"#;

/// RT-3816 `order.tender_deposit`: the PDA site_sync deposit tender on an open check. The PaymentMode is the cloud's: PMode
/// 'DEPOSIT' first, else PNo 31. The row is the non-cash branch of `TENDER_ADD` (one tmpTrn line, no tmpPayment, the header
/// updated); an amount above what the check still owes is refused before any write.
pub const TENDER_DEPOSIT: &str = r#"SET NOCOUNT ON;

DECLARE @DT_Status INT;
SELECT @DT_Status = Status FROM dbo.tmpInvoice WITH (UPDLOCK, HOLDLOCK) WHERE CheckNo = @CheckNo AND RVC = @RVCNo;
IF @DT_Status IS NULL BEGIN SELECT 1 AS IsOut, 'check_not_found' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
IF @DT_Status <> 1 BEGIN SELECT 1 AS IsOut, 'bill_not_open' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

IF EXISTS (SELECT 1 FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND RVC = @RVCNo AND TrnCode >= 200 AND TrnCode <> 810)
BEGIN SELECT 1 AS IsOut, 'tender_locked' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

-- The cloud's deposit PaymentMode: PMode 'DEPOSIT' (any case) first, else PNo 31.
DECLARE @TrnCode DECIMAL(18,0);
DECLARE @TrnSub  DECIMAL(18,0) = 0;
DECLARE @DT_PMode VARCHAR(30), @DT_PType VARCHAR(20);
SELECT TOP 1
    @TrnCode  = COALESCE(NULLIF(pm.TrnCode, 0), NULLIF(pm.ZeroPayment, 0)),
    @TrnSub   = ISNULL(pm.TrnSub, 0),
    @DT_PMode = LTRIM(RTRIM(pm.PMode)),
    @DT_PType = LTRIM(RTRIM(pm.PType))
FROM dbo.PaymentMode pm
WHERE UPPER(LTRIM(RTRIM(pm.PMode))) = 'DEPOSIT' OR pm.PNo = 31
ORDER BY CASE WHEN UPPER(LTRIM(RTRIM(pm.PMode))) = 'DEPOSIT' THEN 0 ELSE 1 END, pm.PNo;
IF @DT_PMode IS NULL
BEGIN SELECT 1 AS IsOut, 'tender_not_configured' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

-- The cloud's settlement code wins when it is a settlement code of this store (as TENDER_ADD, RT-1297).
IF @CfgTrnCode IS NOT NULL
BEGIN
    IF NOT EXISTS (SELECT 1 FROM dbo.TransactionCode WHERE TrnCode = @CfgTrnCode AND TrnType >= 100)
    BEGIN SELECT 1 AS IsOut, 'tender_not_configured' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
    SET @TrnCode = @CfgTrnCode;
    SET @TrnSub  = ISNULL(@CfgTrnSub, 0);
END;
-- A tender code is 200 or above (the cloud's PaymentTrnCodeNotConfigured).
IF @TrnCode IS NULL OR @TrnCode < 200
BEGIN SELECT 1 AS IsOut, 'tender_not_configured' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;

DECLARE @DT_IYear INT, @DT_IMonth INT, @DT_IDay INT;
SELECT @DT_IYear = IYear, @DT_IMonth = IMonth, @DT_IDay = IDay FROM dbo.tmpInvoice WHERE CheckNo = @CheckNo AND RVC = @RVCNo;

DECLARE @DT_BaseDecDiv NUMERIC(18,2);
SELECT @DT_BaseDecDiv = DecDiv FROM dbo.CurrencyDef WHERE CrCode = 1;
IF ISNULL(@DT_BaseDecDiv, 0) = 0 SET @DT_BaseDecDiv = 1;

DECLARE @DT_Amount NUMERIC(16,0) = ROUND(@Amount * @DT_BaseDecDiv, 0);
DECLARE @DT_Due NUMERIC(18,0) = (SELECT ISNULL(SUM(BaseTTL), 0) FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND RVC = @RVCNo);
IF @DT_Amount > @DT_Due
BEGIN SELECT 1 AS IsOut, 'amount_exceeds_due' AS Reason, CAST(0 AS BIGINT) AS TrnSeq; RETURN; END;
SET @DT_Amount = -@DT_Amount;

DECLARE @DT_NewSeq TABLE (v BIGINT);
DECLARE @DT_ParaStr BIGINT;
INSERT INTO @DT_NewSeq (v) EXEC dbo.GetRVCSeqNumber 'LastTrn', @RVCNo, @Cashier, '';
SELECT @DT_ParaStr = v FROM @DT_NewSeq;
DECLARE @DT_TrnSeq NUMERIC(11,0) = CAST(@RVCNo AS BIGINT) * 100000000 + @DT_ParaStr;

DECLARE @DT_Label VARCHAR(20) = CASE WHEN ISNULL(@DT_PType, '') = '' THEN 'DEPOSIT' ELSE @DT_PType END;

INSERT INTO dbo.tmpTrn
    (NYear, NMonth, NDay, TrnSeq, CheckNo, TrnTime, Cashier, TrnCode, TrnSub,
     ItemCode, TrnDesc, ItemPrice, BaseSub, BaseTax, BaseTTL, TrnOrg, TrnBase, TrnPref,
     TrnQty, RVC, OrgCrCode, NewTrn, Refund, Status, OrderNo, OrgCheck, Rsv1,
     TaxNo, SrcNo, STaxNo, BaseSrc, BaseSTax, ClassCode, GroupCode, OrgPrice, AuthorCashier,
     StsCode1, StsCode2, StsCode3, StsCode4, Rsv2, Rsv3, Rsv4)
VALUES
    (@DT_IYear, @DT_IMonth, @DT_IDay, @DT_TrnSeq, @CheckNo, GETDATE(), @Cashier, @TrnCode, @TrnSub,
     LEFT(@DT_Label, 12), LEFT(RTRIM(@DT_Label), 255), 0, 0, 0, @DT_Amount, @DT_Amount, @DT_Amount, 0,
     1, @RVCNo, 1, 1, 0, 1, 0, @CheckNo, LEFT(ISNULL(dbo.Unicode2TCVN(@Reference), ''), 50),
     0, 0, 0, 0, 0, 0, 0, 0, '', '', '', '', '', '', '', '');

-- POS WIN header of a non-cash tender: the mode's PMode and PType, the reference as the payment info.
UPDATE dbo.tmpInvoice
   SET PaymentMode = @DT_PMode,
       PaymentType = CASE WHEN ISNULL(@DT_PType, '') <> '' THEN @DT_PType ELSE PaymentType END,
       PaymentInfo = LEFT(ISNULL(@Reference, N''), 50)
 WHERE CheckNo = @CheckNo AND RVC = @RVCNo;

-- As TENDER_ADD: re-total like POS WIN (UpdateSUMTmpInvoice while TaxByIClass is off and the procedure is granted).
IF ISNULL((SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = 'TaxByIClass'), '0') IN ('', '0')
   AND HAS_PERMS_BY_NAME(N'dbo.UpdateSUMTmpInvoice', N'OBJECT', N'EXECUTE') = 1
    EXEC dbo.UpdateSUMTmpInvoice @CheckNo;
ELSE
    EXEC dbo.UpdateTmpInvoice @CheckNo;

SELECT 0 AS IsOut, 'ok' AS Reason, CAST(@DT_TrnSeq AS BIGINT) AS TrnSeq;"#;
