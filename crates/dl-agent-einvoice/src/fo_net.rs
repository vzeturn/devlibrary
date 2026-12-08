//! The NET a FO detail row is priced on (RT-2324 task 4606): the net/gross check of
//! `CorrectDetailNetGross` extended to credit rows, the weights a folio bucket is split by,
//! and the rate of a NET that already holds its service charge.

use super::SC_RATE_TOLERANCE;
use crate::config::Rules;
use crate::domain::{DetailItem, InvoiceLine, MergedLine, TaxBreakdown};
use crate::log::{self, V};
use crate::money::{abs64, derive_legal_rate};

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

/// Negates a line's folio NET and each detail item's NET, unit price and buckets, so a
/// credit folio realigns as the charge it mirrors (RT-2324 negnet). It is its own inverse.
pub(super) fn mirror_line(ln: &mut InvoiceLine) {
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
