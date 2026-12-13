//! `order.check_split` (RT-2107 S3): opens a new check on the source's table (one guest, the
//! order verbs' own open batch) and moves the chosen item lines onto it with the
//! `order.items_move` batches (line, info row, MOVE audit, both headers recalculated), all in the
//! command's one transaction. Every refusal comes before the first write: source missing, not
//! open or changed since the user saw it, a payment or a discount on it, a line it does not hold,
//! or a split that would move every item line. Idempotent per command id (`run_once`).

use std::collections::HashSet;

use super::SiteCommandExecutor;
use crate::commands::error::Result;
use crate::contracts::wire::{
    CheckStateFingerprint, OrderCheckOpenPayload, OrderCheckSplitPayload, OrderItemsMovePayload,
    SyncCommand, SyncCommandResult, order_command_reasons as order,
    site_command_reasons as reasons, table_command_reasons as table,
};
use crate::reporting::Value;
use crate::util::ctx::Ctx;

impl SiteCommandExecutor {
    pub(super) fn check_split(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "an order.check_split", |p: &OrderCheckSplitPayload| {
            p.problem().or_else(|| {
                c.expected_hash
                    .is_some()
                    .then_some("order.check_split carries its expected state in state_fingerprint")
            })
        }) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.store.run_once(
            c.command_id,
            &mut |unit, t| {
                if let Some(r) = self.schema_refusal(c, unit, t)? {
                    return Ok(r);
                }
                let Some(status) = unit.tables().lock_check(p.rvc_no, p.check_no, t)? else {
                    return Ok(self.reject(c, order::CHECK_NOT_FOUND));
                };
                let actual = unit.check_fingerprint(p.check_no, t)?;
                if !CheckStateFingerprint::matches(Some(p.state_fingerprint.trim()), actual.as_deref()) {
                    self.log.warn(
                        "Site command {Id} (order.check_split) refused: check {CheckNo} changed on the site since the user saw it",
                        &[Value::from(c.command_id), Value::from(p.check_no)],
                    );
                    return Ok(self.reject(c, reasons::CHECK_CHANGED));
                }
                if status != 1 {
                    return Ok(self.reject(c, order::BILL_NOT_OPEN));
                }
                let money = unit.tables().money_facts(p.rvc_no, p.check_no, t)?;
                if money.has_payment {
                    return Ok(self.reject(c, table::BILL_HAS_PAYMENT));
                }
                if money.has_discount {
                    return Ok(self.reject(c, table::DISCOUNT_PRESENT));
                }
                let existing: HashSet<i64> = unit
                    .tables()
                    .lock_item_lines(p.rvc_no, p.check_no, t)?
                    .into_iter()
                    .collect();
                let mut seen = HashSet::new();
                let requested: Vec<i64> =
                    p.trn_seqs.iter().copied().filter(|s| seen.insert(*s)).collect();
                if requested.iter().any(|s| !existing.contains(s)) {
                    return Ok(self.reject(c, order::ITEM_NOT_FOUND));
                }
                // The move takes whole row groups (paid modifiers, refund lines, package
                // components), so the check is emptied by the group set, not by the request.
                let moved = unit.tables().move_group(p.rvc_no, p.check_no, &requested, t)?;
                if existing.iter().all(|s| moved.contains(s)) {
                    return Ok(self.reject(c, table::SPLIT_TAKES_ALL));
                }
                let Some(source) = unit.orders().read_check(p.rvc_no, p.check_no, t)? else {
                    return Ok(self.reject(c, order::CHECK_NOT_FOUND));
                };
                let open = OrderCheckOpenPayload {
                    rvc_no: p.rvc_no,
                    table_no: source.table_no.clone().unwrap_or_default(),
                    num_guest: 1,
                    cashier: p.cashier.clone(),
                };
                let new_check = unit.orders().open_split_check(&open, p.check_no, t)?;
                let mv = OrderItemsMovePayload {
                    rvc_no: p.rvc_no,
                    from_check_no: p.check_no,
                    to_check_no: new_check,
                    trn_seqs: requested.clone(),
                    cashier: p.cashier.clone(),
                    checks: Vec::new(),
                };
                if let Some(audit_error) = unit.tables().move_items(&mv, &requested, t)? {
                    self.log.warn(
                        "Site command {Id} split {Count} lines {From}->{To}; the store refused the MOVE audit (SQL error {Number})",
                        &[
                            Value::from(c.command_id),
                            Value::from(moved.len()),
                            Value::from(p.check_no),
                            Value::from(new_check),
                            Value::from(audit_error),
                        ],
                    );
                }
                self.applied_checks(c, unit, p.rvc_no, &[p.check_no, new_check], &[], t)
            },
            ctx,
        )
    }
}
