//! `txn.fo_post_batch` (RT-1558 S027, ADR 0217): the executor side of [`FoPostBatchUnit`]
//! (`commands/fo_post_batch.rs` holds the seam and the pure rules). Posts one Front Office batch
//! of a closed cloud bill to its folio through the vendor `PostInterfaceTransactionToFolio`, in
//! one transaction with its `dbo.Pda_FoPostLog` row; the order of the checks and the refusal
//! reasons are described there.

use dl_decimal::Decimal;

use super::SiteCommandExecutor;
use super::txn::REFUSED;
use crate::commands::error::{CommandError, Result};
use crate::commands::fo_post_batch::{
    DEFAULT_BALANCE_CODE, FoInterface, FoPostCall, FoPostLogRow, FoPostLogged, guard, is_balanced,
    is_post_failure, line_count,
};
use crate::commands::units::SiteCommandUnit;
use crate::contracts::WireJson;
use crate::contracts::wire::{
    SyncCommand, SyncCommandResult, TxnFoPostBatchPayload, TxnFoPostBatchResult,
    txn_fo_post_outcomes, txn_fo_post_reasons, txn_fo_post_scope,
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

fn post_lines(
    unit: &mut dyn SiteCommandUnit,
    database: &str,
    folio: i64,
    code: &str,
    p: &TxnFoPostBatchPayload,
    t: &Ctx,
) -> Step<()> {
    let fo = unit.fo_post();
    let Some(at) = fo.hotel_date(database, t)? else {
        return Err(Fail::Refused(txn_fo_post_reasons::HOTEL_DATE_MISSING));
    };
    for line in &p.lines {
        let call = FoPostCall {
            folio_num: folio,
            balance_code: code,
            line,
            at,
        };
        match fo.post_line(database, &call, t) {
            Ok(()) => {}
            Err(e) if is_post_failure(&e) => {
                return Err(Fail::Refused(txn_fo_post_reasons::POST_FAILED));
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

/// The balance code the lines go to: the batch's, upper-cased, when `FolioBalanceCode` holds it
/// (never the void / paid codes), else 'A'.
fn balance_code(
    unit: &mut dyn SiteCommandUnit,
    database: &str,
    asked: &str,
    t: &Ctx,
) -> Result<String> {
    let code = asked.trim().to_uppercase();
    if code.is_empty() || code == DEFAULT_BALANCE_CODE || code == "V" || code == "P" {
        return Ok(DEFAULT_BALANCE_CODE.to_owned());
    }
    if unit.fo_post().balance_code_exists(database, &code, t)? {
        Ok(code)
    } else {
        Ok(DEFAULT_BALANCE_CODE.to_owned())
    }
}

fn database(unit: &mut dyn SiteCommandUnit, rvc: i32, t: &Ctx) -> Step<String> {
    match unit.fo_post().interface(rvc, t)? {
        FoInterface::Off => Err(Fail::Refused(txn_fo_post_reasons::INTERFACE_OFF)),
        FoInterface::Unreachable => Err(Fail::Refused(txn_fo_post_reasons::INTERFACE_UNREACHABLE)),
        FoInterface::On(db) => Ok(db),
    }
}

impl SiteCommandExecutor {
    /// `txn.fo_post_batch`.
    pub(super) fn txn_fo_post_batch(
        &self,
        c: &SyncCommand,
        ctx: &Ctx,
    ) -> Result<SyncCommandResult> {
        let Some(p) = TxnFoPostBatchPayload::from_element(&c.payload) else {
            return Ok(self.invalid(c, "payload is not a txn.fo_post_batch object"));
        };
        if let Some(problem) = p.problem() {
            return Ok(self.invalid(c, &problem));
        }
        if !c.aggregate_key.is_empty()
            && c.aggregate_key != txn_fo_post_scope::aggregate_key(p.rvc, p.check_no, p.batch_no)
        {
            return Ok(self.invalid(c, "AggregateKey does not match the batch"));
        }
        let mut refused: Option<&'static str> = None;
        let r = self.store.run_once(
            c.command_id,
            &mut |unit: &mut dyn SiteCommandUnit, t: &Ctx| {
                refused = None;
                match self.post_fo_batch(c, &p, unit, t) {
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
                    "Site command {Id} ({Type}) refused: batch {Key} folio {Folio} {Reason}",
                    &[
                        Value::from(c.command_id),
                        Value::from(c.type_.as_str()),
                        Value::from(p.post_key.as_str()),
                        Value::from(p.folio_num),
                        Value::from(reason),
                    ],
                );
                Ok(self.reject(c, reason))
            }
            None => r,
        }
    }

    fn post_fo_batch(
        &self,
        c: &SyncCommand,
        p: &TxnFoPostBatchPayload,
        unit: &mut dyn SiteCommandUnit,
        t: &Ctx,
    ) -> Step<SyncCommandResult> {
        if let Some(logged) = unit.fo_post().lock_post_log(&p.post_key, t)? {
            return Ok(self.fo_post_answer(c, p, &logged, true));
        }
        let mut folio = p.folio_num;
        let mut code: Option<String> = None;
        if let Some(reversed) = p.reverses.as_deref() {
            match unit.fo_post().lock_post_log(reversed, t)? {
                Some(l) if l.outcome == txn_fo_post_outcomes::POSTED => {
                    if l.lines != line_count(p) || !(l.total + p.total()).is_zero() {
                        return Err(Fail::Refused(txn_fo_post_reasons::REVERSAL_MISMATCH));
                    }
                    folio = l.folio_num;
                    code = Some(l.balance_code);
                }
                landed => {
                    if landed.is_none() {
                        // The reversed batch never landed: its key is logged voided so it can
                        // no longer post.
                        self.save_fo_log(
                            unit,
                            c,
                            reversed,
                            None,
                            p,
                            txn_fo_post_outcomes::VOIDED,
                            t,
                        )?;
                    }
                    let logged = self.save_fo_log(
                        unit,
                        c,
                        &p.post_key,
                        Some(reversed),
                        p,
                        txn_fo_post_outcomes::VOIDED,
                        t,
                    )?;
                    return Ok(self.fo_post_answer(c, p, &logged, false));
                }
            }
        }

        let database = database(unit, p.rvc, t)?;
        let decimals = unit.fo_post().base_decimals(&database, t)?;
        if !is_balanced(p, decimals) {
            return Err(Fail::Refused(txn_fo_post_reasons::UNBALANCED));
        }
        let facts = unit.fo_post().folio_facts(&database, folio, t)?;
        if let Some(reason) = guard(&facts, p.total()) {
            return Err(Fail::Refused(reason));
        }
        let code = match code {
            Some(code) => code,
            None => balance_code(unit, &database, &p.balance_code, t)?,
        };
        post_lines(unit, &database, folio, &code, p, t)?;
        let logged = FoPostLogged {
            outcome: txn_fo_post_outcomes::POSTED.to_owned(),
            folio_num: folio,
            balance_code: code,
            lines: line_count(p),
            total: p.total(),
        };
        unit.fo_post().save_post_log(
            &FoPostLogRow {
                post_key: &p.post_key,
                logged: logged.clone(),
                reverses: p.reverses.as_deref(),
                command_id: c.command_id,
            },
            t,
        )?;
        self.log.info(
            "Site command {Id} (txn.fo_post_batch) batch {Key} posted {Lines} lines ({Total}) to folio {Folio}",
            &[
                Value::from(c.command_id),
                Value::from(p.post_key.as_str()),
                Value::from(p.lines.len()),
                Value::from(p.total().to_string()),
                Value::from(folio),
            ],
        );
        Ok(self.fo_post_answer(c, p, &logged, false))
    }

    /// Logs `key` with no line posted.
    #[allow(clippy::too_many_arguments)]
    fn save_fo_log(
        &self,
        unit: &mut dyn SiteCommandUnit,
        c: &SyncCommand,
        key: &str,
        reverses: Option<&str>,
        p: &TxnFoPostBatchPayload,
        outcome: &str,
        t: &Ctx,
    ) -> Step<FoPostLogged> {
        let logged = FoPostLogged {
            outcome: outcome.to_owned(),
            folio_num: p.folio_num,
            balance_code: p.balance_code.trim().to_uppercase(),
            lines: 0,
            total: Decimal::ZERO,
        };
        unit.fo_post().save_post_log(
            &FoPostLogRow {
                post_key: key,
                logged: logged.clone(),
                reverses,
                command_id: c.command_id,
            },
            t,
        )?;
        self.log.info(
            "Site command {Id} (txn.fo_post_batch) batch {Key} logged {Outcome}, nothing posted",
            &[
                Value::from(c.command_id),
                Value::from(key),
                Value::from(outcome),
            ],
        );
        Ok(logged)
    }

    fn fo_post_answer(
        &self,
        c: &SyncCommand,
        p: &TxnFoPostBatchPayload,
        logged: &FoPostLogged,
        replayed: bool,
    ) -> SyncCommandResult {
        let result = TxnFoPostBatchResult {
            post_key: p.post_key.clone(),
            outcome: logged.outcome.clone(),
            replayed,
            folio_num: logged.folio_num,
            balance_code: logged.balance_code.clone(),
            lines: logged.lines,
            total: logged.total,
        };
        self.applied(c, Some(result.to_element()))
    }
}
