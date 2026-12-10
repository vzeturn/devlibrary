//! The bill owner change and the bill lock of [`OrderCommandUnit`](super::units::OrderCommandUnit) on the command's SQL
//! connection and transaction (RT-2107 gaps 2).
//!
//! Owner: POS WIN `frmCheckList.cmdChgOpenBy_Click` (decompile 136496-136540) lets a clerk of level <= 2 pick a
//! `CashierDef` row (`Coalesce(IsTrainee,0)=0 And Coalesce(IsDisable,0)=0 And Coalesce(NotCashier,0)=0`) and runs
//! `Update tmpInvoice Set OpenBy='<initial>' Where CheckNo=<n>`; nothing else is written. The batch adds the open
//! check guard, the RVC to the key and the last-change stamp every other edit writes.
//!
//! Lock: the `CheckOpenLog` protocol of the check screen (decompile 16851-16880 open and override, 17114-17117
//! release, 20097-20101 second reader): an `isOpen = 1` row is "this bill is on a screen". An override closes it
//! (`isOpen = 0, OverrideBy, OverrideTime, OverridePC`) and inserts the new holder's row; a release sets
//! `isOpen = 0, CloseTime` and stamps `tmpInvoice.LastChgTime/LastChgCashier`.

use dl_tds::{Param, Results};

use super::error::{CommandError, Result};
use super::sql;
use super::sql_store::SqlSiteCommandUnit;
use super::units::{CheckLockOutcome, CheckOwnerOutcome};
use crate::contracts::wire::{OrderCheckLockPayload, OrderCheckOwnerPayload, check_lock_modes};
use crate::util::ctx::Ctx;

/// `IsOut` of the owner batch: done.
pub const OWNER_DONE: i32 = 0;
/// `IsOut` of both batches: the check is unknown or not open.
pub const NOT_OPEN: i32 = 1;
/// `IsOut` of the owner batch: the new owner is no active cashier.
pub const OWNER_UNKNOWN: i32 = 2;
/// `IsOut` of the lock batch: another cashier holds the bill.
pub const HELD: i32 = 3;

/// The owner change. Params: @RVCNo, @CheckNo, @NewOwner, @Cashier. `IsOut` 0 done, 1 unknown or not open, 2 the new
/// owner is not an active cashier.
pub const CHANGE_OWNER: &str = r#"SET NOCOUNT ON;
DECLARE @Status INT;
SELECT @Status = Status FROM dbo.TmpInvoice WHERE CheckNo = @CheckNo AND RVC = @RVCNo;

IF @Status IS NULL OR @Status <> 1
BEGIN
    SELECT 1 AS IsOut;
    RETURN;
END;

IF NOT EXISTS (SELECT 1 FROM dbo.CashierDef
                WHERE RTRIM(Initial) = @NewOwner
                  AND ISNULL(IsTrainee, 0) = 0 AND ISNULL(IsDisable, 0) = 0 AND ISNULL(NotCashier, 0) = 0)
BEGIN
    SELECT 2 AS IsOut;
    RETURN;
END;

UPDATE dbo.TmpInvoice
   SET OpenBy         = @NewOwner,
       LastChgCashier = @Cashier,
       LastChgTime    = GETDATE()
 WHERE RVC = @RVCNo AND CheckNo = @CheckNo AND Status = 1;

SELECT 0 AS IsOut;"#;

/// The parameters of [`CHANGE_OWNER`].
pub fn check_owner_parameters(p: &OrderCheckOwnerPayload) -> Vec<Param> {
    vec![
        Param::new("RVCNo", p.rvc_no),
        Param::new("CheckNo", p.check_no),
        sql::text_param("NewOwner", Some(&p.new_owner)),
        sql::text_param("Cashier", Some(&p.cashier)),
    ]
}

/// The bill lock: `@Mode` is `lock` (take it, refuse while another cashier holds it, renew an own row), `force`
/// (close the other holders' rows as an override, then take it) or `unlock` (release the cashier's own rows, also on
/// a closed check). The override columns are written only when they exist and the login may update them; without
/// them the override still closes the row. Params: @RVCNo, @CheckNo, @Mode, @Cashier, @Workstation. `IsOut` 0 done,
/// 1 unknown or not open (lock/force), 3 held (second column = the holder).
pub const CHECK_LOCK: &str = r#"SET NOCOUNT ON;
DECLARE @Status INT;
SELECT @Status = Status FROM dbo.TmpInvoice WHERE CheckNo = @CheckNo AND RVC = @RVCNo;

IF @Mode = N'unlock'
BEGIN
    UPDATE dbo.CheckOpenLog
       SET isOpen = 0, CloseTime = GETDATE()
     WHERE RVC = @RVCNo AND CheckNo = @CheckNo AND ISNULL(isOpen, 0) = 1
       AND RTRIM(ISNULL(OpenBy, '')) = @Cashier;
    IF @Status = 1
        UPDATE dbo.TmpInvoice SET LastChgTime = GETDATE(), LastChgCashier = @Cashier
         WHERE RVC = @RVCNo AND CheckNo = @CheckNo;
    SELECT 0 AS IsOut;
    RETURN;
END;

IF @Status IS NULL OR @Status <> 1
BEGIN
    SELECT 1 AS IsOut;
    RETURN;
END;

DECLARE @HeldBy VARCHAR(30);
SELECT TOP 1 @HeldBy = RTRIM(OpenBy)
  FROM dbo.CheckOpenLog
 WHERE RVC = @RVCNo AND CheckNo = @CheckNo AND ISNULL(isOpen, 0) = 1
   AND RTRIM(ISNULL(OpenBy, '')) <> @Cashier
 ORDER BY nSeq DESC;

