//! The money card verbs (RT-1558 S033b, ADR 0208): POS WIN `frmMoneyCardAdd` parity in local
//! mode. `moneycard.issue` opens a `MoneyCardAccount` (vendor `CheckIn`), `moneycard.topup`
//! books one `MoneyCardTrn` row of type 101 / 102 (vendor `Add_Trn`, the `ManualAdd` shape:
//! no check), each exactly once per command id in one SQL transaction with its
//! `Pda_SyncCommandLog` row. `moneycard.balance` is a read (no transaction, no log row): the
//! card, its balance and its latest ledger rows, never the credit-card columns. A store with
//! money cards off, on a remote server (`MCardURL`) or without the tables refuses with a
//! [`money_card_reasons`] reason. The log carries the command id only, never a card number,
//! a holder name or an amount. The SQL is in `sql_money_card`.

use std::sync::Arc;

use super::error::Result;
use super::executor::{SiteCommandExecutor, reasons};
use super::master::encode_tcvn3;
use super::sql_store::SqlSiteCommandStore;
use crate::contracts::WireJson;
use crate::contracts::mapping::tcvn3;
use crate::contracts::wire::{
    MoneyCardBalancePayload, MoneyCardBalanceResult, MoneyCardIssuePayload, MoneyCardStoreAccount,
    MoneyCardTopUpPayload, MoneyCardTopUpResult, SyncCommand, SyncCommandResult,
    money_card_reasons,
};
use crate::reporting::Value;
use crate::util::ctx::Ctx;

/// What a money card write did: done with its result, or refused with a reason (nothing
/// written).
#[derive(Debug, Clone, PartialEq)]
pub enum MoneyCardOutcome<T> {
    /// The write happened.
    Done(T),
    /// The store refused it; nothing was written.
    Refused(String),
}

/// The money card writes in the command's transaction.
pub trait MoneyCardUnit {
    /// Opens the card's account (vendor `CheckIn`).
    fn issue(
        &mut self,
        p: &MoneyCardIssuePayload,
        ctx: &Ctx,
    ) -> Result<MoneyCardOutcome<MoneyCardStoreAccount>>;

    /// Books one top-up row on the card's active account (vendor `Add_Trn`).
    fn top_up(
        &mut self,
        p: &MoneyCardTopUpPayload,
        ctx: &Ctx,
    ) -> Result<MoneyCardOutcome<MoneyCardTopUpResult>>;

    /// Books the money card tender of an open check (RT-1959): type 301, a debit; `reverse`
    /// gives it back (a credit, at most what the check paid).
    fn pay(
        &mut self,
        p: &MoneyCardTopUpPayload,
        reverse: bool,
        ctx: &Ctx,
    ) -> Result<MoneyCardOutcome<MoneyCardTopUpResult>>;
}

/// What a [`MoneyCardSource`] read: the card, or the reason that refused the read.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MoneyCardRead {
    /// The reason of a refused read.
    pub refusal: Option<String>,
    /// The card read.
    pub result: Option<MoneyCardBalanceResult>,
}

impl MoneyCardRead {
    /// A refused read.
    pub fn refused(reason: &str) -> MoneyCardRead {
        MoneyCardRead {
            refusal: Some(reason.to_owned()),
            result: None,
        }
    }

    /// A card read.
    pub fn found(result: MoneyCardBalanceResult) -> MoneyCardRead {
        MoneyCardRead {
            refusal: None,
            result: Some(result),
        }
    }
}

/// Read seam of `moneycard.balance`.
pub trait MoneyCardSource: Send + Sync {
    /// The card's active account, its balance and up to `p.limit` ledger rows, newest first.
    fn balance(&self, p: &MoneyCardBalancePayload, ctx: &Ctx) -> Result<MoneyCardRead>;
}

