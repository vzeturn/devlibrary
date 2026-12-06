//! order.check_void_closed on a real SQL Server (RT-2107 test POS run): bills closed by order.check_close are voided as POS
//! WIN does (ReOpenCheck, cmdVoid_Click per line payments first, HideCheck to InvoiceCxl Z_CANCEL) in ONE transaction, and
//! order.check_reopen is checked for the POS WIN alignment (ReOpenLog row, member award rows deleted). Every refusal and a
//! mid-way SQL failure write nothing, in SMILE_POS nor in SMILE_FO. Each test prints a before/after dump of every table the
//! verb touches (run with --nocapture to read them).
//!
//! Gated on `PDA_SYNC_TEST_SQL` (a dl-tds URL of a login that may create databases); each test creates a SMILE_POS-shaped and a
//! SMILE_FO-shaped `pda_sync_test_*` database (vendor-named columns the batches read and write; the vendor
//! `PostInterfaceTransactionToFolio` is a stub that books one folio row per call) and drops them. Run with --test-threads=1.

use std::sync::Arc;

use dl_agent_pda_sync::commands::{ConfigSource, SiteCommandExecutor, SqlSiteCommandStore};
use dl_agent_pda_sync::config::SystemClock;
use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, OrderCheckClosePayload, OrderCheckReopenPayload, OrderCheckVoidClosedPayload,
    OrderCheckVoidClosedResult, SyncCommand, SyncCommandResult, money_command_reasons as money,
    money_command_types as m, void_closed_command_reasons as v,
};
use dl_agent_pda_sync::reporting::Logger;
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_json::Value as Json;
use dl_uuid::Uuid;

const RVC: i32 = 3;
const CHECK: i64 = 300_000_123;
const FOLIO: i64 = 50_012;
const MANAGER: &str = "mgr-1";
const COMMAND_LOG: &str = include_str!("../assets/sql/030_command_log.sql");

fn admin_url() -> Option<String> {
    std::env::var("PDA_SYNC_TEST_SQL")
        .ok()
        .filter(|s| !s.trim().is_empty())
}

const TRN_COLUMNS: &str = "NYear int NULL, NMonth int NULL, NDay int NULL, TrnSeq numeric(11,0) NOT NULL, CheckNo bigint NOT NULL,
    TrnTime datetime NULL, Cashier varchar(10) NULL, TrnCode int NULL, TrnSub int NULL, ItemCode varchar(12) NULL,
    TrnDesc varchar(255) NULL, ItemPrice numeric(18,2) NULL, BaseSub numeric(18,2) NULL, BaseTax numeric(18,2) NULL,
    BaseTTL numeric(18,2) NULL, TaxNo int NULL, TrnOrg numeric(18,2) NULL, TrnBase numeric(18,2) NULL, TrnPref numeric(18,2) NULL,
    TrnQty float NULL, RVC int NULL, OrgCrCode int NULL, NewTrn int NULL, Refund int NULL, RefundRef numeric(11,0) NULL,
    AuthorCashier varchar(10) NULL, Status int NULL, ClassCode int NULL, GroupCode int NULL, StsCode1 varchar(20) NULL,
    StsCode2 varchar(20) NULL, StsCode3 varchar(50) NULL, StsCode4 varchar(20) NULL, BaseSrc numeric(18,2) NULL, SrcNo int NULL,
    MealPeriod int NULL, ShiftPeriod int NULL, Split int NULL, FromRVC int NULL, BaseSTax numeric(18,2) NULL, STaxNo int NULL,
    OrderNo int NULL, OrgCheck bigint NULL, SubR numeric(18,2) NULL, SrcR numeric(18,2) NULL, STaxR numeric(18,2) NULL,
    TaxR numeric(18,2) NULL, TotalR numeric(18,2) NULL, OrgPrice numeric(18,2) NULL, DscRef numeric(11,0) NULL,
    Rsv1 varchar(50) NULL, Rsv2 varchar(50) NULL, Rsv3 varchar(50) NULL, Rsv4 varchar(50) NULL";

const PAYMENT_COLUMNS: &str = "PaymentNo bigint NOT NULL, TrnNo numeric(11,0) NULL, CheckNo bigint NOT NULL, PayTime datetime NULL,
    Cashier varchar(10) NULL, PmtCode int NULL, PmtApp int NULL, CrCode int NULL, PmtDesc varchar(30) NULL, PmtRef nvarchar(30) NULL,
    AmountORG numeric(18,2) NULL, AmountBase numeric(18,2) NULL, AmountPref numeric(18,2) NULL, RVC int NULL, Status int NULL,
    PYear int NULL, PMonth int NULL, PDay int NULL";

const INVOICE_COLUMNS: &str = "CheckNo bigint NOT NULL PRIMARY KEY, IYear int NULL, IMonth int NULL, IDay int NULL, OpenTime datetime NULL,
    OpenBy varchar(10) NULL, CloseTime datetime NULL, CloseBy varchar(10) NULL, SubTotal numeric(18,2) NULL,
    Discount numeric(18,2) NULL, SurCharge numeric(18,2) NULL, BeforeTax numeric(18,2) NULL, TaxTotal numeric(18,2) NULL,
    TotalBase numeric(18,2) NULL, TotalPref numeric(18,2) NULL, TotalPaid numeric(18,2) NULL, ClientCode int NULL,
    InvStatus int NULL, RVC int NULL, Status int NULL, WSID varchar(10) NULL, TableNo varchar(6) NULL, SubTableNo int NULL,
    NGuest int NULL, NChild int NULL, ExRate numeric(28,16) NULL, RoomCode nvarchar(10) NULL, FolioNum bigint NULL,
    PaymentMode varchar(30) NULL, PaymentType varchar(20) NULL, MemberID varchar(30) NULL, MemberSubID int NULL,
    OrderTime datetime NULL, STaxTotal numeric(18,2) NULL, ISubR numeric(18,2) NULL, ISrcR numeric(18,2) NULL,
    ISTaxR numeric(18,2) NULL, ITaxR numeric(18,2) NULL, ITotalR numeric(18,2) NULL, MealPeriod int NULL";

const FO_SCHEMA: &str = "CREATE TABLE dbo.Folio (FolioNum bigint NOT NULL PRIMARY KEY, FolioStatus int NULL, NoPostFlag int NULL,
    CreditLimit numeric(18,2) NULL);
