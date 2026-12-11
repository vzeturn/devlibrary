//! The PostToSmile folio post (ADR 0179) shared by `order.check_close` and `order.check_reopen`
//! (RT-1766 S085), and the reopen batch. The block is one text for both: the close posts it with
//! `@PS_Sign = 1`, the reopen with `@PS_Sign = -1` (POS WIN `PostToSmile` with `ChkVoid`, every amount
//! and the count negated, no credit limit for a reversal), so a change to the folio post changes both
//! at once and the reversal always matches what the close posts. Each batch declares `@PS_Fail`,
//! `@PS_Why` (its refusal reason) and `@PS_Sign` right before the block.

/// The PostToSmile block (`order.check_close`, ADR 0179): reads the open-check tables of `@CheckNo`
/// and `@RVCNo`, posts to the Front Office or sets `@PS_Fail`/`@PS_Why`; `@PS_n` lines, `@PS_Post`
/// holds them unsigned, `@PS_Folio` their folio.
macro_rules! post_to_smile {
    () => {
        r#"DECLARE @PS_IfType INT, @PS_FODB VARCHAR(128), @PS_Iface INT, @PS_IntFolio VARCHAR(50);
DECLARE @PS_Meal INT = 0, @PS_NGuest INT = 0, @PS_PONumber VARCHAR(200) = '', @PS_ExRate NUMERIC(28,16) = 1;
DECLARE @PS_S1 VARCHAR(20) = '', @PS_S2 VARCHAR(20) = '', @PS_S3 VARCHAR(20) = '', @PS_S4 VARCHAR(20) = '',
        @PS_S5 VARCHAR(20) = '', @PS_S6 VARCHAR(20) = '', @PS_S7 VARCHAR(20) = '', @PS_S8 VARCHAR(20) = CAST(@RVCNo AS VARCHAR(20));
SELECT TOP 1 @PS_IfType = CASE WHEN LTRIM(RTRIM(ParaStr)) = '' THEN 0 WHEN LTRIM(RTRIM(ParaStr)) NOT LIKE '%[^0-9]%' AND LEN(LTRIM(RTRIM(ParaStr))) <= 9 THEN CAST(LTRIM(RTRIM(ParaStr)) AS INT) END FROM dbo.Para WHERE ParaName = 'InterfaceType' AND RVC = @RVCNo;
SELECT TOP 1 @PS_FODB = LEFT(LTRIM(RTRIM(ParaStr)), 128) FROM dbo.Para WHERE ParaName = 'InterfaceDB' AND RVC = @RVCNo;
SELECT TOP 1 @PS_Iface = ISNULL(P.Interface, 0), @PS_IntFolio = LTRIM(RTRIM(P.IntFolio)),
       @PS_Meal = ISNULL(I.MealPeriod, 0), @PS_NGuest = ISNULL(I.NGuest, 0), @PS_PONumber = ISNULL(I.PONumber, ''), @PS_ExRate = ISNULL(I.ExRate, 1),
       @PS_S1 = LEFT(ISNULL(I.StsCode1, ''), 20), @PS_S2 = LEFT(ISNULL(I.StsCode2, ''), 20), @PS_S3 = LEFT(ISNULL(I.StsCode3, ''), 20),
       @PS_S4 = LEFT(ISNULL(I.StsCode4, ''), 20), @PS_S5 = LEFT(ISNULL(I.StsCode5, ''), 20), @PS_S6 = LEFT(ISNULL(I.StsCode6, ''), 20),
       @PS_S7 = LEFT(ISNULL(I.StsCode7, ''), 20)
FROM dbo.tmpInvoice I
LEFT JOIN dbo.PaymentMode P ON LTRIM(RTRIM(ISNULL(I.PaymentMode, ''))) = LTRIM(RTRIM(ISNULL(P.PMode, '')))
WHERE I.CheckNo = @CheckNo AND I.RVC = @RVCNo;

DECLARE @PS_On BIT = CASE WHEN ISNULL(@PS_IfType, 0) = 1 AND ISNULL(@PS_FODB, '') <> '' AND ISNULL(@PS_Iface, 0) = 1 THEN 1 ELSE 0 END;
IF @PS_On = 0 AND EXISTS (SELECT 1 FROM dbo.tmpTrn tn JOIN dbo.TransactionCode tc ON tn.TrnCode = tc.TrnCode AND tn.TrnSub = tc.TrnSubCode
                          WHERE tc.TrnType = 106 AND tn.CheckNo = @CheckNo)
    SET @PS_Fail = 1;

DECLARE @PS_DecDiv NUMERIC(18,2) = ISNULL((SELECT DecDiv FROM dbo.CurrencyDef WHERE CrCode = 1), 1);
IF @PS_DecDiv = 0 SET @PS_DecDiv = 1;
DECLARE @PS_Now DATETIME = GETDATE();
DECLARE @PS_Sql NVARCHAR(MAX), @PS_FO NVARCHAR(300), @PS_x INT = 0, @PS_y INT = 0;
DECLARE @PS_Limit NUMERIC(28,2) = 0, @PS_Owed NUMERIC(28,2) = 0, @PS_Total NUMERIC(28,2) = 0, @PS_Key BIGINT = 0;
DECLARE @PS_Folio FLOAT = 0, @PS_Run NUMERIC(18,2) = 0, @PS_Bal VARCHAR(10) = '', @PS_HasMarker BIT = 0;
DECLARE @PS_PostRows INT = 0, @PS_Posted NUMERIC(28,2) = 0, @PS_PostMeals INT = 0, @PS_PostMeal INT = NULL;
DECLARE @PS_Lines TABLE (Seq INT IDENTITY(1,1) PRIMARY KEY, TCode INT, Link BIGINT, LinkFolio VARCHAR(50), LinkTax VARCHAR(30),
                         BaseTTL NUMERIC(18,2), TrnDesc VARCHAR(255), CrCode VARCHAR(20), OrgAmount NUMERIC(18,2));
DECLARE @PS_Rev TABLE (IsDsc INT, LinkCode VARCHAR(30), LinkTax VARCHAR(30), LinkSrc VARCHAR(30), LinkSTax VARCHAR(30),
                       SubAmount NUMERIC(18,2), SrcAmount NUMERIC(18,2), TaxAmount NUMERIC(18,2), STaxAmount NUMERIC(18,2), TTLAmount NUMERIC(18,2));
DECLARE @PS_Post TABLE (Seq INT IDENTITY(1,1) PRIMARY KEY, Major VARCHAR(10), Minor VARCHAR(10), Amount NUMERIC(18,2), Sub NUMERIC(18,2),
                        Tax NUMERIC(18,2), TaxCode VARCHAR(10), Srv NUMERIC(18,2), SrvCode VARCHAR(10), Cnt INT, Comment NVARCHAR(200),
                        Org NUMERIC(18,9), OrgCur VARCHAR(20), STax NUMERIC(18,2), STaxCode VARCHAR(10));
DECLARE @PS_FolioText VARCHAR(10), @PS_Major VARCHAR(10), @PS_Minor VARCHAR(10), @PS_Ref VARCHAR(30), @PS_Amount NUMERIC(18,2),
        @PS_Sub NUMERIC(18,2), @PS_Tax NUMERIC(18,2), @PS_TaxCode VARCHAR(10), @PS_Srv NUMERIC(18,2), @PS_SrvCode VARCHAR(10),
        @PS_Count INT, @PS_Comment NVARCHAR(200), @PS_Org NUMERIC(18,9), @PS_OrgCur VARCHAR(20), @PS_STax NUMERIC(18,2), @PS_STaxCode VARCHAR(10);
DECLARE @PS_i INT = 1, @PS_n INT = 0, @PS_EN INT, @PS_EM NVARCHAR(2048), @PS_ES INT, @PS_ET INT;

WHILE @PS_On = 1 AND @PS_Fail = 0
BEGIN
    IF @@TRANCOUNT = 0 OR @PS_FODB LIKE '%[^A-Za-z0-9_]%' OR ISNULL(HAS_DBACCESS(@PS_FODB), 0) <> 1
    BEGIN SET @PS_Fail = 1; BREAK; END;
    SET @PS_FO = QUOTENAME(@PS_FODB) + N'.dbo.';

    -- (a) the room-charge line: its ItemCode is the folio, its StsCode2 the balance code; the line itself is not posted.
    SELECT TOP 1 @PS_Folio = ISNULL(CASE WHEN LTRIM(RTRIM(tn.ItemCode)) = '' THEN 0 WHEN LTRIM(RTRIM(tn.ItemCode)) NOT LIKE '%[^0-9.]%' AND LTRIM(RTRIM(tn.ItemCode)) LIKE '%[0-9]%' AND LTRIM(RTRIM(tn.ItemCode)) NOT LIKE '%.%.%' THEN CAST(LTRIM(RTRIM(tn.ItemCode)) AS FLOAT) END, 0), @PS_Run = CAST(tn.BaseTTL / @PS_DecDiv AS NUMERIC(18,2)),
           @PS_Bal = UPPER(LTRIM(RTRIM(ISNULL(tn.StsCode2, '')))), @PS_HasMarker = 1
    FROM dbo.tmpTrn tn JOIN dbo.TransactionCode tc ON tn.TrnCode = tc.TrnCode AND tn.TrnSub = tc.TrnSubCode
    WHERE tc.TrnType = 106 AND tn.CheckNo = @CheckNo ORDER BY tn.TrnSeq;
    IF @PS_HasMarker = 1 AND @PS_Folio = 0
    BEGIN SET @PS_Fail = 1; BREAK; END;

    IF @PS_Bal = '' OR LEN(@PS_Bal) > 1 OR @PS_Bal IN ('P', 'V')
        SET @PS_Bal = 'A';
    ELSE
    BEGIN
        SET @PS_Sql = N'SELECT @PS_x = COUNT(*) FROM ' + @PS_FO + N'FolioBalanceCode WHERE BalanceCode = @PS_Bal;';
        EXEC sp_executesql @PS_Sql, N'@PS_Bal VARCHAR(10), @PS_x INT OUTPUT', @PS_Bal = @PS_Bal, @PS_x = @PS_x OUTPUT;
        IF @PS_x = 0 SET @PS_Bal = 'A';
    END;

    IF @PS_HasMarker = 1
    BEGIN
        SET @PS_Sql = N'SELECT @PS_x = SUM(CASE WHEN COALESCE(NoPostFlag, 0) = 0 THEN 1 ELSE 0 END), '
            + N'@PS_y = SUM(CASE WHEN COALESCE(NoPostFlag, 0) <> 0 THEN 1 ELSE 0 END) FROM ' + @PS_FO + N'Folio WHERE FolioStatus = 2 AND FolioNum = @PS_Folio;';
        EXEC sp_executesql @PS_Sql, N'@PS_Folio FLOAT, @PS_x INT OUTPUT, @PS_y INT OUTPUT', @PS_Folio = @PS_Folio, @PS_x = @PS_x OUTPUT, @PS_y = @PS_y OUTPUT;
        IF ISNULL(@PS_x, 0) = 0
        BEGIN SET @PS_Why = CASE WHEN ISNULL(@PS_y, 0) > 0 THEN 'room_no_post' ELSE 'folio_closed' END; SET @PS_Fail = 1; BREAK; END;
    END;

    -- (b) the link lines of the RVC, card lines and the tender currencies.
    INSERT INTO @PS_Lines (TCode, Link, LinkFolio, LinkTax, BaseTTL, TrnDesc, CrCode, OrgAmount)
    SELECT u.TCode, CASE WHEN LTRIM(RTRIM(u.LinkCode)) = '' THEN 0 WHEN LTRIM(RTRIM(u.LinkCode)) NOT LIKE '%[^0-9.]%' AND LTRIM(RTRIM(u.LinkCode)) LIKE '%[0-9]%' AND LTRIM(RTRIM(u.LinkCode)) NOT LIKE '%.%.%' AND LEN(LTRIM(RTRIM(u.LinkCode))) <= 15 THEN CAST(ROUND(CAST(LTRIM(RTRIM(u.LinkCode)) AS FLOAT), 0) AS BIGINT) END, LTRIM(RTRIM(u.LinkFolio)), LTRIM(RTRIM(u.LinkTax)),
           CAST(u.BaseTTL / @PS_DecDiv AS NUMERIC(18,2)), u.TrnDesc, LTRIM(RTRIM(u.CrCode)), CAST(u.OrgAmount AS NUMERIC(18,2))
    FROM (
        SELECT tc.TrnCode AS TCode, L.LinkCode AS LinkCode, L.LinkFolio AS LinkFolio, L.LinkTaxCode AS LinkTax,
               tn.BaseTTL AS BaseTTL, tn.TrnDesc AS TrnDesc, CAST('' AS VARCHAR(20)) AS CrCode, CAST(0 AS NUMERIC(18,2)) AS OrgAmount, tn.TrnSeq AS Ord
        FROM dbo.tmpTrn tn
        JOIN dbo.TransactionCode tc ON tn.TrnCode = tc.TrnCode AND tn.TrnSub = tc.TrnSubCode
        JOIN (SELECT * FROM dbo.TrnLinkByRVC WHERE RVC = @RVCNo) L ON L.TrnCode = tc.TrnCode AND L.TrnSubCode = tc.TrnSubCode
        WHERE tn.TrnCode <> 720 AND (tc.TrnType IN (110, 190, 104, 107) OR tn.TrnCode IN (800, 810, 710)) AND tn.CheckNo = @CheckNo
        UNION ALL
        SELECT tc.TrnCode, cc.MidAccLink, cc.PostAccLink, '', tn.BaseTTL, tn.TrnDesc, '', 0, tn.TrnSeq
        FROM dbo.tmpTrn tn
        JOIN dbo.TransactionCode tc ON tn.TrnCode = tc.TrnCode AND tn.TrnSub = tc.TrnSubCode
        JOIN dbo.CCardDef cc ON CAST(cc.CCardNo AS VARCHAR(20)) = LTRIM(RTRIM(tn.ItemCode))
        WHERE tc.TrnType = 102 AND tn.CheckNo = @CheckNo
        UNION ALL
        SELECT 200, cd.MidAccLink, cd.PostAccLink, '', SUM(pm.AmountBase) * -1, '', cd.PreAccLink, SUM(pm.AmountOrg / cd.DecDiv) * -1, 2147483647
        FROM dbo.tmpPayment pm JOIN dbo.CurrencyDef cd ON pm.CrCode = cd.CrCode
        WHERE pm.PmtApp = 1 AND pm.CheckNo = @CheckNo
        GROUP BY cd.PreAccLink, cd.MidAccLink, cd.PostAccLink
    ) u ORDER BY u.Ord;

    IF EXISTS (SELECT 1 FROM @PS_Lines WHERE ISNULL(Link, 0) < 100)
    BEGIN SET @PS_Fail = 1; BREAK; END;

    -- (b) the folio of the first link line.
    IF @PS_Folio = 0
        SELECT TOP 1 @PS_Folio = CASE WHEN LinkFolio = '' THEN 0 WHEN LinkFolio NOT LIKE '%[^0-9.]%' AND LinkFolio LIKE '%[0-9]%' AND LinkFolio NOT LIKE '%.%.%' THEN CAST(LinkFolio AS FLOAT) END FROM @PS_Lines
        WHERE TCode NOT IN (800, 810) AND ISNULL(CASE WHEN LinkFolio = '' THEN 0 WHEN LinkFolio NOT LIKE '%[^0-9.]%' AND LinkFolio LIKE '%[0-9]%' AND LinkFolio NOT LIKE '%.%.%' THEN CAST(LinkFolio AS FLOAT) END, 0) <> 0 ORDER BY Seq;

    SET @PS_Run = @PS_Run + ISNULL((SELECT SUM(BaseTTL) FROM @PS_Lines), 0);
    INSERT INTO @PS_Post (Major, Minor, Amount, Sub, Tax, TaxCode, Srv, SrvCode, Cnt, Comment, Org, OrgCur, STax, STaxCode)
    SELECT CAST(Link / 100 AS VARCHAR(10)), CAST(Link % 100 AS VARCHAR(10)), BaseTTL, 0, 0, LEFT(ISNULL(LinkTax, ''), 10), 0, '', 0,
           LEFT(CASE WHEN TCode = 810 THEN @PS_PONumber ELSE LTRIM(RTRIM(ISNULL(TrnDesc, ''))) END, 200),
           CASE WHEN ISNULL(CrCode, '') <> '' THEN OrgAmount ELSE 0 END, ISNULL(CrCode, ''), NULL, ''
    FROM @PS_Lines ORDER BY Seq;

    -- (c) the city ledger: a 104/107 line without a link posts nothing itself but names the folio.
    IF @PS_HasMarker = 0 AND NOT EXISTS (SELECT 1 FROM @PS_Post)
        AND EXISTS (SELECT 1 FROM dbo.tmpTrn tn JOIN dbo.TransactionCode tc ON tn.TrnCode = tc.TrnCode AND tn.TrnSub = tc.TrnSubCode
                    WHERE tc.TrnType IN (104, 107) AND tn.CheckNo = @CheckNo)
    BEGIN
        SELECT TOP 1 @PS_Run = CAST(tn.BaseTTL / @PS_DecDiv AS NUMERIC(18,2))
        FROM dbo.tmpTrn tn JOIN dbo.TransactionCode tc ON tn.TrnCode = tc.TrnCode AND tn.TrnSub = tc.TrnSubCode
        WHERE tc.TrnType IN (104, 107) AND tn.CheckNo = @CheckNo ORDER BY tn.TrnSeq;
        SELECT TOP 1 @PS_Folio = ISNULL(CASE WHEN LTRIM(RTRIM(ParaStr)) = '' THEN 0 WHEN LTRIM(RTRIM(ParaStr)) NOT LIKE '%[^0-9.]%' AND LTRIM(RTRIM(ParaStr)) LIKE '%[0-9]%' AND LTRIM(RTRIM(ParaStr)) NOT LIKE '%.%.%' THEN CAST(LTRIM(RTRIM(ParaStr)) AS FLOAT) END, 0) FROM dbo.GlobPara WHERE ParaName = 'CityLedgerFolio';
        IF @PS_Folio = 0
        BEGIN SET @PS_Fail = 1; BREAK; END;
    END;

    -- (d) the payment mode's own folio.
    IF @PS_Folio = 0
        SET @PS_Folio = ISNULL(CASE WHEN @PS_IntFolio = '' THEN 0 WHEN @PS_IntFolio NOT LIKE '%[^0-9.]%' AND @PS_IntFolio LIKE '%[0-9]%' AND @PS_IntFolio NOT LIKE '%.%.%' THEN CAST(@PS_IntFolio AS FLOAT) END, 0);
    IF @PS_Folio = 0
    BEGIN SET @PS_Fail = 1; BREAK; END;

    SET @PS_Sql = N'SELECT @PS_x = COUNT(*), @PS_y = SUM(CASE WHEN COALESCE(NoPostFlag, 0) <> 0 THEN 1 ELSE 0 END), '
        + N'@PS_Limit = ISNULL(MAX(CreditLimit), 0) FROM ' + @PS_FO + N'Folio WHERE FolioStatus IN (2, 6) AND FolioNum = @PS_Folio;';
    EXEC sp_executesql @PS_Sql, N'@PS_Folio FLOAT, @PS_x INT OUTPUT, @PS_y INT OUTPUT, @PS_Limit NUMERIC(28,2) OUTPUT',
        @PS_Folio = @PS_Folio, @PS_x = @PS_x OUTPUT, @PS_y = @PS_y OUTPUT, @PS_Limit = @PS_Limit OUTPUT;
    IF @PS_x = 0
    BEGIN SET @PS_Why = 'folio_closed'; SET @PS_Fail = 1; BREAK; END;
    IF ISNULL(@PS_y, 0) > 0
    BEGIN SET @PS_Why = 'room_no_post'; SET @PS_Fail = 1; BREAK; END;

    -- A reversal (order.check_reopen, RT-1766) first finds the post it undoes: this check's rows on the folio (RefNumber, as the
    -- close posts it; every balance code, so a post the Front Office voided or moved away nets to what is left). None =
    -- folio_post_missing. It posts with their one meal period (the PDA close keeps none on Invoice, and tmpTrn.MealPeriod holds the
    -- guest/seat number, PostITrn @GuestNo), so the reversal hits the close's own revenue links; none or several = meal_period_unknown.
    -- Their net must equal what is reversed (checked below). Any refusal writes nothing.
    IF @PS_Sign = -1
    BEGIN
        SET @PS_Key = CONVERT(BIGINT, @PS_Folio);
        SET @PS_Ref = CONVERT(VARCHAR(30), @CheckNo);
        SET @PS_Sql = N'SELECT @PS_PostRows = COUNT(*), @PS_Posted = ISNULL(SUM(TransactionAmount), 0), '
            + N'@PS_PostMeals = COUNT(DISTINCT MealPeriodNumber), @PS_PostMeal = MAX(MealPeriodNumber) FROM ' + @PS_FO
            + N'FolioTransaction WHERE FolioNum = @PS_Key AND RefNumber = @PS_Ref;';
        EXEC sp_executesql @PS_Sql,
            N'@PS_Key BIGINT, @PS_Ref VARCHAR(30), @PS_PostRows INT OUTPUT, @PS_Posted NUMERIC(28,2) OUTPUT, @PS_PostMeals INT OUTPUT, @PS_PostMeal INT OUTPUT',
            @PS_Key = @PS_Key, @PS_Ref = @PS_Ref, @PS_PostRows = @PS_PostRows OUTPUT, @PS_Posted = @PS_Posted OUTPUT,
            @PS_PostMeals = @PS_PostMeals OUTPUT, @PS_PostMeal = @PS_PostMeal OUTPUT;
        IF ISNULL(@PS_PostRows, 0) = 0
        BEGIN SET @PS_Why = 'folio_post_missing'; SET @PS_Fail = 1; BREAK; END;
        IF ISNULL(@PS_PostMeals, 0) <> 1 OR ISNULL(@PS_PostMeal, 0) <= 0
        BEGIN SET @PS_Why = 'meal_period_unknown'; SET @PS_Fail = 1; BREAK; END;
        SET @PS_Meal = @PS_PostMeal;
    END;

    -- The revenue by RVCLinkCode and the discounts by DiscountDtl, with their tax and service links.
    INSERT INTO @PS_Rev (IsDsc, LinkCode, LinkTax, LinkSrc, LinkSTax, SubAmount, SrcAmount, TaxAmount, STaxAmount, TTLAmount)
    SELECT 0, rl.LinkCode, td.PreAccLink, sd.PreAccLink, st.LinkCode,
           SUM(tn.BaseSub) / @PS_DecDiv, SUM(tn.BaseSrc) / @PS_DecDiv, SUM(tn.BaseTax) / @PS_DecDiv, SUM(tn.BaseSTax) / @PS_DecDiv, SUM(tn.BaseTTL) / @PS_DecDiv
    FROM (SELECT ClassCode, TrnCode, TrnSub, BaseSub, BaseSrc, BaseTax, BaseSTax, BaseTTL FROM dbo.tmpTrn WHERE CheckNo = @CheckNo) tn
    JOIN dbo.IClassDef ic ON ic.ClsCode = tn.ClassCode
    JOIN dbo.TaxClassDef td ON td.TaxCode = ic.TaxClass
    JOIN dbo.STaxDef st ON st.STaxCode = ic.STaxClass
    JOIN dbo.SurChgDef sd ON sd.SurChgCode = ic.SurChgCls
    JOIN (SELECT LinkItem, LinkCode FROM dbo.RVCLinkCode WHERE RVC = @RVCNo AND LinkType = 0 AND MealPeriod = @PS_Meal) rl ON rl.LinkItem = tn.ClassCode
    WHERE (tn.TrnCode < 200 OR tn.TrnCode = 720) AND tn.TrnCode <> 110
    GROUP BY rl.LinkCode, td.PreAccLink, sd.PreAccLink, st.LinkCode;

    INSERT INTO @PS_Rev (IsDsc, LinkCode, LinkTax, LinkSrc, LinkSTax, SubAmount, SrcAmount, TaxAmount, STaxAmount, TTLAmount)
    SELECT 1, rl.LinkCode, td.PreAccLink, sd.PreAccLink, st.LinkCode,
           SUM(tn.BaseSub) / @PS_DecDiv, SUM(tn.BaseSrc) / @PS_DecDiv, SUM(tn.BaseTax) / @PS_DecDiv, SUM(tn.BaseSTax) / @PS_DecDiv, SUM(tn.BaseTTL) / @PS_DecDiv
    FROM (SELECT ItemCode, ClassCode, TrnCode, TrnSub, BaseSub, BaseSrc, BaseTax, BaseSTax, BaseTTL FROM dbo.tmpTrn WHERE CheckNo = @CheckNo) tn
    JOIN dbo.IClassDef ic ON ic.ClsCode = tn.ClassCode
    JOIN dbo.TaxClassDef td ON td.TaxCode = ic.TaxClass
    JOIN dbo.STaxDef st ON st.STaxCode = ic.STaxClass
    JOIN dbo.SurChgDef sd ON sd.SurChgCode = ic.SurChgCls
    JOIN (SELECT DscCode, ClsCode, LinkCode FROM dbo.DiscountDtl WHERE RVC = @RVCNo AND MealPeriod = @PS_Meal) rl
         ON rl.ClsCode = tn.ClassCode AND LTRIM(RTRIM(tn.ItemCode)) = LTRIM(RTRIM(rl.DscCode))
    WHERE tn.TrnCode = 110
    GROUP BY rl.LinkCode, td.PreAccLink, sd.PreAccLink, st.LinkCode;

    IF EXISTS (SELECT 1 FROM @PS_Rev WHERE ISNULL(CASE WHEN LTRIM(RTRIM(LinkCode)) = '' THEN 0 WHEN LTRIM(RTRIM(LinkCode)) NOT LIKE '%[^0-9.]%' AND LTRIM(RTRIM(LinkCode)) LIKE '%[0-9]%' AND LTRIM(RTRIM(LinkCode)) NOT LIKE '%.%.%' AND LEN(LTRIM(RTRIM(LinkCode))) <= 15 THEN CAST(ROUND(CAST(LTRIM(RTRIM(LinkCode)) AS FLOAT), 0) AS BIGINT) END, 0) < 100)
    BEGIN SET @PS_Fail = 1; BREAK; END;

    SET @PS_Run = @PS_Run + ISNULL((SELECT SUM(TTLAmount) FROM @PS_Rev), 0);
    INSERT INTO @PS_Post (Major, Minor, Amount, Sub, Tax, TaxCode, Srv, SrvCode, Cnt, Comment, Org, OrgCur, STax, STaxCode)
    SELECT CAST(x.Link / 100 AS VARCHAR(10)), CAST(x.Link % 100 AS VARCHAR(10)), SUM(x.TTLAmount), SUM(x.SubAmount), SUM(x.TaxAmount),
           LEFT(ISNULL(x.LinkTax, ''), 10), SUM(x.SrcAmount), LEFT(ISNULL(x.LinkSrc, ''), 10), @PS_NGuest, LEFT(@PS_PONumber, 200), 0, '',
           SUM(x.STaxAmount), LEFT(ISNULL(x.LinkSTax, ''), 10)
    FROM (SELECT CASE WHEN LTRIM(RTRIM(LinkCode)) = '' THEN 0 WHEN LTRIM(RTRIM(LinkCode)) NOT LIKE '%[^0-9.]%' AND LTRIM(RTRIM(LinkCode)) LIKE '%[0-9]%' AND LTRIM(RTRIM(LinkCode)) NOT LIKE '%.%.%' AND LEN(LTRIM(RTRIM(LinkCode))) <= 15 THEN CAST(ROUND(CAST(LTRIM(RTRIM(LinkCode)) AS FLOAT), 0) AS BIGINT) END AS Link, * FROM @PS_Rev) x
    GROUP BY x.Link, x.LinkTax, x.LinkSrc, x.LinkSTax;

    -- POS WIN: 'Unbalance Interface!' when the lines do not sum to zero.
    IF ROUND(@PS_Run, 2) <> 0
    BEGIN SET @PS_Fail = 1; BREAK; END;

    SELECT @PS_n = COUNT(*) FROM @PS_Post;
    IF @PS_n = 0 BREAK;

    -- The credit limit (MM_PosFolioPostGuard): the folio's active balance plus what this close posts to it.
    SELECT @PS_Total = ISNULL(SUM(Amount), 0) FROM @PS_Post;
    IF @PS_Sign = -1 AND ROUND(@PS_Posted, 2) <> ROUND(@PS_Total, 2)
    BEGIN SET @PS_Why = 'folio_post_missing'; SET @PS_Fail = 1; BREAK; END;
    IF @PS_Sign = 1 AND @PS_Limit > 0 AND @PS_Total > 0
    BEGIN
        SET @PS_Key = CONVERT(BIGINT, @PS_Folio);
        SET @PS_Sql = N'SELECT @PS_Owed = ISNULL(SUM(TransactionAmount), 0) FROM ' + @PS_FO + N'FolioTransaction WHERE FolioNum = @PS_Key AND FolioBalanceCode = ''A'';';
        EXEC sp_executesql @PS_Sql, N'@PS_Key BIGINT, @PS_Owed NUMERIC(28,2) OUTPUT', @PS_Key = @PS_Key, @PS_Owed = @PS_Owed OUTPUT;
        IF @PS_Owed + @PS_Total > @PS_Limit
        BEGIN SET @PS_Why = 'room_charge_over_credit_limit'; SET @PS_Fail = 1; BREAK; END;
    END;

    SET @PS_FolioText = CONVERT(VARCHAR(10), CONVERT(BIGINT, @PS_Folio));
    SET @PS_Ref = CONVERT(VARCHAR(30), @CheckNo);
    SET @PS_Sql = N'EXEC ' + @PS_FO + N'PostInterfaceTransactionToFolio @FolioNum = @PS_FolioText, @FolioBalanceCode = @PS_Bal, '
        + N'@TransactionCode = @PS_Major, @TransactionSubCode = @PS_Minor, @RefNumber = @PS_Ref, @TransactionAmount = @PS_Amount, '
        + N'@SubAmount = @PS_Sub, @TaxAmount = @PS_Tax, @TaxCode = @PS_TaxCode, @ServiceAmount = @PS_Srv, @ServiceChargeCode = @PS_SrvCode, '
        + N'@Count = @PS_Count, @MealPeriodNumber = @PS_Meal, @Comment = @PS_Comment, @OriginAmount = @PS_Org, @OriginCurrency = @PS_OrgCur, '
        + N'@TransactionTime = @PS_Now, @RptExRate = @PS_ExRate, @StsCode1 = @PS_S1, @StsCode2 = @PS_S2, @StsCode3 = @PS_S3, @StsCode4 = @PS_S4, '
        + N'@StsCode5 = @PS_S5, @StsCode6 = @PS_S6, @StsCode7 = @PS_S7, @StsCode8 = @PS_S8, @STaxAmount = @PS_STax, @STaxCode = @PS_STaxCode;';

    SAVE TRANSACTION PS_Post;
    BEGIN TRY
        WHILE @PS_i <= @PS_n
        BEGIN
            SELECT @PS_Major = Major, @PS_Minor = Minor, @PS_Amount = Amount * @PS_Sign, @PS_Sub = Sub * @PS_Sign, @PS_Tax = Tax * @PS_Sign,
                   @PS_TaxCode = TaxCode, @PS_Srv = Srv * @PS_Sign, @PS_SrvCode = SrvCode, @PS_Count = Cnt * @PS_Sign, @PS_Comment = Comment,
                   @PS_Org = Org * @PS_Sign, @PS_OrgCur = OrgCur, @PS_STax = STax * @PS_Sign, @PS_STaxCode = STaxCode
            FROM @PS_Post WHERE Seq = @PS_i;
            EXEC sp_executesql @PS_Sql,
                N'@PS_FolioText VARCHAR(10), @PS_Bal VARCHAR(10), @PS_Major VARCHAR(10), @PS_Minor VARCHAR(10), @PS_Ref VARCHAR(30), @PS_Amount NUMERIC(18,2), @PS_Sub NUMERIC(18,2), @PS_Tax NUMERIC(18,2), @PS_TaxCode VARCHAR(10), @PS_Srv NUMERIC(18,2), @PS_SrvCode VARCHAR(10), @PS_Count INT, @PS_Meal INT, @PS_Comment NVARCHAR(200), @PS_Org NUMERIC(18,9), @PS_OrgCur VARCHAR(20), @PS_Now DATETIME, @PS_ExRate NUMERIC(28,16), @PS_S1 VARCHAR(20), @PS_S2 VARCHAR(20), @PS_S3 VARCHAR(20), @PS_S4 VARCHAR(20), @PS_S5 VARCHAR(20), @PS_S6 VARCHAR(20), @PS_S7 VARCHAR(20), @PS_S8 VARCHAR(20), @PS_STax NUMERIC(18,2), @PS_STaxCode VARCHAR(10)',
                @PS_FolioText = @PS_FolioText, @PS_Bal = @PS_Bal, @PS_Major = @PS_Major, @PS_Minor = @PS_Minor, @PS_Ref = @PS_Ref, @PS_Amount = @PS_Amount,
                @PS_Sub = @PS_Sub, @PS_Tax = @PS_Tax, @PS_TaxCode = @PS_TaxCode, @PS_Srv = @PS_Srv, @PS_SrvCode = @PS_SrvCode, @PS_Count = @PS_Count,
                @PS_Meal = @PS_Meal, @PS_Comment = @PS_Comment, @PS_Org = @PS_Org, @PS_OrgCur = @PS_OrgCur, @PS_Now = @PS_Now, @PS_ExRate = @PS_ExRate,
                @PS_S1 = @PS_S1, @PS_S2 = @PS_S2, @PS_S3 = @PS_S3, @PS_S4 = @PS_S4, @PS_S5 = @PS_S5, @PS_S6 = @PS_S6, @PS_S7 = @PS_S7, @PS_S8 = @PS_S8,
                @PS_STax = @PS_STax, @PS_STaxCode = @PS_STaxCode;
            SET @PS_i = @PS_i + 1;
        END;
    END TRY
    BEGIN CATCH
        -- SQL Server 2008 R2 has no THROW: the rethrow is a RAISERROR carrying the original number as the [#n] tag
        -- of its text (CommandError::sql_number reads it back), then RETURN ends the batch as THROW did.
        SELECT @PS_EN = ERROR_NUMBER(), @PS_EM = ERROR_MESSAGE(), @PS_ET = ERROR_STATE(),
               @PS_ES = CASE WHEN ERROR_SEVERITY() BETWEEN 11 AND 18 THEN ERROR_SEVERITY() ELSE 16 END;
        IF @PS_EN IN (229, 230, 262, 297, 300) OR XACT_STATE() <> 1
        BEGIN
            RAISERROR(N'[#%d] %s', @PS_ES, @PS_ET, @PS_EN, @PS_EM);
            RETURN;
        END;
        ROLLBACK TRANSACTION PS_Post;
        SET @PS_Fail = 1;
        BREAK;
    END CATCH;
    BREAK;
END;
"#
    };
}

