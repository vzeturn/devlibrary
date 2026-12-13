//! The line edits of an open check (RT-2107 slice 2): `order.item_note` and `order.item_qty`, as POS WIN edits a line
//! on its order screen. A new quantity on an unsent line is written in place, as POS WIN's `cmdChgQty_Click` does it
//! (same `TrnSeq`, price and note); a store that has not granted the columns yet voids and re-posts. A new note on an unsent line is voided and posted again with the legacy batches in the
//! same transaction (the legacy `SRsp_ChangeItemQty` re-post: same item, store price, seat and open name; the line gets
//! a new `TrnSeq` and the post's merge marker follows the new note). A sent line keeps its row: its note is rewritten in place, a
//! higher quantity posts the extra units as a new unsent line and a lower one is refused (`sent_qty_decrease`: hand
//! units back with a void). A line a discount names is refused (`discount_on_line`), as its void is. Every refusal
//! comes before the first write; the check state the user saw rides as the envelope's `expected_hash` (`run_guarded`).

use dl_decimal::Decimal;

use super::SiteCommandExecutor;
use crate::commands::error::{CommandError, Result};
use crate::commands::units::{LineEditFacts, SiteCommandUnit};
use crate::contracts::wire::{
    OrderItemNotePayload, OrderItemPostPayload, OrderItemQtyPayload, OrderItemVoidPayload,
    SyncCommand, SyncCommandResult, order_command_reasons as order,
};
use crate::util::ctx::Ctx;

/// The `VoidTrn.StsCode1` of a quantity re-post, the fallback while a store has not granted the in-place update.
const REPOST_QTY_REASON: &str = "Sửa số lượng";
/// The `VoidTrn.StsCode1` of the void half of a note re-post.
const REPOST_NOTE_REASON: &str = "Sửa ghi chú";

/// Refusal of a check that is not open or a line that cannot be edited; `Ok(facts)` to go on.
fn editable(
    unit: &mut dyn SiteCommandUnit,
    rvc_no: i32,
    check_no: i64,
    trn_seq: i64,
    ctx: &Ctx,
) -> Result<std::result::Result<LineEditFacts, &'static str>> {
    match unit.orders().check_status(rvc_no, check_no, ctx)? {
        None => return Ok(Err(order::CHECK_NOT_FOUND)),
        Some(1) => {}
        Some(_) => return Ok(Err(order::BILL_NOT_OPEN)),
    }
    let Some(f) = unit
        .orders()
        .line_edit_facts(rvc_no, check_no, trn_seq, ctx)?
    else {
        return Ok(Err(order::LINE_NOT_FOUND));
    };
    if !f.line.is_item() || f.child {
        return Ok(Err(order::NOT_AN_ITEM_LINE));
    }
    Ok(Ok(f))
}

/// The post of `qty` units of the line `f` with `note` (the store price, seat and open name of the line).
fn post_of(
    rvc_no: i32,
    check_no: i64,
    cashier: &str,
    f: &LineEditFacts,
    qty: Decimal,
    note: Option<&str>,
) -> OrderItemPostPayload {
    OrderItemPostPayload {
        rvc_no,
        check_no,
        cashier: cashier.to_owned(),
        item_code: f.item_code.clone(),
        qty,
        seat_no: f.seat_no,
        price: f.price,
        note: note.filter(|n| !n.trim().is_empty()).map(str::to_owned),
        open_name: f.open_name.clone(),
        // The line already holds this price: the store accepted it once.
        allow_zero_open_price: true,
    }
}

/// The unsent-line void that starts a re-post.
fn void_of(
    rvc_no: i32,
    check_no: i64,
    trn_seq: i64,
    cashier: &str,
    reason: &str,
) -> OrderItemVoidPayload {
    OrderItemVoidPayload {
        rvc_no,
        check_no,
        trn_seq,
        cashier: cashier.to_owned(),
        sent: false,
        reason: Some(reason.to_owned()),
        author_cashier: None,
    }
}

