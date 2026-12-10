use std::path::Path;

use dl_agent_ops::sha256_hex;

use super::*;
use crate::smile::folio_sql::{DECLARE_WATERMARK, RM_CHG_TRN_SQL};
use crate::smile::occupancy_sql::{
    DECLARE_RANGE, EXTRA_BED_ROWS_SQL, GROUP_BLOCKS_SQL, OCCUPANCY_SQL, PROBE_SQL, ROOM_BLOCKS_SQL,
    SPECIAL_ROWS_SQL,
};

fn pinned_literals() -> Vec<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../dl-agent-ops/pins/membership.tsv");
    std::fs::read_to_string(path)
        .expect("the membership pin file")
        .lines()
        .filter_map(|l| {
            let c: Vec<&str> = l.split('\t').collect();
            (c.len() == 4 && c[0] == "lit").then(|| c[2].to_owned())
        })
        .collect()
}

#[test]
fn every_statement_is_valid_and_has_a_unique_key() {
    let reg = statements();
    assert_eq!(reg.len(), 89, "{} statements", reg.len());
    assert_eq!(resolver().ids().len(), 79);
}

/// A fixed text that is a `DECLARE` in front of a pinned body: both parts are pinned literals and
/// the registered text is their concatenation.
#[test]
fn composed_texts_are_pinned_parts() {
    let pins = pinned_literals();
    let pinned = |part: &str| pins.contains(&sha256_hex(part.as_bytes()));
    let composed: [(&str, Vec<&str>); 7] = [
        (
            "fo.folio.list.roomChargeSince",
            vec![DECLARE_WATERMARK, RM_CHG_TRN_SQL],
        ),
        ("fo.stay.get.occupancyProbe", vec![DECLARE_RANGE, PROBE_SQL]),
        ("fo.stay.list.occupancy", vec![DECLARE_RANGE, OCCUPANCY_SQL]),
        ("fo.room.list.blocks", vec![DECLARE_RANGE, ROOM_BLOCKS_SQL]),
        (
            "fo.group.list.blocks",
            vec![DECLARE_RANGE, GROUP_BLOCKS_SQL],
        ),
        (
            "fo.stay.list.extraBedSpecialRows",
            vec![DECLARE_RANGE, SPECIAL_ROWS_SQL],
        ),
        (
            "fo.stay.list.extraBedRows",
            vec![DECLARE_RANGE, EXTRA_BED_ROWS_SQL],
        ),
    ];
    for (id, parts) in composed {
        for p in &parts {
            assert!(
                pinned(p),
                "{id}: a part of its text is not a pinned literal"
            );
        }
        let whole = parts.concat();
        let st = statements().get(id).expect("registered");
        assert_eq!(st.sha256(), sha256_hex(whole.as_bytes()), "{id}");
    }
}

/// Every text a pinned builder produces (the matrix of `sql_variants`) is the registered text, or
/// an instance of a registered template: the registry covers every variant the pins record.
#[test]
fn every_pinned_builder_variant_is_an_instance_of_a_registered_statement() {
    let res = resolver();
    let names = std::collections::BTreeMap::new();
    let mut seen = 0;
    for found in crate::sql_variants::all() {
        let text = found.text.as_str();
        // The exclusion list is the fragment that fills a hole, not a statement.
        if found.id.starts_with("checkout.padded_exclusion") {
            assert!(dl_agent_ops::stmt::Hole::Expr.accepts(text), "{}", found.id);
            continue;
        }
        let hit = res.exact.contains_key(text)
            || res
                .templates
                .iter()
                .filter_map(|k| res.stmt(k))
                .any(|s| s.conforms(text, &names).is_ok());
        assert!(hit, "{}: no registered statement stands for it", found.id);
        seen += 1;
    }
    assert!(seen >= 40, "{seen} variants");
}
