//! The in-memory `txn.fo_post_batch` unit (RT-1558 S027): the `dbo.Pda_FoPostLog` rows and a
//! Front Office (interface, base currency decimals, folios, balance codes, hotel date) with the
//! vendor calls it took. Kept in the state so a rollback restores it with the draft.

use std::collections::{HashMap, HashSet};

use dl_agent_pda_sync::commands::{
    CommandError, FoFolioFacts, FoInterface, FoPostBatchUnit, FoPostCall, FoPostLogRow,
    FoPostLogged, Result,
};
use dl_agent_pda_sync::contracts::DateTime;
use dl_agent_pda_sync::contracts::wire::TxnFoPostLine;
use dl_agent_pda_sync::util::ctx::Ctx;

use super::Unit;

/// One `PostInterfaceTransactionToFolio` call.
#[derive(Debug, Clone, PartialEq)]
pub struct FakeFoPost {
    pub database: String,
    pub folio: i64,
    pub balance_code: String,
    pub line: TxnFoPostLine,
    pub at: DateTime,
}

/// One `dbo.Pda_FoPostLog` row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeFoPostLog {
    pub logged: FoPostLogged,
    pub reverses: Option<String>,
}

/// The fake's Front Office for the batch post.
#[derive(Debug, Clone)]
pub struct FoPostBook {
    pub interface: FoInterface,
    /// `CurrencyDef.NoOfDec` of the base currency.
    pub decimals: u32,
    /// `Folio` guard facts by folio; a missing folio reads as no such folio.
    pub folios: HashMap<i64, FoFolioFacts>,
    /// `FolioBalanceCode` rows.
    pub balance_codes: HashSet<String>,
    pub hotel_date: Option<DateTime>,
    /// `dbo.Pda_FoPostLog` by post key.
    pub log: HashMap<String, FakeFoPostLog>,
    pub posts: Vec<FakeFoPost>,
    /// The vendor procedure raises this error number at this call (0-based, counted per run).
    pub fail_post: Option<(usize, i32)>,
}

impl Default for FoPostBook {
    fn default() -> Self {
        FoPostBook {
            interface: FoInterface::On("SMILE_FO".into()),
            decimals: 2,
            folios: HashMap::new(),
            balance_codes: ["A", "B", "V", "P"]
                .iter()
                .map(|c| (*c).to_owned())
                .collect(),
            hotel_date: DateTime::try_parse_invariant("2026-11-28T00:00:00"),
            log: HashMap::new(),
            posts: Vec::new(),
            fail_post: None,
        }
    }
}

fn server_error(number: i32) -> CommandError {
    CommandError::Sql(
        dl_tds::Error::Server {
            number,
            state: 1,
            class: 16,
            message: format!("fake vendor error {number}"),
            server: "fake".into(),
            procedure: "PostInterfaceTransactionToFolio".into(),
            line: 1,
        },
        Vec::new(),
    )
}

impl FoPostBatchUnit for Unit<'_> {
    fn lock_post_log(&mut self, post_key: &str, _ctx: &Ctx) -> Result<Option<FoPostLogged>> {
        self.owner.call(format!("fo_post:lock:{post_key}"));
        Ok(self.s.fo_post.log.get(post_key).map(|l| l.logged.clone()))
    }

    fn save_post_log(&mut self, row: &FoPostLogRow<'_>, _ctx: &Ctx) -> Result<()> {
        self.owner.call(format!(
            "fo_post:log:{}:{}",
            row.post_key, row.logged.outcome
        ));
        if self.s.fo_post.log.contains_key(row.post_key) {
            return Err(server_error(2627));
        }
        self.s.fo_post.log.insert(
            row.post_key.to_owned(),
            FakeFoPostLog {
                logged: row.logged.clone(),
                reverses: row.reverses.map(str::to_owned),
            },
        );
        Ok(())
    }

    fn interface(&mut self, _rvc: i32, _ctx: &Ctx) -> Result<FoInterface> {
        Ok(self.s.fo_post.interface.clone())
    }

    fn base_decimals(&mut self, _database: &str, _ctx: &Ctx) -> Result<u32> {
        Ok(self.s.fo_post.decimals)
    }

    fn folio_facts(&mut self, _database: &str, folio_num: i64, _ctx: &Ctx) -> Result<FoFolioFacts> {
        Ok(self
            .s
            .fo_post
            .folios
            .get(&folio_num)
            .cloned()
            .unwrap_or_default())
    }

    fn balance_code_exists(&mut self, _database: &str, code: &str, _ctx: &Ctx) -> Result<bool> {
        Ok(self.s.fo_post.balance_codes.contains(code))
    }

    fn hotel_date(&mut self, _database: &str, _ctx: &Ctx) -> Result<Option<DateTime>> {
        Ok(self.s.fo_post.hotel_date)
    }

    fn post_line(&mut self, database: &str, call: &FoPostCall<'_>, _ctx: &Ctx) -> Result<()> {
        let book = &mut self.s.fo_post;
        if let Some((at, number)) = book.fail_post
            && at == book.posts.len()
        {
            return Err(server_error(number));
        }
        self.owner.call(format!(
            "fo_post:post:{}:{}:{}",
            call.folio_num, call.balance_code, call.line.amount
        ));
        self.s.fo_post.posts.push(FakeFoPost {
            database: database.to_owned(),
            folio: call.folio_num,
            balance_code: call.balance_code.to_owned(),
            line: call.line.clone(),
            at: call.at,
        });
        Ok(())
    }
}
