//! RT-3177: a split folio. The FO split one charge (one `OriginFolioNumber`) into
//! several `FolioTransaction` rows (halves with their own TransactionID and SubAmount),
//! but its `ItemPosted` rows keep the TransactionID of the pre-split charge. The items
//! then sum to the WHOLE charge while the line they hang on carries only one half, so
//! `validate` rejected the bill on every cycle. The halves are merged back into the line
//! that owns the items, but only when that makes the line agree with its detail; the
//! `validate` money guard and its tolerance are untouched.

use super::apportion_detail_tax;
use crate::config::Rules;
use crate::domain::{CollectedInvoice, InvoiceLine};

/// Whether `ln` alone passes the money guard once its detail tax is apportioned.
fn agrees(ln: &InvoiceLine, rules: &Rules) -> bool {
    let mut one = vec![ln.clone()];
    if apportion_detail_tax(&mut one, rules).is_err() {
        return false;
    }
    CollectedInvoice {
        lines: one,
        ..CollectedInvoice::default()
    }
    .validate()
    .is_ok()
}

fn origin_folio(ln: &InvoiceLine) -> &str {
    ln.origin
        .as_ref()
        .map_or("", |o| o.origin_folio_number.as_str())
}

/// Same charge: same folio of origin, transaction code, tax rate and tax codes.
fn same_charge(a: &InvoiceLine, b: &InvoiceLine) -> bool {
    let (x, y) = (&a.merged, &b.merged);
    // A void/reversal (negative or opposite sign) is never a split half: it pairs off in
    // eliminate_void_pairs and must not be folded away before that.
    let positive = |m: &crate::domain::MergedLine| {
        m.amount > 0
            && m.discount_amount >= 0
            && m.tax.tax_amount >= 0
            && m.tax.stax_amount >= 0
            && m.tax.service_charge_amount >= 0
    };
    positive(x)
        && positive(y)
        && x.trn_code == y.trn_code
        && x.trn_sub_code == y.trn_sub_code
        && x.tax_rate == y.tax_rate
        && x.tax.tax_code == y.tax.tax_code
        && x.tax.stax_code == y.tax.stax_code
}

fn absorb(into: &mut InvoiceLine, other: &InvoiceLine) {
    let (m, o) = (&mut into.merged, &other.merged);
    m.amount += o.amount;
    m.unit_price += o.unit_price;
    m.discount_amount += o.discount_amount;
    m.tax.tax_amount += o.tax.tax_amount;
    m.tax.stax_amount += o.tax.stax_amount;
    m.tax.service_charge_amount += o.tax.service_charge_amount;
    if let (Some(a), Some(b)) = (into.origin.as_mut(), other.origin.as_ref()) {
        a.origin_amount += b.origin_amount;
    }
}