CREATE TABLE dbo.FolioBalanceCode (BalanceCode varchar(10) NOT NULL PRIMARY KEY);
CREATE TABLE dbo.FolioTransaction (Id int IDENTITY(1,1) PRIMARY KEY, FolioNum bigint NOT NULL, FolioBalanceCode varchar(10) NULL,
    TransactionCode varchar(10) NULL, TransactionSubCode varchar(10) NULL, RefNumber varchar(30) NULL,
    TransactionAmount numeric(18,2) NULL, SubAmount numeric(18,2) NULL, TaxAmount numeric(18,2) NULL, Cnt int NULL,
    MealPeriodNumber int NULL);";

const FO_PROC: &str = "CREATE PROCEDURE dbo.PostInterfaceTransactionToFolio @FolioNum varchar(10), @FolioBalanceCode varchar(10),
    @TransactionCode varchar(10), @TransactionSubCode varchar(10), @RefNumber varchar(30), @TransactionAmount numeric(18,2),
    @SubAmount numeric(18,2), @TaxAmount numeric(18,2), @TaxCode varchar(10), @ServiceAmount numeric(18,2),
    @ServiceChargeCode varchar(10), @Count int, @MealPeriodNumber int, @Comment nvarchar(200), @OriginAmount numeric(18,9),
    @OriginCurrency varchar(20), @TransactionTime datetime, @RptExRate numeric(28,16), @StsCode1 varchar(20),
    @StsCode2 varchar(20), @StsCode3 varchar(20), @StsCode4 varchar(20), @StsCode5 varchar(20), @StsCode6 varchar(20),
    @StsCode7 varchar(20), @StsCode8 varchar(20), @STaxAmount numeric(18,2), @STaxCode varchar(10)
AS
BEGIN
    SET NOCOUNT ON;
    INSERT INTO dbo.FolioTransaction (FolioNum, FolioBalanceCode, TransactionCode, TransactionSubCode, RefNumber,
        TransactionAmount, SubAmount, TaxAmount, Cnt, MealPeriodNumber)
    VALUES (CONVERT(bigint, @FolioNum), @FolioBalanceCode, @TransactionCode, @TransactionSubCode, @RefNumber,
        @TransactionAmount, @SubAmount, @TaxAmount, @Count, @MealPeriodNumber);
END;";

const SEQ_PROC: &str = "CREATE PROCEDURE dbo.GetRVCSeqNumber @Name varchar(30), @RVC int, @UserId varchar(10), @Extra varchar(10)
AS
BEGIN
    SET NOCOUNT ON;
    UPDATE dbo.SeqNumber SET V = V + 1 WHERE Name = @Name;
    SELECT CAST(V AS bigint) FROM dbo.SeqNumber WHERE Name = @Name;
END;";

/// The vendor recomputes the open header from its lines; the stub keeps the line total, which the void drives to zero.
const UPDATE_TMP_INVOICE: &str = "CREATE PROCEDURE dbo.UpdateTmpInvoice @CheckNo bigint AS BEGIN SET NOCOUNT ON;
    UPDATE dbo.tmpInvoice SET TotalBase = ISNULL((SELECT SUM(BaseTTL) FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND TrnCode = 100), 0)
    WHERE CheckNo = @CheckNo; END;";

/// The vendor's Unicode to TCVN3 conversion; the stub keeps the text (the void reason is cut to VoidTrn.StsCode1).
const TCVN: &str = "CREATE FUNCTION dbo.Unicode2TCVN (@s nvarchar(4000)) RETURNS varchar(4000) AS BEGIN RETURN CAST(@s AS varchar(4000)); END;";

/// The A/R side of DeleteARInvoice in this database (GlobPara ARDatabase blank), with a call log for ARUpdateMasterBalance.
const AR_SCHEMA: &str = "CREATE TABLE dbo.ARInvoicePayment (InvoicePaymentNum float NOT NULL, InvoicePaymentFlag int NULL,
    FolioBalanceCode varchar(5) NULL, ClientFolioNum float NULL, FolioNum float NULL);
CREATE TABLE dbo.ARTransactionDetail (Id int IDENTITY(1,1), InvoicePaymentNum float NULL, InvoicePaymentFlag int NULL,
    FolioBalanceCode varchar(5) NULL, ClientFolioNum float NULL);
CREATE TABLE dbo.ARBalanceCalls (Client float NULL);";

const AR_PROC: &str =
    "CREATE PROCEDURE dbo.ARUpdateMasterBalance @Client float AS BEGIN SET NOCOUNT ON;
    INSERT dbo.ARBalanceCalls VALUES (@Client); END;";

struct Site {
    admin: dl_tds::Config,
    pos: String,
    fo: String,
}

