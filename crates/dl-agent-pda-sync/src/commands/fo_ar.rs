//! `fo.ar_search` (RT-1558 S030, ADR 0200): POS WIN `frmARInfo` (`SearchAR`) parity. A
//! SELECT-only read of `CLIENT` in the store's AR database (`GlobPara ARDatabase`): like
//! `fo.inhouse_search` it opens no write transaction and writes no `Pda_SyncCommandLog` row (a
//! redelivery reads again). An AR database that is unset or not usable is a rejection with
//! [`AR_DATABASE_INVALID`] (no default is guessed); an error (cancellation, SQL) propagates to
//! the channel. The log carries the RVC and the row count only: never the query, an account
//! number, a name or a VAT code. The SQL is in `sql_fo_ar`; the verb itself runs in `executor/fo_reads.rs`.

use std::sync::Arc;

use super::error::Result;
use super::fo_inhouse_match::fold;
use super::sql_store::SqlSiteCommandStore;
use crate::contracts::wire::FoArAccount;
use crate::util::ctx::Ctx;

/// The store has no usable AR database: `GlobPara ARDatabase` is unset, not a plain identifier,
/// or the agent's login has no access to it.
pub const AR_DATABASE_INVALID: &str = "ar_database_invalid";

/// What a [`FoArSource`] read: the accounts found, or the reason that refused the read
/// (`refusal`), in which case nothing was read.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FoArRead {
    /// The reason of a refused read.
    pub refusal: Option<String>,
    /// The accounts found.
    pub accounts: Vec<FoArAccount>,
}

impl FoArRead {
    /// A refused read.
    pub fn refused(reason: &str) -> FoArRead {
        FoArRead {
            refusal: Some(reason.to_owned()),
            accounts: Vec::new(),
        }
    }
}

/// Read seam of `fo.ar_search`: the A/R accounts of the store's AR database.
pub trait FoArSource: Send + Sync {
    /// Up to `limit` A/R accounts whose account number, VAT code, name or invoice name matches
    /// `query` (already trimmed).
    fn search(&self, rvc: i32, query: &str, limit: i32, ctx: &Ctx) -> Result<FoArRead>;
}

/// An account number query (digits only): matched exactly in SQL (account number or VAT code),
/// no name read needed.
pub fn is_number(query: &str) -> bool {
    !query.is_empty() && query.bytes().all(|b| b.is_ascii_digit())
}

/// The accounts whose account number or VAT code is the query (rank 0), whose folded name or
/// invoice name starts a word with it (1), or whose name, invoice name or VAT code contains it
/// (2), by rank then read order, at most `limit`.
pub fn filter(accounts: &[FoArAccount], query: &str, limit: i32) -> Vec<FoArAccount> {
    let q = fold(query);
    if q.is_empty() {
        return Vec::new();
    }
    let mut ranked: Vec<(u8, usize)> = accounts
        .iter()
        .enumerate()
        .filter_map(|(i, a)| rank(a, &q).map(|r| (r, i)))
        .collect();
    ranked.sort_unstable();
    ranked
        .into_iter()
        .take(usize::try_from(limit).unwrap_or(0))
        .map(|(_, i)| accounts[i].clone())
        .collect()
}

fn rank(a: &FoArAccount, folded: &str) -> Option<u8> {
    let vat = fold(&a.vat_code);
    if vat == folded || a.account_no.to_string() == folded {
        return Some(0);
    }
    let names = [fold(&a.name), fold(&a.invoice_name)];
    if names
        .iter()
        .any(|n| n.starts_with(folded) || n.contains(&format!(" {folded}")))
    {
        return Some(1);
    }
    (names.iter().any(|n| n.contains(folded)) || vat.contains(folded)).then_some(2)
}

/// Convenience for the host: the store as an A/R source.
pub fn source_of(store: &Arc<SqlSiteCommandStore>) -> Arc<dyn FoArSource> {
    store.clone()
}
