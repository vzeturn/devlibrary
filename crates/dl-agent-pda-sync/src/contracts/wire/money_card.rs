//! Money card contract (`Wire/MoneyCard.cs`, RT-1558 S033b, ADR 0208): issue a stored-value
//! card, top it up and read it in the store POS database the way POS WIN `frmMoneyCardAdd`
//! does in local mode (`dbo.MoneyCardAccount`, `dbo.MoneyCardTrn`). Times are the store's wall
//! clock as `yyyy-MM-ddTHH:mm:ss`; the card's credit-card columns never leave the store.

use dl_decimal::Decimal;

use crate::contracts::json::{self, WireJson};
use crate::contracts::utf16_len;
use crate::util::stj::{Obj, ReadError, Writer};
use dl_uuid::Uuid;

/// The money card command types (`MoneyCardCommandTypes`). Not order verbs: they touch no
/// check, so they are not advertised in the heartbeat and do not nudge capture.
pub mod money_card_types {
    /// Issue a card: a new `MoneyCardAccount` (POS WIN `CheckIn`).
    pub const ISSUE: &str = "moneycard.issue";
    /// Top a card up: one `MoneyCardTrn` row of type 101 / 102 (POS WIN `Add_Trn`).
    pub const TOPUP: &str = "moneycard.topup";
    /// Pay a check with the card (RT-1959): one `MoneyCardTrn` row of type 301, a debit, on the check.
    pub const PAY: &str = "moneycard.pay";
    /// Give a payment back (RT-1959): the positive 301 row, up to what the check paid.
    pub const PAYVOID: &str = "moneycard.payvoid";
    /// Read-only: the card, its balance and its latest ledger rows.
    pub const BALANCE: &str = "moneycard.balance";
    /// Every money card type.
    pub const ALL: &[&str] = &[ISSUE, TOPUP, PAY, PAYVOID, BALANCE];
    /// The types that write (one SQL transaction with their `Pda_SyncCommandLog` row).
    pub const WRITES: &[&str] = &[ISSUE, TOPUP, PAY, PAYVOID];
}

/// The rejection reasons of the money card verbs (`MoneyCardReasons`).
pub mod money_card_reasons {
    /// The store POS database has no `MoneyCardAccount` / `MoneyCardTrn` table.
    pub const TABLES_MISSING: &str = "moneycard_tables_missing";
    /// `GlobPara MoneyCardMode` is off at the store.
    pub const MODE_OFF: &str = "moneycard_mode_off";
    /// `GlobPara MCardURL` is set: the store runs money cards on a remote server
    /// (`MoneyCard.ashx`), which the agent does not drive.
    pub const REMOTE_MODE: &str = "moneycard_remote_mode";
    /// The card number does not have the store's `GlobPara MoneyCardLen` length.
    pub const CARD_FORMAT: &str = "moneycard_card_format";
    /// An open account already holds this card number.
    pub const EXISTS: &str = "moneycard_exists";
    /// No open account holds this card number.
    pub const NOT_FOUND: &str = "moneycard_not_found";
    /// The card's account is not active (`AccountStatus` other than 0, or no `AccountID`).
    pub const NOT_ACTIVE: &str = "moneycard_not_active";
    /// The holder name has a character the store's TCVN3 text cannot hold.
    pub const TEXT_UNSUPPORTED: &str = "moneycard_text_unsupported";
    /// The check of a top-up or payment is not an open check of the outlet (RT-1959).
    pub const CHECK_NOT_OPEN: &str = "moneycard_check_not_open";
    /// A payment came without a check.
    pub const CHECK_REQUIRED: &str = "moneycard_check_required";
    /// The card's balance is below the payment.
    pub const INSUFFICIENT: &str = "moneycard_insufficient";
    /// A payment reversal is above what the check paid with this card.
    pub const NOTHING_TO_REVERSE: &str = "moneycard_nothing_to_reverse";
}

