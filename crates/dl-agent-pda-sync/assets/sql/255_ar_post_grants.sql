-- txn.ar_post_invoice writes and deletes the A/R invoice of a closed cloud bill in the store's AR database (RT-1558 S031, POS WIN
-- mdlMain.PostARAPInvoice / DeleteARInvoice). Run from the POS database like the rest. In the AR database named by dbo.GlobPara
-- 'ARDatabase' (row 0 first, then the lowest RVC; name checked against ^[A-Za-z0-9_]+$ and bracketed; no default) [pda_sync] gets a
-- user (when it has none), SELECT on CLIENT (the account check), SELECT/INSERT/DELETE on ARInvoicePayment and ARTransactionDetail
-- (the invoice and its 903 detail) and EXECUTE on the vendor ARReCalculateBalance (the account balance). Self-contained; no schema
-- change, no vendor object is altered (docs/internal/pos-compat.md); idempotent (GRANT is repeatable). Without a usable AR database,
-- table or procedure it grants nothing for that; the posting is then refused, never the bootstrap. Unverified on a real store.
DECLARE @ar sysname = (SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.GlobPara WHERE ParaName = N'ARDatabase' AND ParaStr IS NOT NULL AND LTRIM(RTRIM(ParaStr)) <> N'' ORDER BY CASE WHEN ISNULL(RVC, 0) = 0 THEN 0 ELSE 1 END, RVC);
IF @ar IS NOT NULL AND @ar NOT LIKE N'%[^A-Za-z0-9_]%' AND DB_ID(@ar) IS NOT NULL AND DB_ID(@ar) <> DB_ID()
BEGIN
    DECLARE @sql nvarchar(max) = N'USE ' + QUOTENAME(@ar) + N';
        IF NOT EXISTS (SELECT 1 FROM sys.database_principals WHERE name = N''pda_sync'')
            CREATE USER [pda_sync] FOR LOGIN [pda_sync];
        IF OBJECT_ID(N''dbo.CLIENT'', N''U'') IS NOT NULL
            GRANT SELECT ON OBJECT::dbo.CLIENT TO [pda_sync];
        IF OBJECT_ID(N''dbo.ARInvoicePayment'', N''U'') IS NOT NULL
            GRANT SELECT, INSERT, DELETE ON OBJECT::dbo.ARInvoicePayment TO [pda_sync];
        IF OBJECT_ID(N''dbo.ARTransactionDetail'', N''U'') IS NOT NULL
            GRANT SELECT, INSERT, DELETE ON OBJECT::dbo.ARTransactionDetail TO [pda_sync];
        IF OBJECT_ID(N''dbo.ARReCalculateBalance'', N''P'') IS NOT NULL
            GRANT EXECUTE ON OBJECT::dbo.ARReCalculateBalance TO [pda_sync];';
    EXECUTE sys.sp_executesql @sql;
END