impl Site {
    fn create(url: &str) -> Site {
        let admin: dl_tds::Config = url.parse().expect("PDA_SYNC_TEST_SQL is a dl-tds URL");
        let tag = Uuid::new_v4().simple().to_string();
        let s = Site {
            admin: admin.with_database("master"),
            pos: format!("pda_sync_test_{}", &tag[..12]),
            fo: format!("pda_sync_test_fo_{}", &tag[..12]),
        };
        s.exec_in(
            "master",
            &format!("CREATE DATABASE [{}]; CREATE DATABASE [{}];", s.pos, s.fo),
        );
        s.exec_in(&s.fo, FO_SCHEMA);
        s.exec_in(&s.fo, FO_PROC);
        s.exec_in(
            &s.fo,
            &format!("INSERT dbo.Folio VALUES ({FOLIO}, 2, 0, 0); INSERT dbo.FolioBalanceCode VALUES ('A');"),
        );
        s.exec(COMMAND_LOG);
        s.exec(&format!(
            "CREATE TABLE dbo.tmpTrn ({TRN_COLUMNS}, PRIMARY KEY (CheckNo, TrnSeq));
CREATE TABLE dbo.Trn ({TRN_COLUMNS}, PRIMARY KEY (CheckNo, TrnSeq));
CREATE TABLE dbo.VoidTrn ({TRN_COLUMNS});
CREATE TABLE dbo.tmpInvoice ({INVOICE_COLUMNS}, PaymentInfo nvarchar(50) NULL, PONumber varchar(200) NULL,
    StsCode1 varchar(20) NULL, StsCode2 varchar(20) NULL, StsCode3 varchar(20) NULL, StsCode4 varchar(20) NULL,
    StsCode5 varchar(20) NULL, StsCode6 varchar(20) NULL, StsCode7 varchar(20) NULL, LastChgTime datetime NULL,
    LastChgCashier varchar(10) NULL);
CREATE TABLE dbo.Invoice ({INVOICE_COLUMNS});
SELECT TOP 0 * INTO dbo.InvoiceCxl FROM dbo.tmpInvoice;
CREATE TABLE dbo.ReOpenLog (nSeq int IDENTITY(1,1) PRIMARY KEY, CheckNo bigint NULL, IYear int NULL, IMonth int NULL, IDay int NULL,
    OpenTime datetime NULL, OpenBy varchar(10) NULL, CloseTime datetime NULL, CloseBy varchar(10) NULL, SubTotal numeric(18,2) NULL,
    TotalBase numeric(18,2) NULL, TotalPaid numeric(18,2) NULL, RVC int NULL, TableNo varchar(6) NULL, NGuest int NULL,
    ReOpenTime datetime NULL, ReOpenBy varchar(10) NULL);
CREATE TABLE dbo.tmpPayment ({PAYMENT_COLUMNS});
CREATE TABLE dbo.Payment ({PAYMENT_COLUMNS});
CREATE TABLE dbo.tmpTaxTable (RVC int NULL, TCheckNo bigint NOT NULL, Sub2 numeric(18,0) NULL, BillNo varchar(30) NULL);
CREATE TABLE dbo.TaxTable (RVC int NULL, TCheckNo bigint NOT NULL, Sub2 numeric(18,0) NULL, BillNo varchar(30) NULL);
CREATE TABLE dbo.tmpTrnInfo (CheckNo bigint NOT NULL, TrnNo numeric(11,0) NOT NULL, PToOrder int NULL, POrderTime datetime NULL,
    PToCheck int NULL, Void int NULL, OrderQty float NULL, ChkQty float NULL);
CREATE TABLE dbo.tmpInvoiceInfo (CheckNo bigint NOT NULL);
CREATE TABLE dbo.checkopenlog (nSeq numeric(18,0) IDENTITY(1,1) PRIMARY KEY, CheckNo bigint NOT NULL, RVC int NULL, OpenBy varchar(10) NULL,
    OpenTime datetime NULL, isOpen int NULL, OpenPC varchar(30) NULL, CloseTime datetime NULL, LastAction datetime NULL);
CREATE TABLE dbo.TrnActivities (nSeq int IDENTITY(1,1) PRIMARY KEY, tTime datetime NULL, RVC int NULL, Cashier varchar(10) NULL,
    CheckNo bigint NULL, ToCheckNo bigint NULL, TrnNo numeric(11,0) NULL, ActCode int NULL, ActName varchar(20) NULL,
    TrnAmount numeric(18,2) NULL);
CREATE TABLE dbo.ClerkPermission (ClerkID varchar(10) NOT NULL, FunctionID varchar(30) NOT NULL, Allowed int NULL);
CREATE TABLE dbo.SeqNumber (Name varchar(30) NOT NULL PRIMARY KEY, V bigint NOT NULL);
CREATE TABLE dbo.GlobPara (ParaName varchar(50) NOT NULL, ParaStr varchar(200) NULL);
CREATE TABLE dbo.Para (ParaName varchar(50) NOT NULL, ParaStr varchar(200) NULL, RVC int NULL);
CREATE TABLE dbo.WSPara (WSID varchar(10) NULL, ParaName varchar(50) NOT NULL, ParaStr varchar(200) NULL);
CREATE TABLE dbo.PaymentMode (PMode varchar(30) NULL, PType varchar(20) NULL, Interface int NULL, IntFolio varchar(50) NULL,
    TrnCode int NULL, TrnSub int NULL, ZeroPayment int NULL, MbrPoint int NULL);
CREATE TABLE dbo.TransactionCode (TrnCode int NOT NULL, TrnSubCode int NOT NULL, TrnType int NULL);
CREATE TABLE dbo.TrnLinkByRVC (RVC int NULL, TrnCode int NULL, TrnSubCode int NULL, LinkCode varchar(30) NULL,
    LinkFolio varchar(50) NULL, LinkTaxCode varchar(30) NULL);
CREATE TABLE dbo.CCardDef (CCardNo int NULL, MidAccLink varchar(30) NULL, PostAccLink varchar(30) NULL);
CREATE TABLE dbo.CurrencyDef (CrCode int NOT NULL, DecDiv numeric(18,2) NULL, PreAccLink varchar(30) NULL,
    MidAccLink varchar(30) NULL, PostAccLink varchar(30) NULL);
CREATE TABLE dbo.IClassDef (ClsCode int NOT NULL, TaxClass int NULL, STaxClass int NULL, SurChgCls int NULL);
CREATE TABLE dbo.TaxClassDef (TaxCode int NOT NULL, PreAccLink varchar(30) NULL);
CREATE TABLE dbo.STaxDef (STaxCode int NOT NULL, LinkCode varchar(30) NULL);
CREATE TABLE dbo.SurChgDef (SurChgCode int NOT NULL, PreAccLink varchar(30) NULL);
CREATE TABLE dbo.RVCLinkCode (RVC int NULL, LinkType int NULL, MealPeriod int NULL, LinkItem int NULL, LinkCode varchar(30) NULL);
CREATE TABLE dbo.DiscountDtl (RVC int NULL, MealPeriod int NULL, DscCode varchar(12) NULL, ClsCode int NULL,
    LinkCode varchar(30) NULL);
CREATE TABLE dbo.MealPeriod (RVCNo int NULL, MealNo int NULL, FromTime int NULL, ToTime int NULL);
CREATE TABLE dbo.MemberPoint (Seq int IDENTITY(1,1) PRIMARY KEY, PType int NULL, PApp varchar(10) NULL, RefNo varchar(30) NULL,
    MemberID varchar(30) NULL, Amount numeric(18,2) NULL, Point numeric(18,2) NULL, UserID varchar(10) NULL, PTime datetime NULL,
    PDate datetime NULL, PDesc nvarchar(100) NULL, IsQpoint int NULL);
CREATE TABLE dbo.MemberList (MemberID varchar(30) NOT NULL, MemberSubID int NOT NULL, MemberType int NULL);
CREATE TABLE dbo.MBRPointPolicy (MType int NULL, Amount numeric(18,2) NULL, Point numeric(18,2) NULL, IsCancel int NULL,
    ValidFrom datetime NULL, ValidTo datetime NULL, PType varchar(10) NULL);
INSERT dbo.MemberPoint (PType, PApp, RefNo, MemberID, Amount, Point) VALUES (0, 'MC', 'MC-0001', 'M001', 5, 5);
INSERT dbo.SeqNumber VALUES ('CloseNumber', 0), ('LastTrn', 0), ('LastPayment', 0);
INSERT dbo.GlobPara VALUES ('AllowReOpenChk', '1');
INSERT dbo.ClerkPermission VALUES ('{MANAGER}', 'PT_ReOpen', 1), ('{MANAGER}', 'PT_CanVoid', 1), ('clerk-7', 'PT_ReOpen', 1);
INSERT dbo.WSPara VALUES ('NTPDA', 'CCInterface', 'none');
INSERT dbo.Para VALUES ('InterfaceType', '1', {RVC}), ('InterfaceDB', '{fo}', {RVC}), ('CurYear', '2026', {RVC}),
    ('CurMonth', '12', {RVC}), ('CurDay', '2', {RVC});
INSERT dbo.PaymentMode VALUES ('ROOM CHARGE', 'ROOM CHARGE', 1, '', 300, 0, 0, 0), ('CASH', 'CASH', 0, '', 200, 0, 0, 0),
    ('VISA', 'CARD', 0, '', 400, 0, 0, 0);
INSERT dbo.TransactionCode VALUES (100, 0, 1), (200, 0, 101), (300, 0, 106), (400, 0, 104);
INSERT dbo.CurrencyDef VALUES (1, 1, '', '', '');
INSERT dbo.IClassDef VALUES (1, 1, 1, 1);
INSERT dbo.TaxClassDef VALUES (1, 'VAT8');
INSERT dbo.STaxDef VALUES (1, 'ST0');
INSERT dbo.SurChgDef VALUES (1, 'SC5');
INSERT dbo.RVCLinkCode VALUES ({RVC}, 0, 1, 1, '10101');
INSERT dbo.MealPeriod VALUES ({RVC}, 1, 0, 2359);",
            fo = s.fo
        ));
        s.exec(SEQ_PROC);
        s.exec(UPDATE_TMP_INVOICE);
        s.exec(TCVN);
        s
    }

