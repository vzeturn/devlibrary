//! SMILE_FO bills: the FO branch of `FetchCollected` after the rows are scanned, with
//! `deriveFOLineVAT`, `apportionFODetailTax`, `recalcFOLineTax`, `SnapDetailToFolio`,
//! `CorrectDetailNetGross`, `eliminateFOVoidPairs` and `enrichFOPOSCharges`.

use dl_time::DateTime;

use crate::config::Rules;
use crate::domain::{
    CollectedFlags, CollectedInvoice, DetailItem, InvoiceHeader, InvoiceLine, LangText, LineOrigin,
    MergedLine, TaxBreakdown, VAT_STATUS_KCT, VAT_STATUS_TAXABLE,
};
use crate::log::{self, V};
use crate::money::{
    FO_VAT_STEP_MIN_BASE, FO_VAT_STEP_VND, abs64, apportion, derive_fo_line_rate, parse_rate_label,
    recalc_tax_into_sc, round_mul_div_half_up,
};
use crate::pos::PosError;

#[path = "fo_net.rs"]
mod net;
use net::{correct_net_gross, mirror_line, split_weights, take_out_inclusive_sc};

/// sp_FetchFO result set 1.
#[derive(Debug, Clone, Default, PartialEq)]
#[allow(missing_docs)] // fields mirror the Go struct one for one; see its doc
pub struct FoHeaderRow {
    pub seller_tax_code: String,
    pub company_name: String,
    pub customer_tax: String,
    pub customer_addr: String,
    pub customer_email: String,
    pub customer_tel: String,
    pub invoice_type: String,
    pub code_mode: String,
    pub ky_hieu: String,
    pub mau_so: String,
    pub inv_date: Option<DateTime>,
    pub subtotal: i64,
    pub service_charge: i64,
    pub tax_amount: i64,
    pub total_amount: i64,
    pub guest_name: String,
    pub address2: String,
    pub inv_content: String,
    pub confirm_no: String,
    pub arrival: String,
    pub departure: String,
    pub room_no: String,
}

/// sp_FetchFO result set 2.
#[derive(Debug, Clone, Default, PartialEq)]
#[allow(missing_docs)] // fields mirror the Go struct one for one; see its doc
pub struct FoLineRow {
    pub line_key: String,
    pub source_ref: String,
    pub trn_code: String,
    pub trn_sub_code: String,
    pub desc: String,
    pub unit: String,
    pub qty: f64,
    pub unit_price: i64,
    pub amount: i64,
    pub tax_code: String,
    pub tax_amount: i64,
    pub stax_code: String,
    pub stax_amount: i64,
    pub service_charge_code: String,
    pub service_charge_amount: i64,
    pub rvc: String,
    pub outlet: String,
    pub folio_link: String,
    pub origin_folio_number: String,
    pub trn_type: String,
    pub raw_discount: i64,
    pub trn_group: String,
    pub is_hk_post: bool,
    pub tax_rate: String,
    pub origin_room: String,
    pub room_code: String,
    pub transaction_date: String,
    pub post_to_acc: bool,
    pub number_cover: i64,
    pub xref: String,
    pub origin_currency: String,
    pub origin_amount: i64,
    pub rpt_ex_rate: String,
}

/// sp_FetchFO result set 3.
#[derive(Debug, Clone, Default, PartialEq)]
#[allow(missing_docs)] // fields mirror the Go struct one for one; see its doc
pub struct FoDetailRow {
    pub parent_line_key: String,
    pub line_key: String,
    pub icode: String,
    pub name: String,
    pub group: String,
    pub unit: String,
    pub qty: f64,
    pub unit_price: i64,
    pub amount: i64,
    pub tax_code: String,
    pub tax_amount: i64,
    pub stax_code: String,
    pub stax_amount: i64,
    pub service_charge_code: String,
    pub service_charge_amount: i64,
}

/// The rows of one sp_FetchFO call.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FoRows {
    /// The first result set: one row per bill.
    pub header: Vec<FoHeaderRow>,
    /// The second result set: the printed lines.
    pub lines: Vec<FoLineRow>,
    /// The third result set: the postings behind the lines.
    pub detail: Vec<FoDetailRow>,
}

/// `ServiceChargeRateTolerance`.
const SC_RATE_TOLERANCE: f64 = 0.006;