pub(crate) use post_to_smile;

/// `order.check_reopen` (RT-1766 S085): POS WIN's reopen with the PostToSmile reversal; status row
/// `IsOut, Reason, FolioReversed, FolioNum, ReversedLines, ReversedAmount`.
pub const CHECK_REOPEN: &str = concat!(
    r#"SET NOCOUNT ON;

-- order.check_reopen (RT-1766 S085): POS WIN's reopen of a closed bill (mdlMain.cs:3204-3239, docs/superpowers/specs/
-- 2026-09-22-order-payment-check-parity-map.md "Reopen bill"): the bill's permanent rows go back to the open-check tables and, when
-- the store posts this check to its Front Office (the PostToSmile gate of order.check_close, ADR 0179), the post is reversed with every
-- amount and the count negated (POS WIN PostToSmile ChkVoid), so the next close posts it again and the folio nets to one close.
-- Reversed from the rows the next close reads (moved back first), by the very block the close posts with (@PS_Sign = -1): the same
-- gate, folio choice (room-charge line, TrnLinkByRVC.LinkFolio, city ledger, PaymentMode.IntFolio), folio guard (FolioStatus,
-- NoPostFlag; no credit limit for a reversal), link codes and balance. Fails closed: everything after SAVE TRANSACTION RO_Reopen
-- rolls back on any refusal, so a reopen the Front Office cannot take writes nothing (folio_reverse_required, room_no_post,
-- folio_closed, folio_post_missing, meal_period_unknown) and the bill stays closed. The close's MemberPoint award is taken back
-- too. A check still open, or with open lines left, answers check_not_closed.
IF @@TRANCOUNT = 0
BEGIN
    SELECT 1 AS IsOut, 'folio_reverse_required' AS Reason, 0 AS FolioReversed, CAST(0 AS BIGINT) AS FolioNum, 0 AS ReversedLines,
           CAST(0 AS DECIMAL(18,2)) AS ReversedAmount;
    RETURN;
