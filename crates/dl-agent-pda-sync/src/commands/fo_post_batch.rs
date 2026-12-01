//! `txn.fo_post_batch` (RT-1558 S027, ADR 0217): posts one Front Office batch of a closed cloud
//! bill (`app.fo_interface_postings`, ADR 0203) to its folio through the vendor
//! `PostInterfaceTransactionToFolio`, the way the site_sync PostToSmile port does (ADR 0179),
//! in one transaction with its `dbo.Pda_FoPostLog` row (reference design: the PMS
//! `SMILE_Fo_PostPosBatch`). In order: the post key already logged answers the logged outcome
//! (`replayed`, nothing posted again); the RVC's interface (`Para InterfaceType` 1 +
//! `InterfaceDB`) must be usable; the batch must balance to 0 at the base currency's `NoOfDec`
//! ("Unbalance Interface!"); the `MM_PosFolioPostGuard` guards (`FolioStatus` 2/6,
//! `NoPostFlag`, the 'A' balance plus the batch above a positive `CreditLimit`) answer
//! `fo_post_held_*`; an unknown balance code falls back to 'A'; every line is stamped with
//! `HotelParameter.HotelDate`. A reversal (`reverses`) posts its negated lines to the folio and
//! balance code the reversed batch went to; when that batch never landed both keys are logged
//! `voided`, so the original can no longer post if it arrives later. A refusal rolls everything
//! back and writes no log row.

use dl_decimal::Decimal;

use super::error::{CommandError, Result};
use crate::contracts::DateTime;
use crate::contracts::wire::{TxnFoPostBatchPayload, TxnFoPostLine, txn_fo_post_reasons};
use crate::util::ctx::Ctx;

/// The balance code a batch falls back to (the folio's active balance).
pub const DEFAULT_BALANCE_CODE: &str = "A";

/// Highest `NoOfDec` the balance check uses (the `NUMERIC(18,9)` origin amounts).
pub const MAX_DECIMALS: u32 = 9;

/// The RVC's Front Office interface (`Para InterfaceType` / `InterfaceDB`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FoInterface {
    /// `InterfaceType` is not 1 or `InterfaceDB` is blank.
    Off,
    /// `InterfaceDB` is not a plain name or the login has no access to it.
    Unreachable,
    /// The Front Office database to post to.
    On(String),
}

/// The guard facts of a folio (`MM_PosFolioPostGuard`), read update-locked.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FoFolioFacts {
    /// `FolioStatus` (`None` = no such folio).
    pub status: Option<i32>,
    /// `NoPostFlag` is set.
    pub no_post: bool,
    /// `CreditLimit` (none = 0 = no limit).
    pub credit_limit: Decimal,
    /// Sum of the folio's active (`'A'`) rows.
    pub balance: Decimal,
}

/// A `dbo.Pda_FoPostLog` row as read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoPostLogged {
    /// [`txn_fo_post_outcomes`].
    pub outcome: String,
    /// The folio the batch went to.
    pub folio_num: i64,
    /// The balance code the lines went to.
    pub balance_code: String,
    /// Lines posted.
    pub lines: i32,
    /// Sum of the posted amounts.
    pub total: Decimal,
}

/// A `dbo.Pda_FoPostLog` row to write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoPostLogRow<'a> {
    /// The idempotency key of the batch.
    pub post_key: &'a str,
    /// The outcome to log.
    pub logged: FoPostLogged,
    /// The post key of the batch this one reverses.
    pub reverses: Option<&'a str>,
    /// The command that wrote the row.
    pub command_id: dl_uuid::Uuid,
}

/// One call of the vendor procedure.
#[derive(Debug, Clone, PartialEq)]
pub struct FoPostCall<'a> {
    /// The folio posted to.
    pub folio_num: i64,
    /// The balance code of the line.
    pub balance_code: &'a str,
    /// The line to post.
    pub line: &'a TxnFoPostLine,
    /// `HotelParameter.HotelDate`.
    pub at: DateTime,
}

