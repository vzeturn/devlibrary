//! The sha256 pins of every SQL text the four SQL-bearing module crates ship (RT-2055 R1).
//!
//! Regenerate on purpose with `DL_WRITE_PINS=1 cargo test -p dl-agent-ops --test sql_pins`;
//! otherwise any changed, new or missing text fails. Builder variants are pinned by the
//! module crates' own `sql_variants` tests (same directory, `*.variants.tsv`).

use std::path::{Path, PathBuf};

use dl_agent_ops::pins::{self, Found};

fn crates() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn pin_file(module: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("pins")
        .join(format!("{module}.tsv"))
}

fn count(found: &[Found], kind: &str) -> usize {
    found.iter().filter(|f| f.kind == kind).count()
}

fn rust(root: &Path) -> Vec<Found> {
    pins::scan_dir(root, "src").expect("scan the module sources")
}

fn arrival() -> Vec<Found> {
    let root = crates().join("dl-agent-arrival");
    let mut f = rust(&root);
    let bundle = std::fs::read_to_string(root.join("assets/pms-procedures.sql")).unwrap();
    f.extend(pins::split_procedures(&bundle, "arrival:"));
    f
}

fn einvoice() -> Vec<Found> {
    let root = crates().join("dl-agent-einvoice");
    let mut f = rust(&root);
    f.extend(pins::sql_files(&root, "sql").unwrap());
    f
}

fn membership() -> Vec<Found> {
    rust(&crates().join("dl-agent-membership"))
}

/// The module's shipped SQL: `e2e/` is test-only code that builds the test database.
fn hotellink() -> Vec<Found> {
    let mut f = rust(&crates().join("dl-agent-hotellink"));
    // `sql_variants.rs` is test-only code that builds the pinned variants.
    f.retain(|x| !x.id.starts_with("src/e2e/") && !x.id.starts_with("src/sql_variants.rs"));
    f
}

fn pda_sync() -> Vec<Found> {
    let root = crates().join("dl-agent-pda-sync");
    let mut f = rust(&root);
    f.extend(pins::sql_files(&root, "assets/sql").unwrap());
    f
}

#[test]
fn arrival_sql_is_unchanged() {
    let f = arrival();
    assert_eq!(
        count(&f, "proc"),
        91,
        "the arrival bundle has 91 procedures"
    );
    pins::check_or_write(&pin_file("arrival"), &f);
}

#[test]
fn einvoice_sql_is_unchanged() {
    let f = einvoice();
    assert!(count(&f, "file") >= 9, "the einvoice sql/ assets");
    pins::check_or_write(&pin_file("einvoice"), &f);
}

#[test]
fn membership_sql_is_unchanged() {
    pins::check_or_write(&pin_file("membership"), &membership());
}

#[test]
fn hotellink_sql_is_unchanged() {
    pins::check_or_write(&pin_file("hotellink"), &hotellink());
}

#[test]
fn pda_sync_sql_is_unchanged() {
    let f = pda_sync();
    assert!(count(&f, "file") >= 30, "the pda-sync assets/sql scripts");
    pins::check_or_write(&pin_file("pda-sync"), &f);
}

/// Every `include_str!` of a `.sql` file in a module's sources is a pinned asset: a new
/// embedded script cannot slip in unpinned.
#[test]
fn every_embedded_sql_asset_is_pinned() {
    for (krate, found) in [
        ("dl-agent-arrival", arrival()),
        ("dl-agent-einvoice", einvoice()),
        ("dl-agent-membership", membership()),
        ("dl-agent-hotellink", hotellink()),
        ("dl-agent-pda-sync", pda_sync()),
    ] {
        let root = crates().join(krate);
        let mut files = Vec::new();
        collect_rs(&root.join("src"), &mut files);
        for f in files {
            let src = std::fs::read_to_string(&f).unwrap();
            for part in src.split("include_str!(\"").skip(1) {
                let path = part.split('"').next().unwrap();
                // A test fixture (the SMILE schema the SQL tests apply) is not shipped SQL.
                if !path.ends_with(".sql") || path.contains("tests/fixtures/") {
                    continue;
                }
                let name = path.trim_start_matches("../");
                let pinned = found.iter().any(|x| x.kind == "file" && x.id == name)
                    || (krate == "dl-agent-arrival"
                        && name == "assets/pms-procedures.sql"
                        && found.iter().any(|x| x.kind == "proc"));
                assert!(pinned, "{krate} embeds {name} but it is not pinned");
            }
        }
    }
}

fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            collect_rs(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn a_changed_text_is_caught() {
    // The guard itself: the same pins refuse one edited statement.
    let mut f = membership();
    let i = f
        .iter()
        .position(|x| x.kind == "lit" && x.text.contains("SELECT"))
        .unwrap();
    f[i].text.push_str(" -- edited");
    let pinned = std::fs::read_to_string(pin_file("membership"));
    if let Ok(pinned) = pinned {
        let d = pins::diff(&pins::parse(&pinned), &f);
        assert!(!d.is_empty(), "an edited statement must fail the pin");
    }
}
