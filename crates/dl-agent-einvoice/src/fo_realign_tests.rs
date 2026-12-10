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
    // RT-2324 task 4606: a credit no longer skips; the charge takes folio NET - credits.
    assert_eq!(
        realign_detail_to_folio(&mut credit),
        (Realign::Applied, 1199)
    );
    assert_eq!(
        (credit.detail[0].amount, credit.detail[1].amount),
        (1001, -1)
    );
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
    // An item far off its folio keeps the realign off: the ratio stays out of band and
    // the error says why, in numbers and words only.
    let mut ln = wyndham_with_zero_item();
    ln.detail[0].amount = 200000;
    let err = apportion_detail_tax(&mut [ln], &rules(false)).unwrap_err();
    assert_eq!(
        err,
        "line L1 item 29783: VAT ratio 7556/200000 not in legal band {0,5,8,10}; \
         realign: skipped out_of_band, item_net=195502, folio_net=89952, detail_net=195502, items=2"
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

// RT-2324 task 4606: credit rows. SMILE posts a credit as a negative GROSS with its VAT
// and SC as positive magnitudes; the agent divided VAT by |gross + SC| (60000 gross ->
// 57354 instead of 55556, 4444/57354 = 0.0775) and the realign skipped "credit_item".

/// A charge of NET 500000 (SC 25000, VAT 42000 = 8% of 525000) beside a credit of
/// `gross` with VAT `tax` and SC `sc`; the folio holds the signed sums.
fn charge_and_credit(charge: DetailItem, gross: i64, tax: i64, sc: i64) -> InvoiceLine {
    let credit_net = gross - tax - sc;
    line(
        "100",
        "",
        500000 - credit_net,
        42000 - tax,
        25000 - sc,
        vec![charge, item("credit", -gross, tax, sc)],
    )
}

#[test]
fn wyndham_credit_gross_backed_out_to_net_at_8() {
    // (gross, VAT, SC) -> credit NET; base NET + SC = 55556 / 47222 / 244444.
    for (gross, tax, sc, net) in [
        (60000, 4444, 2646, 52910),
        (51000, 3778, 2249, 44973),
        (264000, 19556, 11640, 232804),
    ] {
        check(
            &format!("wyndham credit {gross}"),
            rules(false),
            charge_and_credit(item("charge", 500000, 42000, 25000), gross, tax, sc),
            &[500000, -net],
            "8",
            &[42000, -tax],
        );
    }
}

#[test]
fn wyndham_credit_beside_a_misflagged_charge_is_realigned_not_skipped() {
    // The charge comes from the SQL as NET + VAT (542000, no VAT of its own); the
    // net/gross check backs SC out (517000) and the realign puts it on folio NET minus
    // the credit (500000), where it takes the folio VAT less the credit's.
    for (gross, tax, sc, net) in [
        (60000, 4444, 2646, 52910),
        (51000, 3778, 2249, 44973),
        (264000, 19556, 11640, 232804),
    ] {
        let mut lines = vec![charge_and_credit(
            item("charge", 542000, 0, 25000),
            gross,
            tax,
            sc,
        )];
        apportion_detail_tax(&mut lines, &rules(false))
            .unwrap_or_else(|e| panic!("credit {gross}: {e}"));
        let d = &lines[0].detail;
        assert_eq!((d[0].amount, d[1].amount), (500000, -net), "credit {gross}");
        assert_eq!((d[0].tax.tax_amount, d[1].tax.tax_amount), (42000, -tax));
        assert_eq!(
            (d[0].tax.tax_code.as_str(), d[1].tax.tax_code.as_str()),
            ("8", "8")
        );
        validate(lines).unwrap_or_else(|e| panic!("credit {gross}: validate: {e}"));
    }
}

#[test]
fn wyndham_live_fo_58669_credit_collects_at_8() {
    // Folio NET 61729, SC 3086, VAT 5185; charge 88184 (SC 4409, VAT 7407) and credit
    // item -30000 with VAT 2222 and SC 1323: -26455 - 1323 - 2222 = -30000.
    check(
        "FO:58669",
        rules(false),
        line(
            "100",
            "",
            61729,
            5185,
            3086,
            vec![
                item("29844", 88184, 7407, 4409),
                item("29845", -30000, 2222, 1323),
            ],
        ),
        &[88184, -26455],
        "8",
        &[7407, -2222],
    );
}

#[test]
fn credit_with_full_service_charge_keeps_its_net() {
    // SC at the standard rate on |amount|: the amount is already NET, only signs change.
    let mut d = item("c", -100000, 8400, 5000);
    super::correct_net_gross(&mut d, 0.05);
    assert_eq!(
        (d.amount, d.tax.tax_amount, d.tax.service_charge_amount),
        (-100000, -8400, -5000)
    );
}

// RT-2324 task 4606, Victory demo FO:31370: realign applied but the folio NET already
// holds its 5% SC (31500 = 30000 + 1500), so NET + SC overstates the base; the VAT is
// exactly 8% of 31500 / 189000 / 63000. The SC comes out of NET (the cloud adds it back
// for the VAT base: 30000 + 1500 = 31500 at 8% = 2520), whether the item came as
// NET - VAT - SC or as NET itself.
#[test]
fn victory_net_holding_its_service_charge_collects_at_8() {
    for (net, tax, sc) in [
        (31500, 2520, 1500),
        (189000, 15120, 9000),
        (63000, 5040, 3000),
    ] {
        for item_net in [net - tax - sc, net] {
            let name = format!("victory {net} item {item_net}");
            check(
                &name,
                rules(false),
                line("100", "", net, tax, sc, vec![item("1", item_net, tax, sc)]),
                &[net - sc],
                "8",
                &[tax],
            );
        }
        let mut lines = vec![line("100", "", net, tax, sc, vec![item("1", net, tax, sc)])];
        apportion_detail_tax(&mut lines, &rules(false)).unwrap();
        let m = &lines[0].merged;
        assert_eq!(
            (m.amount, m.unit_price),
            (net - sc, net - sc),
            "victory {net} folio"
        );
        assert_eq!(
            m.amount + m.tax.service_charge_amount,
            net,
            "victory {net} vat base"
        );
    }
}

#[test]
fn sc_inclusive_fallback_needs_the_standard_rate() {
    // SC 3000 is not 5% of 31500 - 3000: the overstated base still fails loud.
    let err = apportion_detail_tax(
        &mut [line(
            "100",
            "",
            31500,
            2520,
            3000,
            vec![item("1", 31500, 2520, 3000)],
        )],
        &rules(false),
    )
    .unwrap_err();
    assert!(
        err.contains("VAT ratio 2520/34500 not in legal band"),
        "{err}"
    );
}

// RT-2324 SG (1.4.30 canary, "realign: applied" yet out of band). A folio line mixes an
// item priced right (NET 30000, SC 1500, VAT 2520 = 8% of 31500) with items whose NET was
// backed out of an already-net price (100000 / 1.155 = 86580, SC 5000, VAT 8400 = 8% of
// 105000). Scaling every item by folio/detail (505000 / 441350 = 1.1442) moved the right
// item to 34327, so 2520 / (34327 + 1500) = 2520/35827 left the band. Only the misflagged
// items take the gap; the right one keeps its NET.
fn sg_mixed_line(folio_net: i64, misflagged: &[(i64, i64, i64)]) -> InvoiceLine {
    let mut items = vec![item("38542", 30000, 2520, 1500)];
    let (mut tax, mut sc) = (2520, 1500);
    for (k, &(net, t, s)) in misflagged.iter().enumerate() {
        items.push(item(&format!("m{k}"), net, t, s));
        tax += t;
        sc += s;
    }
    line("100", "", folio_net, tax, sc, items)
}

fn check_sg(name: &str, ln: InvoiceLine, detail_net: i64) {
    let folio_net = ln.merged.amount;
    assert_eq!(
        ln.detail.iter().map(|d| d.amount).sum::<i64>(),
        detail_net,
        "{name}"
    );
    let mut lines = vec![ln];
    assert_eq!(
        realign_detail_to_folio(&mut lines[0].clone()),
        (Realign::Applied, detail_net),
        "{name}"
    );
    apportion_detail_tax(&mut lines, &rules(false)).unwrap_or_else(|e| panic!("{name}: {e}"));
    let d = &lines[0].detail;
    assert_eq!(
        (d[0].amount, d[0].tax.tax_amount, d[0].tax.tax_code.as_str()),
        (30000, 2520, "8"),
        "{name}: right item keeps its NET"
    );
    for it in d {
        assert_eq!(it.tax.tax_code, "8", "{name}: item {}", it.line_key);
    }
    assert_eq!(
        d.iter().map(|it| it.amount).sum::<i64>(),
        folio_net,
        "{name}"
    );
    validate(lines).unwrap_or_else(|e| panic!("{name}: validate: {e}"));
}

#[test]
fn sg_fo_33025_right_item_kept_misflagged_items_realigned() {
    // line 433561: folio_net=505000 detail_net=441350 items=7.
    let m = [
        (86580, 8400, 5000),
        (86580, 8400, 5000),
        (86580, 8400, 5000),
        (86580, 8400, 5000),
        (43290, 4200, 2500),
        (21740, 2100, 1250),
    ];
    check_sg("FO:33025", sg_mixed_line(505000, &m), 441350);
}

#[test]
fn sg_fo_31370_right_item_kept_misflagged_items_realigned() {
    // line 395380: folio_net=375000 detail_net=328770 items=5.
    let m = [
        (86580, 8400, 5000),
        (86580, 8400, 5000),
        (86580, 8400, 5000),
        (39030, 3780, 2250),
    ];
    check_sg("FO:31370", sg_mixed_line(375000, &m), 328770);
}

#[test]
fn sg_item_priced_right_is_told_from_a_misflagged_one() {
    use super::carries_own_legal_vat;
    assert!(carries_own_legal_vat(&item("a", 30000, 2520, 1500)));
    assert!(carries_own_legal_vat(&item("b", 150000, 12950, 12050))); // 50-VND step
    assert!(!carries_own_legal_vat(&item("c", 86580, 8400, 5000))); // 9.17%
    assert!(!carries_own_legal_vat(&item("d", 129048, 0, 5952))); // no VAT of its own
    assert!(!carries_own_legal_vat(&item("e", -30000, 2222, 1323))); // credit
}

// RT-2324 negnet: a credit folio (refund / adjustment bill) whose item NET was backed out
// of an already-net price. Victory SG FO:35790 logged "VAT ratio 15750/134250 not in legal
// band; realign: skipped folio_net_not_positive, item_net=-126750, folio_net=-150000" and
// FO:21419 failed Validate with "merged=-30000, sum(detail)=-25980". The realign mirrors
// the credit folio, so the item takes the folio NET with its sign kept and the legal rate
// comes from |NET + SC|: an adjustment invoice whose NET + SC + VAT is the folio total.
#[test]
fn credit_folio_fo35790_realigns_with_sign_kept() {
    use crate::money::derive_fo_line_rate;
    assert!(derive_fo_line_rate(-134250, -15750).is_err());
    assert_eq!(derive_fo_line_rate(-157500, -15750), Ok(10));
    // SMILE posts the credit's VAT and SC as positive magnitudes.
    let ln = line(
        "100",
        "",
        -150000,
        -15750,
        -7500,
        vec![item("1", -126750, 15750, 7500)],
    );
    check(
        "FO:35790",
        rules(false),
        ln.clone(),
        &[-150000],
        "10",
        &[-15750],
    );
    let mut lines = vec![ln];
    apportion_detail_tax(&mut lines, &rules(false)).unwrap();
    let d = &lines[0].detail[0];
    assert_eq!(d.tax.service_charge_amount, -7500);
    assert_eq!(
        d.amount + d.tax.service_charge_amount + d.tax.tax_amount,
        -173250
    );
}

#[test]
fn credit_folio_fo21419_passes_validate() {
    use crate::money::derive_fo_line_rate;
    assert_eq!(derive_fo_line_rate(-31500, -2520), Ok(8));
    let ln = line(
        "100",
        "",
        -30000,
        -2520,
        -1500,
        vec![item("1", -25980, 2520, 1500)],
    );
    // Before the fix VAT 2520/27480 still read 8%, so only Validate caught it.
    check(
        "FO:21419",
        rules(false),
        ln.clone(),
        &[-30000],
        "8",
        &[-2520],
    );
    let mut lines = vec![ln];
    apportion_detail_tax(&mut lines, &rules(false)).unwrap();
    let d = &lines[0].detail[0];
    assert_eq!(d.tax.service_charge_amount, -1500);
    assert_eq!(
        d.amount + d.tax.service_charge_amount + d.tax.tax_amount,
        -34020
    );
}

// A multi-item credit folio where one item already carries its own legal VAT (10% of
// 50000 + SC 2500, posted as positive magnitudes): its buckets are signed by
// correct_credit_net_gross first, so the mirrored realign keeps it and the other item
// takes the rest of the folio NET.
#[test]
fn credit_folio_keeps_item_with_own_legal_vat() {
    let ln = line(
        "100",
        "",
        -100000,
        -10500,
        -5000,
        // Item 2 is misflagged gross (50000 / 1.155 = 43290) and, like the moved items of
        // FO:33025, carries its own VAT and SC: realign moves only its NET.
        vec![item("1", -50000, 5250, 2500), item("2", -43290, 5250, 2500)],
    );
    check(
        "credit-kept",
        rules(false),
        ln,
        &[-50000, -50000],
        "10",
        &[-5250, -5250],
    );
}

#[test]
fn credit_folio_realign_outcomes() {
    let mut ln = line("100", "", -150000, 0, 0, vec![item("1", -126750, 0, 0)]);
    assert_eq!(
        realign_detail_to_folio(&mut ln),
        (Realign::Applied, -126750)
    );
    assert_eq!((ln.merged.amount, ln.detail[0].amount), (-150000, -150000));
    // A zero item keeps 0; qty 2 keeps the unit price signed with the NET.
    let mut two = line(
        "100",
        "",
        -1000,
        0,
        0,
        vec![item("1", -850, 0, 0), item("2", 0, 0, 0)],
    );
    two.detail[0].qty = 2.0;
    assert_eq!(realign_detail_to_folio(&mut two), (Realign::Applied, -850));
    assert_eq!(
        (
            two.detail[0].amount,
            two.detail[0].unit_price,
            two.detail[1].amount
        ),
        (-1000, -500, 0)
    );
    let mut far = line("100", "", -1000, 0, 0, vec![item("1", -400, 0, 0)]);
    assert_eq!(
        realign_detail_to_folio(&mut far),
        (Realign::OutOfBand, -400)
    );
    assert_eq!(far.detail[0].amount, -400);
    // An odd credit NET over qty 2 rounds the unit price away from zero, as the charge does.
    let mut odd = line("100", "", -1001, 0, 0, vec![item("1", -851, 0, 0)]);
    odd.detail[0].qty = 2.0;
    assert_eq!(realign_detail_to_folio(&mut odd), (Realign::Applied, -851));
    assert_eq!(
        (odd.detail[0].amount, odd.detail[0].unit_price),
        (-1001, -501)
    );
    let mut snapped = line("100", "", -1000, 0, 0, vec![item("1", -1001, 0, 0)]);
    assert_eq!(
        realign_detail_to_folio(&mut snapped),
        (Realign::WithinRounding, -1001)
    );
    let mut mixed = line(
        "100",
        "",
        -1000,
        0,
        0,
        vec![item("1", -1200, 0, 0), item("2", 100, 0, 0)],
    );
    // RT-2324 s2: a mixed credit folio now realigns by signed weight (fo_net.rs).
    assert_eq!(realign_detail_to_folio(&mut mixed).0, Realign::Applied);
    let nets: Vec<i64> = mixed.detail.iter().map(|d| d.amount).collect();
    assert_eq!(
        (nets.iter().sum::<i64>(), nets[0] < 0, nets[1] > 0),
        (-1000, true, true)
    );
}