/// The holder name the store keeps, trimmed; `None` when blank.
pub fn holder_name(p: &MoneyCardIssuePayload) -> Option<&str> {
    p.holder_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// The holder name as the TCVN3 bytes the store keeps, `None` when blank; `Err(())` when a
/// character has no TCVN3 form (it would not read back the same).
#[allow(clippy::result_unit_err)]
pub fn holder_name_bytes(p: &MoneyCardIssuePayload) -> std::result::Result<Option<Vec<u8>>, ()> {
    let Some(name) = holder_name(p) else {
        return Ok(None);
    };
    match encode_tcvn3(name) {
        Some(bytes) if tcvn3::decode(&bytes) == name => Ok(Some(bytes)),
        _ => Err(()),
    }
}

impl SiteCommandExecutor {
    /// Runs `moneycard.issue`: Applied with the new [`MoneyCardStoreAccount`], or a rejection.
    pub(super) fn money_card_issue(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "a moneycard.issue", MoneyCardIssuePayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        if holder_name_bytes(&p).is_err() {
            return Ok(self.reject(c, money_card_reasons::TEXT_UNSUPPORTED));
        }
        let r = self.run_guarded(
            c,
            &mut |unit, t| {
                Ok(match unit.money_cards().issue(&p, t)? {
                    MoneyCardOutcome::Done(account) => self.applied(c, Some(account.to_element())),
                    MoneyCardOutcome::Refused(reason) => self.reject(c, &reason),
                })
            },
            ctx,
        )?;
        self.log_write(c, &r);
        Ok(r)
    }

    /// Runs `moneycard.topup`: Applied with a [`MoneyCardTopUpResult`], or a rejection.
    pub(super) fn money_card_top_up(
        &self,
        c: &SyncCommand,
        ctx: &Ctx,
    ) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "a moneycard.topup", MoneyCardTopUpPayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        let r = self.run_guarded(
            c,
            &mut |unit, t| {
                Ok(match unit.money_cards().top_up(&p, t)? {
                    MoneyCardOutcome::Done(booked) => self.applied(c, Some(booked.to_element())),
                    MoneyCardOutcome::Refused(reason) => self.reject(c, &reason),
                })
            },
            ctx,
        )?;
        self.log_write(c, &r);
        Ok(r)
    }

    /// Runs `moneycard.pay` (`reverse` false) or `moneycard.payvoid`: Applied with a [`MoneyCardTopUpResult`] (type 301),
    /// or a rejection. A payment needs a check.
    pub(super) fn money_card_pay(
        &self,
        c: &SyncCommand,
        reverse: bool,
        ctx: &Ctx,
    ) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "a moneycard.pay", MoneyCardTopUpPayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        if p.check_no.is_none() {
            return Ok(self.reject(c, money_card_reasons::CHECK_REQUIRED));
        }
        let r = self.run_guarded(
            c,
            &mut |unit, t| {
                Ok(match unit.money_cards().pay(&p, reverse, t)? {
                    MoneyCardOutcome::Done(booked) => self.applied(c, Some(booked.to_element())),
                    MoneyCardOutcome::Refused(reason) => self.reject(c, &reason),
                })
            },
            ctx,
        )?;
        self.log_write(c, &r);
        Ok(r)
    }

    /// Runs `moneycard.balance`: Applied with a [`MoneyCardBalanceResult`], the
    /// `invalid_payload` rejection, or the source's refusal.
    pub(super) fn money_card_balance(
        &self,
        c: &SyncCommand,
        ctx: &Ctx,
    ) -> Result<SyncCommandResult> {
        let Some(source) = self.money_card_reads.clone() else {
            return Ok(self.reject(c, reasons::UNKNOWN_TYPE));
        };
        let p = match self.payload(c, "a moneycard.balance", MoneyCardBalancePayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        let read = source.balance(&p, ctx)?;
        match (read.refusal, read.result) {
            (Some(refusal), _) => {
                self.log.info(
                    "moneycard.balance {Id}: refused: {Reason}",
                    &[Value::from(c.command_id), Value::from(refusal.as_str())],
                );
                Ok(self.reject(c, &refusal))
            }
            (None, Some(result)) => Ok(self.applied(c, Some(result.to_element()))),
            (None, None) => Err(super::error::CommandError::invalid(
                "The money card read has neither a card nor a reason.",
            )),
        }
    }

    fn log_write(&self, c: &SyncCommand, r: &SyncCommandResult) {
        self.log.info(
            "{Type} {Id}: {Status} {Reason}",
            &[
                Value::from(c.type_.as_str()),
                Value::from(c.command_id),
                Value::from(format!("{:?}", r.status).as_str()),
                Value::from(r.reason.as_deref().unwrap_or("")),
            ],
        );
    }
}

/// Convenience for the host: the store as a money card source.
pub fn source_of(store: &Arc<SqlSiteCommandStore>) -> Arc<dyn MoneyCardSource> {
    store.clone()
}
