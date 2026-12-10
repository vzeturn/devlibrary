//! The NET a FO detail row is priced on (RT-2324 task 4606): the net/gross check of
//! `CorrectDetailNetGross` extended to credit rows, the weights a folio bucket is split by,
//! and the rate of a NET that already holds its service charge.

use super::{Realign, SC_RATE_TOLERANCE, in_realign_band, realign_charge};
use crate::config::Rules;
use crate::domain::{DetailItem, InvoiceLine, MergedLine, TaxBreakdown};
use crate::log::{self, V};
use crate::money::{abs64, apportion, derive_legal_rate};

/// Takes the service charge out of a folio NET that already holds it (RT-2324 task 4606,
/// Victory demo FO:31370: NET 31500 = 30000 + SC 1500, VAT 2520 = 8% of 31500, so
/// NET + SC = 33000 gives 0.0764). The cloud adds SC to NET for the VAT base, so NET must
/// be 30000, not 31500 relabelled at 8%. Only when NET + SC is off every legal rate, the
/// SC is the standard rate of NET - SC within the tolerance, and NET alone gives a legal
/// non-zero rate. Returns whether NET changed.
pub(super) fn take_out_inclusive_sc(m: &mut MergedLine, rules: &Rules) -> bool {
    let sc = m.tax.service_charge_amount;
    if rules.is_exempt_code(&m.trn_code)
        || derive_legal_rate(m.amount + sc, m.tax.tax_amount).is_ok()
        || sc_inclusive_rate(m.amount, &m.tax, rules).is_none()
    {
        return false;
    }
    log::warn(
        "agent: fo folio net holds its service charge, taken out of the vat base",
        &[
            ("line_key", V::S(&m.line_key)),
            ("folio_net", V::I(m.amount)),
            ("service_charge", V::I(sc)),
        ],
    );
    m.amount -= sc;
    m.unit_price = if m.qty > 0.0 {
        m.unit_price - (sc as f64 / m.qty).round() as i64
    } else {
        m.amount
    };
    true
}

/// Whether NET holds its SC: the SC is the standard rate of NET - SC within the tolerance
/// and NET alone gives a legal non-zero rate.
fn sc_inclusive_rate(sub_amount: i64, t: &TaxBreakdown, rules: &Rules) -> Option<i64> {
    let rate = rules.standard_service_charge_rate;
    let net = abs64(sub_amount);
    let sc = abs64(t.service_charge_amount);
    if rate <= 0.0 || sc == 0 || net <= sc || (sub_amount < 0) != (t.service_charge_amount < 0) {
        return None;
    }
    let expected = (net - sc) as f64 * rate;
    if (sc as f64 - expected).abs() > expected * SC_RATE_TOLERANCE + 1.0 {
        return None;
    }
    match derive_legal_rate(sub_amount, t.tax_amount) {
        Ok(r) if r > 0 => Some(r),
        _ => None,
    }
}

/// `CorrectDetailNetGross`, extended to credit rows (RT-2324 task 4606).
///
/// A credit row (negative amount) is posted by SMILE with its VAT and SC as positive
/// magnitudes and, on an item group flagged net, its amount still gross: Wyndham FO:58669
/// item 29845 came as -30000 with VAT 2222 and SC 1323 (-26455 + -1323 + -2222 = -30000),
/// so the agent divided 2222 by |-30000 + 1323| = 28677 (ratio 0.0775). The credit's buckets
/// take its sign, and when its SC is short of the standard rate on |amount| the same
/// tolerance as for a charge says the amount is gross, so VAT, STax and SC come out of it.
pub(super) fn correct_net_gross(d: &mut DetailItem, rate: f64) {
    if d.amount < 0 {
        correct_credit_net_gross(d, rate);
        return;
    }
    if rate <= 0.0 || d.amount <= 0 || d.tax.service_charge_amount <= 0 {
        return;
    }
    let expected = d.amount as f64 * rate;
    let actual = d.tax.service_charge_amount as f64;
    if actual >= expected * (1.0 - SC_RATE_TOLERANCE) {
        return;
    }
    let deduction = d.tax.tax_amount + d.tax.stax_amount + d.tax.service_charge_amount;
    if deduction <= 0 || deduction >= d.amount {
        return;
    }
    d.amount -= deduction;
    if d.qty > 0.0 {
        d.unit_price -= (deduction as f64 / d.qty + 0.5) as i64;
    } else {
        d.unit_price = d.amount;
    }
}

