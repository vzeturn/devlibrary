//! Pins of the SQL the builders produce, one text per input of their matrix (RT-2055 R1).
//!
//! The fixed texts are pinned by `dl-agent-ops/tests/sql_pins.rs`; a builder's output also
//! depends on its inputs (a schema probe, a list length), so each is pinned here for every
//! combination a site can reach: boolean schema flags both ways, lists of 1 and 2 items, both
//! stay scopes, with and without a cursor. Regenerate on purpose with
//! `DL_WRITE_PINS=1 cargo test -p dl-agent-membership sql_variants`.
//!
//! Not pinned here: the `UPDATE ... SET {}` and `INSERT ... VALUES` statements whose column
//! lists the writers compose from the changed fields; their templates are pinned as literals.

use std::path::Path;

use dl_agent_ops::pins::{self, Found, variant};
use dl_decimal::Decimal;
use dl_tds::ParamValue;

use crate::checkout::sql::{
    cancelled_sql, checked_out_sql, padded_exclusion, walk_in_page_sql, walk_in_sql,
};
use crate::earn::sql::{Stay, revenue_lines_sql, revenue_sum_sql, rm_chg_trn_sql};
use crate::folio::earn::{EarnPair, filter};
use crate::smile::OccupancyColumns;
use crate::smile::folio_sql::{folio_sql, guests_sql, in_list};
use crate::terms::catalog::{code_tax_sql, specials_sql};
use crate::writer::bed_terms_reader::{code_tax_sql as bed_code_tax_sql, room_tax_sql};
use crate::writer::dapper_in;

fn texts(prefix: &str, list: &[(&str, String)]) -> Vec<Found> {
    list.iter()
        .map(|(id, t)| variant(&format!("{prefix}{id}"), t))
        .collect()
}

fn strs(n: usize) -> Vec<String> {
    (1..=n).map(|i| format!("c{i}")).collect()
}

fn list_of(n: usize) -> String {
    in_list("K", &strs(n), |s| ParamValue::VarChar(Some(s.clone()))).0
}

pub(crate) fn all() -> Vec<Found> {
    let mut v = Vec::new();
    // terms/catalog.rs
    for d in [false, true] {
        v.push(variant(
            &format!("terms.specials_sql(has_description={d})"),
            &specials_sql(d),
        ));
    }
    for s_tax in [false, true] {
        for n in [1, 2] {
            let (list, _) = dapper_in(
                "Codes",
                strs(n).iter().map(|c| ParamValue::String(Some(c.clone()))),
            );
            v.push(variant(
                &format!("terms.code_tax_sql(has_s_tax={s_tax},codes={n})"),
                &code_tax_sql(s_tax, &list),
            ));
        }
    }
    // writer/bed_terms_reader.rs
    for s_tax in [false, true] {
        v.push(variant(
            &format!("bed.code_tax_sql({s_tax})"),
            &bed_code_tax_sql(s_tax),
        ));
        v.push(variant(
            &format!("bed.room_tax_sql({s_tax})"),
            &room_tax_sql(s_tax),
        ));
    }
    // smile/folio_sql.rs
    for num_enf in [false, true] {
        for extra_bed in [false, true] {
            let cols = OccupancyColumns {
                num_enf,
                extra_bed,
                ..OccupancyColumns::default()
            };
            v.push(variant(
                &format!("folio.folio_sql(num_enf={num_enf},extra_bed={extra_bed})"),
                &folio_sql(cols),
            ));
        }
    }
    for n in [1, 2] {
        v.push(variant(
            &format!("folio.guests_sql(Phone,{n})"),
            &guests_sql("[Phone]", &list_of(n)),
        ));
    }
    // checkout/sql.rs
    for n in [1, 2] {
        v.extend(texts(
            "checkout.",
            &[
                (
                    &format!("checked_out_sql({n})"),
                    checked_out_sql(&list_of(n)),
                ),
                (&format!("cancelled_sql({n})"), cancelled_sql(&list_of(n))),
            ],
        ));
    }
    let one = [Decimal::from(1)];
    let many: Vec<Decimal> = (1..=17).map(Decimal::from).collect();
    for (label, ex) in [("none", &[][..]), ("1", &one[..]), ("17", &many[..])] {
        let (clause, _) = padded_exclusion(ex);
        v.push(variant(
            &format!("checkout.padded_exclusion({label})"),
            &clause,
        ));
        v.push(variant(
            &format!("checkout.walk_in_sql([Phone],exclude={label})"),
            &walk_in_sql("[Phone]", &clause),
        ));
    }
    for cursor in [false, true] {
        v.push(variant(
            &format!("checkout.walk_in_page_sql([Phone],cursor={cursor})"),
            &walk_in_page_sql("[Phone]", cursor),
        ));
    }
    // earn/sql.rs
    let pair_sets: [(&str, Vec<EarnPair>); 3] = [
        ("any1", vec![EarnPair::any_sub("100")]),
        ("specific1", vec![EarnPair::of("100", Some("1"))]),
        (
            "mixed2",
            vec![
                EarnPair::any_sub("100"),
                EarnPair::of("200", Some("2")),
                EarnPair::of("300", None),
            ],
        ),
    ];
    for stay in [Stay::Booking("B".into()), Stay::WalkIn(Decimal::from(1))] {
        let scope = stay.revenue_scope();
        let kind = if matches!(stay, Stay::Booking(_)) {
            "booking"
        } else {
            "walk_in"
        };
        v.push(variant(
            &format!("earn.revenue_lines_sql({kind},none)"),
            &revenue_lines_sql(scope, None),
        ));
        for (label, pairs) in &pair_sets {
            let (pred, _) = filter(pairs).expect("a valid pair set");
            v.push(variant(
                &format!("earn.revenue_sum_sql({kind},{label})"),
                &revenue_sum_sql(scope, &pred),
            ));
            v.push(variant(
                &format!("earn.revenue_lines_sql({kind},{label})"),
                &revenue_lines_sql(scope, Some(&pred)),
            ));
        }
    }
    for n in [1, 2] {
        let keys = list_of(n);
        v.push(variant(
            &format!("earn.rm_chg_trn_sql(booking,{n})"),
            &rm_chg_trn_sql(&format!("f.ExternalConfirmNumber IN ({keys})")),
        ));
        v.push(variant(
            &format!("earn.rm_chg_trn_sql(walk_in,{n})"),
            &rm_chg_trn_sql(&format!(
                "f.ConfirmNum IN ({keys}) AND f.ExternalConfirmNumber IS NULL"
            )),
        ));
    }
    v
}

#[test]
fn membership_builder_variants_are_unchanged() {
    let found = all();
    assert!(found.len() >= 40, "{} variants", found.len());
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../dl-agent-ops/pins/membership.variants.tsv");
    pins::check_or_write(&path, &found);
}