END;

IF EXISTS (SELECT 1 FROM dbo.tmpInvoice WITH (UPDLOCK, HOLDLOCK) WHERE CheckNo = @CheckNo)
   OR EXISTS (SELECT 1 FROM dbo.tmpTrn WITH (UPDLOCK, HOLDLOCK) WHERE CheckNo = @CheckNo)
BEGIN
    SELECT 1 AS IsOut, 'check_not_closed' AS Reason, 0 AS FolioReversed, CAST(0 AS BIGINT) AS FolioNum, 0 AS ReversedLines,
           CAST(0 AS DECIMAL(18,2)) AS ReversedAmount;
    RETURN;
END;

IF NOT EXISTS (SELECT 1 FROM dbo.Invoice WITH (UPDLOCK, HOLDLOCK) WHERE CheckNo = @CheckNo AND RVC = @RVCNo)
BEGIN
    SELECT 1 AS IsOut, 'check_not_found' AS Reason, 0 AS FolioReversed, CAST(0 AS BIGINT) AS FolioNum, 0 AS ReversedLines,
           CAST(0 AS DECIMAL(18,2)) AS ReversedAmount;
    RETURN;
END;

SAVE TRANSACTION RO_Reopen;

-- POS WIN logs the closed header before it moves it back (mdlMain.ReOpenCheck 164096-164112): its own column list (those both
-- tables have), the time and the clerk (cut to the column, which is narrower than a clerk code on some builds).
IF OBJECT_ID(N'dbo.ReOpenLog', N'U') IS NOT NULL
BEGIN
    DECLARE @RO_LogCols NVARCHAR(MAX), @RO_LogSql NVARCHAR(MAX);
    SELECT @RO_LogCols = STUFF((
        SELECT N',' + QUOTENAME(d.name)
        FROM sys.columns d
        JOIN sys.columns s ON s.object_id = OBJECT_ID(N'dbo.Invoice') AND s.name = d.name
        WHERE d.object_id = OBJECT_ID(N'dbo.ReOpenLog')
          AND d.name IN (N'CheckNo', N'IYear', N'IMonth', N'IDay', N'OpenTime', N'OpenBy', N'CloseTime', N'CloseBy', N'SubTotal', N'Discount', N'SurCharge', N'BeforeTax',
                      N'TaxTotal', N'TotalBase', N'TotalPref', N'TotalPaid', N'ClientCode', N'PONumber', N'InvStatus', N'RVC', N'TaxOmit', N'DeliverBy', N'ReceiveBy', N'Refund',
                      N'RefundOf', N'AuthorCashier', N'Status', N'SalesAgent1', N'Commision1', N'SalesAgent2', N'Commision2', N'StsCode1', N'StsCode2', N'StsCode3', N'StsCode4', N'StsCode5',
                      N'StsCode6', N'StsCode7', N'StsCode8', N'WSID', N'InvType', N'MealPeriod', N'ShiftPeriod', N'TableNo', N'SubTableNo', N'NGuest', N'NChild', N'PostedToInterface', N'PrintChkSummary')
        ORDER BY d.column_id
        FOR XML PATH(N''), TYPE).value(N'.', N'NVARCHAR(MAX)'), 1, 1, N'');
    SET @RO_LogSql = N'INSERT INTO dbo.ReOpenLog (' + @RO_LogCols + N', ReOpenTime, ReOpenBy) SELECT ' + @RO_LogCols
        + N', GETDATE(), LEFT(@ReopenBy, ISNULL(COLUMNPROPERTY(OBJECT_ID(N''dbo.ReOpenLog''), N''ReOpenBy'', ''PRECISION''), 5)) '
        + N'FROM dbo.Invoice WHERE CheckNo = @CheckNo AND RVC = @RVCNo;';
    EXEC sys.sp_executesql @RO_LogSql, N'@ReopenBy NVARCHAR(200), @CheckNo BIGINT, @RVCNo INT', @ReopenBy = @ReopenBy, @CheckNo = @CheckNo, @RVCNo = @RVCNo;
