//! The executor side of the A/R corrections (RT-1772, ADR 0239): `txn.ar_unapply` and
//! `txn.ar_folio_transfer` (`commands/ar_correction.rs` holds the seam and the order of the
//! checks).

use dl_decimal::Decimal;

use super::SiteCommandExecutor;
use super::txn::REFUSED;
use crate::commands::ar_correction::{
    ArCorrectionLogRow, ArCorrectionLogged, KIND_TRANSFER, KIND_UNAPPLY,
};
use crate::commands::error::{CommandError, Result};
use crate::commands::fo_post_batch::is_post_failure;
use crate::commands::units::SiteCommandUnit;
use crate::contracts::WireJson;
use crate::contracts::wire::{
    SyncCommand, SyncCommandResult, TxnArFolioTransferPayload, TxnArFolioTransferResult,
    TxnArUnapplyPayload, TxnArUnapplyResult, txn_ar_correction_outcomes as outcomes,
    txn_ar_correction_reasons as reasons, txn_ar_correction_scope,
};
use crate::reporting::Value;
use crate::util::ctx::Ctx;

/// A store-state refusal or a real error.
enum Fail {
    Refused(&'static str),
    Error(CommandError),
}

impl From<CommandError> for Fail {
    fn from(e: CommandError) -> Self {
        Fail::Error(e)
    }
}

type Step<T> = std::result::Result<T, Fail>;

/// A vendor error of a write is the refusal `ar_correction_failed`; anything else stays an error.
fn vendor<T>(r: Result<T>) -> Step<T> {
    r.map_err(|e| {
        if is_post_failure(&e) {
            Fail::Refused(reasons::FAILED)
        } else {
            Fail::Error(e)
        }
    })
}

/// The usable AR database, every account an A/R account, the AR tables of the known shape.
fn checked_database(
    unit: &mut dyn SiteCommandUnit,
    rvc: i32,
    accounts: &[i64],
    t: &Ctx,
) -> Step<String> {
    if unit.ar_post().ar_not_posted(rvc, t)? {
        return Err(Fail::Refused(reasons::AR_OFF));
    }
    let Some(database) = unit.ar_post().ar_database(rvc, t)? else {
        return Err(Fail::Refused(reasons::DATABASE_INVALID));
    };
    for account in accounts {
        if !unit.ar_post().ar_account_exists(&database, *account, t)? {
            return Err(Fail::Refused(reasons::ACCOUNT_MISSING));
        }
    }
    if !unit
        .ar_correction()
        .correction_schema_confirmed(&database, t)?
    {
        return Err(Fail::Refused(reasons::SCHEMA_UNCONFIRMED));
    }
    Ok(database)
}

/// Moves the whole invoice `from` → `to` after the checks, then refreshes both balances.
#[allow(clippy::too_many_arguments)]
fn move_whole_invoice(
    unit: &mut dyn SiteCommandUnit,
    database: &str,
    invoice: i64,
    from: i64,
    to: i64,
    amount: Decimal,
    t: &Ctx,
) -> Step<i64> {
    let h = unit
        .ar_correction()
        .lock_invoice(database, invoice, from, t)?;
    if h.on_account == 0 || h.on_account != h.rows {
        return Err(Fail::Refused(reasons::INVOICE_MISSING));
    }
    if h.amount != amount {
        return Err(Fail::Refused(reasons::AMOUNT_MISMATCH));
    }
    if h.applied > 0 {
        return Err(Fail::Refused(reasons::INVOICE_APPLIED));
    }
    let moved = vendor(
        unit.ar_correction()
            .move_invoice(database, invoice, from, to, t),
    )?;
    if moved != h.rows {
        return Err(Fail::Refused(reasons::FAILED));
    }
    vendor(unit.ar_post().recalculate_ar_balance(database, from, t))?;
    vendor(unit.ar_post().recalculate_ar_balance(database, to, t))?;
    Ok(moved)
}

impl SiteCommandExecutor {
    /// Runs `body` once in the command transaction; a refusal rolls back and is the answer.
    fn run_correction(
        &self,
        c: &SyncCommand,
        key: &str,
        ctx: &Ctx,
        body: &mut dyn FnMut(&mut dyn SiteCommandUnit, &Ctx) -> Step<SyncCommandResult>,
    ) -> Result<SyncCommandResult> {
        let mut refused: Option<&'static str> = None;
        let r = self.store.run_once(
            c.command_id,
            &mut |unit: &mut dyn SiteCommandUnit, t: &Ctx| {
                refused = None;
                match body(unit, t) {
                    Ok(result) => Ok(result),
                    Err(Fail::Refused(reason)) => {
                        refused = Some(reason);
                        Err(CommandError::invalid(REFUSED))
                    }
                    Err(Fail::Error(e)) => Err(e),
                }
            },
            ctx,
        );
        match refused {
            Some(reason) => {
                self.log.warn(
                    "Site command {Id} ({Type}) refused: correction {Key} {Reason}",
                    &[
                        Value::from(c.command_id),
                        Value::from(c.type_.as_str()),
                        Value::from(key),
                        Value::from(reason),
                    ],
                );
                Ok(self.reject(c, reason))
            }
            None => r,
        }
    }

