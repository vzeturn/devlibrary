//! [`MoneyCardUnit`] on the command's SQL transaction and [`MoneyCardSource`] on its own
//! connection (RT-1558 S033b, ADR 0208): POS WIN `frmMoneyCardAdd` in local mode
//! (`CheckOutPending`, `CheckIn`, `Add_Trn`, decompiled). Every batch first checks the tables
//! and the `GlobPara` gates (`MoneyCardMode` on, `MCardURL` empty) and answers a status row
//! (`IsOut`, `Reason`, then the result columns). The writes lock the card's account rows
//! (`UPDLOCK, HOLDLOCK`) and read identities back with `SCOPE_IDENTITY()` (no
//! `IDENTITY_INSERT`). The credit-card columns (`CCardNo`, `CCardHolder`, `CCardExpDate`) are
//! never selected. Unverified on a real store.

use dl_tds::{Param, ParamValue, Results, Row};

use super::error::{CommandError, Result};
use super::money_card::{
    MoneyCardOutcome, MoneyCardRead, MoneyCardSource, MoneyCardUnit, holder_name, holder_name_bytes,
};
use super::sql;
use super::sql_store::{SqlSiteCommandStore, SqlSiteCommandUnit};
use crate::contracts::mapping::tcvn3;
use crate::contracts::wire::{
    MoneyCardBalancePayload, MoneyCardBalanceResult, MoneyCardIssuePayload, MoneyCardStoreAccount,
    MoneyCardStoreEntry, MoneyCardTopUpPayload, MoneyCardTopUpResult,
};
use crate::util::ctx::Ctx;

/// The booking context shared by the top-up and the payment rows: the store's clock, the outlet's business date
/// (`Para` `CurYear`, `CurMonth`, `CurDay`, else today) and the current meal period (else 1).
macro_rules! mc_booking_context {
    () => {
        r"DECLARE @MC_Now DATETIME = GETDATE();
DECLARE @MC_IYear INT, @MC_IMonth INT, @MC_IDay INT;
SELECT @MC_IYear  = MAX(CASE WHEN ParaName = 'CurYear'  THEN CASE WHEN v.s = '' THEN 0 WHEN v.s NOT LIKE '%[^0-9]%' AND LEN(v.s) <= 9 THEN CAST(v.s AS INT) END END),
       @MC_IMonth = MAX(CASE WHEN ParaName = 'CurMonth' THEN CASE WHEN v.s = '' THEN 0 WHEN v.s NOT LIKE '%[^0-9]%' AND LEN(v.s) <= 9 THEN CAST(v.s AS INT) END END),
       @MC_IDay   = MAX(CASE WHEN ParaName = 'CurDay'   THEN CASE WHEN v.s = '' THEN 0 WHEN v.s NOT LIKE '%[^0-9]%' AND LEN(v.s) <= 9 THEN CAST(v.s AS INT) END END)
  FROM dbo.Para CROSS APPLY (SELECT LTRIM(RTRIM(ParaStr)) AS s) v
 WHERE RVC = @RVCNo AND ParaName IN ('CurYear', 'CurMonth', 'CurDay');
DECLARE @MC_TrnDay VARCHAR(8) = RIGHT('0000' + CAST(@MC_IYear AS VARCHAR(4)), 4) + RIGHT('00' + CAST(@MC_IMonth AS VARCHAR(2)), 2)
    + RIGHT('00' + CAST(@MC_IDay AS VARCHAR(2)), 2);
DECLARE @MC_TrnDate DATETIME = CASE WHEN ISDATE(@MC_TrnDay) = 1 THEN CAST(@MC_TrnDay AS DATETIME) ELSE CAST(CAST(@MC_Now AS DATE) AS DATETIME) END;
DECLARE @MC_Shift INT = ISNULL(NULLIF((SELECT TOP 1 mp.MealNo FROM dbo.MealPeriod mp WHERE mp.RVCNo = @RVCNo AND ((DATEPART(HOUR,GETDATE())*100+DATEPART(MINUTE,GETDATE())) BETWEEN mp.FromTime AND mp.ToTime OR (mp.ToTime < mp.FromTime AND (DATEPART(HOUR,GETDATE())*100+DATEPART(MINUTE,GETDATE())) < mp.ToTime) OR (mp.ToTime < mp.FromTime AND (DATEPART(HOUR,GETDATE())*100+DATEPART(MINUTE,GETDATE())) > mp.FromTime)) ORDER BY mp.MealNo), 0), 1);
IF @MC_Shift IS NULL OR @MC_Shift <= 0 SET @MC_Shift = 1;
"
    };
}

