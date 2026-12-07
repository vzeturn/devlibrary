-- Minimal SYNTHETIC seed for SMILE_POS so POS WIN 6.091 can start against smile_pos_vendor_schema.sql (RT-2195, ADR 0244).
-- Every value is invented test data (outlet, cashier, items, tables); nothing comes from a store database.
-- Run in SMILE_POS after smile_pos_vendor_schema.sql. The SMILE_SVR block runs only when that database exists:
-- POS WIN reads its licence/version rows (GlobPara SMILECode/SMILECodeNew/IDSTRING/UseCmdShell, ListData) there,
-- and no SMILE_SVR schema was available, so only the two tables and columns POS WIN queries are created.
-- No licence code is seeded: whether POS WIN starts without one is what the spike records.
SET NOCOUNT ON;
SET XACT_ABORT ON;
BEGIN TRANSACTION;

-- Business date and global switches read at start-up (all features off).
INSERT dbo.GlobPara (ParaName, ParaStr, ParaType, ParaDesc, RVC, Status) VALUES
 ('CurYear', '2026', 1, 'Oracle test business year', 0, 1),
 ('CurMonth', '12', 1, 'Oracle test business month', 0, 1),
 ('CurDay', '7', 1, 'Oracle test business day', 0, 1),
 ('CompanyRptName', 'ORACLE TEST HOTEL', 1, 'Synthetic', 0, 1),
 ('CompanyRptAddr', '1 Test Street', 1, 'Synthetic', 0, 1),
 ('HotelID', '0', 1, 'Synthetic', 0, 1),
 ('ARDatabase', '', 1, 'No AR database', 0, 1),
 ('MBRDatabase', '', 1, 'No member database', 0, 1),
 ('GolfDatabase', '', 1, 'No golf database', 0, 1),
 ('ClientDatabase', '', 1, 'No client database', 0, 1),
 ('StockDB', '', 1, 'No stock database', 0, 1),
 ('FoodCourtMode', '0', 1, 'Off', 0, 1),
 ('MoneyCardMode', '0', 1, 'Off', 0, 1),
 ('ExternalDiscount', '0', 1, 'Off', 0, 1),
 ('CardMember', '0', 1, 'Off', 0, 1),
 ('GuestRoomCard', '0', 1, 'Off', 0, 1),
 ('ARControl', '0', 1, 'Off', 0, 1),
 ('TaxByIClass', '0', 1, 'Off', 0, 1),
 ('PaymentRound', '0', 1, 'Off', 0, 1),
 ('PaymentRoundTo', '0', 1, 'Off', 0, 1),
 ('MalaysiaRound', '0', 1, 'Off', 0, 1);

-- One base currency (VND, no decimals).
INSERT dbo.CurrencyDef (CrCode, CrSymbol, CrName, ExRate, DivideBase, DecNo, DecDiv, CrPref, RVC, Status)
VALUES (1, 'VND', 'Vietnam Dong', 1, 1, 0, 1, 1, 0, 1);

-- One outlet.
INSERT dbo.DefRVCList (RVCNo, RVCName, Status, RVCType) VALUES (1, N'ORACLE TEST OUTLET', 1, 0);
INSERT dbo.RVCDef (RVC, RVCName, isActive, Status) VALUES (1, 'ORACLE TEST OUTLET', 1, 1);

-- One synthetic cashier (PIN 1111) on that outlet.
INSERT dbo.CashierDef (Initial, PassWord, FullName, Class, Security, isTrainee, RVC, Status, IsDisable, NotCashier)
VALUES ('TST', '1111', 'Oracle Test Cashier', 1, 9, 0, 1, 1, 0, 0);
INSERT dbo.CashierRVC (Cashier, RVC) VALUES ('TST', 1);

-- One menu with two items.
INSERT dbo.ItemMenu (MenuNo, MenuName, MenuActive, MenuOrder, RVC, Status) VALUES (1, 'TEST MENU', 1, 1, 1, 1);
INSERT dbo.ItemDef (ICode, IName, PrintName, IGroup, IClass, IMenu, IActive, Price, ICurrency, OpenPrice, ItemType, OpenItem, RVC, Status, AllLoc, isPOSItem)
VALUES ('TST01', 'Test Coffee', 'Test Coffee', 1, 1, 1, 1, 25000, 1, 0, 0, 0, 1, 1, 1, 1),
       ('TST02', 'Test Water', 'Test Water', 1, 1, 1, 1, 10000, 1, 0, 0, 0, 1, 1, 1, 1);
INSERT dbo.RVCItem (RVC, ItemCode, PrintName, Active, Price, Status, OpenPrice, OpenItem)
VALUES (1, 'TST01', 'Test Coffee', 1, 25000, 1, 0, 0), (1, 'TST02', 'Test Water', 1, 10000, 1, 0, 0);
INSERT dbo.RVCItemMenu (RVC, ItemCode, ItemMenu, ItemShow, Status) VALUES (1, 'TST01', 1, 1, 1), (1, 'TST02', 1, 1, 1);

-- One cash payment mode.
SET IDENTITY_INSERT dbo.PaymentMode ON;
INSERT dbo.PaymentMode (PNo, PMode, PDesc, POrder, PType, Interface, isActive, TrnCode, TrnSub, ZeroPayment, IntFolio)
VALUES (1, 'CASH', 'Cash', 1, 0, 0, 1, 200, 1, 0, '');
SET IDENTITY_INSERT dbo.PaymentMode OFF;

-- Four tables on the outlet.
INSERT dbo.TableList (TableNum, TableType, TableArea, Description, RVC, TableStatus, IsActive)
VALUES ('T01', 0, 1, 'Table 1', 1, 0, 1), ('T02', 0, 1, 'Table 2', 1, 0, 1),
       ('T03', 0, 1, 'Table 3', 1, 0, 1), ('T04', 0, 1, 'Table 4', 1, 0, 1);

COMMIT TRANSACTION;
GO

IF DB_ID(N'SMILE_SVR') IS NOT NULL
BEGIN
    EXEC (N'USE SMILE_SVR;
IF OBJECT_ID(N''dbo.GlobPara'') IS NULL CREATE TABLE dbo.GlobPara (ParaName varchar(50) NOT NULL PRIMARY KEY, ParaStr varchar(255) NULL);
IF OBJECT_ID(N''dbo.ListData'') IS NULL CREATE TABLE dbo.ListData (DataName varchar(50) NOT NULL PRIMARY KEY, DataActive bit NOT NULL, Version varchar(20) NULL, DataDescription varchar(100) NULL);
IF NOT EXISTS (SELECT 1 FROM dbo.GlobPara WHERE ParaName = ''UseCmdShell'') INSERT dbo.GlobPara (ParaName, ParaStr) VALUES (''UseCmdShell'', ''0'');
IF NOT EXISTS (SELECT 1 FROM dbo.ListData WHERE DataName = ''SMILE_POS'') INSERT dbo.ListData (DataName, DataActive, Version, DataDescription) VALUES (''SMILE_POS'', 1, ''6.091'', ''Oracle test'');');
END
GO
