//! `order.check_void_closed` (RT-2107): POS WIN 6.091's void of a closed check, replayed statement by statement in ONE store
//! transaction (docs/superpowers/specs/2026-12-06-rt-2107-void-closed-check-spec.md, decompiled `SMILE POS Win.exe`). POS WIN has
//! no single "void closed check" operation: the cashier re-opens the bill (`mdlMain.ReOpenCheck`, section 3.1), voids every line
//! payments first (`frmCheck.cmdVoid_Click`, section 3.2) and leaves the empty bill (`frmCheck.HideCheck`, section 3.3), which
//! archives the header to `InvoiceCxl` with `PaymentMode = 'Z_CANCEL'`. POS WIN runs those as three non-atomic steps; here they
//! are one batch after `SAVE TRANSACTION VC_Void` that fails closed: every guard runs before the first write, a Front Office or a
//! late refusal rolls back to the savepoint, and any SQL error fails the command's transaction, so nothing is written.
//!
//! The re-open part is `order.check_reopen`'s own ([`super::batches_folio`]: `reopen_member_gate`, `reopen_moves`,
//! `post_to_smile` with `@PS_Sign = -1`, `reopen_member_points`). Refused before any write (POS WIN's own preconditions, or a
//! side effect the agent cannot replay): `reopen_not_allowed` (`GlobPara AllowReOpenChk` 0 or absent), `permission_denied` (no
//! `ClerkPermission` `PT_ReOpen` or `PT_CanVoid` row for the cashier, who is also the approver), `check_not_current_day` (not the
//! outlet's business date), `tender_unsupported` (RT-2184: an A/R tender off the Front Office interface, a money card, a
//! card-interface charge or a voucher), `food_court_unsupported` (deposit release state lives in the POS WIN form), `ar_db_unreachable`, `member_db_unreachable`, `schema_unsupported`. Deviations from POS WIN, all toward safety:
//! the `StsCode3`-children delete is scoped to the check (POS WIN's is not), the reason is a parameter (POS WIN concatenates it)
//! cut to the width of `VoidTrn.StsCode1`, and the kitchen void ticket (Send Order exit only) is not printed.

use super::batches_folio::{post_to_smile, reopen_member_gate, reopen_member_points, reopen_moves};

/// `order.check_void_closed`. Parameters `@RVCNo`, `@CheckNo`, `@Cashier`, `@Reason`. Status row: `IsOut`, `Reason`,
/// `FolioReversed`, `FolioNum`, `ReversedLines`, `ReversedAmount`, `VoidedLines`, `VoidedTotal`.
pub const CHECK_VOID_CLOSED: &str = concat!(
    r#"SET NOCOUNT ON;

DECLARE @ReopenBy NVARCHAR(50) = @Cashier, @RO_Why VARCHAR(40) = NULL;
IF @@TRANCOUNT = 0
    SET @RO_Why = 'folio_reverse_required';
IF @RO_Why IS NULL AND (EXISTS (SELECT 1 FROM dbo.tmpInvoice WITH (UPDLOCK, HOLDLOCK) WHERE CheckNo = @CheckNo)
                        OR EXISTS (SELECT 1 FROM dbo.tmpTrn WITH (UPDLOCK, HOLDLOCK) WHERE CheckNo = @CheckNo))
    SET @RO_Why = 'check_not_closed';
IF @RO_Why IS NULL AND NO
...[21052 bytes cut; full output: /Users/imac/.claude/state/spill/1796935448-fc1d198ff6bc-stdout.txt]...
 c, e)
    WHERE COL_LENGTH(N'dbo.InvoiceCxl', v.c) IS NOT NULL
    ORDER BY v.o FOR XML PATH(''), TYPE).value('.', 'NVARCHAR(MAX)'), 1, 2, N'');
SET @VC_Sql = N'UPDATE dbo.InvoiceCxl SET ' + @VC_Set + N' WHERE CheckNo = @CheckNo;';
EXEC sp_executesql @VC_Sql, N'@Cashier NVARCHAR(50), @CheckNo BIGINT', @Cashier = @Cashier, @CheckNo = @CheckNo;
-- H7, H8.
DELETE FROM dbo.tmpInvoice WHERE CheckNo = @CheckNo;
IF OBJECT_ID(N'dbo.tmpTaxTable', N'U') IS NOT NULL DELETE FROM dbo.tmpTaxTable WHERE TCheckNo = @CheckNo;

SELECT 0 AS IsOut, 'ok' AS Reason, CASE WHEN @PS_n > 0 THEN 1 ELSE 0 END AS FolioReversed,
       CAST(CASE WHEN @PS_n > 0 THEN CONVERT(BIGINT, @PS_Folio) ELSE 0 END AS BIGINT) AS FolioNum, @PS_n AS ReversedLines,
       CAST(ISNULL((SELECT SUM(Amount) FROM @PS_Post), 0) * @PS_Sign AS DECIMAL(18,2)) AS ReversedAmount,
       @VC_Lines AS VoidedLines, @VC_Total AS VoidedTotal;"#
);