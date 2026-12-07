//! RT-2324 (port of the Go agent's RT-2081 fix): FO detail items whose NET is off
//! their folio charge because `ItemGroup.IsPriceNet` is wrong on the install. The
//! item VAT ratio then leaves the legal band (~0.0775 Wyndham, ~0.117 Victory) or
//! the bill fails Validate on Σ detail != merged. Cases mirror
//! `fo_detail_realign_test.go` (azolo-einvoice 214e071a).

use super::{apportion_detail_tax, realign_detail_to_folio};
use crate::config::Rules;
use crate::domain::{CollectedInvoice, DetailItem, InvoiceLine, MergedLine, TaxBreakdown};

fn line(
    trn: &str,
    rate_label: &str,
    net: i64,
    tax: i64,
    sc: i64,
    items: Vec<DetailItem>,
) -> InvoiceLine {
    InvoiceLine {
        merged: MergedLine {
            line_key: "L1".into(),
            trn_code: trn.into(),
            amount: net,
            tax_rate: rate_label.into(),
            tax: TaxBreakdown {
                tax_amount: tax,
                service_charge_amount: sc,
                ..TaxBreakdown::default()
            },
            ..MergedLine::default()
        },
        detail: items,
        origin: None,
    }
}

fn item(key: &str, amount: i64, tax: i64, sc: i64) -> DetailItem {
    DetailItem {
        line_key: key.into(),
        qty: 1.0,
        unit_price: amount,
        amount,
        tax: TaxBreakdown {
            tax_amount: tax,
            service_charge_amount: sc,
            ..TaxBreakdown::default()
        },
        ..DetailItem::default()
    }
}

fn rules(recalc: bool) -> Rules {
    Rules {
        recalc_tax_into_sc: recalc,
        fo_exempt_codes: Vec::new(),
        standard_service_charge_rate: 0.05,
    }
}

fn validate(lines: Vec<InvoiceLine>) -> Result<(), String> {
    CollectedInvoice {
        source: "FO".into(),
        source_ref: "FO:t".into(),
        lines,
        ..CollectedInvoice::default()
    }
    .validate()
}

fn check(
    name: &str,
    rules: Rules,
    ln: InvoiceLine,
    want_net: &[i64],
    want_rate: &str,
    want_tax: &[i64],
) {
    let mut lines = vec![ln];
    apportion_detail_tax(&mut lines, &rules).unwrap_or_else(|e| panic!("{name}: {e}"));
    for (j, d) in lines[0].detail.iter().enumerate() {
        assert_eq!(d.amount, want_net[j], "{name}: item {j} net");
        assert_eq!(
            d.unit_price, want_net[j],
            "{name}: item {j} unit price (qty 1)"
        );
        assert_eq!(d.tax.tax_code, want_rate, "{name}: item {j} rate");
        assert_eq!(d.tax.tax_amount, want_tax[j], "{name}: item {j} VAT");
    }
    validate(lines).unwrap_or_else(|e| panic!("{name}: validate: {e}"));
}

#[test]
fn wyndham_gross_item_without_vat_sc_taken_twice() {
    // Ratio ~0.0775: SC backed out of the gross price by the SQL (135000 - 5952) and
    // again by the net/gross check. Folio: net 119048, SC 5952, VAT 10000 (8%).
    check(
        "wyndham",
        rules(false),
        line(
            "100",
            "",
            119048,
            10000,
            5952,
            vec![item("1", 129048, 0, 5952)],
        ),
        &[119048],
        "8",
        &[10000],
    );
}

#[test]
fn victory_net_item_flagged_gross_10_percent() {
    // Ratio ~0.117: VAT 2625 and SC 1250 backed out of an already-net 25000.
    check(
        "victory 10%",
        rules(true),
        line(
            "200",
            "0.100000",
            25000,
            2625,
            1250,
            vec![item("1", 21125, 2625, 1250)],
        ),
        &[25000],
        "10",
        &[2625],
    );
}

#[test]
fn victory_net_item_flagged_gross_8_percent() {
    // In band at 8%, but Σ detail (21650) != merged (25000) failed Validate.
    check(
        "victory 8%",
        rules(true),
        line(
            "200",
            "0.080000",
            25000,
            2100,
            1250,
            vec![item("1", 21650, 2100, 1250)],
        ),
        &[25000],
        "8",
        &[2100],
    );
}

#[test]
fn two_net_items_flagged_gross_split_in_proportion() {
    check(
        "two items",
        rules(true),
        line(
            "200",
            "0.100000",
            60000,
            6300,
            3000,
            vec![item("1", 21125, 2625, 1250), item("2", 29575, 3675, 1750)],
        ),
        &[25000, 35000],
        "10",
        &[2625, 3675],
    );
}

#[test]
fn far_off_detail_still_fails_loud() {
    // 40% of the folio charge is a real discrepancy, not a net/gross call.
    let mut lines = vec![line(
        "100",
        "",
        100000,
        8400,
        5000,
        vec![item("1", 40000, 0, 0)],
    )];
    let res = apportion_detail_tax(&mut lines, &rules(false));
    assert_eq!(lines[0].detail[0].amount, 40000, "far-off detail was moved");
    let res = res.and_then(|()| validate(lines));
    assert!(
        res.is_err(),
        "want a fail-loud error for a detail at 40% of its folio charge"
    );
}

#[test]
fn detail_on_or_within_rounding_of_folio_is_left_alone() {
    // Equal to the folio net, and within ±n (n = 2 items): no realign.
    for items in [
        vec![item("1", 60000, 0, 0), item("2", 40000, 0, 0)],
        vec![item("1", 59999, 0, 0), item("2", 40000, 0, 0)],
        vec![item("1", 60001, 0, 0), item("2", 40001, 0, 0)],
    ] {
        let mut ln = line("200", "", 100000, 0, 0, items);
        let before = ln.clone();
        realign_detail_to_folio(&mut ln);
        assert_eq!(ln, before, "net and unit price must stay unchanged");
    }
}

#[test]
fn three_items_with_rounding_remainder_sum_exactly_to_folio() {
    // 90% of the folio: in band; 100000 over three equal weights leaves 1 VND over.
    let mut ln = line(
        "200",
        "",
        100000,
        0,
        0,
        vec![
            item("1", 30000, 0, 0),
            item("2", 30000, 0, 0),
            item("3", 30000, 0, 0),
        ],
    );
    realign_detail_to_folio(&mut ln);
    let nets: Vec<i64> = ln.detail.iter().map(|d| d.amount).collect();
    assert_eq!(nets, vec![33334, 33333, 33333]);
    assert_eq!(nets.iter().sum::<i64>(), 100000);
    for d in &ln.detail {
        assert_eq!(d.unit_price, d.amount, "unit price follows net (qty 1)");
    }
}