/// The reads and writes of [`txn_fo_post_types::FO_POST_BATCH`] inside the transaction of
/// [`super::SiteCommandStore::run_once`]. The Front Office database name is the only
/// interpolated text (checked, bracketed); every value is a parameter.
///
/// [`txn_fo_post_types::FO_POST_BATCH`]: crate::contracts::wire::txn_fo_post_types::FO_POST_BATCH
pub trait FoPostBatchUnit {
    /// The log row of `post_key`, update-locked until commit.
    fn lock_post_log(&mut self, post_key: &str, ctx: &Ctx) -> Result<Option<FoPostLogged>>;

    /// Writes one log row.
    fn save_post_log(&mut self, row: &FoPostLogRow<'_>, ctx: &Ctx) -> Result<()>;

    /// The RVC's interface.
    fn interface(&mut self, rvc: i32, ctx: &Ctx) -> Result<FoInterface>;

    /// `NoOfDec` of the Front Office base currency (2 when none is marked).
    fn base_decimals(&mut self, database: &str, ctx: &Ctx) -> Result<u32>;

    /// The guard facts of the folio, update-locked until commit.
    fn folio_facts(&mut self, database: &str, folio_num: i64, ctx: &Ctx) -> Result<FoFolioFacts>;

    /// True when `FolioBalanceCode` holds the code.
    fn balance_code_exists(&mut self, database: &str, code: &str, ctx: &Ctx) -> Result<bool>;

    /// `HotelParameter.HotelDate` (`None` when unset).
    fn hotel_date(&mut self, database: &str, ctx: &Ctx) -> Result<Option<DateTime>>;

    /// Posts one line through the vendor procedure.
    fn post_line(&mut self, database: &str, call: &FoPostCall<'_>, ctx: &Ctx) -> Result<()>;
}

/// Lines in the batch as the `INT` the log keeps.
pub fn line_count(p: &TxnFoPostBatchPayload) -> i32 {
    i32::try_from(p.lines.len()).unwrap_or(i32::MAX)
}

/// `ROUND(@offset + SUM(ROUND(Amount, @dec)), 2) = 0` (SQL Server rounds half away from zero).
pub fn is_balanced(p: &TxnFoPostBatchPayload, decimals: u32) -> bool {
    let dec = decimals.min(MAX_DECIMALS);
    let lines = p
        .lines
        .iter()
        .fold(Decimal::ZERO, |a, l| a + l.amount.round(dec));
    (p.offset + lines).round(2).is_zero()
}

/// The first `MM_PosFolioPostGuard` guard the batch trips, `None` when it may post.
pub fn guard(facts: &FoFolioFacts, total: Decimal) -> Option<&'static str> {
    if !matches!(facts.status, Some(2 | 6)) {
        return Some(txn_fo_post_reasons::HELD_FOLIO_CLOSED);
    }
    if facts.no_post {
        return Some(txn_fo_post_reasons::HELD_NO_POST);
    }
    if facts.credit_limit.is_positive()
        && total.is_positive()
        && facts.balance + total > facts.credit_limit
    {
        return Some(txn_fo_post_reasons::HELD_CREDIT_LIMIT);
    }
    None
}

/// True for the vendor's own refusals of a posting (a `RAISERROR`/`THROW` of the procedure, or a
/// constraint or conversion error on its row): the batch is `fo_post_failed`. Missing grants,
/// connection errors and transient SQL errors (deadlock victim 1205, lock timeout 1222, timeout -2)
/// are not, they stay errors (`sql_grants_missing`, a retry): the transaction rolled back, so a
/// retry posts the batch once.
pub fn is_post_failure(e: &CommandError) -> bool {
    !e.is_permission_denied() && e.sql_number().is_some_and(|n| !TRANSIENT_SQL.contains(&n))
}

/// SQL Server errors a retry can clear: deadlock victim, lock request timeout, query timeout.
const TRANSIENT_SQL: [i32; 3] = [1205, 1222, -2];