fn texts(s: &str) -> Vec<LangText> {
    if s.is_empty() {
        Vec::new()
    } else {
        vec![LangText {
            lang: "vi".into(),
            text: s.to_owned(),
        }]
    }
}

/// `deriveFOLineVAT`.
pub fn derive_line_vat(
    t: &mut TaxBreakdown,
    sub_amount: i64,
    trn_code: &str,
    rules: &Rules,
) -> Result<(), String> {
    if rules.is_exempt_code(trn_code) {
        t.vat_status = VAT_STATUS_KCT.into();
        t.tax_code = "0".into();
        return Ok(());
    }
    let base = sub_amount + t.service_charge_amount;
    let rate = derive_fo_line_rate(base, t.tax_amount)?;
    t.vat_status = VAT_STATUS_TAXABLE.into();
    t.tax_code = rate.to_string();
    Ok(())
}

/// `recalcFOLineTax`.
fn recalc_line_tax(ln: &mut InvoiceLine, rules: &Rules) -> Result<(), String> {
    if !rules.recalc_tax_into_sc || rules.is_exempt_code(&ln.merged.trn_code) {
        return Ok(());
    }
    let Some(rate) = parse_rate_label(&ln.merged.tax_rate) else {
        return Ok(());
    };
    let (t, s) = recalc_tax_into_sc(
        ln.merged.amount,
        ln.merged.tax.tax_amount,
        ln.merged.tax.service_charge_amount,
        rate,
    )
    .map_err(|e| format!("line {} recalc: {e}", ln.merged.line_key))?;
    ln.merged.tax.tax_amount = t;
    ln.merged.tax.service_charge_amount = s;
    for d in &mut ln.detail {
        d.tax.tax_amount = 0;
        d.tax.service_charge_amount = 0;
    }
    Ok(())
}

type Bucket = fn(&mut DetailItem) -> &mut i64;

/// `SnapDetailToFolio`.
fn snap_detail_to_folio(ln: &mut InvoiceLine) {
    let n = ln.detail.len();
    if n == 0 {
        return;
    }
    let weights = split_weights(&ln.detail);
    let buckets: [(i64, Bucket); 4] = [
        (ln.merged.amount, |d| &mut d.amount),
        (ln.merged.tax.tax_amount, |d| &mut d.tax.tax_amount),
        (ln.merged.tax.stax_amount, |d| &mut d.tax.stax_amount),
        (ln.merged.tax.service_charge_amount, |d| {
            &mut d.tax.service_charge_amount
        }),
    ];
    for (merged, get) in buckets {
        let sum: i64 = ln.detail.iter_mut().map(|d| *get(d)).sum();
        if sum == 0 || sum == merged {
            continue;
        }
        let gap = merged - sum;
        if gap > n as i64 || gap < -(n as i64) {
            continue;
        }
        let Ok(shares) = apportion(merged, &weights) else {
            continue;
        };
        for (d, s) in ln.detail.iter_mut().zip(shares) {
            *get(d) = s;
        }
    }
}

/// Bounds (permille) of Σ detail NET / folio NET that a wrong net/gross call on the
/// item group can produce: 1/1.155 (VAT 10% and SC 5% backed out of a net price) is
/// about 0.866, SC backed out twice from a gross price leaves about 1.034; both seen
/// live (RT-2081/RT-2324). Outside [0.80, 1.25] the detail is a real discrepancy.
const FO_DETAIL_REALIGN_MIN_PERMILLE: i64 = 800;
const FO_DETAIL_REALIGN_MAX_PERMILLE: i64 = 1250;

/// What `realign_detail_to_folio` did, appended (numbers and words only, never SQL
/// text) to a detail VAT error so a skipped or ineffective realign shows in the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Realign {
    /// The line has no detail items.
    NoDetail,
    /// Folio NET <= 0, unless every item is a credit (that folio is realigned mirrored).
    FolioNotPositive,
    /// Σ detail NET is within ±n of the folio NET (already snapped).
    WithinRounding,
    /// Σ detail NET is outside [0.80, 1.25] of the folio NET: a real discrepancy.
    OutOfBand,
    /// The folio NET was re-apportioned over the items.
    Applied,
}

impl Realign {
    fn word(self) -> &'static str {
        match self {
            Realign::NoDetail => "skipped no_detail",
            Realign::FolioNotPositive => "skipped folio_net_not_positive",
            Realign::WithinRounding => "skipped within_rounding",
            Realign::OutOfBand => "skipped out_of_band",
            Realign::Applied => "applied",
        }
    }
}