/// The vendor's default `AccNotes` (no holder name).
pub const DEFAULT_NOTES: &str = "Gift Card Auto Created";

/// The table and `GlobPara` gates every batch starts with (`@RVCNo` picks the outlet's
/// `GlobPara` row first, then row 0).
pub const GATES_SQL: &str = r"SET NOCOUNT ON;
IF OBJECT_ID(N'dbo.MoneyCardAccount', N'U') IS NULL OR OBJECT_ID(N'dbo.MoneyCardTrn', N'U') IS NULL
BEGIN
    SELECT 1 AS IsOut, 'moneycard_tables_missing' AS Reason;
    RETURN;
END;
DECLARE @MC_Mode FLOAT, @MC_Url NVARCHAR(400);
SELECT TOP 1 @MC_Mode = CASE WHEN v.s = '' THEN 0 WHEN v.s NOT LIKE '%[^0-9.]%' AND v.s LIKE '%[0-9]%' AND v.s NOT LIKE '%.%.%' THEN CAST(v.s AS FLOAT) END
  FROM dbo.GlobPara CROSS APPLY (SELECT LTRIM(RTRIM(CAST(ParaStr AS NVARCHAR(100)))) AS s) v WHERE ParaName = 'MoneyCardMode'
 ORDER BY CASE WHEN ISNULL(RVC, 0) = @RVCNo THEN 0 WHEN ISNULL(RVC, 0) = 0 THEN 1 ELSE 2 END;
IF ISNULL(@MC_Mode, 0) = 0
BEGIN
    SELECT 1 AS IsOut, 'moneycard_mode_off' AS Reason;
    RETURN;
END;
SELECT TOP 1 @MC_Url = LTRIM(RTRIM(CAST(ParaStr AS NVARCHAR(400))))
  FROM dbo.GlobPara WHERE ParaName = 'MCardURL'
 ORDER BY CASE WHEN ISNULL(RVC, 0) = @RVCNo THEN 0 WHEN ISNULL(RVC, 0) = 0 THEN 1 ELSE 2 END;
IF ISNULL(@MC_Url, N'') <> N''
BEGIN
    SELECT 1 AS IsOut, 'moneycard_remote_mode' AS Reason;
    RETURN;
END;
";

/// `moneycard.issue` after [`GATES_SQL`]: the `MoneyCardLen` check, the open-account check,
/// then the vendor's `CheckOutPending` (an account left half-made, `AccountStatus` above 9, is
/// closed), the `CheckIn` insert (`AccountStatus` 100) and the update that names it
/// `GCARD` + 13 digits from its `AccountNo`. The cloud issue has no shift: `CreateOnShift` and
/// `CloseOnShift` are 0.
pub const ISSUE_SQL: &str = r"DECLARE @MC_Length INT;
SELECT TOP 1 @MC_Length = CASE WHEN v.s = '' THEN 0 WHEN v.s NOT LIKE '%[^0-9.]%' AND v.s LIKE '%[0-9]%' AND v.s NOT LIKE '%.%.%' AND LEN(v.s) <= 9 THEN CAST(CAST(v.s AS FLOAT) AS INT) END
  FROM dbo.GlobPara CROSS APPLY (SELECT LTRIM(RTRIM(CAST(ParaStr AS NVARCHAR(100)))) AS s) v WHERE ParaName = 'MoneyCardLen'
 ORDER BY CASE WHEN ISNULL(RVC, 0) = @RVCNo THEN 0 WHEN ISNULL(RVC, 0) = 0 THEN 1 ELSE 2 END;
IF ISNULL(@MC_Length, 0) > 0 AND LEN(@CardID) <> @MC_Length
BEGIN
    SELECT 1 AS IsOut, 'moneycard_card_format' AS Reason;
    RETURN;
END;
IF EXISTS (SELECT 1 FROM dbo.MoneyCardAccount WITH (UPDLOCK, HOLDLOCK)
            WHERE CardID = @CardID AND AccountStatus < 9)
BEGIN
    SELECT 1 AS IsOut, 'moneycard_exists' AS Reason;
    RETURN;