END;

-- POS WIN: tmpInvoice <- Invoice, tmpPayment <- Payment, tmpTaxTable <- TaxTable (its open row dropped first), tmpTrn <- Trn,
-- tmpARINV <- ARINV, tmpCCINV <- CCINV, each permanent row deleted after its copy. POS WIN copies with SELECT *; here every column
-- both tables have (by name, no identity, computed or rowversion column), so a build whose two tables differ still reopens and
-- nothing either side lacks is invented. A table the build lacks is skipped, as the close skips it.
IF OBJECT_ID(N'dbo.tmpTaxTable', N'U') IS NOT NULL DELETE FROM dbo.tmpTaxTable WHERE TCheckNo = @CheckNo;
DECLARE @RO_Pairs TABLE (Seq INT PRIMARY KEY, Src SYSNAME, Dst SYSNAME, KeyCol SYSNAME);
INSERT INTO @RO_Pairs (Seq, Src, Dst, KeyCol) VALUES
    (1, N'Invoice', N'tmpInvoice', N'CheckNo'), (2, N'Payment', N'tmpPayment', N'CheckNo'), (3, N'TaxTable', N'tmpTaxTable', N'TCheckNo'),
    (4, N'Trn', N'tmpTrn', N'CheckNo'), (5, N'ARInv', N'tmpARInv', N'CheckNo'), (6, N'CCInv', N'tmpCCInv', N'CheckNo');