/// Most UTF-16 units of a card number (`MaxCardNo`).
pub const MAX_CARD_NO: usize = 30;
/// Most UTF-16 units of a clerk (`MaxClerk`).
pub const MAX_CLERK: usize = 20;
/// Most UTF-16 units of a holder name (`MaxHolderName`).
pub const MAX_HOLDER_NAME: usize = 50;
/// Most ledger rows a read answers (`MaxLimit`).
pub const MAX_LIMIT: i32 = 200;

/// The largest top-up (`MaxAmount`).
pub fn max_amount() -> Decimal {
    Decimal::from(1_000_000_000_000i64)
}

/// The aggregate of a write: one card at a time (`moneycard:{cardNo}`).
fn card_aggregate(card_no: &str) -> String {
    format!("moneycard:{}", card_no.trim())
}

fn card_problem(card_no: &str) -> Option<&'static str> {
    let card = card_no.trim();
    if !(1..=MAX_CARD_NO).contains(&utf16_len(card)) {
        return Some("card_no must be 1..30 characters");
    }
    if !card.bytes().all(|b| b.is_ascii_graphic()) {
        return Some("card_no must be printable ASCII without blanks");
    }
    None
}

fn clerk_problem(clerk: &str) -> Option<&'static str> {
    if !(1..=MAX_CLERK).contains(&utf16_len(clerk.trim())) {
        return Some("clerk must be 1..20 characters");
    }
    None
}

/// Payload of `moneycard.issue` (`MoneyCardIssuePayload`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MoneyCardIssuePayload {
    /// `CardID`: the number on the card, as scanned.
    pub card_no: String,
    /// Holder name, stored as `AccNotes` (POS WIN's note); `None` keeps the vendor's default.
    pub holder_name: Option<String>,
    /// `CreateBy`: the store cashier who issues it.
    pub clerk: String,
}

impl MoneyCardIssuePayload {
    /// One card at a time (`moneycard:{cardNo}`), shared with the top-up.
    pub fn aggregate_key(card_no: &str) -> String {
        card_aggregate(card_no)
    }

    /// The validation problem, `None` when valid (`MoneyCardIssuePayload.Problem`, same text).
    pub fn problem(&self) -> Option<&'static str> {
        if let Some(p) = card_problem(&self.card_no) {
            return Some(p);
        }
        if let Some(name) = &self.holder_name
            && utf16_len(name.trim()) > MAX_HOLDER_NAME
        {
            return Some("holder_name must be at most 50 characters");
        }
        clerk_problem(&self.clerk)
    }
}

impl WireJson for MoneyCardIssuePayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("card_no").string(&self.card_no);
        json::opt_str(w, "holder_name", &self.holder_name);
        w.key("clerk").string(&self.clerk);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(MoneyCardIssuePayload {
            card_no: o.string("card_no")?,
            holder_name: o.opt_string("holder_name")?,
            clerk: o.string("clerk")?,
        })
    }
}

/// Payload of `moneycard.topup` (`MoneyCardTopUpPayload`): `amount` onto the card's active
/// account, booked to RVC `rvc_no` by `clerk`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MoneyCardTopUpPayload {
    /// `MoneyCardTrn.RVC`.
    pub rvc_no: i32,
    /// `CardID`.
    pub card_no: String,
    /// `TrnAmount`, positive.
    pub amount: Decimal,
    /// `MoneyCardTrn.Cashier`.
    pub clerk: String,
    /// `MoneyCardTrn.CheckNo` when the top-up is rung on a check (RT-1959); `None` = 0 (POS WIN's manual add).
    pub check_no: Option<i64>,
}

impl MoneyCardTopUpPayload {
    /// One card at a time (`moneycard:{cardNo}`), shared with the issue.
    pub fn aggregate_key(card_no: &str) -> String {
        card_aggregate(card_no)
    }