END;
DECLARE @MC_Now DATETIME = GETDATE();
UPDATE dbo.MoneyCardAccount
   SET AccountStatus = 9, CloseTime = @MC_Now, CloseBy = @Clerk, CloseOnShift = 0, CardReturned = 1,
       COMode = 2, CONotes = 'Force Check Out to Open New'
 WHERE AccountStatus <> 9 AND CardID = @CardID;
INSERT INTO dbo.MoneyCardAccount (CardID, AccountStatus) VALUES (@CardID, 100);
DECLARE @MC_AccountNo BIGINT = CAST(SCOPE_IDENTITY() AS BIGINT);
IF @MC_AccountNo IS NULL BEGIN RAISERROR(N'[#51330] The MoneyCardAccount insert returned no identity.', 16, 1); RETURN; END;
DECLARE @MC_ValueText VARCHAR(20) =
    CAST((@MC_AccountNo + 17) * 100000 + @MC_AccountNo * 13 + 132678904567 AS VARCHAR(20));
DECLARE @MC_AccountID VARCHAR(30) = 'GCARD' + RIGHT(REPLICATE('0', 13) + @MC_ValueText,
    CASE WHEN LEN(@MC_ValueText) > 13 THEN LEN(@MC_ValueText) ELSE 13 END);
UPDATE dbo.MoneyCardAccount
   SET AccountID = @MC_AccountID, AccName = 'Gift Card',
       AccNotes = ISNULL(CAST(@AccNotes AS VARCHAR(200)), 'Gift Card Auto Created'),
       CreateTime = @MC_Now, CreateBy = @Clerk, ValidFrom = @MC_Now, ValidTo = '29990101',
       AccountType = 'GCARD', AccountStatus = 0, CardDeposit = 0, CreateOnShift = 0, CreditLimit = 0,
       CardNumber = ''
 WHERE AccountNo = @MC_AccountNo;
IF @@ROWCOUNT <> 1 BEGIN RAISERROR(N'[#51331] The new MoneyCardAccount row was not found.', 16, 1); RETURN; END;
SELECT 0 AS IsOut, '' AS Reason, @MC_AccountID AS AccountID, 0 AS AccountStatus,
       CAST(ISNULL((SELECT SUM(TrnAmount) FROM dbo.MoneyCardTrn WHERE AccountID = @MC_AccountID), 0)
            AS DECIMAL(19, 4)) AS Balance,
       CONVERT(VARCHAR(19), @MC_Now, 126) AS CreatedAt;
";

/// `moneycard.topup` after [`GATES_SQL`]: the card's newest open account (locked), then the
/// vendor `Add_Trn` row: type 101 for the account's first row, 102 after, `CheckNo` the check it is rung on (RT-1959, else 0) and
/// `Notes` '0' like `ManualAdd`, `TrnDate` the outlet's business date (`Para` `CurYear`,
/// `CurMonth`, `CurDay`, else today) and `ShiftNo` the current `MealPeriod` (else 1).
pub const TOPUP_SQL: &str = concat!(
    r"DECLARE @MC_AccountNo BIGINT, @MC_AccountID VARCHAR(30), @MC_Status INT;
SELECT TOP 1 @MC_AccountNo = CAST(AccountNo AS BIGINT),
       @MC_AccountID = LTRIM(RTRIM(ISNULL(AccountID, ''))), @MC_Status = ISNULL(AccountStatus, 0)
  FROM dbo.MoneyCardAccount WITH (UPDLOCK, HOLDLOCK)
 WHERE CardID = @CardID AND AccountStatus < 9
 ORDER BY AccountNo DESC;
IF @MC_AccountNo IS NULL
BEGIN
    SELECT 1 AS IsOut, 'moneycard_not_found' AS Reason;
    RETURN;
END;
IF @MC_Status <> 0 OR @MC_AccountID = ''
BEGIN
    SELECT 1 AS IsOut, 'moneycard_not_active' AS Reason;
    RETURN;
END;
IF @CheckNo <> 0 AND NOT EXISTS (SELECT 1 FROM dbo.tmpInvoice WHERE CheckNo = @CheckNo AND RVC = @RVCNo AND Status = 1)
BEGIN
    SELECT 1 AS IsOut, 'moneycard_check_not_open' AS Reason;
    RETURN;
END;
DECLARE @MC_TrnType INT = CASE WHEN EXISTS (SELECT 1 FROM dbo.MoneyCardTrn WITH (UPDLOCK, HOLDLOCK)
                                             WHERE AccountID = @MC_AccountID) THEN 102 ELSE 101 END;
",
    mc_booking_context!(),
    r"INSERT INTO dbo.MoneyCardTrn (TrnType, RVC, CheckNo, Notes, TrnAmount, TrnTime, TrnDate, Cashier, ShiftNo, AccountID)
VALUES (@MC_TrnType, @RVCNo, @CheckNo, '0', @Amount, @MC_Now, @MC_TrnDate, @Clerk, @MC_Shift, @MC_AccountID);
DECLARE @MC_TrnSeq BIGINT = CAST(SCOPE_IDENTITY() AS BIGINT);
IF @MC_TrnSeq IS NULL BEGIN RAISERROR(N'[#51332] The MoneyCardTrn insert returned no identity.', 16, 1); RETURN; END;
SELECT 0 AS IsOut, '' AS Reason, @MC_AccountID AS AccountID, @MC_TrnSeq AS TrnSeq, @MC_TrnType AS TrnType,
       CAST(ISNULL((SELECT SUM(TrnAmount) FROM dbo.MoneyCardTrn WHERE AccountID = @MC_AccountID), 0)
            AS DECIMAL(19, 4)) AS Balance,
       CONVERT(VARCHAR(19), @MC_Now, 126) AS TrnTime;
"
);