DECLARE @RO_i INT = 1, @RO_Src SYSNAME, @RO_Dst SYSNAME, @RO_Key SYSNAME, @RO_SrcId INT, @RO_DstId INT, @RO_Cols NVARCHAR(MAX),
        @RO_Sql NVARCHAR(MAX);
WHILE @RO_i <= 6
BEGIN
    SELECT @RO_Src = Src, @RO_Dst = Dst, @RO_Key = KeyCol FROM @RO_Pairs WHERE Seq = @RO_i;
    SET @RO_SrcId = OBJECT_ID(N'dbo.' + QUOTENAME(@RO_Src), N'U');
    SET @RO_DstId = OBJECT_ID(N'dbo.' + QUOTENAME(@RO_Dst), N'U');
    SET @RO_Cols = NULL;
    IF @RO_SrcId IS NOT NULL AND @RO_DstId IS NOT NULL
        SET @RO_Cols = STUFF((SELECT N', ' + QUOTENAME(d.name) FROM sys.columns d
                              JOIN sys.columns s ON s.object_id = @RO_SrcId AND s.name = d.name
                              WHERE d.object_id = @RO_DstId AND d.is_identity = 0 AND d.is_computed = 0
                                AND TYPE_NAME(d.system_type_id) <> N'timestamp'
                              ORDER BY d.column_id FOR XML PATH(''), TYPE).value('.', 'NVARCHAR(MAX)'), 1, 2, N'');
    IF @RO_Cols IS NOT NULL
    BEGIN
        SET @RO_Sql = N'INSERT INTO dbo.' + QUOTENAME(@RO_Dst) + N' (' + @RO_Cols + N') SELECT ' + @RO_Cols + N' FROM dbo.'
            + QUOTENAME(@RO_Src) + N' WHERE ' + QUOTENAME(@RO_Key) + N' = @CheckNo; DELETE FROM dbo.' + QUOTENAME(@RO_Src)
            + N' WHERE ' + QUOTENAME(@RO_Key) + N' = @CheckNo;';
        EXEC sp_executesql @RO_Sql, N'@CheckNo BIGINT', @CheckNo = @CheckNo;
    END;
    SET @RO_i = @RO_i + 1;
