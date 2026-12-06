//! `order.check_void_closed` (RT-2107): POS WIN 6.091's void of a closed check, replayed statement by statement in ONE store
//! transaction (docs/superpowers/specs/2026-12-06-rt-2107-void-closed-check-spec.md, decompiled `SMILE POS Win.exe`). POS WIN has
//! no single "void closed check" operation: the cashier re-opens the bill (`mdlMain.ReOpenCheck`, section 3.1), voids every line
//! payments first (`frmCheck.cmdVoid_Click`, section 3.2) and leaves the empty bill (`frmCheck.HideCheck`, section 3.3), which
//! archives the header to `InvoiceCxl` with `PaymentMode = 'Z_CANCEL'`. POS WIN runs those as three non-atomic steps; here they
//! are one batch after `SAVE TRANSACTION VC_Void` that fails closed: every guard runs before the first write, a Front Office or a
//! late refusal rolls back to the savepoint, and any SQL error fails the command's transaction, so nothing is written.
//!
//! The re-open part is `order.check_reopen`'s own ([`super::batches_folio`]: `reopen_member_gate`, `reopen_moves`,
//! `post_to_smile` with `@PS_Sign = -1`, `reopen_member_points`). Refused before any write (POS WIN's own preconditions, or a
//! side effect the agent cannot replay): `reopen_not_allowed` (`GlobPara AllowReOpenChk` 0 or absent), `permission_denied` (no
//! `ClerkPermission` `PT_ReOpen` or `PT_CanVoid` row for the cashier, who is also the approver), `check_not_current_day` (not the
//! outlet's business date), `shift4_card_void` (a card line with a Shift4 invoice: `CCVoidInvoice` is a gateway call),
//! `money_card_remote` (`GlobPara MCardURL`: web command M07), `food_court_unsupported` (deposit release state lives in the POS
//! WIN form), `ar_db_unreachable`, `member_db_unreachable`, `schema_unsupported`. Deviations from POS WIN, all toward safety:
//! the `StsCode3`-children delete is scoped to the check (POS WIN's is not), the reason is a parameter (POS WIN concatenates it)
//! cut to the width of `VoidTrn.StsCode1`, and the kitchen void ticket (Send Order exit only) is not printed.

use super::batches_folio::{post_to_smile, reopen_member_gate, reopen_member_points, reopen_moves};