/// `moneycard.pay` / `moneycard.payvoid` after [`GATES_SQL`] (RT-1959 S033d, ADR 0208 addendum): the money card tender of an
/// OPEN check (POS WIN `PayMoneyCard`): one `MoneyCardTrn` row of type 301 on the card's open account, the amount NEGATIVE
/// (a debit) with the check number, refused when the card cannot cover it (`@Reverse = 0`); `@Reverse = 1` books the same
/// type with a POSITIVE amount, only up to what the check's own 301 rows net (the tender was removed or the check voided).
/// The tender line itself is the separate `order.tender_add` command. The 301 type and sign are decompiled, not verified.
pub const PAY_SQL: &str = concat!(
    r"DECLARE @MC_AccountNo BIGINT, @MC_AccountID VARCHAR(30), @MC_Status INT;
IF ISNULL(@CheckNo, 0) <= 0
BEGIN
    SELECT 1 AS IsOut, 'moneycard_check_required' AS Reason;
    RETURN;
END;
IF NOT EXISTS (SELECT 1 FROM dbo.tmpInvoice WHERE CheckNo = @CheckNo AND RVC = @RVCNo AND Status = 1)
BEGIN
    SELECT 1 AS IsOut, 'moneycard_check_not_open' AS Reason;
    RETURN;
END;
SELECT TOP 1 @MC_AccountNo = CAST(AccountNo AS BIGINT),
       @MC_AccountID = LTRIM(RTRIM(ISNULL(AccountID, ''))), @MC_Status = ISNULL(AccountStatus, 0)
  FROM dbo.MoneyCardAccount WITH (UPDLOCK, HOLDLOCK)
 WHERE CardID = @CardID AND AccountStatus < 9
 ORDER BY AccountNo DESC;
IF @MC_AccountNo IS NULL
BEGIN
    SELECT 1 AS IsOut, 'moneycard_not_found' AS Reason;
    RETURN;
END;
IF @MC_Status <> 0 OR @MC_AccountID = ''
BEGIN
    SELECT 1 AS IsOut, 'moneycard_not_active' AS Reason;
    RETURN;
END;
DECLARE @MC_Balance DECIMAL(19, 4) = ISNULL((SELECT SUM(TrnAmount) FROM dbo.MoneyCardTrn WITH (UPDLOCK, HOLDLOCK)
                                              WHERE AccountID = @MC_AccountID), 0);
DECLARE @MC_Paid DECIMAL(19, 4) = -ISNULL((SELECT SUM(TrnAmount) FROM dbo.MoneyCardTrn
                                            WHERE AccountID = @MC_AccountID AND TrnType = 301
                                              AND RVC = @RVCNo AND CheckNo = @CheckNo), 0);
IF @Reverse = 0 AND @MC_Balance < @Amount
BEGIN
    SELECT 1 AS IsOut, 'moneycard_insufficient' AS Reason;
    RETURN;
END;
IF @Reverse = 1 AND @MC_Paid < @Amount
BEGIN
    SELECT 1 AS IsOut, 'moneycard_nothing_to_reverse' AS Reason;
    RETURN;
END;
",
    mc_booking_context!(),
    r"INSERT INTO dbo.MoneyCardTrn (TrnType, RVC, CheckNo, Notes, TrnAmount, TrnTime, TrnDate, Cashier, ShiftNo, AccountID)
VALUES (301, @RVCNo, @CheckNo, '0', CASE WHEN @Reverse = 1 THEN @Amount ELSE -@Amount END, @MC_Now, @MC_TrnDate, @Clerk,
        @MC_Shift, @MC_AccountID);
DECLARE @MC_TrnSeq BIGINT = CAST(SCOPE_IDENTITY() AS BIGINT);
IF @MC_TrnSeq IS NULL BEGIN RAISERROR(N'[#51333] The MoneyCardTrn payment insert returned no identity.', 16, 1); RETURN; END;
SELECT 0 AS IsOut, '' AS Reason, @MC_AccountID AS AccountID, @MC_TrnSeq AS TrnSeq, 301 AS TrnType,
       CAST(ISNULL((SELECT SUM(TrnAmount) FROM dbo.MoneyCardTrn WHERE AccountID = @MC_AccountID), 0)
            AS DECIMAL(19, 4)) AS Balance,
       CONVERT(VARCHAR(19), @MC_Now, 126) AS TrnTime;
"
);

