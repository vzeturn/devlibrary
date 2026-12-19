//! RT-3822: every WHERE on tmpInvoice / tmpTrn / tmpPayment of the tender batches also filters by RVC, so a check
//! number reused in another RVC is never read or written.

use crate::commands::batches_money::TENDER_ADD;
use crate::commands::batches_pos_verbs as b;

/// The statements that read or write a check's rows (a WHERE on the three tmp tables), comments removed.
fn check_statements(batch: &str) -> Vec<String> {
    let code: String = batch
        .lines()
        .map(|l| l.split("--").next().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    code.split(';')
        .map(|s| s.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|s| {
            let l = s.to_ascii_lowercase();
            l.contains("where")
                && ["tmpinvoice", "tmptrn", "tmppayment"]
                    .iter()
                    .any(|t| l.contains(&format!("dbo.{t}")) || l.contains(&format!("update {t}")))
        })
        .collect()
}

#[test]
fn every_check_where_of_the_tender_batches_filters_by_rvc() {
    for (name, batch) in [
        ("TENDER_ADD", TENDER_ADD),
        ("GIFTCARD_TENDER", b::GIFTCARD_TENDER),
        ("CURRENCY_TENDER", b::CURRENCY_TENDER),
        ("TENDER_DEPOSIT", b::TENDER_DEPOSIT),
    ] {
        let statements = check_statements(batch);
        assert!(!statements.is_empty(), "{name}: no statement found");
        for s in statements {
            assert!(
                s.to_ascii_lowercase()
                    .replace("  ", " ")
                    .contains("rvc = @rvcno"),
                "{name}: a WHERE without the RVC filter: {s}"
            );
        }
    }
}
