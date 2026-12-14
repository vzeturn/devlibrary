//! RT-3230: `MONEY_GRANTS` drives both the order-grants probe (the service's self-repair)
//! and the exists check of script 180 (whether the bootstrap re-runs it). A grant the script
//! makes but the list leaves out is never applied to a store enrolled before it: Cancel bill
//! failed there with `SQL_GRANTS_MISSING` on `InvoiceCxl.PaymentInfo`.

use dl_agent_pda_sync::bootstrap::admin::MONEY_GRANTS;
use dl_agent_pda_sync::bootstrap::read_script;

/// The `(table, permission, column)` rows of the script's grant table.
fn script_rows(script: &str) -> Vec<(String, String, Option<String>)> {
    let quoted = |s: &str| {
        s.trim()
            .strip_prefix("N'")
            .and_then(|s| s.strip_suffix('\''))
            .map(str::to_owned)
    };
    script
        .lines()
        .filter_map(|line| {
            let row = line.trim().strip_prefix('(')?;
            let row = &row[..row.find(')')?];
            let mut parts = row.split(',');
            let table = quoted(parts.next()?)?;
            let permission = quoted(parts.next()?)?;
            Some((table, permission, quoted(parts.next()?)))
        })
        .collect()
}

#[test]
fn every_grant_of_script_180_is_probed() {
    let rows = script_rows(read_script("Sql.180_money_grants.sql").unwrap());
    assert!(rows.len() > 20, "the script's grant table was not read");
    let unlisted: Vec<_> = rows
        .iter()
        .filter(|(table, permission, column)| {
            !MONEY_GRANTS.iter().any(|(t, p, columns)| {
                t == table
                    && p == permission
                    && column.as_deref().is_none_or(|c| columns.contains(&c))
            })
        })
        .collect();
    assert!(
        unlisted.is_empty(),
        "granted but never probed: {unlisted:?}"
    );
}

/// A whole-table grant of the script covers the columns the list probes one by one; the
/// cancel batches write these three.
#[test]
fn the_cancelled_bill_columns_are_probed() {
    for column in ["PaymentMode", "PaymentInfo", "CloseBy"] {
        assert!(
            MONEY_GRANTS
                .iter()
                .any(|(t, p, c)| *t == "InvoiceCxl" && *p == "UPDATE" && c.contains(&column)),
            "UPDATE InvoiceCxl({column}) is not probed"
        );
    }
}