/// `moneycard.balance` after [`GATES_SQL`]: the card's newest open account (status row), then
/// its ledger rows newest first with the running balance after each (`@Before`: rows below
/// that `TrnSeq` only). Never the credit-card columns.
pub const BALANCE_SQL: &str = r"DECLARE @MC_AccountNo BIGINT, @MC_AccountID VARCHAR(30), @MC_Status INT,
        @MC_Notes VARBINARY(400), @MC_CreatedAt VARCHAR(19), @MC_CreatedBy NVARCHAR(50);
SELECT TOP 1 @MC_AccountNo = CAST(AccountNo AS BIGINT),
       @MC_AccountID = LTRIM(RTRIM(ISNULL(AccountID, ''))), @MC_Status = ISNULL(AccountStatus, 0),
       @MC_Notes = CAST(LTRIM(RTRIM(COALESCE(AccNotes, ''))) AS VARBINARY(400)),
       @MC_CreatedAt = CONVERT(VARCHAR(19), CreateTime, 126),
       @MC_CreatedBy = LTRIM(RTRIM(CAST(CreateBy AS NVARCHAR(50))))
  FROM dbo.MoneyCardAccount
 WHERE CardID = @CardID AND AccountStatus < 9
 ORDER BY AccountNo DESC;
IF @MC_AccountNo IS NULL
BEGIN
    SELECT 1 AS IsOut, 'moneycard_not_found' AS Reason;
    RETURN;
END;
SELECT 0 AS IsOut, '' AS Reason, @MC_AccountID AS AccountID, @MC_Status AS AccountStatus,
       CAST(ISNULL((SELECT SUM(TrnAmount) FROM dbo.MoneyCardTrn
                     WHERE AccountID = @MC_AccountID AND @MC_AccountID <> ''), 0) AS DECIMAL(19, 4)) AS Balance,
       @MC_Notes AS HolderName, @MC_CreatedAt AS CreatedAt, @MC_CreatedBy AS CreatedBy;
SELECT TOP (@Limit) e.TrnSeq, e.TrnType, e.TrnAmount, e.BalanceAfter, e.TrnTime, e.RVC, e.CheckNo, e.Cashier
  FROM (SELECT CAST(t.TrnSeq AS BIGINT) AS TrnSeq, CAST(ISNULL(t.TrnType, 0) AS INT) AS TrnType,
               CAST(ISNULL(t.TrnAmount, 0) AS DECIMAL(19, 4)) AS TrnAmount,
               CAST((SELECT SUM(ISNULL(b.TrnAmount, 0)) FROM dbo.MoneyCardTrn b
                      WHERE b.AccountID = @MC_AccountID AND b.TrnSeq <= t.TrnSeq) AS DECIMAL(19, 4)) AS BalanceAfter,
               CONVERT(VARCHAR(19), t.TrnTime, 126) AS TrnTime, CAST(t.RVC AS INT) AS RVC,
               CAST(t.CheckNo AS BIGINT) AS CheckNo, LTRIM(RTRIM(CAST(t.Cashier AS NVARCHAR(50)))) AS Cashier
          FROM dbo.MoneyCardTrn t
         WHERE t.AccountID = @MC_AccountID AND @MC_AccountID <> '') e
 WHERE @Before IS NULL OR e.TrnSeq < @Before
 ORDER BY e.TrnSeq DESC;
