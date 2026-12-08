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
-- The outlet's business date: POS WIN reads it per RVC from Para, not GlobPara
-- (mdlMain.CreateNewCheck 163010: Select ParaStr from Para where RVC=.. And ParaName='CurYear'), and so do the
-- agent verbs (batches.rs order.check_open). Same date as the GlobPara rows above.
INSERT dbo.Para (ParaName, ParaStr, ParaType, ParaDesc, RVC, Status) VALUES
 ('CurYear', '2026', 1, 'Oracle test business year', 1, 1),
 ('CurMonth', '12', 1, 'Oracle test business month', 1, 1),
 ('CurDay', '7', 1, 'Oracle test business day', 1, 1);

-- One synthetic cashier (PIN 1111) on that outlet.
-- frmLogin matches the keypad entry against CashierDef.TouchID (joined to CashierRVC of the picked outlet).
INSERT dbo.CashierDef (Initial, PassWord, FullName, Class, Security, isTrainee, RVC, Status, IsDisable, NotCashier, TouchID)
VALUES ('TST', '1111', 'Oracle Test Cashier', 1, 9, 0, 1, 1, 0, 0, '1111');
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


-- Schema-update markers: POS WIN runs mdlFixData.FixDatabase at start-up and applies every update whose UpdateNo is
-- missing from UpdateLog (ALTER TABLE ... ADD on columns this schema already has = unhandled 42S21 at start-up,
-- RT-2195 spike run 3). The schema is the end state of all 103 updates of 6.091, so mark them done (list from mdlFixData).
INSERT dbo.UpdateLog (ClerkID, UpdateDate, UpdateNo) VALUES
 ('ORACLE', '2026-12-07', 'POS_20100627_1'),
 ('ORACLE', '2026-12-07', 'POS_20100901_1'),
 ('ORACLE', '2026-12-07', 'POS_20101005_1'),
 ('ORACLE', '2026-12-07', 'POS_20101005_2'),
 ('ORACLE', '2026-12-07', 'POS_20101006_1'),
 ('ORACLE', '2026-12-07', 'POS_20110106_1'),
 ('ORACLE', '2026-12-07', 'POSW_20110325_1'),
 ('ORACLE', '2026-12-07', 'POSW_20110409_1'),
 ('ORACLE', '2026-12-07', 'POS_20110410_1'),
 ('ORACLE', '2026-12-07', 'POS_20110426_1'),
 ('ORACLE', '2026-12-07', 'POS_20110604_1'),
 ('ORACLE', '2026-12-07', 'POS_20110605_1'),
 ('ORACLE', '2026-12-07', 'POS_20111218_1'),
 ('ORACLE', '2026-12-07', 'POS_20120101_1'),
 ('ORACLE', '2026-12-07', 'POSW_20120115_1'),
 ('ORACLE', '2026-12-07', 'POSW_20120426_1'),
 ('ORACLE', '2026-12-07', 'POSW_20120504_1'),
 ('ORACLE', '2026-12-07', 'POSW_20120907_1'),
 ('ORACLE', '2026-12-07', 'POSW_20121017_1'),
 ('ORACLE', '2026-12-07', 'POSW_20121223_1'),
 ('ORACLE', '2026-12-07', 'POSW_20130221_1'),
 ('ORACLE', '2026-12-07', 'POSW_20130514_1'),
 ('ORACLE', '2026-12-07', 'POSW_20130618_1'),
 ('ORACLE', '2026-12-07', 'POSW_20130710_1'),
 ('ORACLE', '2026-12-07', 'POSW_20130824_1'),
 ('ORACLE', '2026-12-07', 'POSW_20130825_1'),
 ('ORACLE', '2026-12-07', 'POSW_20130917_1'),
 ('ORACLE', '2026-12-07', 'POSW_20130919_1'),
 ('ORACLE', '2026-12-07', 'POSW_20131111_1'),
 ('ORACLE', '2026-12-07', 'POSW_20140615_1'),
 ('ORACLE', '2026-12-07', 'POSW_20140617_1'),
 ('ORACLE', '2026-12-07', 'POSW_20140925_1'),
 ('ORACLE', '2026-12-07', 'POSW_20150117_1'),
 ('ORACLE', '2026-12-07', 'POSW_20150119_1'),
 ('ORACLE', '2026-12-07', 'POSW_20150504_1'),
 ('ORACLE', '2026-12-07', 'POSW_20151008_1'),
 ('ORACLE', '2026-12-07', 'POSW_20151026_1'),
 ('ORACLE', '2026-12-07', 'POSW_20151112_1'),
 ('ORACLE', '2026-12-07', 'POSW_20161321_1'),
 ('ORACLE', '2026-12-07', 'POSW_20160322_1'),
 ('ORACLE', '2026-12-07', 'POSW_20161014_1'),
 ('ORACLE', '2026-12-07', 'POSW_20161030_1'),
 ('ORACLE', '2026-12-07', 'POSW_20170616_1'),
 ('ORACLE', '2026-12-07', 'POSW_20170715_1'),
 ('ORACLE', '2026-12-07', 'POSW_20170910_1'),
 ('ORACLE', '2026-12-07', 'POSW_20171120_1'),
 ('ORACLE', '2026-12-07', 'POSW_20180924_1'),
 ('ORACLE', '2026-12-07', 'POSW_20190530_1'),
 ('ORACLE', '2026-12-07', 'POSW_20190715_1'),
 ('ORACLE', '2026-12-07', 'POSW_20191201_1'),
 ('ORACLE', '2026-12-07', 'POSW_20191218_1'),
 ('ORACLE', '2026-12-07', 'POSW_20191219_1'),
 ('ORACLE', '2026-12-07', 'POSW_20191220_1'),
 ('ORACLE', '2026-12-07', 'POSW_20191226_1'),
 ('ORACLE', '2026-12-07', 'POSW_20200104_1'),
 ('ORACLE', '2026-12-07', 'POSW_20200107_1'),
 ('ORACLE', '2026-12-07', 'POSW_20200204_1'),
 ('ORACLE', '2026-12-07', 'POSW_20200204_2'),
 ('ORACLE', '2026-12-07', 'POSW_20200207_1'),
 ('ORACLE', '2026-12-07', 'POSW_20200207_2'),
 ('ORACLE', '2026-12-07', 'POSW_20200208_1'),
 ('ORACLE', '2026-12-07', 'POSW_20200209_1'),
 ('ORACLE', '2026-12-07', 'POSW_20200211_1'),
 ('ORACLE', '2026-12-07', 'POSW_20200211_2'),
 ('ORACLE', '2026-12-07', 'POSW_20200212_1'),
 ('ORACLE', '2026-12-07', 'POSW_20200213_1'),
 ('ORACLE', '2026-12-07', 'POSW_20200213_2'),
 ('ORACLE', '2026-12-07', 'POSW_20200213_3'),
 ('ORACLE', '2026-12-07', 'POSW_20200229_1'),
 ('ORACLE', '2026-12-07', 'POSW_20200229_2'),
 ('ORACLE', '2026-12-07', 'POSW_20200311_1'),
 ('ORACLE', '2026-12-07', 'POSW_20200311_2'),
 ('ORACLE', '2026-12-07', 'POSW_20200312_1'),
 ('ORACLE', '2026-12-07', 'POSW_20200313_1'),
 ('ORACLE', '2026-12-07', 'POSW_20200415_1'),
 ('ORACLE', '2026-12-07', 'POSW_20200528_1'),
 ('ORACLE', '2026-12-07', 'POSW_20200615_1'),
 ('ORACLE', '2026-12-07', 'POSW_20200802_1'),
 ('ORACLE', '2026-12-07', 'POSW_20200804_1'),
 ('ORACLE', '2026-12-07', 'POSW_20200806_1'),
 ('ORACLE', '2026-12-07', 'POSW_20200821_1'),
 ('ORACLE', '2026-12-07', 'POSW_20200830_1'),
 ('ORACLE', '2026-12-07', 'POSW_20210110_1'),
 ('ORACLE', '2026-12-07', 'POSW_20210512_1'),
 ('ORACLE', '2026-12-07', 'POSW_20210527_1'),
 ('ORACLE', '2026-12-07', 'POSW_20220226_1'),
 ('ORACLE', '2026-12-07', 'POSW_20220305_1'),
 ('ORACLE', '2026-12-07', 'POSW_20220313_1'),
 ('ORACLE', '2026-12-07', 'POSW_20220415_1'),
 ('ORACLE', '2026-12-07', 'POSW_20220426_1'),
 ('ORACLE', '2026-12-07', 'POS_20221027_1'),
 ('ORACLE', '2026-12-07', 'POS_20250202_1'),
 ('ORACLE', '2026-12-07', 'POSW_20250602_1'),
 ('ORACLE', '2026-12-07', 'POSW_20250926_1'),
 ('ORACLE', '2026-12-07', 'POSW_20250901_1'),
 ('ORACLE', '2026-12-07', 'POSW_20251107_1'),
 ('ORACLE', '2026-12-07', 'POSW_20251121_1'),
 ('ORACLE', '2026-12-07', 'POSW_20251121_2'),
 ('ORACLE', '2026-12-07', 'POSW_20251121_3'),
 ('ORACLE', '2026-12-07', 'POSW_20251122_1'),
 ('ORACLE', '2026-12-07', 'POSW_20251124_1'),
 ('ORACLE', '2026-12-07', 'POSW_20260405_1'),
 ('ORACLE', '2026-12-07', 'POSW_20260506_1');