/// `realignFODetailToFolio` (RT-2324, Go RT-2081): re-apportions the folio NET over
/// the detail items when Σ detail NET is off by more than the ±n rounding the snap
/// absorbs but within the band a wrong `ItemGroup.IsPriceNet` explains (Wyndham
/// ratio ~0.0775, Victory ~0.117). Each item keeps its share ∝ its own amount; its
/// unit price follows. Tax and SC buckets are left to the apportion that follows.
///
/// RT-2324b: a zero-NET item (a free modifier or comp line under the charge) is not a
/// credit and no longer blocks the realign; it keeps 0 (weight 0) while the priced
/// items take the folio NET. Go's `realignFODetailToFolio` still returns on
/// `Amount <= 0` (follow-up RT for the Go agent).
///
/// RT-2324 negnet: a credit folio whose items are all credits (Victory SG FO:35790) is
/// realigned mirrored, signs kept; a mixed one is skipped. Go returns on `merged <= 0`.
///
/// RT-2324 task 4606: a credit row no longer skips the realign. Credits (already backed
/// out to net by [`correct_net_gross`]) keep their NET; the priced items take the folio
/// NET plus the credits, and the band compares their sum with that target.
/// Returns the outcome and Σ detail NET before the realign.
fn realign_detail_to_folio(ln: &mut InvoiceLine) -> (Realign, i64) {
    let sum: i64 = ln.detail.iter().map(|d| d.amount).sum();
    if ln.detail.is_empty() {
        return (Realign::NoDetail, sum);
    }
    let all_credit = ln.detail.iter().all(|d| d.amount <= 0) && sum < 0;
    if ln.merged.amount < 0 && all_credit {
        mirror_line(ln);
        let (outcome, mirrored_sum) = realign_charge(ln, -1);
        mirror_line(ln);
        return (outcome, -mirrored_sum);
    }
    if ln.merged.amount <= 0 {
        return (Realign::FolioNotPositive, sum);
    }
    realign_charge(ln, 1)
}

/// The realign of a positive folio NET; `sign` -1 logs a mirrored credit folio as booked.
fn realign_charge(ln: &mut InvoiceLine, sign: i64) -> (Realign, i64) {
    let n = ln.detail.len() as i64;
    let merged = ln.merged.amount;
    let sum: i64 = ln.detail.iter().map(|d| d.amount).sum();
    let credit: i64 = ln.detail.iter().map(|d| d.amount.min(0)).sum();
    let gap = merged - sum;
    if gap <= n && gap >= -n {
        return (Realign::WithinRounding, sum); // already snapped
    }
    let priced_sum = sum - credit;
    let target = merged - credit;
    if !in_realign_band(priced_sum, target) {
        return (Realign::OutOfBand, sum); // a real discrepancy: Validate fails loud on it
    }
    let all_priced: Vec<usize> = (0..ln.detail.len())
        .filter(|&j| ln.detail[j].amount > 0)
        .collect();
    let n_priced = all_priced.len() as i64;
    // RT-2324 SG: an item whose own VAT already fits its own NET + SC at a legal non-zero
    // rate was priced right; only the others take the gap, when that stays in the band.
    let (kept, moved): (Vec<usize>, Vec<usize>) = all_priced
        .iter()
        .partition(|&&j| carries_own_legal_vat(&ln.detail[j]));
    let kept_sum: i64 = kept.iter().map(|&j| ln.detail[j].amount).sum();
    let (priced, target) = if !kept.is_empty()
        && !moved.is_empty()
        && in_realign_band(priced_sum - kept_sum, target - kept_sum)
    {
        (moved, target - kept_sum)
    } else {
        (all_priced, target)
    };
    let weights: Vec<i64> = priced.iter().map(|&j| ln.detail[j].amount).collect();
    let Ok(shares) = apportion(target, &weights) else {
        return (Realign::OutOfBand, sum); // unreachable: sum > 0 inside the band
    };
    for (&j, s) in priced.iter().zip(shares) {
        let d = &mut ln.detail[j];
        d.amount = s;
        d.unit_price = if d.qty > 0.0 {
            (d.amount as f64 / d.qty + 0.5) as i64
        } else {
            d.amount
        };
    }
    log::warn(
        "agent: fo detail realigned to folio net (item group net/gross setting disagrees with the folio)",
        &[
            ("line_key", V::S(&ln.merged.line_key)),
            ("folio_net", V::I(sign * merged)),
            ("detail_net", V::I(sign * sum)),
            ("zero_items", V::I(n - n_priced)),
            ("credit_net", V::I(sign * credit)),
            ("kept_items", V::I(n_priced - priced.len() as i64)),
        ],
    );
    (Realign::Applied, sum)
}