END;

-- POS WIN rebuilds tmpTrnInfo with every line sent (PToOrder 1); with the PDA's own tmpTrnInfo columns (ChkQty is never written).
IF OBJECT_ID(N'dbo.tmpTrnInfo', N'U') IS NOT NULL
BEGIN
    DELETE FROM dbo.tmpTrnInfo WHERE CheckNo = @CheckNo;
    INSERT INTO dbo.tmpTrnInfo (CheckNo, TrnNo, PToOrder, POrderTime, PToCheck, Void, OrderQty)
    SELECT t.CheckNo, t.TrnSeq, 1, GETDATE(), 0, 0, t.TrnQty FROM dbo.tmpTrn t WHERE t.CheckNo = @CheckNo;
END;

-- The PDA close copies a column subset to Invoice, without MealPeriod, so a bill it closed comes back with none (tmpTrn.MealPeriod
-- is the guest/seat number, not a meal period). A bill whose post is reversed takes the meal period of that post's folio rows (in the
-- block below, refused when unknown). A bill with nothing to reverse posts nothing now, so it takes the band of its open time, as
-- order.check_open picks it for a new check; its next close posts with that.
UPDATE I SET MealPeriod = ISNULL(NULLIF((SELECT TOP 1 mp.MealNo FROM dbo.MealPeriod mp WHERE mp.RVCNo = @RVCNo AND ((DATEPART(HOUR,I.OpenTime)*100+DATEPART(MINUTE,I.OpenTime)) BETWEEN mp.FromTime AND mp.ToTime OR (mp.ToTime < mp.FromTime AND (DATEPART(HOUR,I.OpenTime)*100+DATEPART(MINUTE,I.OpenTime)) < mp.ToTime) OR (mp.ToTime < mp.FromTime AND (DATEPART(HOUR,I.OpenTime)*100+DATEPART(MINUTE,I.OpenTime)) > mp.FromTime)) ORDER BY mp.MealNo), 0), 1)
FROM dbo.tmpInvoice I WHERE I.CheckNo = @CheckNo AND ISNULL(I.MealPeriod, 0) = 0;

