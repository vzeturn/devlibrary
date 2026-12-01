//! `txn.ar_post_invoice` (RT-1558 S031): the executor side of [`ArPostUnit`]
//! (`commands/ar_post_invoice.rs` holds the seam). Writes the A/R (city ledger) invoice of one
//! closed cloud bill tender into the store's AR database, the way POS WIN's
//! `mdlMain.PostARAPInvoice` does, in one transaction with its `dbo.Pda_ArPostLog` row; the
//! order of the checks, the reversal and the refusal reasons are described on the seam.

use super::SiteCommandExecutor;
use super::txn::REFUSED;
use crate::commands::ar_post_invoice::{ArInvoiceCall, ArPostLogRow, ArPostLogged, clerk};
use crate::commands::error::{CommandError, Result};
use crate::commands::fo_post_batch::is_post_failure;
use crate::commands::units::SiteCommandUnit;
use crate::contracts::WireJson;
use crate::contracts::wire::{
    SyncCommand, SyncCommandResult, TxnArPostInvoicePayload, TxnArPostInvoiceResult,
    txn_ar_post_outcomes as outcomes, txn_ar_post_reasons as reasons, txn_ar_post_scope,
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

/// A vendor error of the write is the refusal `ar_post_failed`; anything else stays an error.
fn vendor<T>(r: Result<T>) -> Step<T> {
    r.map_err(|e| {
        if is_post_failure(&e) {
            Fail::Refused(reasons::POST_FAILED)
        } else {
            Fail::Error(e)
        }
    })
}

impl SiteCommandExecutor {
    /// `txn.ar_post_invoice`.
    pub(super) fn txn_ar_post_invoice(
        &self,
        c: &SyncCommand,
        ctx: &Ctx,
    ) -> Result<SyncCommandResult> {
        let Some(p) = TxnArPostInvoicePayload::from_element(&c.payload) else {
            return Ok(self.invalid(c, "payload is not a txn.ar_post_invoice object"));
        };
        if let Some(problem) = p.problem() {
            return Ok(self.invalid(c, problem));
        }
        if !c.aggregate_key.is_empty()
            && c.aggregate_key != txn_ar_post_scope::aggregate_key(p.rvc, p.check_no, p.posting_id)
        {
            return Ok(self.invalid(c, "AggregateKey does not match the posting"));
        }
        let mut refused: Option<&'static str> = None;
        let r = self.store.run_once(
            c.command_id,
            &mut |unit: &mut dyn SiteCommandUnit, t: &Ctx| {
                refused = None;
                match self.post_ar_invoice(c, &p, unit, t) {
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
                    "Site command {Id} ({Type}) refused: posting {Key} account {Account} {Reason}",
                    &[
                        Value::from(c.command_id),
                        Value::from(c.type_.as_str()),
                        Value::from(p.post_key.as_str()),
                        Value::from(p.account_no),
                        Value::from(reason),
                    ],
                );
                Ok(self.reject(c, reason))
            }
            None => r,
        }
    }

    fn post_ar_invoice(
        &self,
        c: &SyncCommand,
        p: &TxnArPostInvoicePayload,
        unit: &mut dyn SiteCommandUnit,
        t: &Ctx,
    ) -> Step<SyncCommandResult> {
        if let Some(logged) = unit.ar_post().lock_ar_log(&p.post_key, t)? {
            return Ok(self.ar_answer(c, p, &logged, true));
        }
        if let Some(reversed) = p.reverses.as_deref() {
            return self.delete_ar_invoice(c, p, reversed, unit, t);
        }
        if unit.ar_post().ar_not_posted(p.rvc, t)? {
            let logged = self.save_ar_log(unit, c, p, &p.post_key, None, outcomes::SKIPPED, t)?;
            return Ok(self.ar_answer(c, p, &logged, false));
        }
        let Some(database) = unit.ar_post().ar_database(p.rvc, t)? else {
            return Err(Fail::Refused(reasons::DATABASE_INVALID));
        };
        if !unit
            .ar_post()
            .ar_account_exists(&database, p.account_no, t)?
        {
            return Err(Fail::Refused(reasons::ACCOUNT_MISSING));
        }
        if !unit.ar_post().ar_schema_confirmed(&database, t)? {
            return Err(Fail::Refused(reasons::SCHEMA_UNCONFIRMED));
        }
        let clerk = clerk(&p.actor);
        let call = ArInvoiceCall {
            account_no: p.account_no,
            amount: p.amount,
            check_no: p.check_no,
            clerk: &clerk,
        };
        let invoice = vendor(unit.ar_post().write_ar_invoice(&database, &call, t))?;
        vendor(
            unit.ar_post()
                .recalculate_ar_balance(&database, p.account_no, t),
        )?;
        let logged = ArPostLogged {
            outcome: outcomes::POSTED.to_owned(),
            account_no: p.account_no,
            amount: p.amount,
            invoice_payment_num: Some(invoice),
            database,
        };
        self.write_ar_log(unit, c, p, &p.post_key, None, &logged, t)?;
        self.log.info(
            "Site command {Id} (txn.ar_post_invoice) posting {Key} wrote invoice {Invoice} ({Amount}) on account {Account}",
            &[
                Value::from(c.command_id),
                Value::from(p.post_key.as_str()),
                Value::from(invoice),
                Value::from(p.amount.to_string()),
                Value::from(p.account_no),
            ],
        );
        Ok(self.ar_answer(c, p, &logged, false))
    }

    /// The reversal of `reversed`: deletes the invoice it wrote, or tombstones it.
    fn delete_ar_invoice(
        &self,
        c: &SyncCommand,
        p: &TxnArPostInvoicePayload,
        reversed: &str,
        unit: &mut dyn SiteCommandUnit,
        t: &Ctx,
    ) -> Step<SyncCommandResult> {
        let original = unit.ar_post().lock_ar_log(reversed, t)?;
        let landed = match original {
            Some(l) if l.outcome == outcomes::POSTED => l,
            other => {
                if other.is_none() {
                    // The reversed posting never landed: its key is logged voided so it can no
                    // longer write.
                    self.save_ar_log(unit, c, p, reversed, None, outcomes::VOIDED, t)?;
                }
                let logged =
                    self.save_ar_log(unit, c, p, &p.post_key, Some(reversed), outcomes::VOIDED, t)?;
                return Ok(self.ar_answer(c, p, &logged, false));
            }
        };
        let Some(invoice) = landed.invoice_payment_num else {
            return Err(Fail::Refused(reasons::REVERSAL_MISMATCH));
        };
        if landed.account_no != p.account_no || landed.amount != p.amount {
            return Err(Fail::Refused(reasons::REVERSAL_MISMATCH));
        }
        vendor(
            unit.ar_post()
                .delete_ar_invoice(&landed.database, invoice, p.account_no, t),
        )?;
        vendor(
            unit.ar_post()
                .recalculate_ar_balance(&landed.database, p.account_no, t),
        )?;
        let logged = ArPostLogged {
            outcome: outcomes::DELETED.to_owned(),
            invoice_payment_num: Some(invoice),
            ..landed
        };
        self.write_ar_log(unit, c, p, &p.post_key, Some(reversed), &logged, t)?;
        self.log.info(
            "Site command {Id} (txn.ar_post_invoice) posting {Key} deleted invoice {Invoice} of {Reversed}",
            &[
                Value::from(c.command_id),
                Value::from(p.post_key.as_str()),
                Value::from(invoice),
                Value::from(reversed),
            ],
        );
        Ok(self.ar_answer(c, p, &logged, false))
    }

    /// Logs `key` with nothing written.
    #[allow(clippy::too_many_arguments)]
    fn save_ar_log(
        &self,
        unit: &mut dyn SiteCommandUnit,
        c: &SyncCommand,
        p: &TxnArPostInvoicePayload,
        key: &str,
        reverses: Option<&str>,
        outcome: &str,
        t: &Ctx,
    ) -> Step<ArPostLogged> {
        let logged = ArPostLogged {
            outcome: outcome.to_owned(),
            account_no: p.account_no,
            amount: p.amount,
            invoice_payment_num: None,
            database: String::new(),
        };
        self.write_ar_log(unit, c, p, key, reverses, &logged, t)?;
        self.log.info(
            "Site command {Id} (txn.ar_post_invoice) posting {Key} logged {Outcome}, nothing written",
            &[
                Value::from(c.command_id),
                Value::from(key),
                Value::from(outcome),
            ],
        );
        Ok(logged)
    }

    #[allow(clippy::too_many_arguments)]
    fn write_ar_log(
        &self,
        unit: &mut dyn SiteCommandUnit,
        c: &SyncCommand,
        p: &TxnArPostInvoicePayload,
        key: &str,
        reverses: Option<&str>,
        logged: &ArPostLogged,
        t: &Ctx,
    ) -> Step<()> {
        unit.ar_post().save_ar_log(
            &ArPostLogRow {
                post_key: key,
                logged: logged.clone(),
                reverses,
                reference: &p.reference,
                command_id: c.command_id,
            },
            t,
        )?;
        Ok(())
    }

    fn ar_answer(
        &self,
        c: &SyncCommand,
        p: &TxnArPostInvoicePayload,
        logged: &ArPostLogged,
        replayed: bool,
    ) -> SyncCommandResult {
        let result = TxnArPostInvoiceResult {
            post_key: p.post_key.clone(),
            outcome: logged.outcome.clone(),
            replayed,
            account_no: logged.account_no,
            amount: logged.amount,
            invoice_payment_num: logged.invoice_payment_num,
        };
        self.applied(c, Some(result.to_element()))
    }
}