/// Whether Σ priced detail NET is within [0.80, 1.25] of the NET it must reach.
fn in_realign_band(priced_sum: i64, target: i64) -> bool {
    priced_sum * 1000 >= target * FO_DETAIL_REALIGN_MIN_PERMILLE
        && priced_sum * 1000 <= target * FO_DETAIL_REALIGN_MAX_PERMILLE
}

/// A priced item whose own VAT is exactly a legal non-zero rate of its own NET + SC (to
/// the đồng, or rounded down to the 50-VND step on a base of at least 20000): its NET is
/// the one the VAT was computed on, so a realign must not move it (RT-2324, Victory SG
/// FO:33025 item 38542: 30000 + SC 1500 at 8% = 2520, scaled to 34327 it read 0.0703).
/// The band of [`crate::money::derive_legal_rate`] is too wide here: a misflagged item backed out of
/// a net price (100000 / 1.155 = 86580, SC 5000, VAT 8400) still reads 9.17%, inside 8%.
fn carries_own_legal_vat(d: &DetailItem) -> bool {
    let tax = d.tax.tax_amount;
    let base = d.amount + d.tax.service_charge_amount;
    if d.amount <= 0 || tax <= 0 {
        return false;
    }
    let step = if base >= FO_VAT_STEP_MIN_BASE {
        FO_VAT_STEP_VND
    } else {
        1
    };
    [5i64, 8, 10].iter().any(|&r| {
        let want = round_mul_div_half_up(base, r, 100);
        tax <= want + 1 && tax >= want - step
    })
}

/// `apportionFODetailTax`.
fn apportion_detail_tax(lines: &mut [InvoiceLine], rules: &Rules) -> Result<(), String> {
    for ln in lines.iter_mut() {
        recalc_line_tax(ln, rules)?;
        take_out_inclusive_sc(&mut ln.merged, rules);
        if ln.detail.is_empty() {
            continue;
        }
        for d in &mut ln.detail {
            correct_net_gross(d, rules.standard_service_charge_rate);
        }
        snap_detail_to_folio(ln);
        // Still off the folio by more than rounding but within what a wrong
        // net/gross call can shift: realign onto the folio net (RT-2324).
        let (realign, detail_net) = realign_detail_to_folio(ln);
        let weights = split_weights(&ln.detail);
        let m = ln.merged.clone();
        type Get = fn(&mut TaxBreakdown) -> &mut i64;
        let buckets: [(&str, i64, Get, Option<String>, bool); 3] = [
            ("tax", m.tax.tax_amount, |t| &mut t.tax_amount, None, false),
            (
                "stax",
                m.tax.stax_amount,
                |t| &mut t.stax_amount,
                Some(m.tax.stax_code.clone()),
                true,
            ),
            (
                "service_charge",
                m.tax.service_charge_amount,
                |t| &mut t.service_charge_amount,
                Some(m.tax.service_charge_code.clone()),
                false,
            ),
        ];
        for (name, merged, get, code, is_stax) in buckets {
            let sum: i64 = ln.detail.iter_mut().map(|d| *get(&mut d.tax)).sum();
            // Credit rows carry their own buckets (task 4606): the charges, when they
            // carry none, take the folio bucket less the credits' part.
            let credit: i64 = ln
                .detail
                .iter_mut()
                .filter(|d| d.amount < 0)
                .map(|d| *get(&mut d.tax))
                .sum();
            let target = merged - credit;
            if sum != credit || target == 0 {
                continue;
            }
            let w: Vec<i64> = if credit == 0 {
                weights.clone()
            } else {
                ln.detail.iter().map(|d| d.amount.max(0)).collect()
            };
            let shares =
                apportion(target, &w).map_err(|e| format!("line {} {name}: {e}", m.line_key))?;
            for (d, s) in ln.detail.iter_mut().zip(shares) {
                if credit != 0 && d.amount < 0 {
                    continue;
                }
                *get(&mut d.tax) = s;
                if let Some(c) = &code {
                    if is_stax {
                        d.tax.stax_code = c.clone();
                    } else {
                        d.tax.service_charge_code = c.clone();
                    }
                }
            }
        }
        let items = ln.detail.len();
        for d in &mut ln.detail {
            let amount = d.amount;
            derive_line_vat(&mut d.tax, amount, &m.trn_code, rules).map_err(|e| {
                format!(
                    "line {} item {}: {e}; realign: {}, item_net={amount}, folio_net={}, detail_net={detail_net}, items={items}",
                    m.line_key,
                    d.line_key,
                    realign.word(),
                    m.amount
                )
            })?;
        }
    }
    Ok(())
}

