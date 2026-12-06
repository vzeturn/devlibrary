//! The money card verbs over the fake book (ADR 0208): the issue refuses an open card and
//! names the account like the vendor (`GCARD` + 13 digits of its `AccountNo`), the top-up books
//! type 101 then 102 on the card's open account. `mode_refusal` stands for the store's
//! `GlobPara` gates (tables missing, mode off, remote mode).

use dl_agent_pda_sync::commands::{MoneyCardOutcome, MoneyCardUnit, Result};
use dl_agent_pda_sync::contracts::wire::{
    MoneyCardIssuePayload, MoneyCardStoreAccount, MoneyCardTopUpPayload, MoneyCardTopUpResult,
    money_card_reasons as mc,
};
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_decimal::Decimal;

use super::Unit;

/// One `MoneyCardAccount` row.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeCardAccount {
    pub account_no: i64,
    pub card_no: String,
    pub account_id: String,
    pub status: i32,
    pub holder_name: Option<String>,
    pub created_by: String,
}

/// One `MoneyCardTrn` row.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeCardTrn {
    pub trn_seq: i64,
    pub account_id: String,
    pub trn_type: i32,
    pub rvc: i32,
    pub check_no: i64,
    pub amount: Decimal,
    pub cashier: String,
}

/// The store's money card tables.
#[derive(Debug, Clone, Default)]
pub struct MoneyCardBook {
    pub accounts: Vec<FakeCardAccount>,
    pub trns: Vec<FakeCardTrn>,
    /// The gate refusal every money card write answers (`None`: local mode on).
    pub mode_refusal: Option<String>,
    /// The open checks `(rvc, check_no)` of `tmpInvoice`.
    pub open_checks: Vec<(i32, i64)>,
}

impl MoneyCardBook {
    /// The vendor's account id of `account_no`.
    pub fn account_id(account_no: i64) -> String {
        format!(
            "GCARD{:013}",
            (account_no + 17) * 100_000 + account_no * 13 + 132_678_904_567
        )
    }

    fn open_account(&self, card_no: &str) -> Option<&FakeCardAccount> {
        self.accounts
            .iter()
            .filter(|a| a.card_no == card_no && a.status < 9)
            .max_by_key(|a| a.account_no)
    }

    /// `SUM(TrnAmount)` of the account.
    pub fn balance(&self, account_id: &str) -> Decimal {
        self.trns
            .iter()
            .filter(|t| t.account_id == account_id)
            .fold(Decimal::ZERO, |s, t| s + t.amount)
    }
}