    /// `txn.ar_unapply`.
    pub(super) fn txn_ar_unapply(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let Some(p) = TxnArUnapplyPayload::from_element(&c.payload) else {
            return Ok(self.invalid(c, "payload is not a txn.ar_unapply object"));
        };
        if let Some(problem) = p.problem() {
            return Ok(self.invalid(c, problem));
        }
        if !c.aggregate_key.is_empty()
            && c.aggregate_key != txn_ar_correction_scope::aggregate_key(p.rvc, p.correction_id)
        {
            return Ok(self.invalid(c, "AggregateKey does not match the correction"));
        }
        self.run_correction(c, &p.correction_key, ctx, &mut |unit, t| {
            self.unapply(c, &p, unit, t)
        })
    }

    fn unapply(
        &self,
        c: &SyncCommand,
        p: &TxnArUnapplyPayload,
        unit: &mut dyn SiteCommandUnit,
        t: &Ctx,
    ) -> Step<SyncCommandResult> {
        if let Some(logged) = unit
            .ar_correction()
            .lock_correction_log(&p.correction_key, t)?
        {
            return Ok(self.unapply_answer(c, p, &logged, true));
        }
        let database = checked_database(unit, p.rvc, &[p.account_no], t)?;
        let applied = unit.ar_correction().lock_application(
            &database,
            p.account_no,
            p.invoice_num,
            p.payment_num,
            t,
        )?;
        if applied.rows == 0 {
            return Err(Fail::Refused(reasons::NOT_APPLIED));
        }
        if applied.amount != p.amount {
            return Err(Fail::Refused(reasons::AMOUNT_MISMATCH));
        }
        let removed = vendor(unit.ar_correction().delete_application(
            &database,
            p.account_no,
            p.invoice_num,
            p.payment_num,
            t,
        ))?;
        if removed != applied.rows {
            return Err(Fail::Refused(reasons::FAILED));
        }
        vendor(
            unit.ar_post()
                .recalculate_ar_balance(&database, p.account_no, t),
        )?;
        let logged = ArCorrectionLogged {
            kind: KIND_UNAPPLY.to_owned(),
            outcome: outcomes::UNAPPLIED.to_owned(),
            account_no: p.account_no,
            to_account_no: None,
            invoice_num: p.invoice_num,
            payment_num: Some(p.payment_num),
            amount: p.amount,
            rows: removed,
            database,
        };
        save(
            unit,
            c,
            &p.correction_key,
            &logged,
            None,
            &p.reason,
            &p.actor,
            Some(&p.approver),
            t,
        )?;
        self.log.info(
            "Site command {Id} (txn.ar_unapply) correction {Key} took payment {Payment} off invoice {Invoice} ({Rows} row(s))",
            &[
                Value::from(c.command_id),
                Value::from(p.correction_key.as_str()),
                Value::from(p.payment_num),
                Value::from(p.invoice_num),
                Value::from(removed),
            ],
        );
        Ok(self.unapply_answer(c, p, &logged, false))
    }