    fn exec_in(&self, database: &str, sql: &str) {
        let mut c = dl_tds::Client::connect(&self.admin.clone().with_database(database)).unwrap();
        c.batch(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
        c.close();
    }

    fn exec(&self, sql: &str) {
        self.exec_in(&self.pos, sql);
    }

    fn rows_in(&self, database: &str, sql: &str) -> Vec<String> {
        let mut c = dl_tds::Client::connect(&self.admin.clone().with_database(database)).unwrap();
        let r = c.query(sql, &[]).unwrap_or_else(|e| panic!("{sql}: {e}"));
        let out = r
            .rows()
            .iter()
            .map(|row| row.get::<String>(0).unwrap_or_default())
            .collect();
        c.close();
        out
    }

    fn scalar_in(&self, database: &str, sql: &str) -> i64 {
        let mut c = dl_tds::Client::connect(&self.admin.clone().with_database(database)).unwrap();
        let r = c.query(sql, &[]).unwrap();
        let n: i64 = r.rows()[0].get(0).unwrap();
        c.close();
        n
    }

    fn count(&self, table: &str, key: &str) -> i64 {
        self.scalar_in(
            &self.pos,
            &format!("SELECT CAST(COUNT(*) AS bigint) FROM dbo.{table} WHERE {key} = {CHECK}"),
        )
    }

    /// The folio's net in the Front Office and its number of posts.
    fn folio(&self) -> (i64, i64) {
        (
            self.scalar_in(
                &self.fo,
                &format!("SELECT CAST(ISNULL(SUM(TransactionAmount), 0) AS bigint) FROM dbo.FolioTransaction WHERE FolioNum = {FOLIO}"),
            ),
            self.scalar_in(&self.fo, "SELECT CAST(COUNT(*) AS bigint) FROM dbo.FolioTransaction"),
        )
    }

    /// Every table the void touches, one line per row (key columns only), printed for the report.
    fn dump(&self, label: &str) -> Vec<String> {
        const TABLES: [(&str, &str); 16] = [
            (
                "Invoice",
                "CONCAT_WS('|', CheckNo, RVC, PaymentMode, TotalBase, CloseBy) FROM dbo.Invoice",
            ),
            (
                "Trn",
                "CONCAT_WS('|', TrnSeq, TrnCode, ItemCode, BaseTTL, Rsv3) FROM dbo.Trn",
            ),
            (
                "Payment",
                "CONCAT_WS('|', PaymentNo, TrnNo, PmtCode, AmountBase) FROM dbo.Payment",
            ),
            (
                "TaxTable",
                "CONCAT_WS('|', TCheckNo, BillNo) FROM dbo.TaxTable",
            ),
            (
                "tmpInvoice",
                "CONCAT_WS('|', CheckNo, PaymentMode, TotalBase, LastChgCashier) FROM dbo.tmpInvoice",
            ),
            (
                "tmpTrn",
                "CONCAT_WS('|', TrnSeq, TrnCode, BaseTTL) FROM dbo.tmpTrn",
            ),
            (
                "tmpPayment",
                "CONCAT_WS('|', PaymentNo, TrnNo, AmountBase) FROM dbo.tmpPayment",
            ),
            (
                "tmpTrnInfo",
                "CONCAT_WS('|', TrnNo, PToOrder, Void) FROM dbo.tmpTrnInfo",
            ),
            (
                "VoidTrn",
                "CONCAT_WS('|', TrnSeq, TrnCode, BaseTTL, Cashier, AuthorCashier, StsCode1, NYear, NMonth, NDay, ShiftPeriod) FROM dbo.VoidTrn",
            ),
            (
                "TrnActivities",
                "CONCAT_WS('|', nSeq, TrnNo, ActCode, ActName, TrnAmount, Cashier) FROM dbo.TrnActivities",
            ),
            (
                "InvoiceCxl",
                "CONCAT_WS('|', CheckNo, PaymentMode, PaymentInfo, CloseBy, SubTotal, TotalBase, TotalPaid, LastChgCashier) FROM dbo.InvoiceCxl",
            ),
            (
                "ReOpenLog",
                "CONCAT_WS('|', CheckNo, CloseBy, TotalBase, ReOpenBy) FROM dbo.ReOpenLog",
            ),
            (
                "checkopenlog",
                "CONCAT_WS('|', nSeq, OpenBy, isOpen, OpenPC, CASE WHEN CloseTime IS NULL THEN 'open' ELSE 'closed' END) FROM dbo.checkopenlog",
            ),
            (
                "MemberPoint",
                "CONCAT_WS('|', PApp, PType, RefNo, Point) FROM dbo.MemberPoint",
            ),
            (
                "ARInvoicePayment",
                "CONCAT_WS('|', InvoicePaymentNum, ClientFolioNum, FolioNum) FROM dbo.ARInvoicePayment",
            ),
            (
                "ARBalanceCalls",
                "CAST(CAST(Client AS bigint) AS varchar(30)) FROM dbo.ARBalanceCalls",
            ),
        ];
        let mut out = vec![format!("== {label}")];
        for (table, select) in TABLES {
            let exists = self.scalar_in(
                &self.pos,
                &format!("SELECT CAST(CASE WHEN OBJECT_ID(N'dbo.{table}', N'U') IS NULL THEN 0 ELSE 1 END AS bigint)"),
            );
            if exists == 1 {
                let rows = self.rows_in(&self.pos, &format!("SELECT {select}"));
                out.push(format!("{table} ({}): {}", rows.len(), rows.join(" ; ")));
            }
        }
        let fo = self.rows_in(
            &self.fo,
            "SELECT CONCAT_WS('|', FolioNum, TransactionAmount, Cnt, MealPeriodNumber) FROM dbo.FolioTransaction ORDER BY Id",
        );
        out.push(format!(
            "FO FolioTransaction ({}): {}",
            fo.len(),
            fo.join(" ; ")
        ));
        for line in &out {
            eprintln!("{line}");
        }
        out
    }

    fn executor(&self) -> SiteCommandExecutor {
        let cfg = self.admin.clone().with_database(&self.pos);
        let source: ConfigSource = Arc::new(move || Ok(cfg.clone()));
        let store = Arc::new(SqlSiteCommandStore::new(source));
        SiteCommandExecutor::new(store, SystemClock::shared(), &Logger::none())
    }

    fn run(&self, c: &SyncCommand) -> SyncCommandResult {
        self.executor()
            .execute(c, &Ctx::background())
            .expect("the command runs")
    }

    /// An open check of two items (120,000 and 30,000, guest 2) on 2026-12-02 settled by `lines` (tender TrnCode, ItemCode,
    /// amount) with the header payment mode `mode`; a tender line has its tmpPayment row.
    fn seed(&self, mode: &str, folio: i64, tenders: &[(i32, &str, i64)]) {
        let mut sql = format!(
            "INSERT dbo.tmpInvoice (CheckNo, IYear, IMonth, IDay, OpenTime, OpenBy, SubTotal, Discount, SurCharge, BeforeTax,
    TaxTotal, TotalBase, TotalPref, TotalPaid, ClientCode, RVC, Status, WSID, TableNo, NGuest, NChild, ExRate, RoomCode,
    FolioNum, PaymentMode, PaymentType, MealPeriod, PONumber)
VALUES ({CHECK}, 2026, 12, 2, '2026-12-02T12:30:00', 'clerk-7', 150000, 0, 0, 125000, 25000, 150000, 0, 150000, 0, {RVC}, 1,
    'NTPDA', 'T4', 2, 0, 1, N'0501', {folio}, '{mode}', '', 1, '');
INSERT dbo.tmpTrn (NYear, NMonth, NDay, TrnSeq, CheckNo, TrnTime, Cashier, TrnCode, TrnSub, ItemCode, TrnDesc, ItemPrice,
    BaseSub, BaseTax, BaseTTL, TrnQty, RVC, Status, ClassCode, BaseSrc, MealPeriod, BaseSTax)
VALUES (2026, 12, 2, 300000001, {CHECK}, '2026-12-02T12:31:00', 'clerk-7', 100, 0, 'CF01', 'Coffee', 120000, 100000, 20000, 120000, 1,
    {RVC}, 1, 1, 0, 2, 0),
       (2026, 12, 2, 300000002, {CHECK}, '2026-12-02T12:32:00', 'clerk-7', 100, 0, 'TE01', 'Tea', 30000, 25000, 5000, 30000, 1,
    {RVC}, 1, 1, 0, 2, 0);
INSERT dbo.tmpTrnInfo (CheckNo, TrnNo, PToOrder, POrderTime, PToCheck, Void, OrderQty)
VALUES ({CHECK}, 300000001, 1, GETDATE(), 0, 0, 1), ({CHECK}, 300000002, 1, GETDATE(), 0, 0, 1);
INSERT dbo.checkopenlog (CheckNo, RVC, OpenBy, OpenTime, isOpen, OpenPC, LastAction)
VALUES ({CHECK}, {RVC}, 'clerk-7', GETDATE(), 1, 'NTPDA', GETDATE());"
        );
        for (i, (code, item, amount)) in tenders.iter().enumerate() {
            let seq = 300_000_003 + i as i64;
            sql.push_str(&format!(
                "
INSERT dbo.tmpTrn (NYear, NMonth, NDay, TrnSeq, CheckNo, TrnTime, Cashier, TrnCode, TrnSub, ItemCode, TrnDesc, ItemPrice,
    BaseSub, BaseTax, BaseTTL, TrnQty, RVC, Status, ClassCode, BaseSrc, MealPeriod, BaseSTax)
VALUES (2026, 12, 2, {seq}, {CHECK}, '2026-12-02T12:40:00', 'clerk-7', {code}, 0, '{item}', '{mode}', 0, 0, 0, -{amount}, 1,
    {RVC}, 1, 0, 0, 0, 0);
INSERT dbo.tmpTrnInfo (CheckNo, TrnNo, PToOrder, POrderTime, PToCheck, Void, OrderQty) VALUES ({CHECK}, {seq}, 1, GETDATE(), 0, 0, 1);
INSERT dbo.tmpPayment (PaymentNo, TrnNo, CheckNo, PayTime, Cashier, PmtCode, PmtApp, CrCode, PmtDesc, AmountORG, AmountBase,
    AmountPref, RVC, Status, PYear, PMonth, PDay)
VALUES ({}, {seq}, {CHECK}, GETDATE(), 'clerk-7', {code}, 0, 1, '{mode}', {amount}, {amount}, 0, {RVC}, 1, 2026, 12, 2);",
                i + 1
            ));
        }
        self.exec(&sql);
    }

