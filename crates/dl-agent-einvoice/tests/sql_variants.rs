//! Pins of the SQL the einvoice installer actually sends, for every input of its matrix
//! (RT-2055 R1): each embedded script with the FO tokens resolved for all 16 combinations of
//! the optional FO columns, through the SQL Server 2008 rewrite or not, split at `GO` and
//! with the `CREATE OR ALTER` stub rewrite of each batch. The fixed texts of the scripts are
//! pinned by `dl-agent-ops/tests/sql_pins.rs`. Regenerate on purpose with
//! `DL_WRITE_PINS=1 cargo test -p dl-agent-einvoice --test sql_variants`.

use std::path::Path;

use dl_agent_einvoice::install::{
    FoProbe, SCRIPTS, WRITEBACK_SCRIPT, rewrite_create_or_alter, split_batches,
    substitute_fo_tokens,
};
use dl_agent_einvoice::legacy::legacy_sql;
use dl_agent_ops::pins::{self, Found, variant};

const TOKEN: &str = "/*{{FO_STATIC_PRED}}*/";

fn probes() -> Vec<FoProbe> {
    (0..16u8)
        .map(|n| FoProbe {
            has_trn_group: n & 1 != 0,
            has_folio_balance: n & 2 != 0,
            has_is_hk_post: n & 4 != 0,
            has_tax_rate: n & 8 != 0,
        })
        .collect()
}

fn label(p: FoProbe) -> String {
    format!(
        "{}{}{}{}",
        u8::from(p.has_trn_group),
        u8::from(p.has_folio_balance),
        u8::from(p.has_is_hk_post),
        u8::from(p.has_tax_rate)
    )
}

fn all() -> Vec<Found> {
    let mut v = Vec::new();
    let scripts: Vec<(&str, &str)> = SCRIPTS.iter().copied().chain([WRITEBACK_SCRIPT]).collect();
    for (name, body) in scripts {
        // Only a script carrying the token depends on the probe.
        let bodies: Vec<(String, String)> = if body.contains(TOKEN) {
            probes()
                .into_iter()
                .map(|p| (label(p), substitute_fo_tokens(body, p)))
                .collect()
        } else {
            vec![("-".to_owned(), body.to_owned())]
        };
        for (probe, prepared) in bodies {
            for legacy in [false, true] {
                let text = if legacy {
                    match legacy_sql(name, &prepared) {
                        Ok(t) => t,
                        // A script the 2008 rewrite refuses is pinned by its refusal.
                        Err(e) => {
                            v.push(variant(
                                &format!("einvoice:{name}:probe={probe}:legacy=true:error"),
                                &e,
                            ));
                            continue;
                        }
                    }
                } else {
                    prepared.clone()
                };
                let id = format!("einvoice:{name}:probe={probe}:legacy={legacy}");
                v.push(variant(&format!("{id}:body"), &text));
                for (i, batch) in split_batches(&text).iter().enumerate() {
                    if let Some((stub, alter)) = rewrite_create_or_alter(batch) {
                        v.push(variant(&format!("{id}:batch={i}:stub"), &stub));
                        v.push(variant(&format!("{id}:batch={i}:alter"), &alter));
                    }
                }
            }
        }
    }
    v
}

#[test]
fn einvoice_install_variants_are_unchanged() {
    let found = all();
    assert!(found.len() > 100, "{} variants", found.len());
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../dl-agent-ops/pins/einvoice.variants.tsv");
    pins::check_or_write(&path, &found);
}
