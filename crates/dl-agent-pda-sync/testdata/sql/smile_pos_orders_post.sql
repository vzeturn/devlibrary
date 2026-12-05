-- B9 (RT-0257), after the generated catalog shape: the cancelled-invoice archive mirrors the open-check header column for
-- column, because the inlined pda.spCancelOrder (and POS WIN's frmCheck.HideCheck) copies it with
-- INSERT INTO dbo.InvoiceCxl SELECT * FROM dbo.tmpInvoice. The catalog generation alone would give InvoiceCxl its own
-- column order, so it is rebuilt from tmpInvoice here (SqlTableCommandsIntegrationTests.cs gives both the same columns).
IF OBJECT_ID(N'dbo.InvoiceCxl', N'U') IS NOT NULL DROP TABLE dbo.InvoiceCxl;
SELECT TOP 0 * INTO dbo.InvoiceCxl FROM dbo.tmpInvoice;
IF COL_LENGTH(N'dbo.InvoiceCxl', N'PaymentMode') IS NULL OR COL_LENGTH(N'dbo.InvoiceCxl', N'CloseBy') IS NULL
    RAISERROR('the catalog shape lost tmpInvoice.PaymentMode or CloseBy', 16, 1);
-- RT-2107: the vendor FO link columns script 110 grants as a set (its guard tests PostAccLink only); the catalog shape
-- may add PostAccLink alone, which made every live bootstrap fail with 4615 "Invalid column name 'MidAccLink'".
DECLARE @fo_links TABLE (t sysname);
INSERT @fo_links VALUES ('TaxClassDef'), ('SurChgDef'), ('IClassDef'), ('CurrencyDef'), ('CCardDef');
DECLARE @fo_sql nvarchar(max) = N'';
SELECT @fo_sql = @fo_sql + N'ALTER TABLE dbo.' + QUOTENAME(f.t) + N' ADD ' + QUOTENAME(c.c) + N' varchar(20) NULL;'
FROM @fo_links f CROSS JOIN (VALUES ('PreAccLink'), ('MidAccLink'), ('PostAccLink')) c (c)
WHERE OBJECT_ID(N'dbo.' + f.t, N'U') IS NOT NULL AND COL_LENGTH(N'dbo.' + f.t, c.c) IS NULL;
EXEC (@fo_sql);