    fn close(&self) {
        applied(&self.run(&close()));
        assert_eq!(self.count("Invoice", "CheckNo"), 1, "the bill is closed");
        assert_eq!(self.count("tmpInvoice", "CheckNo"), 0);
    }

    /// Nothing of the void stands: the bill is closed as the close left it, no archive row, no log row, no FO post.
    fn assert_untouched(&self, trn_rows: i64, posts: i64) {
        for (table, key, rows) in [
            ("Invoice", "CheckNo", 1),
            ("Trn", "CheckNo", trn_rows),
            ("TaxTable", "TCheckNo", 1),
            ("tmpInvoice", "CheckNo", 0),
            ("tmpTrn", "CheckNo", 0),
            ("VoidTrn", "CheckNo", 0),
            ("TrnActivities", "CheckNo", 0),
            ("InvoiceCxl", "CheckNo", 0),
            ("ReOpenLog", "CheckNo", 0),
        ] {
            assert_eq!(self.count(table, key), rows, "{table}");
        }
        assert_eq!(self.folio().1, posts, "no FO post stands");
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        if let Ok(mut c) = dl_tds::Client::connect(&self.admin) {
            for db in [&self.pos, &self.fo] {
                let _ = c.batch(&format!(
                    "IF DB_ID(N'{db}') IS NOT NULL BEGIN ALTER DATABASE [{db}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [{db}]; END;"
                ));
            }
            c.close();
        }
    }
}

