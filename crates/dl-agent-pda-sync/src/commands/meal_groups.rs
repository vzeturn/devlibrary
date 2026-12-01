//! RT-1738 S121 (ADR 0235): the meal check of a Front Office group. `fo.meal_groups` finds the
//! groups in house with a meal package (POS WIN `frmGetFOGroup`, "Search Front Office Group")
//! and, with a group code, reads that group's entitled folios the way `sp_LoadMealCheck` reads a
//! group, so the cloud stores them as the GROUP entitlement and books every meal on a folio (the
//! `pos.meal_check_post` write-back is the room's). SELECT only like `fo.meal_package`: no
//! command-log row, a Front Office that cannot be read is a reason in an Applied result. The SQL
//! is in `sql_meal_groups`; the search is ranked here, on the decoded names; the verb runs in
//! `executor/fo_reads.rs`.

use super::fo_inhouse_match::fold;
use crate::contracts::wire::{FoMealGroup, FoMealPackage};

/// What [`super::FoMealSource::meal_groups`] read.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FoMealGroupsRead {
    /// The groups in house with a meal package (only the asked group with a group code).
    pub groups: Vec<FoMealGroup>,
    /// The entitled folios of the asked group (empty without a group code).
    pub packages: Vec<FoMealPackage>,
    /// Why nothing could be read (`meal_check_reasons`).
    pub reason: Option<String>,
}

/// The groups matching `query` (`FoMealGroupsPayload.Query`), at most `limit`: by rank then
/// read order. Code equal (0), code starts with it (1), folded name starts a word with it (2),
/// code or name contains it (3); an empty query keeps every group in read order.
pub fn filter_groups(groups: &[FoMealGroup], query: &str, limit: usize) -> Vec<FoMealGroup> {
    let q = fold(query.trim()).trim().to_owned();
    let mut ranked: Vec<(u8, usize)> = groups
        .iter()
        .enumerate()
        .filter_map(|(i, g)| rank(g, &q).map(|r| (r, i)))
        .collect();
    ranked.sort_unstable();
    ranked
        .into_iter()
        .take(limit)
        .map(|(_, i)| groups[i].clone())
        .collect()
}

fn rank(g: &FoMealGroup, q: &str) -> Option<u8> {
    if q.is_empty() {
        return Some(0);
    }
    let code = fold(g.group_code.trim());
    if code == q {
        return Some(0);
    }
    if code.starts_with(q) {
        return Some(1);
    }
    let name = fold(g.group_name.trim());
    if name.starts_with(q) || name.contains(&format!(" {q}")) {
        return Some(2);
    }
    (code.contains(q) || name.contains(q)).then_some(3)
}
