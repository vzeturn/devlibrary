//! Pins of the SQL the arrival installer actually sends (RT-2055 R1): every batch of the
//! embedded bundle in order, each with its phase (`picture` on master, `pms`), including the
//! shared SA_ layer that goes first and the two SMILE_PICTURE tables. The procedure texts are
//! also pinned one by one by `dl-agent-ops/tests/sql_pins.rs`. Regenerate on purpose with
//! `DL_WRITE_PINS=1 cargo test -p dl-agent-arrival --test sql_variants`.

use std::path::Path;

use dl_agent_arrival::agent::installer::bundle;
use dl_agent_ops::pins::{self, variant};

#[test]
fn arrival_bundle_batches_are_unchanged() {
    let b = bundle();
    let found: Vec<_> = b
        .batches
        .iter()
        .enumerate()
        .map(|(i, x)| variant(&format!("arrival:batch={i:03}:phase={}", x.phase), &x.sql))
        .collect();
    assert!(found.len() > 91, "{} batches", found.len());
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../dl-agent-ops/pins/arrival.variants.tsv");
    pins::check_or_write(&path, &found);
}