fn command(type_: &str, payload: Json) -> SyncCommand {
    SyncCommand {
        command_id: Uuid::new_v4(),
        type_: type_.to_owned(),
        aggregate_key: format!("check:{RVC}:{CHECK}"),
        expected_hash: None,
        payload,
        created_by: "clerk-7".to_owned(),
        expires_at_utc: None,
        contract_version: 1,
        aggregate_seq: None,
        idempotency_key: None,
        tenant_id: None,
    }
}

fn close() -> SyncCommand {
    let p = OrderCheckClosePayload {
        rvc_no: RVC,
        check_no: CHECK,
        cashier: "clerk-7".into(),
    };
    command(m::CHECK_CLOSE, p.to_element())
}

fn reopen() -> SyncCommand {
    let p = OrderCheckReopenPayload {
        rvc_no: RVC,
        check_no: CHECK,
        cashier: MANAGER.into(),
    };
    command(m::CHECK_REOPEN, p.to_element())
}

fn void_by(cashier: &str) -> SyncCommand {
    let p = OrderCheckVoidClosedPayload {
        rvc_no: RVC,
        check_no: CHECK,
        cashier: cashier.into(),
        reason: "Khach huy ban".into(),
    };
    command(m::CHECK_VOID_CLOSED, p.to_element())
}

fn applied(r: &SyncCommandResult) {
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
}

fn refused(r: &SyncCommandResult, reason: &str) {
    assert_eq!(r.status, CommandStatus::Rejected, "{:?}", r.reason);
    assert_eq!(r.reason.as_deref(), Some(reason));
}

/// The void left only the archives: no permanent or open row, every line in VoidTrn, one VOID activity per line in the
/// order voided, the header in InvoiceCxl as Z_CANCEL with zero totals, the open log row closed.
fn assert_voided(site: &Site, lines: i64) {
    for (table, key, rows) in [
        ("Invoice", "CheckNo", 0),
        ("Trn", "CheckNo", 0),
        ("Payment", "CheckNo", 0),
        ("TaxTable", "TCheckNo", 0),
        ("tmpInvoice", "CheckNo", 0),
        ("tmpTrn", "CheckNo", 0),
        ("tmpPayment", "CheckNo", 0),
        ("tmpTaxTable", "TCheckNo", 0),
        ("VoidTrn", "CheckNo", lines),
        ("ReOpenLog", "CheckNo", 1),
        ("InvoiceCxl", "CheckNo", 1),
    ] {
        assert_eq!(site.count(table, key), rows, "{table}");
    }
    assert_eq!(
        site.rows_in(&site.pos, &format!(
            "SELECT CONCAT_WS('|', PaymentMode, PaymentInfo, CloseBy, CAST(SubTotal AS bigint), CAST(TotalBase AS bigint),
             CAST(TotalPaid AS bigint), LastChgCashier) FROM dbo.InvoiceCxl WHERE CheckNo = {CHECK}"
        )),
        [format!("Z_CANCEL||{MANAGER}|0|0|0|{MANAGER}")]
    );
    assert_eq!(
        site.rows_in(&site.pos, &format!(
            "SELECT CONCAT_WS('|', Cashier, AuthorCashier, StsCode1, NYear, NMonth, NDay) FROM dbo.VoidTrn WHERE CheckNo = {CHECK}
             GROUP BY Cashier, AuthorCashier, StsCode1, NYear, NMonth, NDay"
        )),
        [format!("{MANAGER}|{MANAGER}|Khach huy ban|2026|12|2")]
    );
    assert_eq!(
        site.scalar_in(&site.pos, &format!(
            "SELECT CAST(COUNT(*) AS bigint) FROM dbo.TrnActivities WHERE CheckNo = {CHECK} AND ActCode = 9 AND ActName = 'VOID'"
        )),
        lines
    );
    assert_eq!(
        site.scalar_in(&site.pos, &format!(
            "SELECT CAST(COUNT(*) AS bigint) FROM dbo.tmpTrnInfo WHERE CheckNo = {CHECK} AND Void = 1"
        )),
        lines,
        "every info row flagged, none removed"
    );
    assert_eq!(
        site.rows_in(&site.pos, &format!(
            "SELECT CONCAT_WS('|', OpenBy, isOpen, OpenPC) FROM dbo.checkopenlog WHERE CheckNo = {CHECK} AND OpenPC = 'PDA'"
        )),
        [format!("{MANAGER}|0|PDA")]
    );
}