";

/// The full issue batch.
pub fn issue_sql() -> String {
    [GATES_SQL, ISSUE_SQL].concat()
}

/// The full top-up batch.
pub fn top_up_sql() -> String {
    [GATES_SQL, TOPUP_SQL].concat()
}

/// The full payment batch (`moneycard.pay`, `moneycard.payvoid`).
pub fn pay_sql() -> String {
    [GATES_SQL, PAY_SQL].concat()
}

/// The full balance batch.
pub fn balance_sql() -> String {
    [GATES_SQL, BALANCE_SQL].concat()
}

fn card(card_no: &str) -> Param {
    Param::new(
        "CardID",
        ParamValue::VarChar(Some(card_no.trim().to_owned())),
    )
}

/// The parameters of [`issue_sql`] (`@AccNotes`: the TCVN3 holder name, NULL for the vendor
/// default).
pub fn issue_parameters(p: &MoneyCardIssuePayload) -> Result<Vec<Param>> {
    let notes = holder_name_bytes(p)
        .map_err(|()| CommandError::invalid("The money card holder name has no TCVN3 form."))?;
    Ok(vec![
        Param::new("RVCNo", 0i32),
        card(&p.card_no),
        sql::text_param("Clerk", Some(p.clerk.trim())),
        Param::new("AccNotes", ParamValue::Bytes(notes)),
    ])
}

/// The parameters of [`top_up_sql`].
pub fn top_up_parameters(p: &MoneyCardTopUpPayload) -> Vec<Param> {
    vec![
        Param::new("RVCNo", p.rvc_no),
        card(&p.card_no),
        sql::text_param("Clerk", Some(p.clerk.trim())),
        sql::money_param("Amount", p.amount),
        Param::new("CheckNo", p.check_no.unwrap_or(0)),
    ]
}

/// The parameters of [`pay_sql`]: the top-up's, then `@Reverse` (1 = give the amount back).
pub fn pay_parameters(p: &MoneyCardTopUpPayload, reverse: bool) -> Vec<Param> {
    let mut v = top_up_parameters(p);
    v.push(Param::new("Reverse", i32::from(reverse)));
    v
}

/// The parameters of [`balance_sql`].
pub fn balance_parameters(p: &MoneyCardBalancePayload) -> Vec<Param> {
    vec![
        Param::new("RVCNo", 0i32),
        card(&p.card_no),
        Param::new("Limit", p.limit),
        Param::new("Before", p.before),
    ]
}

/// The last status row (`IsOut` first) of the batch's result sets.
fn status_row(r: &Results, columns: usize) -> Result<Option<(i32, String, &Row)>> {
    let mut status = None;
    for set in r.sets() {
        if !sql::first_column_is(set, "IsOut", columns) {
            continue;
        }
        for row in set.rows() {
            let is_out = sql::int32(row, 0)?;
            let reason = sql::text(row, 1).unwrap_or_default();
            status = Some((is_out, reason, row));
        }
    }
    Ok(status)
}

fn no_status(what: &str) -> CommandError {
    CommandError::invalid(format!(
        "The money card {what} batch returned no status row."
    ))
}

/// `AccNotes` as the holder name: `None` when blank or the vendor default.
pub fn holder_from_notes(bytes: Option<&[u8]>) -> Option<String> {
    let text = bytes.map(tcvn3::decode).unwrap_or_default();
    let text = text.trim();
    (!text.is_empty() && text != DEFAULT_NOTES).then(|| text.to_owned())
}

/// One ledger row of [`BALANCE_SQL`]; RVC and check 0 read as none.
pub fn entry(row: &Row) -> Result<MoneyCardStoreEntry> {
    let rvc = match sql::value(row, 5) {
        Some(v) => Some(sql::to_i32(v)?).filter(|n| *n != 0),
        None => None,
    };
    let check_no = match sql::value(row, 6) {
        Some(v) => Some(sql::to_i64(v)?).filter(|n| *n != 0),
        None => None,
    };
    Ok(MoneyCardStoreEntry {
        trn_seq: sql::int64(row, 0)?,
        trn_type: sql::int32(row, 1)?,
        amount: sql::number(row, 2)?,
        balance_after: sql::number(row, 3)?,
        trn_time: sql::text(row, 4).unwrap_or_default(),
        rvc,
        check_no,
        cashier: sql::text(row, 7).filter(|s| !s.is_empty()),
    })
}