COMMIT TRANSACTION;
GO

IF DB_ID(N'SMILE_SVR') IS NOT NULL
BEGIN
    EXEC (N'USE SMILE_SVR;
IF OBJECT_ID(N''dbo.GlobPara'') IS NULL CREATE TABLE dbo.GlobPara (ParaName varchar(50) NOT NULL PRIMARY KEY, ParaStr varchar(255) NULL);
IF OBJECT_ID(N''dbo.ListData'') IS NULL CREATE TABLE dbo.ListData (DataName varchar(50) NOT NULL PRIMARY KEY, DataActive bit NOT NULL, Version varchar(20) NULL, DataDescription varchar(100) NULL);
IF NOT EXISTS (SELECT 1 FROM dbo.GlobPara WHERE ParaName = ''UseCmdShell'') INSERT dbo.GlobPara (ParaName, ParaStr) VALUES (''UseCmdShell'', ''0'');
IF OBJECT_ID(N''dbo.SMILECode'') IS NULL CREATE TABLE dbo.SMILECode (nSeq bigint IDENTITY, CodeHex varchar(260), ServerID varchar(100), ServerCode varchar(260), SMILECode varchar(260), UpdateSts int, Notes varchar(200));
IF NOT EXISTS (SELECT 1 FROM dbo.ListData WHERE DataName = ''SMILE_POS'') INSERT dbo.ListData (DataName, DataActive, Version, DataDescription) VALUES (''SMILE_POS'', 1, ''6.091'', ''Oracle test'');');
END
GO