/// `eliminateFOVoidPairs`: drops ± mirror pairs; returns whether any was dropped.
fn eliminate_void_pairs(lines: Vec<InvoiceLine>) -> (Vec<InvoiceLine>, bool) {
    let mut dropped = vec![false; lines.len()];
    let mut eliminated = false;
    for i in 0..lines.len() {
        if dropped[i] {
            continue;
        }
        let a = &lines[i].merged;
        for j in i + 1..lines.len() {
            if dropped[j] {
                continue;
            }
            let b = &lines[j].merged;
            if a.trn_code == b.trn_code
                && a.trn_sub_code == b.trn_sub_code
                && a.amount == b.amount.wrapping_neg()
                && a.amount != 0
                && a.tax.tax_amount == b.tax.tax_amount.wrapping_neg()
                && a.tax.stax_amount == b.tax.stax_amount.wrapping_neg()
                && a.tax.service_charge_amount == b.tax.service_charge_amount.wrapping_neg()
            {
                dropped[i] = true;
                dropped[j] = true;
                eliminated = true;
                log::info(
                    "agent: fo void pair eliminated",
                    &[
                        ("line", V::S(&a.line_key)),
                        ("mirror", V::S(&b.line_key)),
                        ("trn_code", V::S(&a.trn_code)),
                        ("amount", V::I(a.amount)),
                    ],
                );
                break;
            }
        }
    }
    let out = lines
        .into_iter()
        .zip(dropped)
        .filter(|(_, d)| !d)
        .map(|(l, _)| l)
        .collect();
    (out, eliminated)
}

/// Resolves and normalises one POS check for the enrich step.
pub type CheckFetcher<'a> = dyn FnMut(&str) -> Result<CollectedInvoice, PosError> + 'a;

