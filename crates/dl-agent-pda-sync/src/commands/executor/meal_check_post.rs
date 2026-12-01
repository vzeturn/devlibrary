//! `pos.meal_check_post` (RT-1737 S117): one used meal written to `dbo.POSMealCheck` of the POS
//! database, or its reversal. Runs once per command id in the command transaction
//! ([`SiteCommandStore::run_once`](crate::commands::SiteCommandStore::run_once)): a post
//! inserts one row for the folio and package, a reversal (`reverses`) deletes exactly the row
//! its post wrote. A Front Office the login cannot reach (`HAS_DBACCESS` <> 1) is a retryable
//! failure, not a rejection, so the cloud retries the post until it lands or goes dead. A late
//! post (the folio checked out before the post ran) still writes the row from the folio id and
//! package, without the in-house filter, and warns so the row can be reconciled. A reversal
//! whose row is already gone answers `nothing_posted` and warns.

use super::SiteCommandExecutor;
use super::txn::REFUSED;
use crate::commands::error::{CommandError, Result};
use crate::commands::meal_check::{MealCheckWrite, MealFoDatabase, posted_seq};
use crate::commands::units::SiteCommandUnit;
use crate::contracts::WireJson;
use crate::contracts::wire::{
    PosMealCheckPostPayload, PosMealCheckPostResult, SyncCommand, SyncCommandResult,
    meal_check_outcomes as outcomes, meal_check_reasons as why,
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

impl SiteCommandExecutor {
    /// Runs `pos.meal_check_post` once: the post or its reversal, or a refusal that writes
    /// nothing.
    pub(in crate::commands) fn pos_meal_check_post(
        &self,
        c: &SyncCommand,
        ctx: &Ctx,
    ) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "a pos.meal_check_post", PosMealCheckPostPayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        if !c.aggregate_key.is_empty()
            && c.aggregate_key != PosMealCheckPostPayload::aggregate_key(p.rvc, p.usage_id)
        {
            return Ok(self.invalid(c, "AggregateKey does not match the usage"));
        }
        // The reversed post shares the aggregate key, so it reached a final state first.
        let reversed_seq = match p.reverses {
            Some(id) => Some(posted_seq(self.store.find_recorded(id, ctx)?.as_ref())),
            None => None,
        };
        let mut refused: Option<&'static str> = None;
        let r = self.store.run_once(
            c.command_id,
            &mut |unit: &mut dyn SiteCommandUnit, t: &Ctx| {
                refused = None;
                match self.write_meal_check(c, &p, reversed_seq, unit, t) {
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
                    "Site command {Id} ({Type}) refused: usage {Usage} {Reason}",
                    &[
                        Value::from(c.command_id),
                        Value::from(c.type_.as_str()),
                        Value::from(p.usage_id),
                        Value::from(reason),
                    ],
                );
                Ok(self.reject(c, reason))
            }
            None => r,
        }
    }

    fn write_meal_check(
        &self,
        c: &SyncCommand,
        p: &PosMealCheckPostPayload,
        reversed_seq: Option<Option<i64>>,
        unit: &mut dyn SiteCommandUnit,
        t: &Ctx,
    ) -> Step<SyncCommandResult> {
        let meal = unit.meal_check();
        if !meal.meal_table_exists(t)? {
            return Err(Fail::Refused(why::TABLE_MISSING));
        }
        let answer = |outcome: &str, seq: Option<i64>| {
            let body = PosMealCheckPostResult {
                outcome: outcome.to_owned(),
                seq,
            };
            self.applied(c, Some(body.to_element()))
        };
        if let Some(seq) = reversed_seq {
            // A reversal of a post that wrote nothing has nothing to delete.
            let Some(seq) = seq else {
                return Ok(answer(outcomes::NOTHING_POSTED, None));
            };
            let deleted = meal.delete_meal_check(seq, p, t)?;
            if deleted == 0 {
                self.log.warn(
                    "Site command {Id} (pos.meal_check_post) usage {Usage}: row {Seq} to reverse is already gone; nothing deleted",
                    &[
                        Value::from(c.command_id),
                        Value::from(p.usage_id),
                        Value::from(seq),
                    ],
                );
                return Ok(answer(outcomes::NOTHING_POSTED, Some(seq)));
            }
            self.log.info(
                "Site command {Id} (pos.meal_check_post) usage {Usage} deleted row {Seq} ({Count})",
                &[
                    Value::from(c.command_id),
                    Value::from(p.usage_id),
                    Value::from(seq),
                    Value::from(deleted as i64),
                ],
            );
            return Ok(answer(outcomes::DELETED, Some(seq)));
        }
        let database = match meal.meal_fo_database(p.rvc, t)? {
            MealFoDatabase::Ready(name) => name,
            MealFoDatabase::Invalid => return Err(Fail::Refused(why::DATABASE_INVALID)),
            MealFoDatabase::Unreachable(name) => {
                // Retryable: the transaction rolls back, nothing is logged, the cloud redelivers.
                self.log.warn(
                    "Site command {Id} (pos.meal_check_post) usage {Usage}: Front Office database {Database} not reachable; retried",
                    &[
                        Value::from(c.command_id),
                        Value::from(p.usage_id),
                        Value::from(name.as_str()),
                    ],
                );
                return Err(Fail::Error(CommandError::invalid(format!(
                    "Front Office database {name} is not reachable (HAS_DBACCESS <> 1); the meal check post is retried"
                ))));
            }
        };
        let Some(MealCheckWrite { seq, late }) = meal.insert_meal_check(&database, p, t)? else {
            return Err(Fail::Refused(why::FOLIO_NOT_ENTITLED));
        };
        if late {
            self.log.warn(
                "Site command {Id} (pos.meal_check_post) usage {Usage}: late post, folio no longer in house; wrote row {Seq} from the folio id (reconcile)",
                &[
                    Value::from(c.command_id),
                    Value::from(p.usage_id),
                    Value::from(seq),
                ],
            );
        }
        self.log.info(
            "Site command {Id} (pos.meal_check_post) usage {Usage} wrote row {Seq} (qty {Qty})",
            &[
                Value::from(c.command_id),
                Value::from(p.usage_id),
                Value::from(seq),
                Value::from(p.qty),
            ],
        );
        Ok(answer(outcomes::POSTED, Some(seq)))
    }
}
