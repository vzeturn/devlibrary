//! RT-2324 (port of the Go agent's RT-2081 fix): FO detail items whose NET is off
//! their folio charge because `ItemGroup.IsPriceNet` is wrong on the install. The
//! item VAT ratio then leaves the legal band (~0.0775 Wyndham, ~0.117 Victory) or
//! the bill fails Validate on Σ detail != merged. Cases mirror
//! `fo_detail_realign_test.go` (azolo-einvoice 214e071a).

use super::{Realign, apportion_detail_tax, realign_detail_to_folio};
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

// RT-2324b: Wyndham FO:58653 still failed on 1.4.24 with "VAT ratio 7556/97503" and
// no realign warn. 7556/97503 = 0.07749 is exactly 0.084/1.084, the single-item
// Wyndham shape (SC backed out twice, VAT left inside the item NET), so every priced
// item under the charge carried the shift and the realign was skipped by a guard. The
// only guard consistent with an exact ratio is a zero-NET item under the same charge
// (a free modifier or comp line): it gets no tax share, so the priced item's ratio is
// unchanged, while Go's `Amount <= 0` return blocked the realign.

/// Folio at 8% with 5% SC: net 89952, SC 4498, VAT 7556 (8% of 94450). The priced
/// item comes from the SQL as gross - SC = 97508; the net/gross check backs SC out
/// again (93010), so its ratio is 7556/97508 = 0.07749 before the realign.
fn wyndham_with_zero_item() -> InvoiceLine {
    line(
        "100",
        "",
        89952,
        7556,
        4498,
        vec![item("29783", 97508, 0, 4498), item("29784", 0, 0, 0)],
    )
}

#[test]
fn wyndham_zero_net_item_no_longer_blocks_realign() {
    let mut lines = vec![wyndham_with_zero_item()];
    apportion_detail_tax(&mut lines, &rules(false)).unwrap_or_else(|e| panic!("{e}"));
    let d = &lines[0].detail;
    assert_eq!((d[0].amount, d[0].unit_price), (89952, 89952));
    assert_eq!(d[0].tax.tax_code, "8");
    assert_eq!(d[0].tax.tax_amount, 7556);
    assert_eq!(
        (d[1].amount, d[1].tax.tax_amount),
        (0, 0),
        "zero item stays 0"
    );
    validate(lines).unwrap_or_else(|e| panic!("validate: {e}"));
}

#[test]
fn realign_outcome_words() {
    let mut ln = wyndham_with_zero_item();
    ln.detail[0].amount = 93010; // after the net/gross check
    assert_eq!(realign_detail_to_folio(&mut ln), (Realign::Applied, 93010));
    let mut credit = line(
        "100",
        "",
        1000,
        0,
        0,
        vec![item("1", 1200, 0, 0), item("2", -1, 0, 0)],
    );
    assert_eq!(realign_detail_to_folio(&mut credit).0, Realign::CreditItem);
    let mut neg = line("100", "", -1000, 0, 0, vec![item("1", 1200, 0, 0)]);
    assert_eq!(
        realign_detail_to_folio(&mut neg).0,
        Realign::FolioNotPositive
    );
    let mut far = line("100", "", 1000, 0, 0, vec![item("1", 400, 0, 0)]);
    assert_eq!(realign_detail_to_folio(&mut far), (Realign::OutOfBand, 400));
}

#[test]
fn band_error_names_the_realign_outcome() {
    // A credit item under the charge keeps the realign off: the Wyndham ratio stays
    // out of band and the error says why, in numbers and words only.
    let mut ln = wyndham_with_zero_item();
    ln.detail[1].amount = -1;
    let err = apportion_detail_tax(&mut [ln], &rules(false)).unwrap_err();
    assert_eq!(
        err,
        "line L1 item 29783: VAT ratio 7556/97508 not in legal band {0,5,8,10}; \
         realign: skipped credit_item, item_net=93010, folio_net=89952, detail_net=93009, items=2"
    );
}

#[test]
fn truly_out_of_band_ratio_still_fails_loud() {
    // 30/100 is a real 30% ratio, not a net/gross shift: still an error.
    let err = apportion_detail_tax(
        &mut [line("100", "", 100, 30, 0, vec![item("1", 100, 0, 0)])],
        &rules(false),
    )
    .unwrap_err();
    assert_eq!(
        err,
        "line L1 item 1: VAT ratio 30/100 not in legal band {0,5,8,10}; \
         realign: skipped within_rounding, item_net=100, folio_net=100, detail_net=100, items=1"
    );
}

/// RT-2324b, brief numbers: the live error "VAT ratio 7556/97503" (FO:58653 line
/// 431710 item 29783). Folio: net 89947, SC 4503, VAT 7556 (8% of 94450). The priced
/// item comes as 97503 (gross - SC) with a zero item beside it; the net/gross check
/// backs SC out again (93000), so the item base is 93000 + 4503 = 97503. Go's
/// `deriveLegalRate` refuses that ratio on its own (see money.rs); the bill collects
/// because the realign puts the item back on the folio net first.
#[test]
fn wyndham_live_ratio_7556_over_97503_collects_at_8() {
    let mut lines = vec![line(
        "100",
        "",
        89947,
        7556,
        4503,
        vec![item("29783", 97503, 0, 4503), item("29784", 0, 0, 0)],
    )];
    apportion_detail_tax(&mut lines, &rules(false)).unwrap_or_else(|e| panic!("{e}"));
    let d = &lines[0].detail;
    assert_eq!(d[0].amount, 89947);
    assert_eq!(
        (d[0].tax.tax_code.as_str(), d[0].tax.tax_amount),
        ("8", 7556)
    );
    assert_eq!(d[0].tax.service_charge_amount, 4503);
    validate(lines).unwrap_or_else(|e| panic!("validate: {e}"));
}

/// RT-2324b, Victory ratio 1545/13174 (~0.117): folio net 14719, SC 731, VAT 1545
/// (10% of 15450); the item came with VAT and SC backed out of an already-net price
/// (12443), so its base is 12443 + 731 = 13174. Realigned, it collects at 10%.
#[test]
fn victory_ratio_1545_over_13174_collects_at_10() {
    check(
        "victory 1545/13174",
        rules(true),
        line(
            "200",
            "0.100000",
            14719,
            1545,
            731,
            vec![item("1", 12443, 1545, 731)],
        ),
        &[14719],
        "10",
        &[1545],
    );
}
