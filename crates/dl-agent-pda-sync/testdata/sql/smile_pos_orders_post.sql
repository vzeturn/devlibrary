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

-- RT-2107: the open-check VAT header in the vendor shape (oracle/smile_pos_vendor_schema.sql). The catalog lists only
-- some of its columns, order.check_open writes ClientVAT and the close copies the row with INSERT ... SELECT *.
-- The key is declared inside CREATE TABLE: this file runs as one batch, where a later
-- ALTER TABLE is checked against the dropped (nullable) catalog table (error 8111).
IF OBJECT_ID(N'dbo.TmpTaxTable', N'U') IS NOT NULL DROP TABLE dbo.TmpTaxTable;
IF OBJECT_ID(N'dbo.TaxTable', N'U') IS NOT NULL DROP TABLE dbo.TaxTable;
CREATE TABLE [dbo].[TaxTable] (
    [TCheckNo] numeric(11,0) NOT NULL,
    [TYear] numeric(4,0) NULL,
    [TMonth] numeric(2,0) NULL,
    [TDay] numeric(2,0) NULL,
    [BillSeri] char(20) NULL,
    [BillNo] char(20) NULL,
    [ClientVAT] varchar(50) NULL,
    [ClientName] varchar(255) NULL,
    [Company] varchar(255) NULL,
    [Address] varchar(255) NULL,
    [TDate] datetime NULL,
    [Sub1] numeric(16,0) NULL,
    [Tax1] numeric(16,0) NULL,
    [Sub2] numeric(16,0) NULL,
    [Tax2] numeric(16,0) NULL,
    [Sub3] numeric(16,0) NULL,
    [Tax3] numeric(16,0) NULL,
    [Sub4] numeric(16,0) NULL,
    [Tax4] numeric(16,0) NULL,
    [Sub5] numeric(16,0) NULL,
    [Tax5] numeric(16,0) NULL,
    [Sub6] numeric(16,0) NULL,
    [Tax6] numeric(16,0) NULL,
    [Sub7] numeric(16,0) NULL,
    [Tax7] numeric(16,0) NULL,
    [Sub8] numeric(16,0) NULL,
    [Tax8] numeric(16,0) NULL,
    [TSubTTL] numeric(16,0) NULL,
    [TTaxTTL] numeric(16,0) NULL,
    [RVC] tinyint NULL,
    [TTotal] numeric(16,0) NULL,
    [TStatus] tinyint NULL,
    [PostToGL] bit NULL,
    [InvContent] varchar(500) NULL,
    [PrintDate] datetime NULL,
    [PrintBy] varchar(30) NULL,
    [PrintMergeID] bigint NULL,
    [BankAccount] varchar(50) NULL,
    [Tel] varchar(50) NULL,
    [Address1] varchar(500) NULL,
    [Email] varchar(100) NULL,
    [IdentityNumber] nvarchar(max) NULL,
    [InvCode] varchar(100) NULL,
    [MoreInfo] varchar(100) NULL,
    [Nationality] varchar(20) NULL,
    [PassportNo] varchar(30) NULL,
    PRIMARY KEY NONCLUSTERED (TCheckNo)
);
CREATE TABLE [dbo].[TmpTaxTable] (
    [TCheckNo] numeric(11,0) NOT NULL,
    [TYear] numeric(4,0) NULL,
    [TMonth] numeric(2,0) NULL,
    [TDay] numeric(2,0) NULL,
    [BillSeri] char(20) NULL,
    [BillNo] char(10) NULL,
    [ClientVAT] varchar(50) NULL,
    [ClientName] varchar(255) NULL,
    [Company] varchar(255) NULL,
    [Address] varchar(255) NULL,
    [TDate] datetime NULL,
    [Sub1] numeric(16,0) NULL,
    [Tax1] numeric(16,0) NULL,
    [Sub2] numeric(16,0) NULL,
    [Tax2] numeric(16,0) NULL,
    [Sub3] numeric(16,0) NULL,
    [Tax3] numeric(16,0) NULL,
    [Sub4] numeric(16,0) NULL,
    [Tax4] numeric(16,0) NULL,
    [Sub5] numeric(16,0) NULL,
    [Tax5] numeric(16,0) NULL,
    [Sub6] numeric(16,0) NULL,
    [Tax6] numeric(16,0) NULL,
    [Sub7] numeric(16,0) NULL,
    [Tax7] numeric(16,0) NULL,
    [Sub8] numeric(16,0) NULL,
    [Tax8] numeric(16,0) NULL,
    [TSubTTL] numeric(16,0) NULL,
    [TTaxTTL] numeric(16,0) NULL,
    [RVC] tinyint NULL,
    [TTotal] numeric(16,0) NULL,
    [TStatus] tinyint NULL,
    [PostToGL] bit NULL,
    [InvContent] varchar(500) NULL,
    [PrintDate] datetime NULL,
    [PrintBy] varchar(30) NULL,
    [PrintMergeID] bigint NULL,
    [BankAccount] varchar(50) NULL,
    [Tel] varchar(50) NULL,
    [Address1] varchar(500) NULL,
    [Email] varchar(100) NULL,
    [IdentityNumber] nvarchar(max) NULL,
    [InvCode] varchar(100) NULL,
    [MoreInfo] varchar(100) NULL,
    [Nationality] varchar(20) NULL,
    [PassportNo] varchar(30) NULL,
    PRIMARY KEY NONCLUSTERED (TCheckNo)
);
