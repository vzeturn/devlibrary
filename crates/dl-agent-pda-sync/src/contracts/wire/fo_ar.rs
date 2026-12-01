//! `fo.ar_search` contract (`Wire/FoArSearch.cs`, RT-1558 S030, ADR 0200): find the A/R (city
//! ledger) accounts of the store's AR database by name, invoice name, VAT code or account number,
//! with the credit limit, balance and hold flag POS WIN `frmARInfo` shows.

use dl_decimal::Decimal;

use crate::contracts::json::{self, WireJson};
use crate::contracts::utf16_len;
use crate::util::stj::{Obj, ReadError, Writer};
use dl_uuid::Uuid;

/// Payload of `fo.ar_search` (`FoArSearchPayload`): at most `limit` A/R accounts whose name,
/// invoice name, VAT code or account number matches `query`, for RVC `rvc`. Read on demand
/// only: the cloud never keeps the answer.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FoArSearchPayload {
    /// RVC asking (the AR database is the store's `GlobPara ARDatabase`).
    pub rvc: i32,
    /// Account number, VAT code, name or invoice name.
    pub query: String,
    /// Most rows answered.
    pub limit: i32,
}

impl FoArSearchPayload {
    /// `MaxQuery`, in UTF-16 units after trimming.
    pub const MAX_QUERY: usize = 40;
    /// `MaxLimit`.
    pub const MAX_LIMIT: i32 = 20;

    /// One aggregate per search: a slow read never holds the next search back
    /// (`fo-ar:{rvc}:{searchId:N}`).
    pub fn aggregate_key(rvc: i32, search_id: Uuid) -> String {
        format!("fo-ar:{rvc}:{}", search_id.simple())
    }

    /// The validation problem, `None` when valid (`FoArSearchPayload.Problem`, same text).
    pub fn problem(&self) -> Option<&'static str> {
        if self.rvc <= 0 {
            return Some("rvc must be positive");
        }
        let q = utf16_len(self.query.trim());
        if !(1..=Self::MAX_QUERY).contains(&q) {
            return Some("query must be 1..40 characters");
        }
        if !(1..=Self::MAX_LIMIT).contains(&self.limit) {
            return Some("limit must be 1..20");
        }
        None
    }
}

impl WireJson for FoArSearchPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc").int(self.rvc.into());
        w.key("query").string(&self.query);
        w.key("limit").int(self.limit.into());
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(FoArSearchPayload {
            rvc: o.int("rvc")?,
            query: o.string("query")?,
            limit: o.int("limit")?,
        })
    }
}

/// One A/R account (`FoArAccount`): a `CLIENT` row with `IsAR = 1`, not deleted. Texts are
/// decoded from TCVN3 and trimmed; a NULL balance or limit is 0.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FoArAccount {
    /// `ClientFolioNum`.
    pub account_no: i64,
    /// `ClientName`.
    pub name: String,
    /// `InvoiceName`.
    pub invoice_name: String,
    /// `VATCode`.
    pub vat_code: String,
    /// `IsCompany`.
    pub is_company: bool,
    /// `ARBalance`.
    pub balance: Decimal,
    /// `CreditLimit` (0 = no limit).
    pub credit_limit: Decimal,
    /// `CreditHoldFlag`: the account is held and must not be charged.
    pub credit_hold: bool,
}

impl WireJson for FoArAccount {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("account_no").int(self.account_no);
        w.key("name").string(&self.name);
        w.key("invoice_name").string(&self.invoice_name);
        w.key("vat_code").string(&self.vat_code);
        w.key("is_company").bool(self.is_company);
        w.key("balance").decimal(&self.balance);
        w.key("credit_limit").decimal(&self.credit_limit);
        w.key("credit_hold").bool(self.credit_hold);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(FoArAccount {
            account_no: o.int("account_no")?,
            name: o.string("name")?,
            invoice_name: o.string("invoice_name")?,
            vat_code: o.string("vat_code")?,
            is_company: o.bool("is_company")?,
            balance: o.decimal("balance")?,
            credit_limit: o.decimal("credit_limit")?,
            credit_hold: o.bool("credit_hold")?,
        })
    }
}

/// Result of `fo.ar_search` (`FoArSearchResult`): the matching A/R accounts.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FoArSearchResult {
    /// RVC asked.
    pub rvc: i32,
    /// The accounts found.
    pub accounts: Vec<FoArAccount>,
}

impl WireJson for FoArSearchResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc").int(self.rvc.into());
        w.key("accounts");
        json::write_items(w, &self.accounts);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(FoArSearchResult {
            rvc: o.int("rvc")?,
            accounts: o.list("accounts", json::item)?,
        })
    }
}