    /// The validation problem, `None` when valid (`MoneyCardTopUpPayload.Problem`, same text).
    pub fn problem(&self) -> Option<&'static str> {
        if self.rvc_no <= 0 {
            return Some("rvc_no must be positive");
        }
        if let Some(p) = card_problem(&self.card_no) {
            return Some(p);
        }
        if self.amount <= Decimal::ZERO || self.amount > max_amount() {
            return Some("amount must be above 0 and at most 1000000000000");
        }
        // The store column holds 4 decimals: a finer amount would be rounded (0.00001 books a zero row).
        if self.amount.trunc(4) != self.amount {
            return Some("amount must have at most 4 decimal places");
        }
        if self.check_no.is_some_and(|c| c <= 0) {
            return Some("check_no must be positive");
        }
        clerk_problem(&self.clerk)
    }
}

impl WireJson for MoneyCardTopUpPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("card_no").string(&self.card_no);
        w.key("amount").decimal(&self.amount);
        w.key("clerk").string(&self.clerk);
        json::opt_int(w, "check_no", self.check_no);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(MoneyCardTopUpPayload {
            rvc_no: o.int("rvc_no")?,
            card_no: o.string("card_no")?,
            amount: o.decimal("amount")?,
            clerk: o.string("clerk")?,
            check_no: o.opt_int("check_no")?,
        })
    }
}

/// Payload of `moneycard.balance` (`MoneyCardBalancePayload`): the card and at most `limit`
/// ledger rows newest first, before row `before` when set.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MoneyCardBalancePayload {
    /// `CardID`.
    pub card_no: String,
    /// Most ledger rows answered (1..200).
    pub limit: i32,
    /// Only rows with a `TrnSeq` below this one (paging).
    pub before: Option<i64>,
}

impl MoneyCardBalancePayload {
    /// One aggregate per read: a slow read never holds a write back
    /// (`moneycard-read:{readId:N}`).
    pub fn aggregate_key(read_id: Uuid) -> String {
        format!("moneycard-read:{}", read_id.simple())
    }

    /// The validation problem, `None` when valid (`MoneyCardBalancePayload.Problem`, same text).
    pub fn problem(&self) -> Option<&'static str> {
        if let Some(p) = card_problem(&self.card_no) {
            return Some(p);
        }
        if !(1..=MAX_LIMIT).contains(&self.limit) {
            return Some("limit must be 1..200");
        }
        if self.before.is_some_and(|b| b <= 0) {
            return Some("before must be positive");
        }
        None
    }
}

impl WireJson for MoneyCardBalancePayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("card_no").string(&self.card_no);
        w.key("limit").int(self.limit.into());
        json::opt_int(w, "before", self.before);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(MoneyCardBalancePayload {
            card_no: o.string("card_no")?,
            limit: o.int("limit")?,
            before: o.opt_int("before")?,
        })
    }
}

/// A store money card account (`MoneyCardStoreAccount`), also the result of
/// `moneycard.issue`: the active `MoneyCardAccount` of the card and its balance
/// (`SUM(MoneyCardTrn.TrnAmount)`). Texts are TCVN3-decoded and trimmed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MoneyCardStoreAccount {
    /// `CardID`.
    pub card_no: String,
    /// `AccountID` (`GCARD...`), the key of the ledger rows.
    pub account_id: String,
    /// `AccountStatus` (0 = active).
    pub status: i32,
    /// The balance.
    pub balance: Decimal,
    /// `AccNotes` unless it is the vendor default.
    pub holder_name: Option<String>,
    /// `CreateTime`, store wall clock.
    pub created_at: Option<String>,
    /// `CreateBy`.
    pub created_by: Option<String>,
}

fn write_account(w: &mut Writer, a: &MoneyCardStoreAccount) {
    w.key("card_no").string(&a.card_no);
    w.key("account_id").string(&a.account_id);
    w.key("status").int(a.status.into());
    w.key("balance").decimal(&a.balance);
    json::opt_str(w, "holder_name", &a.holder_name);
    json::opt_str(w, "created_at", &a.created_at);
    json::opt_str(w, "created_by", &a.created_by);
}

fn read_account(o: &Obj<'_>) -> Result<MoneyCardStoreAccount, ReadError> {
    Ok(MoneyCardStoreAccount {
        card_no: o.string("card_no")?,
        account_id: o.string("account_id")?,
        status: o.int("status")?,
        balance: o.decimal("balance")?,
        holder_name: o.opt_string("holder_name")?,
        created_at: o.opt_string("created_at")?,
        created_by: o.opt_string("created_by")?,
    })
}