IF @HeldBy IS NOT NULL AND @Mode = N'lock'
BEGIN
    SELECT 3 AS IsOut, @HeldBy AS HeldBy;
    RETURN;
END;

IF @HeldBy IS NOT NULL
BEGIN
    IF HAS_PERMS_BY_NAME('dbo.CheckOpenLog', 'OBJECT', 'UPDATE', 'OverrideBy', 'COLUMN') = 1
       AND HAS_PERMS_BY_NAME('dbo.CheckOpenLog', 'OBJECT', 'UPDATE', 'OverrideTime', 'COLUMN') = 1
       AND HAS_PERMS_BY_NAME('dbo.CheckOpenLog', 'OBJECT', 'UPDATE', 'OverridePC', 'COLUMN') = 1
        EXEC sp_executesql
            N'UPDATE dbo.CheckOpenLog
                 SET isOpen = 0, OverrideBy = @OvBy, OverrideTime = GETDATE(), OverridePC = @OvPC
               WHERE RVC = @R AND CheckNo = @C AND ISNULL(isOpen, 0) = 1
                 AND RTRIM(ISNULL(OpenBy, '''')) <> @OvBy',
            N'@OvBy VARCHAR(20), @OvPC VARCHAR(100), @R INT, @C BIGINT',
            @OvBy = @Cashier, @OvPC = @Workstation, @R = @RVCNo, @C = @CheckNo;
    ELSE
        UPDATE dbo.CheckOpenLog SET isOpen = 0
         WHERE RVC = @RVCNo AND CheckNo = @CheckNo AND ISNULL(isOpen, 0) = 1
           AND RTRIM(ISNULL(OpenBy, '')) <> @Cashier;
END;

IF EXISTS (SELECT 1 FROM dbo.CheckOpenLog
            WHERE RVC = @RVCNo AND CheckNo = @CheckNo AND ISNULL(isOpen, 0) = 1
              AND RTRIM(ISNULL(OpenBy, '')) = @Cashier)
    UPDATE dbo.CheckOpenLog SET LastAction = GETDATE()
     WHERE RVC = @RVCNo AND CheckNo = @CheckNo AND ISNULL(isOpen, 0) = 1
       AND RTRIM(ISNULL(OpenBy, '')) = @Cashier;
ELSE
    INSERT INTO dbo.CheckOpenLog (RVC, CheckNo, OpenBy, OpenPC, OpenTime, isOpen, LastAction)
    VALUES (@RVCNo, @CheckNo, @Cashier, ISNULL(NULLIF(@Workstation, N''), 'NTPDA'), GETDATE(), 1, GETDATE());

SELECT 0 AS IsOut;"#;

/// The parameters of [`CHECK_LOCK`].
pub fn check_lock_parameters(p: &OrderCheckLockPayload) -> Vec<Param> {
    vec![
        Param::new("RVCNo", p.rvc_no),
        Param::new("CheckNo", p.check_no),
        sql::text_param("Mode", Some(&p.mode)),
        sql::text_param("Cashier", Some(&p.cashier)),
        sql::text_param("Workstation", Some(&p.workstation_text())),
    ]
}

/// The last `IsOut` row of the batch with its optional second column (the holder).
fn out_row(r: &Results) -> Result<Option<(i32, Option<String>)>> {
    let mut found = None;
    for set in r.sets() {
        if !sql::first_column_is(set, "IsOut", 1) {
            continue;
        }
        for row in set.rows() {
            let holder = if set.columns().len() > 1 {
                sql::text(row, 1)
            } else {
                None
            };
            found = Some((sql::int32(row, 0)?, holder));
        }
    }
    Ok(found)
}

pub(super) fn change_check_owner(
    u: &mut SqlSiteCommandUnit<'_>,
    p: &OrderCheckOwnerPayload,
    ctx: &Ctx,
) -> Result<CheckOwnerOutcome> {
    let r = sql::query(u.c, CHANGE_OWNER, &check_owner_parameters(p), ctx)?;
    match out_row(&r)?.map(|s| s.0) {
        Some(OWNER_DONE) => Ok(CheckOwnerOutcome::Done),
        Some(NOT_OPEN) => Ok(CheckOwnerOutcome::NotOpen),
        Some(OWNER_UNKNOWN) => Ok(CheckOwnerOutcome::OwnerUnknown),
        other => Err(CommandError::invalid(format!(
            "The owner batch returned no usable status row (IsOut={}).",
            other.map_or_else(|| "none".to_owned(), |n| n.to_string())
        ))),
    }
}

pub(super) fn check_lock(
    u: &mut SqlSiteCommandUnit<'_>,
    p: &OrderCheckLockPayload,
    ctx: &Ctx,
) -> Result<CheckLockOutcome> {
    debug_assert!(check_lock_modes::ALL.contains(&p.mode.as_str()));
    let r = sql::query(u.c, CHECK_LOCK, &check_lock_parameters(p), ctx)?;
    match out_row(&r)? {
        Some((OWNER_DONE, _)) => Ok(CheckLockOutcome::Done),
        Some((NOT_OPEN, _)) => Ok(CheckLockOutcome::NotOpen),
        Some((HELD, holder)) => Ok(CheckLockOutcome::Held(holder.unwrap_or_default())),
        other => Err(CommandError::invalid(format!(
            "The lock batch returned no usable status row (IsOut={}).",
            other.map_or_else(|| "none".to_owned(), |n| n.0.to_string())
        ))),
    }
}