/// Voids the unsent line and posts it again; the new line's `TrnSeq`. A refusal of the post after the void is an
/// error (the transaction rolls back), never a half edit.
fn repost(
    unit: &mut dyn SiteCommandUnit,
    void: &OrderItemVoidPayload,
    post: &OrderItemPostPayload,
    ctx: &Ctx,
) -> Result<i64> {
    if let Some(why) = post.problem() {
        return Err(CommandError::invalid(format!(
            "The line cannot be posted again: {why}."
        )));
    }
    unit.orders().void_unsent(void, ctx)?;
    let posted = unit.orders().post_item(post, ctx)?;
    match posted.reason {
        None => Ok(posted.trn_seq),
        Some(reason) => Err(CommandError::invalid(format!(
            "The store refused to post the edited line again ({reason}); nothing was changed."
        ))),
    }
}

impl SiteCommandExecutor {
    pub(super) fn item_note(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "an order.item_note", OrderItemNotePayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                let f = match editable(unit, p.rvc_no, p.check_no, p.trn_seq, t)? {
                    Ok(f) => f,
                    Err(reason) => return Ok(self.reject(c, reason)),
                };
                let note = p.text();
                if f.note.as_deref().unwrap_or("") == note {
                    return self.applied_check(
                        c,
                        unit,
                        p.rvc_no,
                        p.check_no,
                        t,
                        Some(p.trn_seq),
                        None,
                    );
                }
                if f.line.sent {
                    if !unit
                        .orders()
                        .set_line_note(p.trn_seq, &f.item_code, note, t)?
                    {
                        return Ok(self.reject(c, order::NOTES_UNSUPPORTED));
                    }
                    return self.applied_check(
                        c,
                        unit,
                        p.rvc_no,
                        p.check_no,
                        t,
                        Some(p.trn_seq),
                        None,
                    );
                }
                if f.line.discounted {
                    return Ok(self.reject(c, order::DISCOUNT_ON_LINE));
                }
                let void = void_of(
                    p.rvc_no,
                    p.check_no,
                    p.trn_seq,
                    &p.cashier,
                    REPOST_NOTE_REASON,
                );
                let post = post_of(p.rvc_no, p.check_no, &p.cashier, &f, f.qty, Some(note));
                let seq = repost(unit, &void, &post, t)?;
                self.applied_check(c, unit, p.rvc_no, p.check_no, t, Some(seq), None)
            },
            ctx,
        )
    }

    pub(super) fn item_qty(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "an order.item_qty", OrderItemQtyPayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                let f = match editable(unit, p.rvc_no, p.check_no, p.trn_seq, t)? {
                    Ok(f) => f,
                    Err(reason) => return Ok(self.reject(c, reason)),
                };
                if f.line.discounted {
                    return Ok(self.reject(c, order::DISCOUNT_ON_LINE));
                }
                if p.qty == f.qty {
                    return self.applied_check(
                        c,
                        unit,
                        p.rvc_no,
                        p.check_no,
                        t,
                        Some(p.trn_seq),
                        None,
                    );
                }
                let note = f.note.as_deref();
                let seq = if !f.line.sent {
                    if unit
                        .orders()
                        .set_line_qty(p.rvc_no, p.check_no, p.trn_seq, p.qty, &p.cashier, t)?
                    {
                        p.trn_seq
                    } else {
                        let void = void_of(
                            p.rvc_no,
                            p.check_no,
                            p.trn_seq,
                            &p.cashier,
                            REPOST_QTY_REASON,
                        );
                        repost(
                            unit,
                            &void,
                            &post_of(p.rvc_no, p.check_no, &p.cashier, &f, p.qty, note),
                            t,
                        )?
                    }
                } else if p.qty > f.qty {
                    // The kitchen keeps what it has; the extra units wait for the next send (POS WIN adds a line).
                    let post = post_of(p.rvc_no, p.check_no, &p.cashier, &f, p.qty - f.qty, note);
                    if let Some(why) = post.problem() {
                        return Err(CommandError::invalid(format!(
                            "The extra units cannot be posted: {why}."
                        )));
                    }
                    let posted = unit.orders().post_item(&post, t)?;
                    if let Some(reason) = &posted.reason {
                        return Ok(self.reject(c, reason));
                    }
                    posted.trn_seq
                } else {
                    return Ok(self.reject(c, order::SENT_QTY_DECREASE));
                };
                self.applied_check(c, unit, p.rvc_no, p.check_no, t, Some(seq), None)
            },
            ctx,
        )
    }
}