impl MoneyCardUnit for Unit<'_> {
    fn issue(
        &mut self,
        p: &MoneyCardIssuePayload,
        _ctx: &Ctx,
    ) -> Result<MoneyCardOutcome<MoneyCardStoreAccount>> {
        let book = &mut self.s.money_cards;
        if let Some(r) = &book.mode_refusal {
            return Ok(MoneyCardOutcome::Refused(r.clone()));
        }
        let card_no = p.card_no.trim().to_owned();
        if book.open_account(&card_no).is_some() {
            return Ok(MoneyCardOutcome::Refused(mc::EXISTS.to_owned()));
        }
        let account_no = book
            .accounts
            .iter()
            .map(|a| a.account_no)
            .max()
            .unwrap_or(0)
            + 1;
        let account_id = MoneyCardBook::account_id(account_no);
        let holder_name = p
            .holder_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        book.accounts.push(FakeCardAccount {
            account_no,
            card_no: card_no.clone(),
            account_id: account_id.clone(),
            status: 0,
            holder_name: holder_name.clone(),
            created_by: p.clerk.trim().to_owned(),
        });
        Ok(MoneyCardOutcome::Done(MoneyCardStoreAccount {
            card_no,
            balance: book.balance(&account_id),
            account_id,
            status: 0,
            holder_name,
            created_at: Some("2026-11-29T09:00:00".to_owned()),
            created_by: Some(p.clerk.trim().to_owned()),
        }))
    }

    fn top_up(
        &mut self,
        p: &MoneyCardTopUpPayload,
        _ctx: &Ctx,
    ) -> Result<MoneyCardOutcome<MoneyCardTopUpResult>> {
        let book = &mut self.s.money_cards;
        if let Some(r) = &book.mode_refusal {
            return Ok(MoneyCardOutcome::Refused(r.clone()));
        }
        let card_no = p.card_no.trim().to_owned();
        let Some(account) = book.open_account(&card_no).cloned() else {
            return Ok(MoneyCardOutcome::Refused(mc::NOT_FOUND.to_owned()));
        };
        if account.status != 0 || account.account_id.is_empty() {
            return Ok(MoneyCardOutcome::Refused(mc::NOT_ACTIVE.to_owned()));
        }
        if let Some(check) = p.check_no {
            if !book.open_checks.contains(&(p.rvc_no, check)) {
                return Ok(MoneyCardOutcome::Refused(mc::CHECK_NOT_OPEN.to_owned()));
            }
        }
        let trn_type = if book.trns.iter().any(|t| t.account_id == account.account_id) {
            102
        } else {
            101
        };
        let trn_seq = book.trns.iter().map(|t| t.trn_seq).max().unwrap_or(0) + 1;
        book.trns.push(FakeCardTrn {
            trn_seq,
            account_id: account.account_id.clone(),
            trn_type,
            rvc: p.rvc_no,
            check_no: p.check_no.unwrap_or(0),
            amount: p.amount,
            cashier: p.clerk.trim().to_owned(),
        });
        Ok(MoneyCardOutcome::Done(MoneyCardTopUpResult {
            rvc_no: p.rvc_no,
            card_no,
            balance: book.balance(&account.account_id),
            account_id: account.account_id,
            trn_seq,
            trn_type,
            amount: p.amount,
            trn_time: "2026-11-29T09:05:00".to_owned(),
        }))
    }

    fn pay(
        &mut self,
        p: &MoneyCardTopUpPayload,
        reverse: bool,
        _ctx: &Ctx,
    ) -> Result<MoneyCardOutcome<MoneyCardTopUpResult>> {
        let book = &mut self.s.money_cards;
        if let Some(r) = &book.mode_refusal {
            return Ok(MoneyCardOutcome::Refused(r.clone()));
        }
        let check = p.check_no.unwrap_or(0);
        if check <= 0 {
            return Ok(MoneyCardOutcome::Refused(mc::CHECK_REQUIRED.to_owned()));
        }
        if !book.open_checks.contains(&(p.rvc_no, check)) {
            return Ok(MoneyCardOutcome::Refused(mc::CHECK_NOT_OPEN.to_owned()));
        }
        let card_no = p.card_no.trim().to_owned();
        let Some(account) = book.open_account(&card_no).cloned() else {
            return Ok(MoneyCardOutcome::Refused(mc::NOT_FOUND.to_owned()));
        };
        if account.status != 0 || account.account_id.is_empty() {
            return Ok(MoneyCardOutcome::Refused(mc::NOT_ACTIVE.to_owned()));
        }
        let paid = book
            .trns
            .iter()
            .filter(|t| {
                t.account_id == account.account_id
                    && t.trn_type == 301
                    && t.rvc == p.rvc_no
                    && t.check_no == check
            })
            .fold(Decimal::ZERO, |s, t| s - t.amount);
        if !reverse && book.balance(&account.account_id) < p.amount {
            return Ok(MoneyCardOutcome::Refused(mc::INSUFFICIENT.to_owned()));
        }
        if reverse && paid < p.amount {
            return Ok(MoneyCardOutcome::Refused(mc::NOTHING_TO_REVERSE.to_owned()));
        }
        let trn_seq = book.trns.iter().map(|t| t.trn_seq).max().unwrap_or(0) + 1;
        book.trns.push(FakeCardTrn {
            trn_seq,
            account_id: account.account_id.clone(),
            trn_type: 301,
            rvc: p.rvc_no,
            check_no: check,
            amount: if reverse { p.amount } else { -p.amount },
            cashier: p.clerk.trim().to_owned(),
        });
        Ok(MoneyCardOutcome::Done(MoneyCardTopUpResult {
            rvc_no: p.rvc_no,
            card_no,
            balance: book.balance(&account.account_id),
            account_id: account.account_id,
            trn_seq,
            trn_type: 301,
            amount: p.amount,
            trn_time: "2026-11-29T09:06:00".to_owned(),
        }))
    }
}