/// The credit-row half of [`correct_net_gross`]: buckets signed like the amount, then
/// a gross amount backed out to net (toward zero).
pub(super) fn correct_credit_net_gross(d: &mut DetailItem, rate: f64) {
    for b in [
        &mut d.tax.tax_amount,
        &mut d.tax.stax_amount,
        &mut d.tax.service_charge_amount,
    ] {
        *b = -abs64(*b);
    }
    let gross = abs64(d.amount);
    let sc = abs64(d.tax.service_charge_amount);
    if rate <= 0.0 || sc == 0 {
        return;
    }
    let expected = gross as f64 * rate;
    if sc as f64 >= expected * (1.0 - SC_RATE_TOLERANCE) {
        return;
    }
    let deduction = abs64(d.tax.tax_amount) + abs64(d.tax.stax_amount) + sc;
    if deduction >= gross {
        return;
    }
    d.amount += deduction;
    if d.qty > 0.0 {
        d.unit_price += (deduction as f64 / d.qty + 0.5) as i64;
    } else {
        d.unit_price = d.amount;
    }
}

/// The weights a folio bucket is split by: the item NETs. A line that mixes charges and
/// credits splits by the signed NETs (RT-2324 task 4606), so a credit takes a negative
/// share; |NET| (Go's rule) would hand it a positive one. Same-sign lines, and a mixed
/// line whose NETs cancel, keep |NET|.
pub(super) fn split_weights(detail: &[DetailItem]) -> Vec<i64> {
    let mixed = detail.iter().any(|d| d.amount < 0) && detail.iter().any(|d| d.amount > 0);
    let signed: i64 = detail.iter().map(|d| d.amount).sum();
    if mixed && signed != 0 {
        detail.iter().map(|d| d.amount).collect()
    } else {
        detail.iter().map(|d| abs64(d.amount)).collect()
    }
}

/// Most Σ|item NET| / |Σ item NET| a mixed credit folio realigns at (FO:32700 is 2.43).
const MAX_MIXED_GROSS_RATIO: i64 = 3;

/// The realign of a credit folio (folio NET < 0 and Σ detail NET < 0, RT-2324 negnet).
/// Every item a credit (Victory SG FO:35790): mirrored, realigned as the charge it
/// mirrors, mirrored back. Charges and credits mixed (FO:32700: folio -35000, items 21125
/// and -50700, both 0.845 of 25000 and -60000): every item takes the folio NET in
/// proportion to its signed NET when Σ detail / folio is inside the realign band, so a
/// charge stays a charge, a credit stays a credit and its unit price follows. The item
/// buckets are left to the apportion that follows. Returns the outcome and Σ detail NET
/// before the realign.
pub(super) fn realign_credit_folio(ln: &mut InvoiceLine, sum: i64) -> (Realign, i64) {
    if ln.detail.iter().all(|d| d.amount <= 0) {
        mirror_line(ln);
        let (outcome, mirrored_sum) = realign_charge(ln, -1);
        mirror_line(ln);
        return (outcome, -mirrored_sum);
    }
    let n = ln.detail.len() as i64;
    let merged = ln.merged.amount;
    if (-n..=n).contains(&(merged - sum)) {
        return (Realign::WithinRounding, sum); // already snapped
    }
    if !in_realign_band(-sum, -merged) {
        return (Realign::OutOfBand, sum); // a real discrepancy: Validate fails loud on it
    }
    // Charges and credits that nearly cancel: a small gap on Σ would rescale every item by
    // up to a quarter (folio -600 over 100000 and -100500). Not a net/gross setting.
    let gross: i64 = ln.detail.iter().map(|d| abs64(d.amount)).sum();
    if gross > MAX_MIXED_GROSS_RATIO * abs64(sum) {
        return (Realign::OutOfBand, sum);
    }
    let weights: Vec<i64> = ln.detail.iter().map(|d| d.amount).collect();
    let Ok(shares) = apportion(merged, &weights) else {
        return (Realign::OutOfBand, sum); // unreachable: Σ weights = sum < 0
    };
    for (d, s) in ln.detail.iter_mut().zip(shares) {
        d.amount = s;
        d.unit_price = if d.qty > 0.0 {
            s.signum() * (abs64(s) as f64 / d.qty + 0.5) as i64
        } else {
            s
        };
    }
    log::warn(
        "agent: fo credit folio realigned to folio net by signed item weight (item group net/gross setting disagrees with the folio)",
        &[
            ("line_key", V::S(&ln.merged.line_key)),
            ("folio_net", V::I(merged)),
            ("detail_net", V::I(sum)),
            ("items", V::I(n)),
        ],
    );
    (Realign::Applied, sum)
}

