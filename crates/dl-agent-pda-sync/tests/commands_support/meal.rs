//! The in-memory `pos.meal_check_post` unit (RT-1737 S117): the POS database's `dbo.POSMealCheck`
//! rows and the Front Office folios entitled to a package. Kept in the state so a rollback
//! restores it with the draft.

use std::collections::{BTreeMap, HashSet};

use dl_agent_pda_sync::commands::{MealCheckUnit, MealCheckWrite, MealFoDatabase, Result};
use dl_agent_pda_sync::contracts::wire::PosMealCheckPostPayload;
use dl_agent_pda_sync::util::ctx::Ctx;

use super::Unit;

/// One `POSMealCheck` row written by the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeMealRow {
    pub database: String,
    pub rvc: i32,
    pub folio_num: i64,
    pub package_code: String,
    pub qty: i32,
    pub meal_date: String,
    pub clerk: String,
}

/// The fake's meal check tables.
#[derive(Debug, Clone)]
pub struct MealBook {
    /// `dbo.POSMealCheck` is absent.
    pub table_missing: bool,
    /// The RVC's Front Office database once checked (`None` = not a plain name).
    pub database: Option<String>,
    /// The database is a plain name the login cannot reach (`HAS_DBACCESS` <> 1).
    pub unreachable: bool,
    /// (folio, package) pairs entitled on any meal date.
    pub entitled: HashSet<(i64, String)>,
    /// (folio, package) pairs of folios no longer in house (checked out before a late post).
    pub checked_out: HashSet<(i64, String)>,
    /// `POSMealCheck` by `Seq`.
    pub rows: BTreeMap<i64, FakeMealRow>,
    pub next_seq: i64,
}

impl Default for MealBook {
    fn default() -> Self {
        MealBook {
            table_missing: false,
            database: Some("SMILE_FO".into()),
            unreachable: false,
            checked_out: HashSet::new(),
            entitled: [(9001, "BF".to_owned())].into_iter().collect(),
            rows: BTreeMap::new(),
            next_seq: 12,
        }
    }
}

impl MealCheckUnit for Unit<'_> {
    fn meal_table_exists(&mut self, _: &Ctx) -> Result<bool> {
        Ok(!self.s.meal.table_missing)
    }

    fn meal_fo_database(&mut self, _rvc: i32, _: &Ctx) -> Result<MealFoDatabase> {
        let book = &self.s.meal;
        Ok(match &book.database {
            None => MealFoDatabase::Invalid,
            Some(name) if book.unreachable => MealFoDatabase::Unreachable(name.clone()),
            Some(name) => MealFoDatabase::Ready(name.clone()),
        })
    }

    fn insert_meal_check(
        &mut self,
        database: &str,
        p: &PosMealCheckPostPayload,
        _: &Ctx,
    ) -> Result<Option<MealCheckWrite>> {
        let book = &mut self.s.meal;
        let key = (p.folio_num, p.package_code.clone());
        let late = book.checked_out.contains(&key);
        if !late && !book.entitled.contains(&key) {
            return Ok(None);
        }
        let seq = book.next_seq;
        book.next_seq += 1;
        book.rows.insert(
            seq,
            FakeMealRow {
                database: database.to_owned(),
                rvc: p.rvc,
                folio_num: p.folio_num,
                package_code: p.package_code.clone(),
                qty: p.qty,
                meal_date: p.meal_date.clone(),
                clerk: p.clerk.clone(),
            },
        );
        Ok(Some(MealCheckWrite { seq, late }))
    }

    fn delete_meal_check(&mut self, seq: i64, p: &PosMealCheckPostPayload, _: &Ctx) -> Result<u64> {
        let rows = &mut self.s.meal.rows;
        match rows.get(&seq) {
            Some(r) if r.rvc == p.rvc && r.folio_num == p.folio_num => {
                rows.remove(&seq);
                Ok(1)
            }
            _ => Ok(0),
        }
    }
}
