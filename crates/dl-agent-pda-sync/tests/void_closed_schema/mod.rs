//! The fake SMILE schema of `commands_void_closed_sql` (tables, procedures and functions the void batch touches).

pub const TRN_COLUMNS: &str = "NYear int NULL, NMonth int NULL, NDay int NULL, TrnSeq numeric(11,0) NOT NULL, CheckNo bigint NOT NULL,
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

pub const PAYMENT_COLUMNS: &str = "PaymentNo bigint NOT NULL, TrnNo numeric(11,0) NULL, CheckNo bigint NOT NULL, PayTime datetime NULL,
    Cashier varchar(10) NULL, PmtCode int NULL, PmtApp int NULL, CrCode int NULL, PmtDesc varchar(30) NULL, PmtRef nvarchar(30) NULL,
    AmountORG numeric(18,2) NULL, AmountBase numeric(18,2) NULL, AmountPref numeric(18,2) NULL, RVC int NULL, Status int NULL,
    PYear int NULL, PMonth int NULL, PDay int NULL";

pub const INVOICE_COLUMNS: &str = "CheckNo bigint NOT NULL PRIMARY KEY, IYear int NULL, IMonth int NULL, IDay int NULL, OpenTime datetime NULL,
    OpenBy varchar(10) NULL, CloseTime datetime NULL, CloseBy varchar(10) NULL, SubTotal numeric(18,2) NULL,
    Discount numeric(18,2) NULL, SurCharge numeric(18,2) NULL, BeforeTax numeric(18,2) NULL, TaxTotal numeric(18,2) NULL,
    TotalBase numeric(18,2) NULL, TotalPref numeric(18,2) NULL, TotalPaid numeric(18,2) NULL, ClientCode int NULL,
    InvStatus int NULL, RVC int NULL, Status int NULL, WSID varchar(10) NULL, TableNo varchar(6) NULL, SubTableNo int NULL,
    NGuest int NULL, NChild int NULL, ExRate numeric(28,16) NULL, RoomCode nvarchar(10) NULL, FolioNum bigint NULL,
    PaymentMode varchar(30) NULL, PaymentType varchar(20) NULL, MemberID varchar(30) NULL, MemberSubID int NULL,
    OrderTime datetime NULL, STaxTotal numeric(18,2) NULL, ISubR numeric(18,2) NULL, ISrcR numeric(18,2) NULL,
    ISTaxR numeric(18,2) NULL, ITaxR numeric(18,2) NULL, ITotalR numeric(18,2) NULL, MealPeriod int NULL";

pub const FO_SCHEMA: &str = "CREATE TABLE dbo.Folio (FolioNum bigint NOT NULL PRIMARY KEY, FolioStatus int NULL, NoPostFlag int NULL,
    CreditLimit numeric(18,2) NULL);
CREATE TABLE dbo.FolioBalanceCode (BalanceCode varchar(10) NOT NULL PRIMARY KEY);
CREATE TABLE dbo.FolioTransaction (Id int IDENTITY(1,1) PRIMARY KEY, FolioNum bigint NOT NULL, FolioBalanceCode varchar(10) NULL,
    TransactionCode varchar(10) NULL, TransactionSubCode varchar(10) NULL, RefNumber varchar(30) NULL,
    TransactionAmount numeric(18,2) NULL, SubAmount numeric(18,2) NULL, TaxAmount numeric(18,2) NULL, Cnt int NULL,
    MealPeriodNumber int NULL);";

pub const FO_PROC: &str = "CREATE PROCEDURE dbo.PostInterfaceTransactionToFolio @FolioNum varchar(10), @FolioBalanceCode varchar(10),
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

pub const SEQ_PROC: &str = "CREATE PROCEDURE dbo.GetRVCSeqNumber @Name varchar(30), @RVC int, @UserId varchar(10), @Extra varchar(10)
AS
BEGIN
    SET NOCOUNT ON;
    UPDATE dbo.SeqNumber SET V = V + 1 WHERE Name = @Name;
    SELECT CAST(V AS bigint) FROM dbo.SeqNumber WHERE Name = @Name;
END;";

/// The vendor recomputes the open header from its lines; the stub keeps the line total, which the void drives to zero.
pub const UPDATE_TMP_INVOICE: &str = "CREATE PROCEDURE dbo.UpdateTmpInvoice @CheckNo bigint AS BEGIN SET NOCOUNT ON;
    UPDATE dbo.tmpInvoice SET TotalBase = ISNULL((SELECT SUM(BaseTTL) FROM dbo.tmpTrn WHERE CheckNo = @CheckNo AND TrnCode = 100), 0)
    WHERE CheckNo = @CheckNo; END;";

/// The vendor's Unicode to TCVN3 conversion; the stub keeps the text (the void reason is cut to VoidTrn.StsCode1).
pub const TCVN: &str = "CREATE FUNCTION dbo.Unicode2TCVN (@s nvarchar(4000)) RETURNS varchar(4000) AS BEGIN RETURN CAST(@s AS varchar(4000)); END;";

/// The A/R side of DeleteARInvoice in this database (GlobPara ARDatabase blank), with a call log for ARUpdateMasterBalance.
pub const AR_SCHEMA: &str = "CREATE TABLE dbo.ARInvoicePayment (InvoicePaymentNum float NOT NULL, InvoicePaymentFlag int NULL,
    FolioBalanceCode varchar(5) NULL, ClientFolioNum float NULL, FolioNum float NULL);
CREATE TABLE dbo.ARTransactionDetail (Id int IDENTITY(1,1), InvoicePaymentNum float NULL, InvoicePaymentFlag int NULL,
    FolioBalanceCode varchar(5) NULL, ClientFolioNum float NULL);
CREATE TABLE dbo.ARBalanceCalls (Client float NULL);";

pub const AR_PROC: &str =
    "CREATE PROCEDURE dbo.ARUpdateMasterBalance @Client float AS BEGIN SET NOCOUNT ON;
    INSERT dbo.ARBalanceCalls VALUES (@Client); END;";