/// The VOID activities in the order the lines were voided: tenders first, then the items, newest first.
fn void_order(site: &Site) -> Vec<String> {
    site.rows_in(&site.pos, &format!(
        "SELECT CAST(CAST(TrnNo AS bigint) AS varchar(20)) FROM dbo.TrnActivities WHERE CheckNo = {CHECK} ORDER BY nSeq"
    ))
}

fn skip() -> Option<String> {
    let url = admin_url();
    if url.is_none() {
        eprintln!("skipped: PDA_SYNC_TEST_SQL not set");
    }
    url
}

#[test]
fn a_closed_cash_bill_is_voided_payments_first_to_void_trn_and_invoice_cxl() {
    let Some(url) = skip() else { return };
    let site = Site::create(&url);
    site.seed("CASH", 0, &[(200, "1", 150_000)]);
    site.close();
    site.dump("cash bill: before the void");

    let c = void_by(MANAGER);
    let done = site.run(&c);
    let replay = site.run(&c);
    site.dump("cash bill: after the void");

    applied(&done);
    assert_eq!(replay, done, "a replay answers from the command log");
    let r = OrderCheckVoidClosedResult::result_from(done.result.as_ref()).expect("a void result");
    assert_eq!((r.rvc_no, r.check_no, r.voided_lines), (RVC, CHECK, 3));
    assert_eq!(r.voided_total, "150000.00".parse().unwrap());
    assert!(!r.folio_reversed);
    assert_voided(&site, 3);
    assert_eq!(void_order(&site), ["300000003", "300000002", "300000001"]);
    assert_eq!(site.folio(), (0, 0), "no Front Office post");
}

#[test]
fn a_closed_card_bill_is_voided_and_its_card_line_archived() {
    let Some(url) = skip() else { return };
    let site = Site::create(&url);
    site.seed("VISA", 0, &[(400, "2", 100_000), (200, "1", 50_000)]);
    site.close();
    site.dump("card bill: before the void");

    let done = site.run(&void_by(MANAGER));
    site.dump("card bill: after the void");

    applied(&done);
    assert_voided(&site, 4);
    assert_eq!(
        void_order(&site),
        ["300000004", "300000003", "300000002", "300000001"]
    );
    assert_eq!(
        site.scalar_in(&site.pos, &format!(
            "SELECT CAST(COUNT(*) AS bigint) FROM dbo.VoidTrn WHERE CheckNo = {CHECK} AND TrnCode = 400 AND BaseTTL = -100000"
        )),
        1
    );
}

#[test]
fn a_front_office_room_bill_is_reversed_on_the_folio_and_voided() {
    let Some(url) = skip() else { return };
    let site = Site::create(&url);
    site.exec(AR_SCHEMA);
    site.exec(AR_PROC);
    site.exec(&format!(
        "INSERT dbo.ARInvoicePayment VALUES (77, 0, 'S', {FOLIO}, {CHECK}), (78, 1, 'S', {FOLIO}, 999);
INSERT dbo.ARTransactionDetail (InvoicePaymentNum, InvoicePaymentFlag, FolioBalanceCode, ClientFolioNum) VALUES (77, 0, 'S', {FOLIO});"
    ));
    site.seed("ROOM CHARGE", FOLIO, &[(300, &FOLIO.to_string(), 150_000)]);
    site.close();
    assert_eq!(site.folio(), (150_000, 1), "the close posted the revenue");
    site.dump("room bill: before the void");

    let done = site.run(&void_by(MANAGER));
    site.dump("room bill: after the void");

    applied(&done);
    let r = OrderCheckVoidClosedResult::result_from(done.result.as_ref()).expect("a void result");
    assert!(r.folio_reversed);
    assert_eq!((r.folio_num, r.reversed_lines), (FOLIO, 1));
    assert_eq!(r.reversed_amount, "-150000.00".parse().unwrap());
    assert_eq!(site.folio(), (0, 2), "one reversal of the close's post");
    assert_voided(&site, 3);
    // DeleteARInvoice: the unapplied A/R invoice of the check goes with its detail, the master balance is recomputed.
    assert_eq!(
        site.rows_in(
            &site.pos,
            "SELECT CAST(CAST(InvoicePaymentNum AS int) AS varchar(10)) FROM dbo.ARInvoicePayment"
        ),
        ["78"]
    );
    assert_eq!(
        site.scalar_in(
            &site.pos,
            "SELECT CAST(COUNT(*) AS bigint) FROM dbo.ARTransactionDetail"
        ),
        0
    );
    assert_eq!(
        site.rows_in(
            &site.pos,
            "SELECT CAST(CAST(Client AS bigint) AS varchar(20)) FROM dbo.ARBalanceCalls"
        ),
        [FOLIO.to_string()]
    );
}

#[test]
fn a_money_card_card_interface_ar_or_voucher_bill_is_refused_with_nothing_written() {
    let Some(url) = skip() else { return };
    let site = Site::create(&url);
    site.seed("VISA", 0, &[(400, "2", 150_000)]);
    site.close();
    site.dump("money card / Shift4: before");

    site.exec(&format!(
        "UPDATE dbo.Trn SET Rsv3 = '12' WHERE CheckNo = {CHECK} AND TrnCode = 400;
"
    ));
    refused(&site.run(&void_by(MANAGER)), v::TENDER_UNSUPPORTED);
    site.assert_untouched(3, 0);

    site.exec(&format!(
        "UPDATE dbo.Trn SET Rsv3 = NULL, StsCode4 = '5501' WHERE CheckNo = {CHECK} AND TrnCode = 400;
"
    ));
    refused(&site.run(&void_by(MANAGER)), v::TENDER_UNSUPPORTED);
    site.assert_untouched(3, 0);

    // RT-2184: an A/R tender on a bill whose payment mode is not a Front Office interface mode, then a voucher tender.
    site.exec(&format!(
        "UPDATE dbo.Trn SET StsCode4 = NULL, TrnCode = 300 WHERE CheckNo = {CHECK} AND TrnCode = 400;"
    ));
    refused(&site.run(&void_by(MANAGER)), v::TENDER_UNSUPPORTED);
    site.assert_untouched(3, 0);
    site.exec(&format!(
        "UPDATE dbo.Trn SET TrnCode = 720 WHERE CheckNo = {CHECK} AND TrnCode = 300;"
    ));
    refused(&site.run(&void_by(MANAGER)), v::TENDER_UNSUPPORTED);
    site.assert_untouched(3, 0);
    site.dump("money card / Shift4: after both refusals");
}