/// Negates a line's folio NET and each detail item's NET, unit price and buckets, so a
/// credit folio realigns as the charge it mirrors (RT-2324 negnet). It is its own inverse.
fn mirror_line(ln: &mut InvoiceLine) {
    ln.merged.amount = -ln.merged.amount;
    for d in &mut ln.detail {
        d.amount = -d.amount;
        d.unit_price = -d.unit_price;
        for b in [
            &mut d.tax.tax_amount,
            &mut d.tax.stax_amount,
            &mut d.tax.service_charge_amount,
        ] {
            *b = -*b;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Realign, apportion_detail_tax, realign_detail_to_folio};
    use crate::config::Rules;
    use crate::domain::{DetailItem, InvoiceLine, MergedLine, TaxBreakdown};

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

    fn line(net: i64, tax: i64, sc: i64, items: Vec<DetailItem>) -> InvoiceLine {
        InvoiceLine {
            merged: MergedLine {
                line_key: "426972".into(),
                trn_code: "100".into(),
                amount: net,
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

    fn rules() -> Rules {
        Rules {
            recalc_tax_into_sc: false,
            fo_exempt_codes: Vec::new(),
            standard_service_charge_rate: 0.05,
        }
    }

    // RT-2324 s2, Victory SG FO:32700 (hub fp c109db3cb142a163): a credit folio NET -35000
    // over a charge item 21125 (VAT 2625, SC 1250: 2625/22375 is off every legal rate) and
    // a credit item -50700, Σ -29575. Both items are 0.845 of 25000 and -60000; realigned
    // by signed weight they are exactly that, and 2625 / (25000 + 1250) is 10%. The log
    // gave the folio NET, the charge item and Σ; the credit's buckets (-6300 / -3000, 10%
    // of -60000 and 5%) and the folio's (-3675 / -1750) are the shape those numbers imply.
    fn fo32700() -> InvoiceLine {
        line(
            -35000,
            -3675,
            -1750,
            vec![
                item("38171", 21125, 2625, 1250),
                item("38172", -50700, -6300, -3000),
            ],
        )
    }

    #[test]
    fn mixed_credit_folio_fo32700_is_realigned_by_signed_weight() {
        let mut lines = vec![fo32700()];
        apportion_detail_tax(&mut lines, &rules()).unwrap();
        let ln = &lines[0];
        let nets: Vec<i64> = ln.detail.iter().map(|d| d.amount).collect();
        assert_eq!(nets, [25000, -60000]);
        let prices: Vec<i64> = ln.detail.iter().map(|d| d.unit_price).collect();
        assert_eq!(prices, [25000, -60000]);
        let rates: Vec<&str> = ln.detail.iter().map(|d| d.tax.tax_code.as_str()).collect();
        assert_eq!(rates, ["10", "10"]);
        let taxes: Vec<i64> = ln.detail.iter().map(|d| d.tax.tax_amount).collect();
        assert_eq!(taxes, [2625, -6300]);
        assert_eq!(nets.iter().sum::<i64>(), ln.merged.amount);
        let tax: i64 = ln.detail.iter().map(|d| d.tax.tax_amount).sum();
        let sc: i64 = ln.detail.iter().map(|d| d.tax.service_charge_amount).sum();
        assert_eq!(
            (tax, sc),
            (
                ln.merged.tax.tax_amount,
                ln.merged.tax.service_charge_amount
            )
        );
    }

    // RT-2324 fo32700 live recheck: the exact tuple the hub logged for 1.4.36 (fp
    // c109db3cb142a163: line 426972 item 38171, VAT 2625/22375, item_net=21125,
    // folio_net=-35000, detail_net=-29575, items=2). The credit item's buckets were never
    // logged, so both shapes the SQL can give are checked: credit with its own buckets,
    // and credit with none (the folio buckets then are the charge's alone). Either way
    // the line realigns, the charge's VAT is 10% and Σ item NET == folio NET.
    #[test]
    fn fo32700_live_tuple_is_invoiceable_whatever_the_credit_buckets() {
        let shapes = [((-3675, -1750), (-6300, -3000)), ((2625, 1250), (0, 0))];
        for ((tax, sc), (ctax, csc)) in shapes {
            let live = line(
                -35000,
                tax,
                sc,
                vec![
                    item("38171", 21125, 2625, 1250),
                    item("38172", -50700, ctax, csc),
                ],
            );
            // Before the fix this tuple logged `skipped folio_net_not_positive`.
            let mut probe = live.clone();
            assert_eq!(
                realign_detail_to_folio(&mut probe),
                (Realign::Applied, -29575)
            );
            let mut lines = vec![live];
            apportion_detail_tax(&mut lines, &rules())
                .unwrap_or_else(|e| panic!("shape tax={tax} sc={sc}: {e}"));
            let ln = &lines[0];
            let nets: Vec<i64> = ln.detail.iter().map(|d| d.amount).collect();
            assert_eq!(nets, [25000, -60000]);
            assert_eq!(nets.iter().sum::<i64>(), ln.merged.amount);
            assert_eq!(ln.detail[0].tax.tax_code, "10");
            assert_eq!(ln.detail[0].tax.tax_amount, 2625);
        }
    }

    #[test]
    fn mixed_credit_folio_outcomes() {
        let mut ln = fo32700();
        assert_eq!(realign_detail_to_folio(&mut ln), (Realign::Applied, -29575));
        // Already on the folio NET: nothing to do.
        assert_eq!(realign_detail_to_folio(&mut ln).0, Realign::WithinRounding);
        // Σ detail far off the folio (ratio 0.5): a real discrepancy, left for Validate.
        let mut far = line(
            -35000,
            0,
            0,
            vec![item("a", 2500, 0, 0), item("b", -20000, 0, 0)],
        );
        assert_eq!(
            realign_detail_to_folio(&mut far),
            (Realign::OutOfBand, -17500)
        );
        assert_eq!(far.detail[0].amount, 2500);
        // Charges and credits that nearly cancel (Σ|NET| 200500 > 3 x 500): left for Validate.
        let mut cancel = line(
            -600,
            0,
            0,
            vec![item("a", 100000, 0, 0), item("b", -100500, 0, 0)],
        );
        assert_eq!(
            realign_detail_to_folio(&mut cancel),
            (Realign::OutOfBand, -500)
        );
        let nets: Vec<i64> = cancel.detail.iter().map(|d| d.amount).collect();
        assert_eq!(nets, [100000, -100500]);
        // Credit folio whose items still sum positive: still skipped as before.
        let mut pos = line(
            -1000,
            0,
            0,
            vec![item("a", 5000, 0, 0), item("b", -1000, 0, 0)],
        );
        assert_eq!(
            realign_detail_to_folio(&mut pos).0,
            Realign::FolioNotPositive
        );
    }
}