/// Folds the item-less split halves of a folio into the line that owns the items,
/// when (and only when) that line fails the money guard alone and passes merged.
pub(crate) fn merge_split_folios(lines: Vec<InvoiceLine>, rules: &Rules) -> Vec<InvoiceLine> {
    let mut lines = lines;
    let mut gone = vec![false; lines.len()];
    for i in 0..lines.len() {
        if gone[i] || lines[i].detail.is_empty() || origin_folio(&lines[i]).is_empty() {
            continue;
        }
        let sibs: Vec<usize> = (0..lines.len())
            .filter(|&j| {
                j != i
                    && !gone[j]
                    && lines[j].detail.is_empty()
                    && origin_folio(&lines[j]) == origin_folio(&lines[i])
                    && same_charge(&lines[i], &lines[j])
            })
            .collect();
        if sibs.is_empty() || agrees(&lines[i], rules) {
            continue;
        }
        let mut trial = lines[i].clone();
        for &j in &sibs {
            absorb(&mut trial, &lines[j]);
        }
        if !agrees(&trial, rules) {
            continue;
        }
        lines[i] = trial;
        for j in sibs {
            gone[j] = true;
        }
    }
    let mut it = gone.into_iter();
    lines.retain(|_| !it.next().unwrap_or(false));
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{DetailItem, LineOrigin, MergedLine, TaxBreakdown};

    fn half(key: &str, sub: i64, with_items: bool) -> InvoiceLine {
        let item = |amt: i64, qty: f64| DetailItem {
            line_key: "1651216".into(),
            qty,
            unit_price: amt,
            amount: amt,
            ..DetailItem::default()
        };
        InvoiceLine {
            merged: MergedLine {
                trn_code: "100".into(),
                line_key: key.into(),
                qty: 1.0,
                unit_price: sub,
                amount: sub,
                tax: TaxBreakdown::default(),
                ..MergedLine::default()
            },
            detail: if with_items {
                vec![item(25000, 1.0), item(40000, 2.0), item(15000, 1.0)]
            } else {
                Vec::new()
            },
            origin: Some(LineOrigin {
                origin_folio_number: "314508".into(),
                ..LineOrigin::default()
            }),
        }
    }

    fn rules() -> Rules {
        Rules {
            recalc_tax_into_sc: false,
            fo_exempt_codes: Vec::new(),
            standard_service_charge_rate: 0.05,
        }
    }

    fn validate(lines: Vec<InvoiceLine>) -> Result<(), String> {
        CollectedInvoice {
            source: "FO".into(),
            source_ref: "FO:97365".into(),
            lines,
            ..CollectedInvoice::default()
        }
        .validate()
    }

    /// FO:97365 numbers: halves 35274 + 35273, items 25000/40000/15000 (the whole 80000).
    #[test]
    fn split_halves_merge_so_total_and_detail_agree() {
        let r = rules();
        let lines = vec![half("1651216", 35274, true), half("1651543", 35273, false)];
        let mut unmerged = lines.clone();
        apportion_detail_tax(&mut unmerged, &r).unwrap();
        assert!(validate(unmerged).is_err(), "the bug: guard rejects it");

        let mut merged = merge_split_folios(lines, &r);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].merged.amount, 70547);
        apportion_detail_tax(&mut merged, &r).unwrap();
        let sums: Vec<i64> = merged[0].detail.iter().map(|d| d.amount).collect();
        assert_eq!(sums, vec![22046, 35273, 13228]);
        validate(merged).unwrap();
    }

    fn run(lines: Vec<InvoiceLine>) -> Vec<InvoiceLine> {
        merge_split_folios(lines, &rules())
    }

    #[test]
    fn negative_sibling_is_not_folded() {
        let out = run(vec![
            half("1651216", 35274, true),
            half("1651543", -35273, false),
        ]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].merged.amount, 35274);
    }

    #[test]
    fn three_way_split_merges_all_halves() {
        // 80000 gross over three halves: 23516 + 23516 + 23515 = 70547 net.
        let out = run(vec![
            half("1651216", 23516, true),
            half("1651543", 23516, false),
            half("1651544", 23515, false),
        ]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].merged.amount, 70547);
        let mut out = out;
        apportion_detail_tax(&mut out, &rules()).unwrap();
        validate(out).unwrap();
    }

    #[test]
    fn discount_and_tax_buckets_sum_after_merge() {
        let mut a = half("1651216", 35274, true);
        let mut b = half("1651543", 35273, false);
        a.merged.discount_amount = 100;
        b.merged.discount_amount = 50;
        a.merged.tax.tax_amount = 3000;
        b.merged.tax.tax_amount = 2999;
        a.merged.tax.stax_amount = 10;
        b.merged.tax.stax_amount = 11;
        a.merged.tax.service_charge_amount = 1700;
        b.merged.tax.service_charge_amount = 1701;
        let out = run(vec![a, b]);
        // Tax buckets only merge when the result passes the guard; here detail tax is
        // apportioned from the merged line, so the sums must be exact.
        if out.len() == 1 {
            let m = &out[0].merged;
            assert_eq!(m.discount_amount, 150);
            assert_eq!(m.tax.tax_amount, 5999);
            assert_eq!(m.tax.stax_amount, 21);
            assert_eq!(m.tax.service_charge_amount, 3401);
            let mut out = out;
            apportion_detail_tax(&mut out, &rules()).unwrap();
            let d: i64 = out[0].detail.iter().map(|d| d.tax.tax_amount).sum();
            assert_eq!(d, 5999);
            validate(out).unwrap();
        } else {
            panic!("expected merge");
        }
    }

    #[test]
    fn differing_or_empty_origin_folio_not_merged() {
        let mut b = half("1651543", 35273, false);
        b.origin.as_mut().unwrap().origin_folio_number = "314509".into();
        assert_eq!(run(vec![half("1651216", 35274, true), b]).len(), 2);
        let mut a = half("1651216", 35274, true);
        let mut b = half("1651543", 35273, false);
        a.origin.as_mut().unwrap().origin_folio_number.clear();
        b.origin.as_mut().unwrap().origin_folio_number.clear();
        assert_eq!(run(vec![a, b]).len(), 2);
        let mut b = half("1651543", 35273, false);
        b.origin = None;
        assert_eq!(run(vec![half("1651216", 35274, true), b]).len(), 2);
    }

    #[test]
    fn differing_trn_code_or_tax_rate_not_merged() {
        let mut b = half("1651543", 35273, false);
        b.merged.trn_code = "200".into();
        assert_eq!(run(vec![half("1651216", 35274, true), b]).len(), 2);
        let mut b = half("1651543", 35273, false);
        b.merged.tax_rate = "10%".into();
        assert_eq!(run(vec![half("1651216", 35274, true), b]).len(), 2);
    }

    #[test]
    fn two_item_owning_lines_with_same_origin_not_merged() {
        let out = run(vec![
            half("1651216", 35274, true),
            half("1651543", 35273, true),
        ]);
        assert_eq!(out.len(), 2);
    }

    #[test]
    fn a_real_mismatch_is_not_merged_away() {
        let r = rules();
        let lines = vec![half("1651216", 35274, true), half("1651543", 5000, false)];
        let out = merge_split_folios(lines, &r);
        assert_eq!(out.len(), 2);
    }
}