#[test]
fn a_cashier_without_pos_win_rights_or_a_store_without_reopen_is_refused() {
    let Some(url) = skip() else { return };
    let site = Site::create(&url);
    site.seed("CASH", 0, &[(200, "1", 150_000)]);
    site.close();
    site.dump("permission: before");

    // clerk-7 holds PT_ReOpen but not PT_CanVoid.
    refused(&site.run(&void_by("clerk-7")), v::PERMISSION_DENIED);
    site.assert_untouched(3, 0);
    site.exec("UPDATE dbo.GlobPara SET ParaStr = '0' WHERE ParaName = 'AllowReOpenChk';");
    refused(&site.run(&void_by(MANAGER)), v::REOPEN_NOT_ALLOWED);
    site.exec("UPDATE dbo.GlobPara SET ParaStr = '1' WHERE ParaName = 'AllowReOpenChk';");
    site.exec(&format!(
        "UPDATE dbo.Para SET ParaStr = '3' WHERE ParaName = 'CurDay' AND RVC = {RVC};"
    ));
    refused(&site.run(&void_by(MANAGER)), v::CHECK_NOT_CURRENT_DAY);
    site.assert_untouched(3, 0);
    site.dump("permission: after the refusals");
}

#[test]
fn a_failure_after_the_first_write_rolls_everything_back() {
    let Some(url) = skip() else { return };
    let site = Site::create(&url);
    site.exec(AR_SCHEMA);
    site.exec(AR_PROC);
    site.seed("ROOM CHARGE", FOLIO, &[(300, &FOLIO.to_string(), 150_000)]);
    site.close();
    site.dump("rollback: before");

    // The Front Office closed the folio: the reversal fails after the rows moved back, the savepoint undoes them.
    site.exec_in(
        &site.fo,
        &format!("UPDATE dbo.Folio SET FolioStatus = 3 WHERE FolioNum = {FOLIO};"),
    );
    refused(&site.run(&void_by(MANAGER)), money::FOLIO_CLOSED);
    site.assert_untouched(3, 1);
    assert_eq!(site.folio(), (150_000, 1));

    // A SQL error in the middle of the line voids (after the FO reversal and the first VoidTrn rows): nothing stands,
    // not even the reversal booked in the Front Office database.
    site.exec_in(
        &site.fo,
        &format!("UPDATE dbo.Folio SET FolioStatus = 2 WHERE FolioNum = {FOLIO};"),
    );
    site.exec("CREATE TRIGGER dbo.TrnActivitiesBoom ON dbo.TrnActivities AFTER INSERT AS
BEGIN IF EXISTS (SELECT 1 FROM inserted WHERE TrnNo = 300000001) THROW 50001, 'injected failure', 1; END;");
    let failed = site
        .executor()
        .execute(&void_by(MANAGER), &Ctx::background());
    if let Ok(r) = &failed {
        assert_ne!(
            r.status,
            CommandStatus::Applied,
            "the injected failure cannot apply"
        );
    }
    site.dump("rollback: after the folio refusal and the injected failure");
    site.assert_untouched(3, 1);
    assert_eq!(site.folio(), (150_000, 1));

    site.exec("DROP TRIGGER dbo.TrnActivitiesBoom;");
    applied(&site.run(&void_by(MANAGER)));
    assert_voided(&site, 3);
    assert_eq!(site.folio(), (0, 2));
}

#[test]
fn a_reopen_writes_the_reopen_log_and_deletes_the_member_award_as_pos_win() {
    let Some(url) = skip() else { return };
    let site = Site::create(&url);
    site.seed("ROOM CHARGE", FOLIO, &[(300, &FOLIO.to_string(), 150_000)]);
    site.exec(&format!(
        "INSERT dbo.GlobPara VALUES ('CardMember', '1');
UPDATE dbo.PaymentMode SET MbrPoint = 1;
UPDATE dbo.tmpInvoice SET MemberID = 'M001' WHERE CheckNo = {CHECK};"
    ));
    site.close();
    // POS WIN's award of the bill (PApp POS, PType 0, RefNo the check); the MC row of another application stays.
    site.exec(&format!(
        "INSERT dbo.MemberPoint (PType, PApp, RefNo, MemberID, Amount, Point) VALUES (0, 'POS', '{CHECK}', 'M001', 150000, 15);"
    ));
    site.dump("reopen: before");

    let c = reopen();
    applied(&site.run(&c));
    applied(&site.run(&c));
    site.dump("reopen: after");

    assert_eq!(
        site.rows_in(&site.pos, &format!(
            "SELECT CONCAT_WS('|', CloseBy, CAST(TotalBase AS bigint), ReOpenBy) FROM dbo.ReOpenLog WHERE CheckNo = {CHECK}"
        )),
        [format!("clerk-7|150000|{MANAGER}")],
        "one ReOpenLog row, a replay adds none"
    );
    assert_eq!(
        site.rows_in(
            &site.pos,
            "SELECT CONCAT_WS('|', PApp, RefNo) FROM dbo.MemberPoint ORDER BY Seq"
        ),
        ["MC|MC-0001"],
        "the bill's award rows deleted, no negating row"
    );
    assert_eq!(site.folio(), (0, 2));
    // The guest count is reversed with the sign POS WIN gives it (the one revenue row: -N).
    assert_eq!(
        site.scalar_in(
            &site.fo,
            "SELECT CAST(SUM(Cnt) AS bigint) FROM dbo.FolioTransaction"
        ),
        0
    );
}