/// The booked row of a top-up or payment batch, or its refusal.
fn booked(
    r: &Results,
    p: &MoneyCardTopUpPayload,
    what: &str,
) -> Result<MoneyCardOutcome<MoneyCardTopUpResult>> {
    let Some((is_out, reason, row)) = status_row(r, 2)? else {
        return Err(no_status(what));
    };
    if is_out != 0 {
        return Ok(MoneyCardOutcome::Refused(reason));
    }
    Ok(MoneyCardOutcome::Done(MoneyCardTopUpResult {
        rvc_no: p.rvc_no,
        card_no: p.card_no.trim().to_owned(),
        account_id: sql::text(row, 2).unwrap_or_default(),
        trn_seq: sql::int64(row, 3)?,
        trn_type: sql::int32(row, 4)?,
        amount: p.amount,
        balance: sql::number(row, 5)?,
        trn_time: sql::text(row, 6).unwrap_or_default(),
    }))
}

impl MoneyCardUnit for SqlSiteCommandUnit<'_> {
    fn issue(
        &mut self,
        p: &MoneyCardIssuePayload,
        ctx: &Ctx,
    ) -> Result<MoneyCardOutcome<MoneyCardStoreAccount>> {
        let r = sql::query(self.c, &issue_sql(), &issue_parameters(p)?, ctx)?;
        let Some((is_out, reason, row)) = status_row(&r, 2)? else {
            return Err(no_status("issue"));
        };
        if is_out != 0 {
            return Ok(MoneyCardOutcome::Refused(reason));
        }
        Ok(MoneyCardOutcome::Done(MoneyCardStoreAccount {
            card_no: p.card_no.trim().to_owned(),
            account_id: sql::text(row, 2).unwrap_or_default(),
            status: sql::int32(row, 3)?,
            balance: sql::number(row, 4)?,
            holder_name: holder_name(p).map(str::to_owned),
            created_at: sql::text(row, 5),
            created_by: Some(p.clerk.trim().to_owned()),
        }))
    }

    fn top_up(
        &mut self,
        p: &MoneyCardTopUpPayload,
        ctx: &Ctx,
    ) -> Result<MoneyCardOutcome<MoneyCardTopUpResult>> {
        let r = sql::query(self.c, &top_up_sql(), &top_up_parameters(p), ctx)?;
        booked(&r, p, "top-up")
    }

    fn pay(
        &mut self,
        p: &MoneyCardTopUpPayload,
        reverse: bool,
        ctx: &Ctx,
    ) -> Result<MoneyCardOutcome<MoneyCardTopUpResult>> {
        let r = sql::query(self.c, &pay_sql(), &pay_parameters(p, reverse), ctx)?;
        booked(&r, p, "payment")
    }
}

impl MoneyCardSource for SqlSiteCommandStore {
    fn balance(&self, p: &MoneyCardBalancePayload, ctx: &Ctx) -> Result<MoneyCardRead> {
        let mut c = self.open(ctx)?;
        let r = (|| {
            let r = sql::query(&mut c, &balance_sql(), &balance_parameters(p), ctx)?;
            let Some((is_out, reason, row)) = status_row(&r, 2)? else {
                return Err(no_status("balance"));
            };
            if is_out != 0 {
                return Ok(MoneyCardRead::refused(&reason));
            }
            let account = MoneyCardStoreAccount {
                card_no: p.card_no.trim().to_owned(),
                account_id: sql::text(row, 2).unwrap_or_default(),
                status: sql::int32(row, 3)?,
                balance: sql::number(row, 4)?,
                holder_name: holder_from_notes(sql::bytes(row, 5)),
                created_at: sql::text(row, 6),
                created_by: sql::text(row, 7).filter(|s| !s.is_empty()),
            };
            let mut entries = Vec::new();
            for set in r.sets() {
                if sql::first_column_is(set, "TrnSeq", 8) {
                    for row in set.rows() {
                        entries.push(entry(row)?);
                    }
                }
            }
            Ok(MoneyCardRead::found(MoneyCardBalanceResult {
                account,
                entries,
            }))
        })();
        // A read leaves no transaction behind, so the connection is kept unless it broke.
        self.release(c);
        r
    }
}