    fn unapply_answer(
        &self,
        c: &SyncCommand,
        p: &TxnArUnapplyPayload,
        logged: &ArCorrectionLogged,
        replayed: bool,
    ) -> SyncCommandResult {
        let result = TxnArUnapplyResult {
            correction_key: p.correction_key.clone(),
            outcome: logged.outcome.clone(),
            replayed,
            account_no: logged.account_no,
            invoice_num: logged.invoice_num,
            payment_num: logged.payment_num.unwrap_or(p.payment_num),
            amount: logged.amount,
            rows: logged.rows,
        };
        self.applied(c, Some(result.to_element()))
    }

    /// `txn.ar_folio_transfer` (a delete of one transfer when `reverses` is set).
    pub(super) fn txn_ar_folio_transfer(
        &self,
        c: &SyncCommand,
        ctx: &Ctx,
    ) -> Result<SyncCommandResult> {
        let Some(p) = TxnArFolioTransferPayload::from_element(&c.payload) else {
            return Ok(self.invalid(c, "payload is not a txn.ar_folio_transfer object"));
        };
        if let Some(problem) = p.problem() {
            return Ok(self.invalid(c, problem));
        }
        if !c.aggregate_key.is_empty()
            && c.aggregate_key != txn_ar_correction_scope::aggregate_key(p.rvc, p.correction_id)
        {
            return Ok(self.invalid(c, "AggregateKey does not match the correction"));
        }
        self.run_correction(c, &p.correction_key, ctx, &mut |unit, t| {
            self.transfer(c, &p, unit, t)
        })
    }

    fn transfer(
        &self,
        c: &SyncCommand,
        p: &TxnArFolioTransferPayload,
        unit: &mut dyn SiteCommandUnit,
        t: &Ctx,
    ) -> Step<SyncCommandResult> {
        if let Some(logged) = unit
            .ar_correction()
            .lock_correction_log(&p.correction_key, t)?
        {
            return Ok(self.transfer_answer(c, p, &logged, true));
        }
        if let Some(reversed) = p.reverses.as_deref() {
            return self.delete_transfer(c, p, reversed, unit, t);
        }
        let database = checked_database(unit, p.rvc, &[p.from_account, p.to_account], t)?;
        let moved = move_whole_invoice(
            unit,
            &database,
            p.invoice_num,
            p.from_account,
            p.to_account,
            p.amount,
            t,
        )?;
        let logged = transfer_row(p, outcomes::TRANSFERRED, moved, database);
        save(
            unit,
            c,
            &p.correction_key,
            &logged,
            None,
            &p.reason,
            &p.actor,
            None,
            t,
        )?;
        self.log.info(
            "Site command {Id} (txn.ar_folio_transfer) correction {Key} moved invoice {Invoice} from {From} to {To}",
            &[
                Value::from(c.command_id),
                Value::from(p.correction_key.as_str()),
                Value::from(p.invoice_num),
                Value::from(p.from_account),
                Value::from(p.to_account),
            ],
        );
        Ok(self.transfer_answer(c, p, &logged, false))
    }