/// `enrichFOPOSCharges`: swaps each POS-charge group for the items of its check when
/// every gate passes. Returns whether any group was swapped.
fn enrich_pos_charges(
    lines: Vec<InvoiceLine>,
    fetch: &mut CheckFetcher<'_>,
) -> (Vec<InvoiceLine>, bool) {
    let mut order: Vec<String> = Vec::new();
    let mut groups: Vec<(String, Vec<usize>)> = Vec::new();
    for (i, ln) in lines.iter().enumerate() {
        let r = &ln.merged.source_ref;
        if r.is_empty() {
            continue;
        }
        match groups.iter_mut().find(|(k, _)| k == r) {
            Some((_, v)) => v.push(i),
            None => {
                order.push(r.clone());
                groups.push((r.clone(), vec![i]));
            }
        }
    }
    if groups.is_empty() {
        return (lines, false);
    }
    let mut replaced: Vec<(String, Vec<InvoiceLine>)> = Vec::new();
    for check_no in &order {
        let idxs = &groups
            .iter()
            .find(|(k, _)| k == check_no)
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        let (mut fo_amt, mut fo_tax, mut fo_sc) = (0i64, 0i64, 0i64);
        for &i in idxs {
            fo_amt += lines[i].merged.amount;
            fo_tax += lines[i].merged.tax.tax_amount;
            fo_sc += lines[i].merged.tax.service_charge_amount;
        }
        let Ok(pos) = fetch(check_no) else { continue };
        let h = &pos.header;
        if h.folio_num <= 0 {
            log::warn(
                "agent: fo pos-charge enrich skipped (not room-charge payment mode)",
                &[
                    ("check_no", V::S(check_no)),
                    ("folio_num", V::I(h.folio_num)),
                ],
            );
            continue;
        }
        let bad = [
            ("net", fo_amt, h.subtotal - h.service_charge),
            ("tax", fo_tax, h.tax_amount),
            ("service_charge", fo_sc, h.service_charge),
        ]
        .into_iter()
        .find(|(_, got, want)| !(-1..=1).contains(&(got - want)));
        if let Some((bucket, got, want)) = bad {
            log::warn(
                "agent: fo pos-charge enrich skipped (reconcile failed)",
                &[
                    ("check_no", V::S(check_no)),
                    ("bucket", V::S(bucket)),
                    ("fo", V::I(got)),
                    ("pos", V::I(want)),
                ],
            );
            continue;
        }
        let first = &lines[idxs[0]];
        let mut repl = Vec::with_capacity(pos.lines.len());
        for pl in &pos.lines {
            let mut ln = pl.clone();
            ln.merged.trn_code = first.merged.trn_code.clone();
            ln.merged.trn_sub_code = first.merged.trn_sub_code.clone();
            ln.merged.line_key = format!("P{check_no}-{}", pl.merged.line_key);
            ln.merged.source_ref = check_no.clone();
            for (d, pd) in ln.detail.iter_mut().zip(&pl.detail) {
                d.line_key = format!("P{check_no}-{}", pd.line_key);
            }
            let mut org = LineOrigin {
                src_code: "FO".into(),
                pos_check_no: check_no.clone(),
                ..Default::default()
            };
            if let Some(po) = &pl.origin {
                org.rvc = po.rvc.clone();
                org.outlet = po.outlet.clone();
            }
            if let Some(fo) = &first.origin {
                org.folio_link = fo.folio_link.clone();
                // Keep the folio the charge posted to (printed as FolioNo).
                org.origin_folio_number = fo.origin_folio_number.clone();
                org.number_cover = fo.number_cover;
            }
            ln.origin = Some(org);
            repl.push(ln);
        }
        log::info(
            "agent: fo pos-charge enriched",
            &[
                ("check_no", V::S(check_no)),
                ("fo_lines", V::I(idxs.len() as i64)),
                ("item_lines", V::I(repl.len() as i64)),
                ("net", V::I(fo_amt)),
            ],
        );
        replaced.push((check_no.clone(), repl));
    }
    if replaced.is_empty() {
        return (lines, false);
    }
    let mut out = Vec::with_capacity(lines.len());
    let mut spliced: Vec<String> = Vec::new();
    for ln in lines {
        let r = ln.merged.source_ref.clone();
        if let Some((_, repl)) = replaced.iter().find(|(k, _)| *k == r) {
            if !spliced.contains(&r) {
                out.extend(repl.iter().cloned());
                spliced.push(r);
            }
            continue;
        }
        out.push(ln);
    }
    (out, true)
}

/// `collect` error for a bill whose header result set is empty (RT-2198). The runner
/// skips and logs such a bill; it is never sent with an empty header.
pub const NO_HEADER: &str = "fo bill has no header row";