/// `order.check_void_closed`. Parameters `@RVCNo`, `@CheckNo`, `@Cashier`, `@Reason`. Status row: `IsOut`, `Reason`,
/// `FolioReversed`, `FolioNum`, `ReversedLines`, `ReversedAmount`, `VoidedLines`, `VoidedTotal`.
pub const CHECK_VOID_CLOSED: &str = concat!(
    r#"SET NOCOUNT ON;

DECLARE @ReopenBy NVARCHAR(50) = @Cashier, @RO_Why VARCHAR(40) = NULL;
IF @@TRANCOUNT = 0
    SET @RO_Why = 'folio_reverse_required';
IF @RO_Why IS NULL AND (EXISTS (SELECT 1 FROM dbo.tmpInvoice WITH (UPDLOCK, HOLDLOCK) WHERE CheckNo = @CheckNo)
                        OR EXISTS (SELECT 1 FROM dbo.tmpTrn WITH (UPDLOCK, HOLDLOCK) WHERE CheckNo = @CheckNo))
    SET @RO_Why = 'check_not_closed';
IF @RO_Why IS NULL AND NOT EXISTS (SELECT 1 FROM dbo.Invoice WITH (UPDLOCK, HOLDLOCK) WHERE CheckNo = @CheckNo AND RVC = @RVCNo)
    SET @RO_Why = 'check_not_found';
-- The line archive and the cancelled-header archive are where POS WIN keeps a voided bill (VoidTrn, InvoiceCxl).
IF @RO_Why IS NULL AND (OBJECT_ID(N'dbo.VoidTrn', N'U') IS NULL OR OBJECT_ID(N'dbo.InvoiceCxl', N'U') IS NULL)
    SET @RO_Why = 'schema_unsupported';

-- ReOpenCheck: GlobPara AllowReOpenChk <> 0 (get_GlobalPara default "0") and the clerk's PT_ReOpen row (mdlMain.cs:3325, 1946-1984).
IF @RO_Why IS NULL
   AND ISNULL((SELECT CASE WHEN q.s LIKE '%[0-9]%' AND q.s NOT LIKE '%.%.%' AND q.s NOT LIKE '%[^0-9.-]%' AND q.s NOT LIKE '_%-%'
                    THEN CAST(q.s AS FLOAT) END FROM (SELECT LTRIM(RTRIM((SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = 'AllowReOpenChk'))) AS s) q), 0) = 0
    SET @RO_Why = 'reopen_not_allowed';
-- cmdVoid_Click on a re-opened check always asks frmVoidReason: the clerk's own PT_CanVoid makes the clerk the approver (frmVoidReason.cs:1049-1060).
IF @RO_Why IS NULL
   AND (NOT EXISTS (SELECT 1 FROM dbo.ClerkPermission WHERE ClerkID = @Cashier AND FunctionID = 'PT_ReOpen')
        OR NOT EXISTS (SELECT 1 FROM dbo.ClerkPermission WHERE ClerkID = @Cashier AND FunctionID = 'PT_CanVoid'))
    SET @RO_Why = 'permission_denied';

-- Only a check of the outlet's current POS business date can be re-opened (frmTable, RVCPara CurYear/CurMonth/CurDay, default today).
DECLARE @VC_Y INT, @VC_M INT, @VC_D INT;
SELECT @VC_Y = MAX(CASE WHEN ParaName = 'CurYear' THEN CASE WHEN LTRIM(RTRIM(ParaStr)) NOT LIKE '%[^0-9]%' AND LEN(LTRIM(RTRIM(ParaStr))) BETWEEN 1 AND 9 THEN CAST(LTRIM(RTRIM(ParaStr)) AS INT) END END),
       @VC_M = MAX(CASE WHEN ParaName = 'CurMonth' THEN CASE WHEN LTRIM(RTRIM(ParaStr)) NOT LIKE '%[^0-9]%' AND LEN(LTRIM(RTRIM(ParaStr))) BETWEEN 1 AND 9 THEN CAST(LTRIM(RTRIM(ParaStr)) AS INT) END END),
       @VC_D = MAX(CASE WHEN ParaName = 'CurDay' THEN CASE WHEN LTRIM(RTRIM(ParaStr)) NOT LIKE '%[^0-9]%' AND LEN(LTRIM(RTRIM(ParaStr))) BETWEEN 1 AND 9 THEN CAST(LTRIM(RTRIM(ParaStr)) AS INT) END END)
FROM dbo.Para WHERE RVC = @RVCNo AND ParaName IN ('CurYear', 'CurMonth', 'CurDay');
SELECT @VC_Y = ISNULL(@VC_Y, YEAR(GETDATE())), @VC_M = ISNULL(@VC_M, MONTH(GETDATE())), @VC_D = ISNULL(@VC_D, DAY(GETDATE()));
IF @RO_Why IS NULL
   AND NOT EXISTS (SELECT 1 FROM dbo.Invoice WHERE CheckNo = @CheckNo AND RVC = @RVCNo AND IYear = @VC_Y AND IMonth = @VC_M AND IDay = @VC_D)
    SET @RO_Why = 'check_not_current_day';

-- Food court mode (RVCPara, else GlobPara FoodCourtMode): V21/H2 release card deposits the POS WIN form holds; not replayed.
IF @RO_Why IS NULL
   AND ISNULL((SELECT CASE WHEN q.s LIKE '%[0-9]%' AND q.s NOT LIKE '%.%.%' AND q.s NOT LIKE '%[^0-9.-]%' AND q.s NOT LIKE '_%-%'
                    THEN CAST(q.s AS FLOAT) END FROM (SELECT LTRIM(RTRIM(ISNULL((SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.Para WHERE RVC = @RVCNo AND ParaName = 'FoodCourtMode'),
                                        (SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = 'FoodCourtMode')))) AS s) q), 0) <> 0
    SET @RO_Why = 'food_court_unsupported';

-- V28: a card line (TrnCode 400) with a Shift4 invoice (Val(StsCode4) > 0) is voided at the gateway when the workstation's
-- WSPara CCInterface is 'shift4'. The agent has no workstation: any workstation on Shift4, or a WSPara it cannot read, refuses.
DECLARE @VC_Sql NVARCHAR(MAX), @VC_Hit INT = 0;
IF @RO_Why IS NULL
   AND EXISTS (SELECT 1 FROM dbo.Trn WHERE CheckNo = @CheckNo AND TrnCode = 400 AND ISNULL((SELECT CASE WHEN q.s LIKE '%[0-9]%' AND q.s NOT LIKE '%.%.%' AND q.s NOT LIKE '%[^0-9.-]%' AND q.s NOT LIKE '_%-%'
                    THEN CAST(q.s AS FLOAT) END FROM (SELECT LTRIM(RTRIM(StsCode4)) AS s) q), 0) > 0)
BEGIN
    IF COL_LENGTH(N'dbo.WSPara', N'ParaName') IS NULL OR COL_LENGTH(N'dbo.WSPara', N'ParaStr') IS NULL
        SET @RO_Why = 'shift4_card_void';
    IF @RO_Why IS NULL
    BEGIN
        EXEC sp_executesql N'SELECT @VC_Hit = COUNT(*) FROM dbo.WSPara WHERE ParaName = ''CCInterface'' AND LOWER(LTRIM(RTRIM(ParaStr))) = ''shift4'';',
            N'@VC_Hit INT OUTPUT', @VC_Hit = @VC_Hit OUTPUT;
        IF @VC_Hit > 0 SET @RO_Why = 'shift4_card_void';
    END;
END;

-- V3: a money-card line (Val(Rsv3) > 0). Remote mode (GlobPara MCardURL) voids through web command M07: refused. Local mode
-- negates the card's MoneyCardTrn row, which needs the vendor columns.
IF @RO_Why IS NULL
   AND EXISTS (SELECT 1 FROM dbo.Trn WHERE CheckNo = @CheckNo AND ISNULL((SELECT CASE WHEN q.s LIKE '%[0-9]%' AND q.s NOT LIKE '%.%.%' AND q.s NOT LIKE '%[^0-9.-]%' AND q.s NOT LIKE '_%-%'
                    THEN CAST(q.s AS FLOAT) END FROM (SELECT LTRIM(RTRIM(Rsv3)) AS s) q), 0) > 0)
BEGIN
    IF ISNULL((SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = 'MCardURL'), '') <> ''
        SET @RO_Why = 'money_card_remote';
    IF @RO_Why IS NULL
       AND EXISTS (SELECT 1 FROM (VALUES (N'TrnSeq'), (N'AccountID'), (N'TrnType'), (N'TrnAmount'), (N'RVC'), (N'CheckNo'), (N'Notes'),
                                         (N'TrnTime'), (N'TrnDate'), (N'Cashier'), (N'ShiftNo'), (N'VoidID')) v (c)
                   WHERE COL_LENGTH(N'dbo.MoneyCardTrn', v.c) IS NULL)
        SET @RO_Why = 'schema_unsupported';
END;

-- V24: an A/R or MCARD tender (TrnCode 300) deletes its unapplied A/R invoice in GlobPara ARDatabase (DeleteARInvoice,
-- mdlMain.cs:974-1017) unless GlobPara ARNotPostToDB = 1. The A/R database must be there to replay it.
DECLARE @VC_ArOn BIT = 0, @VC_ArDb NVARCHAR(128), @VC_AR NVARCHAR(300) = NULL;
IF @RO_Why IS NULL AND EXISTS (SELECT 1 FROM dbo.Trn WHERE CheckNo = @CheckNo AND TrnCode = 300)
   AND ISNULL((SELECT CASE WHEN q.s LIKE '%[0-9]%' AND q.s NOT LIKE '%.%.%' AND q.s NOT LIKE '%[^0-9.-]%' AND q.s NOT LIKE '_%-%'
                    THEN CAST(q.s AS FLOAT) END FROM (SELECT LTRIM(RTRIM((SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = 'ARNotPostToDB'))) AS s) q), 0) <> 1
BEGIN
    SET @VC_ArOn = 1;
    SET @VC_ArDb = ISNULL((SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = 'ARDatabase'), '');
    IF @VC_ArDb = '' SET @VC_AR = N'dbo.';
    IF @VC_ArDb <> '' AND @VC_ArDb NOT LIKE '%[^A-Za-z0-9_]%' AND ISNULL(HAS_DBACCESS(@VC_ArDb), 0) = 1
        SET @VC_AR = QUOTENAME(@VC_ArDb) + N'.dbo.';
    IF @VC_AR IS NULL OR OBJECT_ID(@VC_AR + N'ARInvoicePayment', N'U') IS NULL OR OBJECT_ID(@VC_AR + N'ARTransactionDetail', N'U') IS NULL
       OR OBJECT_ID(@VC_AR + N'ARUpdateMasterBalance', N'P') IS NULL
        SET @RO_Why = 'ar_db_unreachable';
END;

"#,
    reopen_member_gate!(),
    r#"
IF @RO_Why IS NOT NULL
BEGIN
    SELECT 1 AS IsOut, @RO_Why AS Reason, 0 AS FolioReversed, CAST(0 AS BIGINT) AS FolioNum, 0 AS ReversedLines,
           CAST(0 AS DECIMAL(18,2)) AS ReversedAmount, 0 AS VoidedLines, CAST(0 AS DECIMAL(18,2)) AS VoidedTotal;
    RETURN;
END;

DECLARE @VC_Total DECIMAL(18,2) = ISNULL((SELECT TOP 1 TotalBase FROM dbo.Invoice WHERE CheckNo = @CheckNo AND RVC = @RVCNo), 0);

SAVE TRANSACTION VC_Void;

-- Step 1, ReOpenCheck (R1-R19): as order.check_reopen.
"#,
    reopen_moves!(),
    post_to_smile!(),
    r#"
IF @PS_Fail = 1
BEGIN
    ROLLBACK TRANSACTION VC_Void;
    SELECT 1 AS IsOut, @PS_Why AS Reason, 0 AS FolioReversed, CAST(0 AS BIGINT) AS FolioNum, 0 AS ReversedLines,
           CAST(0 AS DECIMAL(18,2)) AS ReversedAmount, 0 AS VoidedLines, CAST(0 AS DECIMAL(18,2)) AS VoidedTotal;
    RETURN;
END;
IF @PS_n > 0 UPDATE dbo.tmpInvoice SET MealPeriod = @PS_Meal WHERE CheckNo = @CheckNo;

"#,
    reopen_member_points!(),
    r#"
-- R20: CallShowCheck opens the check in CheckOpenLog (frmCheck.cs:4775-4819); H3 closes that row when the empty bill is left.
DECLARE @VC_Open NUMERIC(18,0) = NULL;
IF OBJECT_ID(N'dbo.checkopenlog', N'U') IS NOT NULL
BEGIN
    INSERT INTO dbo.checkopenlog (RVC, CheckNo, OpenBy, OpenTime, isOpen, OpenPC, LastAction)
    VALUES (@RVCNo, @CheckNo, @Cashier, GETDATE(), 1, 'PDA', GETDATE());
    SET @VC_Open = SCOPE_IDENTITY();
END;

-- Step 2, cmdVoid_Click on every line of the re-opened check (V1-V27), one parent line at a time in the order the UI enforces:
-- payment-type lines (TrnCode > 110, not 190) first, then 190, then discounts (110), then items (100), the highest TrnSeq first.
-- A child (Rsv1 or StsCode3 naming a live line of the check) or a refund line goes with its parent. Reason, approver and clerk:
-- StsCode1 = the reason, AuthorCashier = Cashier = the clerk (own PT_CanVoid), StsCode3 = the void time; NYear/NMonth/NDay the
-- business date and ShiftPeriod the current meal period (gMealPeriod), as POS WIN writes them.
DECLARE @VC_Meal INT = 1, @VC_Clock INT = DATEPART(HOUR, GETDATE()) * 100 + DATEPART(MINUTE, GETDATE());
SELECT TOP 1 @VC_Meal = mp.MealNo FROM dbo.MealPeriod mp
WHERE mp.RVCNo = @RVCNo AND (@VC_Clock BETWEEN mp.FromTime AND mp.ToTime
       OR (mp.ToTime < mp.FromTime AND (@VC_Clock < mp.ToTime OR @VC_Clock > mp.FromTime)))
ORDER BY mp.MealNo;
DECLARE @VC_RLen INT = ISNULL(NULLIF(COLUMNPROPERTY(OBJECT_ID(N'dbo.VoidTrn'), N'StsCode1', 'CharMaxLength'), -1), 4000);
DECLARE @VC_CLen INT = ISNULL(NULLIF(COLUMNPROPERTY(OBJECT_ID(N'dbo.VoidTrn'), N'Cashier', 'CharMaxLength'), -1), 50);
DECLARE @VC_ALen INT = ISNULL(NULLIF(COLUMNPROPERTY(OBJECT_ID(N'dbo.VoidTrn'), N'AuthorCashier', 'CharMaxLength'), -1), 50);
DECLARE @VC_Reason VARCHAR(4000) = LEFT(dbo.Unicode2TCVN(ISNULL(@Reason, N'')), @VC_RLen);
DECLARE @VC_By NVARCHAR(50) = LEFT(@Cashier, @VC_CLen), @VC_Auth NVARCHAR(50) = LEFT(@Cashier, @VC_ALen);
DECLARE @VC_BizDate VARCHAR(10) = RIGHT('0' + CAST(@VC_M AS VARCHAR(2)), 2) + '/' + RIGHT('0' + CAST(@VC_D AS VARCHAR(2)), 2) + '/'
        + CAST(@VC_Y AS VARCHAR(4));
DECLARE @VC_TaxByClass BIT = CASE WHEN ISNULL((SELECT CASE WHEN q.s LIKE '%[0-9]%' AND q.s NOT LIKE '%.%.%' AND q.s NOT LIKE '%[^0-9.-]%' AND q.s NOT LIKE '_%-%'
                    THEN CAST(q.s AS FLOAT) END FROM (SELECT LTRIM(RTRIM((SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara
                                                                  WHERE ParaName = 'TaxByIClass'))) AS s) q), 0) <> 0 THEN 1 ELSE 0 END;
DECLARE @VC_Seq NUMERIC(18,0), @VC_SeqText VARCHAR(50), @VC_Code INT, @VC_Item VARCHAR(50), @VC_Rsv3 VARCHAR(50),
        @VC_RefundRef NUMERIC(18,0), @VC_Lines INT = 0, @VC_Turns INT = 0, @VC_Client FLOAT, @VC_Folio FLOAT;
DECLARE @VC_Side TABLE (Seq INT PRIMARY KEY, Tbl SYSNAME, KeyCol SYSNAME);
-- V13-V18: the line's rows in the side tables, by line number as POS WIN deletes them.
INSERT INTO @VC_Side (Seq, Tbl, KeyCol) VALUES
    (1, N'CGTrn', N'TrnNo'), (2, N'tmpPayment', N'TrnNo'), (3, N'tmpARInv', N'TrnNo'), (4, N'tmpCCInv', N'TrnNo'),
    (5, N'Card_Trans', N'TrnNo'), (6, N'VoucherDtl', N'STrnSeq');
DECLARE @VC_i INT, @VC_Tbl SYSNAME, @VC_Key SYSNAME;

WHILE @VC_Turns < 10000
BEGIN
    SET @VC_Turns = @VC_Turns + 1;
    SET @VC_Seq = NULL;
    SELECT TOP 1 @VC_Seq = t.TrnSeq, @VC_Code = t.TrnCode, @VC_Item = LTRIM(RTRIM(ISNULL(t.ItemCode, ''))),
           @VC_Rsv3 = LTRIM(RTRIM(ISNULL(t.Rsv3, ''))), @VC_RefundRef = ISNULL(t.RefundRef, 0)
    FROM dbo.tmpTrn t
    WHERE t.CheckNo = @CheckNo
      AND NOT EXISTS (SELECT 1 FROM dbo.tmpTrn p
                      WHERE p.CheckNo = @CheckNo AND p.TrnSeq <> t.TrnSeq
                        AND (CAST(p.TrnSeq AS VARCHAR(50)) = LTRIM(RTRIM(ISNULL(t.Rsv1, '')))
                             OR CAST(p.TrnSeq AS VARCHAR(50)) = LTRIM(RTRIM(ISNULL(t.StsCode3, '')))
                             OR (t.TrnCode = 100 AND p.TrnSeq = ISNULL(t.RefundRef, 0))))
    ORDER BY CASE WHEN t.TrnCode > 110 AND t.TrnCode <> 190 THEN 0 WHEN t.TrnCode = 190 THEN 1 WHEN t.TrnCode = 110 THEN 2 ELSE 3 END,
             t.TrnSeq DESC;
    IF @VC_Seq IS NULL BREAK;
    SET @VC_SeqText = CAST(@VC_Seq AS VARCHAR(50));
    SET @VC_Client = ISNULL((SELECT CASE WHEN q.s LIKE '%[0-9]%' AND q.s NOT LIKE '%.%.%' AND q.s NOT LIKE '%[^0-9.-]%' AND q.s NOT LIKE '_%-%'
                    THEN CAST(q.s AS FLOAT) END FROM (SELECT LTRIM(RTRIM(@VC_Item)) AS s) q), 0);
    SET @VC_Folio = @VC_Client;

    -- V2: a sold voucher item rolls its serial back when this sale holds the last numbers.
    IF @VC_Code = 100 AND COL_LENGTH(N'dbo.ItemDef', N'isVoucher') IS NOT NULL AND COL_LENGTH(N'dbo.ItemDef', N'ICode') IS NOT NULL
       AND COL_LENGTH(N'dbo.VoucherDtl', N'STrnSeq') IS NOT NULL AND COL_LENGTH(N'dbo.VoucherType', N'VoucherLastNum') IS NOT NULL
        EXEC sp_executesql N'IF EXISTS (SELECT 1 FROM dbo.ItemDef WHERE LTRIM(RTRIM(ICode)) = @VC_Item AND isVoucher = 1)
    UPDATE dbo.VoucherType SET VoucherLastNum = Mn - 1
    FROM (SELECT VSeri, Mn FROM (SELECT VSeri, MIN(VNumber) AS Mn, MAX(VNumber) AS Mx, COUNT(VNumber) AS Cnt FROM dbo.VoucherDtl
                                 WHERE STrnSeq = @VC_Seq GROUP BY VSeri) D
          JOIN dbo.VoucherType T ON D.VSeri = T.VoucherSeri AND Mx = VoucherLastNum) A
    WHERE VoucherSeri = VSeri;', N'@VC_Item VARCHAR(50), @VC_Seq NUMERIC(18,0)', @VC_Item = @VC_Item, @VC_Seq = @VC_Seq;

    -- V3: MCard_VoidPOSTrn, local mode: the card row of this line negated, VoidID the original row.
    IF ISNULL((SELECT CASE WHEN q.s LIKE '%[0-9]%' AND q.s NOT LIKE '%.%.%' AND q.s NOT LIKE '%[^0-9.-]%' AND q.s NOT LIKE '_%-%'
                    THEN CAST(q.s AS FLOAT) END FROM (SELECT LTRIM(RTRIM(@VC_Rsv3)) AS s) q), 0) > 0
        EXEC sp_executesql N'DECLARE @mSeq NUMERIC(18,0), @mAcc NVARCHAR(100), @mType INT, @mAmt NUMERIC(19,4);
SELECT TOP 1 @mSeq = TrnSeq, @mAcc = AccountID, @mType = TrnType, @mAmt = TrnAmount
FROM dbo.MoneyCardTrn WHERE RVC = @RVCNo AND CheckNo = @CheckNo AND Notes = @VC_SeqText;
IF @mSeq IS NOT NULL
    INSERT INTO dbo.MoneyCardTrn (TrnType, RVC, CheckNo, Notes, TrnAmount, TrnTime, TrnDate, Cashier, ShiftNo, AccountID, VoidID)
    VALUES (@mType, @RVCNo, @CheckNo, @VC_SeqText, @mAmt * -1, GETDATE(), @VC_BizDate, @Cashier, @VC_Meal, @mAcc, @mSeq);',
            N'@RVCNo INT, @CheckNo BIGINT, @VC_SeqText VARCHAR(50), @VC_BizDate VARCHAR(10), @Cashier NVARCHAR(50), @VC_Meal INT',
            @RVCNo = @RVCNo, @CheckNo = @CheckNo, @VC_SeqText = @VC_SeqText, @VC_BizDate = @VC_BizDate, @Cashier = @Cashier, @VC_Meal = @VC_Meal;

    -- V4-V7: the line and its Rsv1 children to VoidTrn, with the void's reason, approver, clerk and time.
    INSERT INTO dbo.VoidTrn
        (NYear, NMonth, NDay, TrnSeq, CheckNo, TrnTime, Cashier, TrnCode, TrnSub, ItemCode,
         TrnDesc, ItemPrice, BaseSub, BaseTax, BaseTTL, TaxNo, TrnOrg, TrnBase, TrnPref, TrnQty,
         RVC, OrgCrCode, NewTrn, Refund, RefundRef, AuthorCashier, Status, ClassCode, GroupCode,
         StsCode1, StsCode2, StsCode3, StsCode4, BaseSrc, SrcNo, MealPeriod,
         Split, FromRVC, BaseSTax, STaxNo, OrderNo, OrgCheck, OrgPrice, DscRef, Rsv1, Rsv2, Rsv3, Rsv4, ShiftPeriod)
    SELECT @VC_Y, @VC_M, @VC_D, t.TrnSeq, t.CheckNo, t.TrnTime, @VC_By, t.TrnCode, t.TrnSub, t.ItemCode,
           t.TrnDesc, t.ItemPrice, t.BaseSub, t.BaseTax, t.BaseTTL, t.TaxNo, t.TrnOrg, t.TrnBase, t.TrnPref, t.TrnQty,
           t.RVC, t.OrgCrCode, t.NewTrn, t.Refund, t.RefundRef, @VC_Auth, t.Status, t.ClassCode, t.GroupCode,
           @VC_Reason, t.StsCode2, CONVERT(VARCHAR(50), GETDATE()), t.StsCode4, t.BaseSrc, t.SrcNo, t.MealPeriod,
           t.Split, t.FromRVC, t.BaseSTax, t.STaxNo, t.OrderNo, t.OrgCheck, t.OrgPrice, t.DscRef, t.Rsv1, t.Rsv2, t.Rsv3, t.Rsv4, @VC_Meal
    FROM dbo.tmpTrn t
    WHERE t.CheckNo = @CheckNo AND (t.TrnSeq = @VC_Seq OR LTRIM(RTRIM(ISNULL(t.Rsv1, ''))) = @VC_SeqText);
    SET @VC_Lines = @VC_Lines + @@ROWCOUNT;

    -- V8: one VOID activity for the parent line.
    IF OBJECT_ID(N'dbo.TrnActivities', N'U') IS NOT NULL
        INSERT INTO dbo.TrnActivities (tTime, RVC, Cashier, CheckNo, ToCheckNo, TrnNo, ActCode, ActName, TrnAmount)
        SELECT GETDATE(), @RVCNo, @Cashier, CheckNo, CheckNo, TrnSeq, 9, 'VOID', BaseTTL FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND TrnSeq = @VC_Seq;

    -- V9, V10: the info rows flagged, never removed.
    UPDATE dbo.tmpTrnInfo SET Void = 1
    WHERE TrnNo = @VC_Seq OR TrnNo IN (SELECT TrnSeq FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND LTRIM(RTRIM(ISNULL(Rsv1, ''))) = @VC_SeqText);

    -- V11, V12 (StsCode3 children, no VoidTrn copy; scoped to the check), V19 (Rsv1 children), V20 (refund lines, no VoidTrn copy).
    DELETE FROM dbo.tmpTrn
    WHERE CheckNo = @CheckNo
      AND (TrnSeq = @VC_Seq OR LTRIM(RTRIM(ISNULL(StsCode3, ''))) = @VC_SeqText OR LTRIM(RTRIM(ISNULL(Rsv1, ''))) = @VC_SeqText
           OR (TrnCode = 100 AND ISNULL(RefundRef, 0) = @VC_Seq));

    -- V13-V18.
    SET @VC_i = 1;
    WHILE @VC_i <= 6
    BEGIN
        SELECT @VC_Tbl = Tbl, @VC_Key = KeyCol FROM @VC_Side WHERE Seq = @VC_i;
        IF COL_LENGTH(N'dbo.' + QUOTENAME(@VC_Tbl), @VC_Key) IS NOT NULL
        BEGIN
            SET @VC_Sql = N'DELETE FROM dbo.' + QUOTENAME(@VC_Tbl) + N' WHERE ' + QUOTENAME(@VC_Key) + N' = @VC_Seq;';
            EXEC sp_executesql @VC_Sql, N'@VC_Seq NUMERIC(18,0)', @VC_Seq = @VC_Seq;
        END;
        SET @VC_i = @VC_i + 1;
    END;

    -- V22: the open header's totals recomputed (UpdateTmpInvoice when TaxByIClass, else UpdateSUMTmpInvoice).
    IF @VC_TaxByClass = 0 AND OBJECT_ID(N'dbo.UpdateSUMTmpInvoice', N'P') IS NOT NULL
    BEGIN
        EXEC dbo.UpdateSUMTmpInvoice @CheckNo;
    END
    ELSE
    BEGIN
        EXEC dbo.UpdateTmpInvoice @CheckNo;
    END;

    -- V23: the items this discount (or refund) named lose the reference.
    IF (@VC_Code = 100 AND @VC_RefundRef <> 0) OR @VC_Code = 110
        UPDATE dbo.tmpTrn SET DscRef = NULL WHERE CheckNo = @CheckNo AND DscRef = @VC_Seq;

    -- V24: DeleteARInvoice(Val(ItemCode), check) for an A/R or MCARD tender: the A/R invoice goes only while still unapplied.
    IF @VC_Code = 300 AND @VC_ArOn = 1
    BEGIN
        SET @VC_Sql = N'DECLARE @VC_Hit FLOAT = NULL;
SELECT TOP 1 @VC_Hit = InvoicePaymentNum FROM ' + @VC_AR + N'ARInvoicePayment
WHERE InvoicePaymentFlag = 0 AND FolioBalanceCode = ''S'' AND ClientFolioNum = @VC_Client AND FolioNum = @CheckNo;
IF @VC_Hit IS NOT NULL
BEGIN
    DELETE FROM ' + @VC_AR + N'ARTransactionDetail
    WHERE InvoicePaymentFlag = 0 AND FolioBalanceCode = ''S'' AND ClientFolioNum = @VC_Client AND InvoicePaymentNum = @VC_Hit;
    DELETE FROM ' + @VC_AR + N'ARInvoicePayment
    WHERE InvoicePaymentFlag = 0 AND FolioBalanceCode = ''S'' AND ClientFolioNum = @VC_Client AND FolioNum = @CheckNo;
    EXEC ' + @VC_AR + N'ARUpdateMasterBalance @VC_Client;
END;';
        EXEC sp_executesql @VC_Sql, N'@VC_Client FLOAT, @CheckNo BIGINT', @VC_Client = @VC_Client, @CheckNo = @CheckNo;
    END;

    -- V25: a function-room folio transfer (TrnCode 710) leaves POSFolioTrn.
    IF @VC_Code = 710 AND COL_LENGTH(N'dbo.POSFolioTrn', N'FolioNum') IS NOT NULL AND COL_LENGTH(N'dbo.POSFolioTrn', N'CheckNo') IS NOT NULL
        EXEC sp_executesql N'DELETE FROM dbo.POSFolioTrn WHERE RVC = @RVCNo AND CheckNo = @CheckNo AND FolioNum = @VC_Folio;',
            N'@RVCNo INT, @CheckNo BIGINT, @VC_Folio FLOAT', @RVCNo = @RVCNo, @CheckNo = @CheckNo, @VC_Folio = @VC_Folio;

    -- V26 (voucher tender, TrnCode 720) and V27 (voucher discount): the used vouchers are released.
    IF COL_LENGTH(N'dbo.VoucherDtl', N'UTrnSeq') IS NOT NULL
    BEGIN
        IF @VC_Code = 720
            EXEC sp_executesql N'UPDATE dbo.VoucherDtl SET URVC = NULL, UCheckNo = NULL, UTrnSeq = NULL, UDate = NULL, UCashier = NULL, UAmount = NULL
WHERE UTrnSeq = @VC_Seq;', N'@VC_Seq NUMERIC(18,0)', @VC_Seq = @VC_Seq;
        IF @VC_Code = 110 AND COL_LENGTH(N'dbo.DiscountCode', N'isVoucher') IS NOT NULL
            EXEC sp_executesql N'IF EXISTS (SELECT 1 FROM dbo.DiscountCode WHERE LTRIM(RTRIM(DscCode)) = @VC_Item AND isVoucher = 1)
    UPDATE dbo.VoucherDtl SET URVC = NULL, UCheckNo = NULL, UTrnSeq = NULL, UDate = NULL, UCashier = NULL, UAmount = NULL
    WHERE COALESCE(UTrnSeq, 0) = 0 AND UCheckNo = @CheckNo;', N'@VC_Item VARCHAR(50), @CheckNo BIGINT', @VC_Item = @VC_Item, @CheckNo = @CheckNo;
    END;
END;

-- HideCheck leaves only an empty check (H1); a line no rule above reaches keeps the bill: refused, nothing written.
IF EXISTS (SELECT 1 FROM dbo.tmpTrn WHERE CheckNo = @CheckNo)
BEGIN
    ROLLBACK TRANSACTION VC_Void;
    SELECT 1 AS IsOut, 'void_lines_left' AS Reason, 0 AS FolioReversed, CAST(0 AS BIGINT) AS FolioNum, 0 AS ReversedLines,
           CAST(0 AS DECIMAL(18,2)) AS ReversedAmount, 0 AS VoidedLines, CAST(0 AS DECIMAL(18,2)) AS VoidedTotal;
    RETURN;
END;

-- Step 3, HideCheck on the empty check (H3-H8, frmCheck.cs:5040-5055).
IF @VC_Open IS NOT NULL
    UPDATE dbo.checkopenlog SET isOpen = 0, CloseTime = GETDATE() WHERE nSeq = @VC_Open;
IF COL_LENGTH(N'dbo.tmpInvoice', N'LastChgTime') IS NOT NULL AND COL_LENGTH(N'dbo.tmpInvoice', N'LastChgCashier') IS NOT NULL
    EXEC sp_executesql N'UPDATE dbo.tmpInvoice SET LastChgTime = GETDATE(), LastChgCashier = @Cashier WHERE CheckNo = @CheckNo;',
        N'@Cashier NVARCHAR(50), @CheckNo BIGINT', @Cashier = @Cashier, @CheckNo = @CheckNo;
-- H5: POS WIN copies with SELECT *; here every column both tables have, by name (no identity, computed or rowversion column).
DECLARE @VC_Cols NVARCHAR(MAX) = STUFF((SELECT N', ' + QUOTENAME(d.name) FROM sys.columns d
                                        JOIN sys.columns s ON s.object_id = OBJECT_ID(N'dbo.tmpInvoice', N'U') AND s.name = d.name
                                        WHERE d.object_id = OBJECT_ID(N'dbo.InvoiceCxl', N'U') AND d.is_identity = 0 AND d.is_computed = 0
                                          AND TYPE_NAME(d.system_type_id) <> N'timestamp'
                                        ORDER BY d.column_id FOR XML PATH(''), TYPE).value('.', 'NVARCHAR(MAX)'), 1, 2, N'');
IF @VC_Cols IS NULL
BEGIN
    ROLLBACK TRANSACTION VC_Void;
    SELECT 1 AS IsOut, 'schema_unsupported' AS Reason, 0 AS FolioReversed, CAST(0 AS BIGINT) AS FolioNum, 0 AS ReversedLines,
           CAST(0 AS DECIMAL(18,2)) AS ReversedAmount, 0 AS VoidedLines, CAST(0 AS DECIMAL(18,2)) AS VoidedTotal;
    RETURN;
END;
SET @VC_Sql = N'INSERT INTO dbo.InvoiceCxl (' + @VC_Cols + N') SELECT ' + @VC_Cols + N' FROM dbo.tmpInvoice WHERE CheckNo = @CheckNo;';
EXEC sp_executesql @VC_Sql, N'@CheckNo BIGINT', @CheckNo = @CheckNo;
-- H6: Z_CANCEL, no payment info, closed now by the clerk, the ten totals zero (the columns this build has).
DECLARE @VC_Set NVARCHAR(MAX) = STUFF((
    SELECT N', ' + QUOTENAME(v.c) + N' = ' + v.e
    FROM (VALUES (1, N'PaymentMode', N'''Z_CANCEL'''), (2, N'PaymentInfo', N''''''), (3, N'CloseTime', N'GETDATE()'), (4, N'CloseBy', N'@Cashier'),
                 (5, N'SubTotal', N'0'), (6, N'Discount', N'0'), (7, N'SurCharge', N'0'), (8, N'BeforeTax', N'0'), (9, N'TaxTotal', N'0'),
                 (10, N'TotalBase', N'0'), (11, N'TotalPref', N'0'), (12, N'TotalPaid', N'0'), (13, N'STaxTotal', N'0')) v (o, c, e)
    WHERE COL_LENGTH(N'dbo.InvoiceCxl', v.c) IS NOT NULL
    ORDER BY v.o FOR XML PATH(''), TYPE).value('.', 'NVARCHAR(MAX)'), 1, 2, N'');
SET @VC_Sql = N'UPDATE dbo.InvoiceCxl SET ' + @VC_Set + N' WHERE CheckNo = @CheckNo;';
EXEC sp_executesql @VC_Sql, N'@Cashier NVARCHAR(50), @CheckNo BIGINT', @Cashier = @Cashier, @CheckNo = @CheckNo;
-- H7, H8.
DELETE FROM dbo.tmpInvoice WHERE CheckNo = @CheckNo;
IF OBJECT_ID(N'dbo.tmpTaxTable', N'U') IS NOT NULL DELETE FROM dbo.tmpTaxTable WHERE TCheckNo = @CheckNo;

SELECT 0 AS IsOut, 'ok' AS Reason, CASE WHEN @PS_n > 0 THEN 1 ELSE 0 END AS FolioReversed,
       CAST(CASE WHEN @PS_n > 0 THEN CONVERT(BIGINT, @PS_Folio) ELSE 0 END AS BIGINT) AS FolioNum, @PS_n AS ReversedLines,
       CAST(ISNULL((SELECT SUM(Amount) FROM @PS_Post), 0) * @PS_Sign AS DECIMAL(18,2)) AS ReversedAmount,
       @VC_Lines AS VoidedLines, @VC_Total AS VoidedTotal;"#
);