    /// The delete of `reversed`: moves its invoice back, or tombstones it when it never landed.
    fn delete_transfer(
        &self,
        c: &SyncCommand,
        p: &TxnArFolioTransferPayload,
        reversed: &str,
        unit: &mut dyn SiteCommandUnit,
        t: &Ctx,
    ) -> Step<SyncCommandResult> {
        let landed = match unit.ar_correction().lock_correction_log(reversed, t)? {
            Some(l) if l.kind != KIND_TRANSFER => {
                return Err(Fail::Refused(reasons::REVERSAL_MISMATCH));
            }
            Some(l) if l.outcome == outcomes::TRANSFERRED => l,
            other => {
                if other.is_none() {
                    // The transfer never landed: its key is logged voided so it can no longer move.
                    let tomb = transfer_row(p, outcomes::VOIDED, 0, String::new());
                    save(unit, c, reversed, &tomb, None, &p.reason, &p.actor, None, t)?;
                }
                let logged = transfer_row(p, outcomes::VOIDED, 0, String::new());
                save(
                    unit,
                    c,
                    &p.correction_key,
                    &logged,
                    Some(reversed),
                    &p.reason,
                    &p.actor,
                    None,
                    t,
                )?;
                return Ok(self.transfer_answer(c, p, &logged, false));
            }
        };
        if landed.account_no != p.from_account
            || landed.to_account_no != Some(p.to_account)
            || landed.invoice_num != p.invoice_num
            || landed.amount != p.amount
        {
            return Err(Fail::Refused(reasons::REVERSAL_MISMATCH));
        }
        let database = landed.database;
        if !unit
            .ar_post()
            .ar_account_exists(&database, p.from_account, t)?
        {
            return Err(Fail::Refused(reasons::ACCOUNT_MISSING));
        }
        if !unit
            .ar_correction()
            .correction_schema_confirmed(&database, t)?
        {
            return Err(Fail::Refused(reasons::SCHEMA_UNCONFIRMED));
        }
        let moved = move_whole_invoice(
            unit,
            &database,
            p.invoice_num,
            p.to_account,
            p.from_account,
            p.amount,
            t,
        )?;
        let logged = transfer_row(p, outcomes::DELETED, moved, database);
        save(
            unit,
            c,
            &p.correction_key,
            &logged,
            Some(reversed),
            &p.reason,
            &p.actor,
            None,
            t,
        )?;
        self.log.info(
            "Site command {Id} (txn.ar_folio_transfer) correction {Key} moved invoice {Invoice} back for {Reversed}",
            &[
                Value::from(c.command_id),
                Value::from(p.correction_key.as_str()),
                Value::from(p.invoice_num),
                Value::from(reversed),
            ],
        );
        Ok(self.transfer_answer(c, p, &logged, false))
    }

    fn transfer_answer(
        &self,
        c: &SyncCommand,
        p: &TxnArFolioTransferPayload,
        logged: &ArCorrectionLogged,
        replayed: bool,
    ) -> SyncCommandResult {
        let result = TxnArFolioTransferResult {
            correction_key: p.correction_key.clone(),
            outcome: logged.outcome.clone(),
            replayed,
            from_account: logged.account_no,
            to_account: logged.to_account_no.unwrap_or(p.to_account),
            invoice_num: logged.invoice_num,
            amount: logged.amount,
            rows: logged.rows,
        };
        self.applied(c, Some(result.to_element()))
    }
}

/// A transfer log row of `p`.
fn transfer_row(
    p: &TxnArFolioTransferPayload,
    outcome: &str,
    rows: i64,
    database: String,
) -> ArCorrectionLogged {
    ArCorrectionLogged {
        kind: KIND_TRANSFER.to_owned(),
        outcome: outcome.to_owned(),
        account_no: p.from_account,
        to_account_no: Some(p.to_account),
        invoice_num: p.invoice_num,
        payment_num: None,
        amount: p.amount,
        rows,
        database,
    }
}

#[allow(clippy::too_many_arguments)]
fn save(
    unit: &mut dyn SiteCommandUnit,
    c: &SyncCommand,
    key: &str,
    logged: &ArCorrectionLogged,
    reverses: Option<&str>,
    reason: &str,
    actor: &str,
    approver: Option<&str>,
    t: &Ctx,
) -> Step<()> {
    unit.ar_correction().save_correction_log(
        &ArCorrectionLogRow {
            key,
            logged: logged.clone(),
            reverses,
            reason,
            actor,
            approver,
            command_id: c.command_id,
        },
        t,
    )?;
    Ok(())
}
