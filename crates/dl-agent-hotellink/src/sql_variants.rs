//! Pins of the SQL the builders produce, one text per input of their matrix (RT-2055 R4).
//!
//! The fixed texts are pinned by `dl-agent-ops/tests/sql_pins.rs`; a builder's output also
//! depends on its inputs (a list length, the changed columns, the key column), so each is pinned
//! here for every combination a site can reach: lists of 1 and 2 keys, both key columns, one,
//! two and all updatable columns, each inserted table. Regenerate on purpose with
//! `DL_WRITE_PINS=1 cargo test -p dl-agent-hotellink sql_variants`.

use std::path::Path;

use dl_agent_ops::pins::{self, Found, variant};

use crate::pms::insert::build_insert;
use crate::pms::sql::{
    AVAILABILITY_SQL, CANCEL_NUM_SQL, CONFIRM_NUM_SQL, FOLIO_NUM_SQL, PING_SQL,
    agent_cancelled_sql, audit_keyed_sql, audit_log_sql, audit_rates_sql, audit_window_sql,
    live_folios_sql, mapping_count_orig_sql, mapping_delete_orig_sql, update_fields_sql,
    user_cancelled_sql,
};
use crate::pms::{ALLOWED_UPDATE_COLS, AdditionalName, Folio, FolioRate};

/// `@p<from>,@p<from+1>,...`, n of them.
pub(crate) fn placeholders(from: usize, n: usize) -> String {
    (from..from + n)
        .map(|i| format!("@p{i}"))
        .collect::<Vec<_>>()
        .join(",")
}

/// The statement of an update that changes `cols` (in the order given).
pub(crate) fn update_for(cols: &[&str]) -> String {
    let set: String = cols
        .iter()
        .enumerate()
        .map(|(i, c)| format!(", {c} = @p{}", i + 2))
        .collect();
    update_fields_sql(&set, &(cols.len() + 2).to_string())
}

pub(crate) fn all() -> Vec<Found> {
    let mut v = Vec::new();
    for key in ["ExternalConfirmNumber", "Booker"] {
        v.push(variant(
            &format!("repo.live_folios_sql({key})"),
            &live_folios_sql(key),
        ));
    }
    for n in [1usize, 2] {
        let ph = placeholders(1, n);
        v.push(variant(
            &format!("repo.user_cancelled_sql({n})"),
            &user_cancelled_sql(&ph, n + 1, n + 2),
        ));
        v.push(variant(
            &format!("repo.agent_cancelled_sql({n})"),
            &agent_cancelled_sql(&ph, n + 1, n + 2),
        ));
        v.push(variant(
            &format!("audit.keyed({n})"),
            &audit_keyed_sql(&placeholders(2, n)),
        ));
        v.push(variant(
            &format!("audit.log({n})"),
            &audit_log_sql(&placeholders(2, n)),
        ));
        v.push(variant(
            &format!("audit.rates({n})"),
            &audit_rates_sql(&placeholders(1, n)),
        ));
    }
    v.push(variant("audit.window", &audit_window_sql()));
    let mut cols: Vec<&str> = ALLOWED_UPDATE_COLS.to_vec();
    cols.sort_unstable();
    v.push(variant(
        "repo.update_folio_fields(1)",
        &update_for(&cols[..1]),
    ));
    v.push(variant(
        "repo.update_folio_fields(2)",
        &update_for(&cols[..2]),
    ));
    v.push(variant(
        &format!("repo.update_folio_fields({})", cols.len()),
        &update_for(&cols),
    ));
    for (table, text) in [
        ("Folio", build_insert("Folio", &Folio::default().fields()).0),
        (
            "FolioRate",
            build_insert("FolioRate", &FolioRate::default().fields()).0,
        ),
        (
            "AdditionalName",
            build_insert("AdditionalName", &AdditionalName::default().fields()).0,
        ),
    ] {
        v.push(variant(&format!("insert.{table}"), &text));
    }
    // `EXEC` texts and the bare `SELECT 1` are not literals the pin scanner takes for SQL, so they
    // are pinned here.
    for (id, text) in [
        ("exec.GetConfirmNum", CONFIRM_NUM_SQL),
        ("exec.GetCancelNum", CANCEL_NUM_SQL),
        ("exec.GetFolioNum", FOLIO_NUM_SQL),
        ("exec.AvailabilityChart", AVAILABILITY_SQL),
        ("select.ping", PING_SQL),
    ] {
        v.push(variant(id, text));
    }
    v.push(variant("mapping.count_orig", &mapping_count_orig_sql()));
    v.push(variant("mapping.delete_orig", &mapping_delete_orig_sql()));
    v
}

#[test]
fn hotellink_builder_variants_are_unchanged() {
    let found = all();
    assert!(found.len() >= 20, "{} variants", found.len());
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../dl-agent-ops/pins/hotellink.variants.tsv");
    pins::check_or_write(&path, &found);
}