impl WireJson for MoneyCardStoreAccount {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        write_account(w, self);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        read_account(&o)
    }
}

/// Result of `moneycard.topup` (`MoneyCardTopUpResult`): the booked `MoneyCardTrn` row and
/// the balance after it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MoneyCardTopUpResult {
    /// RVC booked.
    pub rvc_no: i32,
    /// `CardID`.
    pub card_no: String,
    /// `AccountID`.
    pub account_id: String,
    /// `TrnSeq` of the row.
    pub trn_seq: i64,
    /// `TrnType`: 101 (first money on the account) or 102.
    pub trn_type: i32,
    /// `TrnAmount`.
    pub amount: Decimal,
    /// The balance after the row.
    pub balance: Decimal,
    /// `TrnTime`, store wall clock.
    pub trn_time: String,
}

impl WireJson for MoneyCardTopUpResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("card_no").string(&self.card_no);
        w.key("account_id").string(&self.account_id);
        w.key("trn_seq").int(self.trn_seq);
        w.key("trn_type").int(self.trn_type.into());
        w.key("amount").decimal(&self.amount);
        w.key("balance").decimal(&self.balance);
        w.key("trn_time").string(&self.trn_time);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(MoneyCardTopUpResult {
            rvc_no: o.int("rvc_no")?,
            card_no: o.string("card_no")?,
            account_id: o.string("account_id")?,
            trn_seq: o.int("trn_seq")?,
            trn_type: o.int("trn_type")?,
            amount: o.decimal("amount")?,
            balance: o.decimal("balance")?,
            trn_time: o.string("trn_time")?,
        })
    }
}

/// One `MoneyCardTrn` row (`MoneyCardStoreEntry`): never the card's credit-card columns.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MoneyCardStoreEntry {
    /// `TrnSeq`.
    pub trn_seq: i64,
    /// `TrnType` (101/102 top-up, 301 payment, ...).
    pub trn_type: i32,
    /// `TrnAmount`, signed.
    pub amount: Decimal,
    /// The balance after the row.
    pub balance_after: Decimal,
    /// `TrnTime`, store wall clock.
    pub trn_time: String,
    /// `RVC`, when set.
    pub rvc: Option<i32>,
    /// `CheckNo`, when set and not 0.
    pub check_no: Option<i64>,
    /// `Cashier`.
    pub cashier: Option<String>,
}

impl WireJson for MoneyCardStoreEntry {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("trn_seq").int(self.trn_seq);
        w.key("trn_type").int(self.trn_type.into());
        w.key("amount").decimal(&self.amount);
        w.key("balance_after").decimal(&self.balance_after);
        w.key("trn_time").string(&self.trn_time);
        json::opt_int(w, "rvc", self.rvc.map(i64::from));
        json::opt_int(w, "check_no", self.check_no);
        json::opt_str(w, "cashier", &self.cashier);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(MoneyCardStoreEntry {
            trn_seq: o.int("trn_seq")?,
            trn_type: o.int("trn_type")?,
            amount: o.decimal("amount")?,
            balance_after: o.decimal("balance_after")?,
            trn_time: o.string("trn_time")?,
            rvc: o.opt_int("rvc")?,
            check_no: o.opt_int("check_no")?,
            cashier: o.opt_string("cashier")?,
        })
    }
}

/// Result of `moneycard.balance` (`MoneyCardBalanceResult`): the account's members, flat,
/// then its ledger rows newest first.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MoneyCardBalanceResult {
    /// The account.
    pub account: MoneyCardStoreAccount,
    /// The ledger rows read.
    pub entries: Vec<MoneyCardStoreEntry>,
}

impl WireJson for MoneyCardBalanceResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        write_account(w, &self.account);
        w.key("entries");
        json::write_items(w, &self.entries);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(MoneyCardBalanceResult {
            account: read_account(&o)?,
            entries: o.list("entries", json::item)?,
        })
    }
}