DECLARE @PS_Fail BIT = 0, @PS_Why VARCHAR(40) = 'folio_reverse_required', @PS_Sign INT = -1;
"#,
    post_to_smile!(),
    r#"
IF @PS_Fail = 1
BEGIN
    ROLLBACK TRANSACTION RO_Reopen;
    SELECT 1 AS IsOut, @PS_Why AS Reason, 0 AS FolioReversed, CAST(0 AS BIGINT) AS FolioNum, 0 AS ReversedLines,
           CAST(0 AS DECIMAL(18,2)) AS ReversedAmount;
    RETURN;
END;

-- The reversal posted with the close's own meal period: the reopened bill keeps it, so the next close posts with it again.
IF @PS_n > 0 UPDATE dbo.tmpInvoice SET MealPeriod = @PS_Meal WHERE CheckNo = @CheckNo;

-- ProcessMbrPoint (mdlMain.cs:2036-2130) awards loyalty points at close (order.check_close, same gate): the reopen takes back what
-- the check's closes still hold, the net of its 'POS' award rows per member, with one negating row each, so a re-close awards once.
-- A check whose net is already zero gets no row (a replay or a second reopen writes nothing). TRY_CONVERT: RefNo may hold other
-- applications' references.
IF OBJECT_ID('dbo.MemberPoint') IS NOT NULL
   AND ISNULL((SELECT ParaStr FROM dbo.GlobPara WHERE ParaName = 'MemberControl'), '0') = '1'
    INSERT INTO dbo.MemberPoint (PType, PApp, RefNo, MemberID, Amount, Point, UserID, PTime, PDate, PDesc, IsQpoint)
    SELECT 0, 'POS', @CheckNo, m.MemberID, -m.Amount, -m.Point, @ReopenBy, GETDATE(), GETDATE(), N'Reopen Bill', 0
    FROM (SELECT MemberID, SUM(ISNULL(Amount, 0)) AS Amount, SUM(ISNULL(Point, 0)) AS Point
          FROM dbo.MemberPoint
          WHERE PType = 0 AND PApp = 'POS' AND ISNULL(IsQpoint, 0) = 0 AND CASE WHEN RefNo = '' THEN 0 WHEN RefNo NOT LIKE '%[^0-9]%' AND LEN(RefNo) <= 18 THEN CAST(RefNo AS BIGINT) END = @CheckNo
          GROUP BY MemberID) m
    WHERE m.Amount <> 0 OR m.Point <> 0;

SELECT 0 AS IsOut, 'ok' AS Reason, CASE WHEN @PS_n > 0 THEN 1 ELSE 0 END AS FolioReversed,
       CAST(CASE WHEN @PS_n > 0 THEN CONVERT(BIGINT, @PS_Folio) ELSE 0 END AS BIGINT) AS FolioNum, @PS_n AS ReversedLines,
       CAST(ISNULL((SELECT SUM(Amount) FROM @PS_Post), 0) * @PS_Sign AS DECIMAL(18,2)) AS ReversedAmount;"#
);