/// The FO branch of `FetchCollected`, from scanned rows to the collected invoice.
pub fn collect(
    id: &str,
    rows: &FoRows,
    rules: &Rules,
    fetch: &mut CheckFetcher<'_>,
) -> Result<CollectedInvoice, String> {
    if rows.header.is_empty() {
        return Err(NO_HEADER.to_owned());
    }
    let source_ref = format!("FO:{id}");
    let mut inv = CollectedInvoice {
        source: "FO".into(),
        source_ref: source_ref.clone(),
        vat_status: "printed".into(),
        ..Default::default()
    };
    for r in &rows.header {
        inv.header = InvoiceHeader {
            seller_tax_code: r.seller_tax_code.clone(),
            company_name: r.company_name.clone(),
            customer_tax: r.customer_tax.clone(),
            customer_addr: r.customer_addr.clone(),
            customer_email: r.customer_email.clone(),
            customer_tel: r.customer_tel.clone(),
            invoice_type: r.invoice_type.clone(),
            code_mode: r.code_mode.clone(),
            ky_hieu: r.ky_hieu.clone(),
            mau_so: r.mau_so.clone(),
            inv_date: r.inv_date,
            subtotal: r.subtotal,
            service_charge: r.service_charge,
            tax_amount: r.tax_amount,
            total_amount: r.total_amount,
            guest_name: r.guest_name.clone(),
            address2: r.address2.clone(),
            inv_content: r.inv_content.clone(),
            confirm_no: r.confirm_no.clone(),
            arrival: (!r.arrival.is_empty()).then(|| r.arrival.clone()),
            departure: (!r.departure.is_empty()).then(|| r.departure.clone()),
            room_no: r.room_no.clone(),
            ..Default::default()
        };
    }
    let mut keys: Vec<(String, usize)> = Vec::new();
    for r in &rows.lines {
        let mut ml = MergedLine {
            line_key: r.line_key.clone(),
            source_ref: r.source_ref.clone(),
            trn_code: r.trn_code.clone(),
            trn_sub_code: r.trn_sub_code.clone(),
            unit: r.unit.clone(),
            qty: r.qty,
            unit_price: r.unit_price,
            amount: r.amount,
            tax: TaxBreakdown {
                tax_code: r.tax_code.clone(),
                tax_amount: r.tax_amount,
                stax_code: r.stax_code.clone(),
                stax_amount: r.stax_amount,
                service_charge_code: r.service_charge_code.clone(),
                service_charge_amount: r.service_charge_amount,
                ..Default::default()
            },
            trn_group: r.trn_group.clone(),
            is_hk_post: r.is_hk_post,
            tax_rate: r.tax_rate.clone(),
            discount_amount: abs64(r.raw_discount),
            desc_defaults: texts(&r.desc),
        };
        let org = LineOrigin {
            rvc: r.rvc.clone(),
            outlet: r.outlet.clone(),
            folio_link: r.folio_link.clone(),
            origin_folio_number: r.origin_folio_number.clone(),
            trn_type: r.trn_type.clone(),
            origin_room: r.origin_room.clone(),
            room_code: r.room_code.clone(),
            transaction_date: r.transaction_date.clone(),
            post_to_acc: r.post_to_acc,
            number_cover: r.number_cover,
            xref: r.xref.clone(),
            origin_currency: r.origin_currency.clone(),
            origin_amount: r.origin_amount,
            rpt_ex_rate: r.rpt_ex_rate.clone(),
            src_code: "FO".into(),
            bill_id: id.to_owned(),
            ..Default::default()
        };
        take_out_inclusive_sc(&mut ml, rules);
        let amount = ml.amount;
        let code = ml.trn_code.clone();
        derive_line_vat(&mut ml.tax, amount, &code, rules).map_err(|e| {
            format!(
                "agent: derive fo vat ({source_ref}) line {}: {e}",
                r.line_key
            )
        })?;
        // Go keeps the LAST index for a repeated key (map assignment).
        match keys.iter_mut().find(|(k, _)| *k == r.line_key) {
            Some((_, idx)) => *idx = inv.lines.len(),
            None => keys.push((r.line_key.clone(), inv.lines.len())),
        }
        inv.lines.push(InvoiceLine {
            merged: ml,
            detail: Vec::new(),
            origin: Some(org),
        });
    }
    for r in &rows.detail {
        let d = DetailItem {
            line_key: r.line_key.clone(),
            icode: r.icode.clone(),
            group: r.group.clone(),
            unit: r.unit.clone(),
            qty: r.qty,
            unit_price: r.unit_price,
            amount: r.amount,
            tax: TaxBreakdown {
                tax_code: r.tax_code.clone(),
                tax_amount: r.tax_amount,
                stax_code: r.stax_code.clone(),
                stax_amount: r.stax_amount,
                service_charge_code: r.service_charge_code.clone(),
                service_charge_amount: r.service_charge_amount,
                ..Default::default()
            },
            name_defaults: texts(&r.name),
            ..Default::default()
        };
        // An orphaned item (no parent line) is dropped; the caller logs it.
        if let Some((_, idx)) = keys.iter().find(|(k, _)| *k == r.parent_line_key) {
            inv.lines[*idx].detail.push(d);
        }
    }
    apportion_detail_tax(&mut inv.lines, rules)
        .map_err(|e| format!("agent: apportion fo detail tax ({source_ref}): {e}"))?;
    let (lines, had_hk) = eliminate_void_pairs(std::mem::take(&mut inv.lines));
    if had_hk {
        inv.flags = Some(CollectedFlags {
            has_hk_line: true,
            has_pos_charge: false,
        });
    }
    let (lines, had_pos) = enrich_pos_charges(lines, fetch);
    inv.lines = lines;
    if had_pos {
        inv.flags
            .get_or_insert_with(CollectedFlags::default)
            .has_pos_charge = true;
    }
    inv.header.total_discount = inv.lines.iter().map(|l| l.merged.discount_amount).sum();
    crate::tcvn3::convert_invoice(&mut inv);
    Ok(inv)
}

#[cfg(test)]
#[path = "fo_realign_tests.rs"]
mod realign_tests;
