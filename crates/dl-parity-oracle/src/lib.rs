//! The POS WIN parity oracle of ADR 0244 (RT-2195): one database snapshot per branch of a
//! scenario ([`snapshot`]), then a table-by-table, column-by-column diff of two snapshots
//! ([`diff`]) under the reasoned rules of an `oracle-ignore.toml` ([`rules`]).
//!
//! Exit codes of the `parity-oracle` binary follow `tools/report-parity/compare.mjs`:
//! 0 = equal, 1 = differences, 2 = error.

pub mod diff;
pub mod error;
pub mod model;
pub mod pg_import;
pub mod report;
pub mod rules;
pub mod snapshot;
mod toml;
pub mod value;

pub use diff::{Report, TableDiff, compare};
pub use error::Error;
pub use model::{Column, Snapshot, Table};
pub use rules::Rules;

/// Exit code: no difference.
pub const EXIT_EQUAL: i32 = 0;
/// Exit code: at least one difference.
pub const EXIT_DIFFERENT: i32 = 1;
/// Exit code: the run failed (bad rules, unreadable snapshot, SQL error).
pub const EXIT_ERROR: i32 = 2;

/// The exit code of a diff outcome.
pub fn exit_code(outcome: &Result<Report, Error>) -> i32 {
    match outcome {
        Ok(r) if r.differences() == 0 => EXIT_EQUAL,
        Ok(_) => EXIT_DIFFERENT,
        Err(_) => EXIT_ERROR,
    }
}

/// Loads two snapshot directories and the optional rules file, diffs them and writes
/// `report.json` + `report.md` into `out`.
pub fn run_diff(
    a: &std::path::Path,
    b: &std::path::Path,
    rules: Option<&std::path::Path>,
    out: &std::path::Path,
) -> Result<Report, Error> {
    let rules = match rules {
        Some(p) => Rules::load(p)?,
        None => Rules::default(),
    };
    let a = snapshot::load(a)?;
    let b = snapshot::load(b)?;
    let r = compare(&a, &b, &rules)?;
    report::write(&r, out)?;
    Ok(r)
}
