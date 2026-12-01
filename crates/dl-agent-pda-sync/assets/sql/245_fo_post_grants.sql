-- txn.fo_post_batch reads the Front Office base currency decimals and the hotel date before it posts a cloud folio batch
-- (RT-1558 S027, ADR 0217). Run from the POS database like the rest. In the Front Office database named by dbo.Para 'InterfaceDB'
-- (default SMILE_FO; first RVC row, name checked against ^[A-Za-z0-9_]+$ and bracketed) [pda_sync] gets a user (when it has none)
-- and SELECT on CurrencyDef (NoOfDec of the base currency) and HotelParameter (HotelDate, the TransactionTime of every line).
-- Folio, FolioBalanceCode and EXECUTE on the vendor folio post procedure come from script 195. Self-contained; no schema change,
-- no vendor object is altered (docs/internal/pos-compat.md); idempotent (GRANT is repeatable). Without a usable Front Office
-- database or table it grants nothing for that; the batch is then refused, never the bootstrap. Unverified on a real store.
DECLARE @fo sysname = (SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.Para WHERE ParaName = N'InterfaceDB' AND ParaStr IS NOT NULL AND LTRIM(RTRIM(ParaStr)) <> N'' ORDER BY RVC);
IF @fo IS NULL SET @fo = N'SMILE_FO';
IF @fo NOT LIKE N'%[^A-Za-z0-9_]%' AND DB_ID(@fo) IS NOT NULL AND DB_ID(@fo) <> DB_ID()
BEGIN
    DECLARE @sql nvarchar(max) = N'USE ' + QUOTENAME(@fo) + N';
        IF NOT EXISTS (SELECT 1 FROM sys.database_principals WHERE name = N''pda_sync'')
            CREATE USER [pda_sync] FOR LOGIN [pda_sync];
        IF OBJECT_ID(N''dbo.CurrencyDef'', N''U'') IS NOT NULL
            GRANT SELECT ON OBJECT::dbo.CurrencyDef TO [pda_sync];
        IF OBJECT_ID(N''dbo.HotelParameter'', N''U'') IS NOT NULL
            GRANT SELECT ON OBJECT::dbo.HotelParameter TO [pda_sync];';
    EXECUTE sys.sp_executesql @sql;
END
