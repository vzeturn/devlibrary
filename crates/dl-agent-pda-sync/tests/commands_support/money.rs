//! The money verbs over the fake book (port of the C# `FakeOrderCommandUnit.Money`,
//! ADR 0174): a tender is a non-item line (transaction code [`TENDER_CODE`]), the close
//! checks the balance like the batch, marks the check closed and drops its lines, and a
//! repeated close answers already closed.

use std::collections::BTreeMap;

use dl_agent_pda_sync::commands::{
    FolioReversal, OrderCloseOutcome, OrderPostOutcome, OrderReopenOutcome,
};
use dl_agent_pda_sync::contracts::wire::{
    OrderCheckClosePayload, OrderCheckCloseResult, OrderCheckLine, OrderCheckReopenPayload,
    OrderFocSettlePayload, OrderRoomChargePayload, OrderTenderAddPayload, OrderTenderRemovePayload,
    money_command_reasons as money, order_command_reasons as reasons,
};
use dl_decimal::Decimal;

use super::Unit;

/// The transaction code of a fake tender line.
pub const TENDER_CODE: &str = "300";

impl Unit<'_> {
    fn is_open(&self, rvc_no: i32, check_no: i64) -> bool {
        self.s
            .orders
            .checks
            .get(&(rvc_no, check_no))
            .is_some_and(|c| c.status == 1)
    }

    pub(super) fn fake_add_foc(&mut self, p: &OrderFocSettlePayload) -> OrderPostOutcome {
        self.owner
            .call(format!("foc {} {} {}", p.check_no, p.label, p.amount));
        if !self.is_open(p.rvc_no, p.check_no) {
            return OrderPostOutcome::refused(reasons::BILL_NOT_OPEN);
        }
        let seq = self.s.orders.next_trn_seq;
        self.s.orders.next_trn_seq += 1;
        self.s.orders.lines.insert(
            (p.check_no, seq),
            OrderCheckLine {
                line_seq: seq,
                transaction_code: Some(TENDER_CODE.to_owned()),
                item_code: Some("FOC".to_owned()),
                item_name: Some("FOC".to_owned()),
                qty: Decimal::ONE,
                price: p.amount,
                amount: p.amount,
                seat_no: 0,
                cashier: Some(p.cashier.clone()),
                sent: true,
                note: p.note.clone(),
            },
        );
        self.touch(p.rvc_no, p.check_no);
        OrderPostOutcome::posted(seq)
    }

    pub(super) fn fake_add_room_charge(&mut self, p: &OrderRoomChargePayload) -> OrderPostOutcome {
        self.owner.call(format!(
            "roomcharge {} {} {} {}",
            p.check_no, p.room_no, p.folio_num, p.amount
        ));
        if !self.is_open(p.rvc_no, p.check_no) {
            return OrderPostOutcome::refused(reasons::BILL_NOT_OPEN);
        }
        let seq = self.s.orders.next_trn_seq;
        self.s.orders.next_trn_seq += 1;
        self.s.orders.lines.insert(
            (p.check_no, seq),
            OrderCheckLine {
                line_seq: seq,
                transaction_code: Some(TENDER_CODE.to_owned()),
                item_code: Some("ROOM CHARGE".to_owned()),
                item_name: Some("ROOM CHARGE".to_owned()),
                qty: Decimal::ONE,
                price: p.amount,
                amount: p.amount,
                seat_no: 0,
                cashier: Some(p.cashier.clone()),
                sent: true,
                note: p.reference.clone(),
            },
        );
        self.touch(p.rvc_no, p.check_no);
        OrderPostOutcome::posted(seq)
    }

    pub(super) fn fake_add_tender(&mut self, p: &OrderTenderAddPayload) -> OrderPostOutcome {
        self.owner.call(format!(
            "tender {} {} {}",
            p.check_no, p.payment_type, p.amount
        ));
        if !self.is_open(p.rvc_no, p.check_no) {
            return OrderPostOutcome::refused(reasons::BILL_NOT_OPEN);
        }
        let seq = self.s.orders.next_trn_seq;
        self.s.orders.next_trn_seq += 1;
        self.s.orders.lines.insert(
            (p.check_no, seq),
            OrderCheckLine {
                line_seq: seq,
                transaction_code: Some(TENDER_CODE.to_owned()),
                item_code: Some(p.payment_type.clone()),
                item_name: Some(p.payment_type.clone()),
                qty: Decimal::ONE,
                price: p.amount,
                amount: p.amount,
                seat_no: 0,
                cashier: Some(p.cashier.clone()),
                sent: true,
                note: p.reference.clone(),
            },
        );
        self.touch(p.rvc_no, p.check_no);
        OrderPostOutcome::posted(seq)
    }

    pub(super) fn fake_remove_tender(&mut self, p: &OrderTenderRemovePayload) -> Option<String> {
        self.owner
            .call(format!("untender {} {}", p.check_no, p.trn_seq));
        if !self.is_open(p.rvc_no, p.check_no) {
            return Some(reasons::BILL_NOT_OPEN.to_owned());
        }
        let key = (p.check_no, p.trn_seq);
        let is_tender = self
            .s
            .orders
            .lines
            .get(&key)
            .is_some_and(|l| l.transaction_code.as_deref() == Some(TENDER_CODE));
        if !is_tender {
            return Some(money::TENDER_NOT_FOUND.to_owned());
        }
        self.s.orders.lines.remove(&key);
        self.touch(p.rvc_no, p.check_no);
        None
    }

    pub(super) fn fake_close_check(&mut self, p: &OrderCheckClosePayload) -> OrderCloseOutcome {
        self.owner.call(format!("close {}", p.check_no));
        let key = (p.rvc_no, p.check_no);
        let Some(status) = self.s.orders.checks.get(&key).map(|c| c.status) else {
            return OrderCloseOutcome::refused(reasons::BILL_NOT_OPEN);
        };
        let bill = |sub_total, total_paid, already_closed| OrderCheckCloseResult {
            rvc_no: p.rvc_no,
            check_no: p.check_no,
            close_no: p.check_no,
            sub_total,
            total_paid,
            already_closed,
        };
        if status == 2 {
            return OrderCloseOutcome::done(bill(Decimal::ZERO, Decimal::ZERO, true));
        }
        let lines: Vec<&OrderCheckLine> = self
            .s
            .orders
            .lines
            .iter()
            .filter(|(k, _)| k.0 == p.check_no)
            .map(|(_, l)| l)
            .collect();
        let sub_total = lines
            .iter()
            .filter(|l| l.is_item())
            .fold(Decimal::ZERO, |a, l| a + l.amount);
        let paid = lines
            .iter()
            .filter(|l| is_tender(l))
            .fold(Decimal::ZERO, |a, l| a + l.amount);
        if paid < sub_total {
            return OrderCloseOutcome::refused(money::UNDERPAID);
        }
        if paid > sub_total {
            return OrderCloseOutcome::refused(money::OVERPAID);
        }
        let room = lines
            .iter()
            .filter(|l| is_room_charge(l))
            .fold(Decimal::ZERO, |a, l| a + l.amount);
        if let Some(c) = self.s.orders.checks.get_mut(&key) {
            c.status = 2;
        }
        let (moved, kept): (BTreeMap<_, _>, BTreeMap<_, _>) =
            std::mem::take(&mut self.s.orders.lines)
                .into_iter()
                .partition(|(k, _)| k.0 == p.check_no);
        self.s.orders.lines = kept;
        self.s.orders.closed_lines.extend(moved);
        if room != Decimal::ZERO {
            self.s.orders.folio.push(room);
        }
        OrderCloseOutcome::done(bill(sub_total, paid, false))
    }

    pub(super) fn fake_reopen_check(&mut self, p: &OrderCheckReopenPayload) -> OrderReopenOutcome {
        self.owner.call(format!("reopen {}", p.check_no));
        let key = (p.rvc_no, p.check_no);
        match self.s.orders.checks.get(&key).map(|c| c.status) {
            None => return OrderReopenOutcome::refused(reasons::CHECK_NOT_FOUND),
            Some(2) => {}
            Some(_) => return OrderReopenOutcome::refused(money::CHECK_NOT_CLOSED),
        }
        if let Some(reason) = self.owner.knobs().reopen_refusal.clone() {
            return OrderReopenOutcome::refused(&reason);
        }
        let (moved, kept): (BTreeMap<_, _>, BTreeMap<_, _>) =
            std::mem::take(&mut self.s.orders.closed_lines)
                .into_iter()
                .partition(|(k, _)| k.0 == p.check_no);
        self.s.orders.closed_lines = kept;
        let room: Vec<Decimal> = moved
            .iter()
            .filter(|(_, l)| is_room_charge(l))
            .map(|(_, l)| l.amount)
            .collect();
        let amount = room.iter().fold(Decimal::ZERO, |a, x| a + *x);
        self.s.orders.lines.extend(moved);
        if let Some(c) = self.s.orders.checks.get_mut(&key) {
            c.status = 1;
        }
        self.touch(p.rvc_no, p.check_no);
        let reversed = amount != Decimal::ZERO;
        if reversed {
            self.s.orders.folio.push(Decimal::ZERO - amount);
        }
        OrderReopenOutcome::done(FolioReversal {
            folio_reversed: reversed,
            folio_num: if reversed { FAKE_FOLIO } else { 0 },
            reversed_lines: i32::try_from(room.len()).unwrap_or(i32::MAX),
            reversed_amount: Decimal::ZERO - amount,
        })
    }
}

fn is_tender(l: &OrderCheckLine) -> bool {
    l.transaction_code.as_deref() == Some(TENDER_CODE)
}

/// The folio number the fake posts room charges to.
pub const FAKE_FOLIO: i64 = 501;

fn is_room_charge(l: &OrderCheckLine) -> bool {
    is_tender(l) && l.item_code.as_deref() == Some("ROOM CHARGE")
}

// RT-2107 POS verbs: gift card, foreign currency, deposit and points on the fake. Card ids steer the refusals:
// "EMPTY" has no balance, "NOLIMIT" is under its limit, "SAME" already holds the deposit; the card balance is 500000.
impl Unit<'_> {
    fn fake_tender_line(
        &mut self,
        rvc: i32,
        check_no: i64,
        code: &str,
        amount: Decimal,
        cashier: &str,
    ) -> i64 {
        let seq = self.s.orders.next_trn_seq;
        self.s.orders.next_trn_seq += 1;
        self.s.orders.lines.insert(
            (check_no, seq),
            OrderCheckLine {
                line_seq: seq,
                transaction_code: Some(TENDER_CODE.to_owned()),
                item_code: Some(code.to_owned()),
                item_name: Some(code.to_owned()),
                qty: Decimal::ONE,
                price: amount,
                amount,
                seat_no: 0,
                cashier: Some(cashier.to_owned()),
                sent: true,
                note: None,
            },
        );
        self.touch(rvc, check_no);
        seq
    }

    pub(super) fn fake_add_giftcard(
        &mut self,
        p: &dl_agent_pda_sync::contracts::wire::OrderGiftcardTenderPayload,
    ) -> OrderPostOutcome {
        self.owner.call(format!(
            "giftcard {} {} {}",
            p.check_no, p.card_id, p.amount
        ));
        if !self.is_open(p.rvc_no, p.check_no) {
            return OrderPostOutcome::refused(reasons::BILL_NOT_OPEN);
        }
        if p.card_id == "EMPTY" {
            return OrderPostOutcome::refused("giftcard_no_balance");
        }
        if p.amount > Decimal::from(500_000) {
            return OrderPostOutcome::refused("giftcard_insufficient");
        }
        OrderPostOutcome::posted(
            self.fake_tender_line(p.rvc_no, p.check_no, "GC", p.amount, &p.cashier),
        )
    }

    /// RT-3816 `order.tender_deposit`: an amount above 1000000 is above the due, a settlement code below 200 is not a tender.
    pub(super) fn fake_add_deposit_tender(
        &mut self,
        p: &dl_agent_pda_sync::contracts::wire::OrderTenderDepositPayload,
    ) -> OrderPostOutcome {
        self.owner
            .call(format!("deposit_tender {} {}", p.check_no, p.amount));
        if !self.is_open(p.rvc_no, p.check_no) {
            return OrderPostOutcome::refused(reasons::BILL_NOT_OPEN);
        }
        if p.trn_code.is_some_and(|c| c < 200) {
            return OrderPostOutcome::refused("tender_not_configured");
        }
        if p.amount > Decimal::from(1_000_000) {
            return OrderPostOutcome::refused("amount_exceeds_due");
        }
        OrderPostOutcome::posted(
            self.fake_tender_line(p.rvc_no, p.check_no, "DEPOSIT", p.amount, &p.cashier),
        )
    }

    pub(super) fn fake_add_currency(
        &mut self,
        p: &dl_agent_pda_sync::contracts::wire::OrderCurrencyTenderPayload,
    ) -> OrderPostOutcome {
        self.owner.call(format!(
            "currency {} {} {}",
            p.check_no, p.cr_code, p.foreign_amount
        ));
        if !self.is_open(p.rvc_no, p.check_no) {
            return OrderPostOutcome::refused(reasons::BILL_NOT_OPEN);
        }
        if p.base_cash + p.foreign_base - p.change_base != p.pay_base {
            return OrderPostOutcome::refused("tender_unbalanced");
        }
        OrderPostOutcome::posted(
            self.fake_tender_line(p.rvc_no, p.check_no, "CASH", p.pay_base, &p.cashier),
        )
    }

    pub(super) fn fake_settle_deposit(
        &mut self,
        p: &dl_agent_pda_sync::contracts::wire::OrderDepositSettlePayload,
    ) -> OrderPostOutcome {
        self.owner
            .call(format!("deposit {} {}", p.check_no, p.card_id));
        if !self.is_open(p.rvc_no, p.check_no) {
            return OrderPostOutcome::refused(reasons::BILL_NOT_OPEN);
        }
        match p.card_id.as_str() {
            "NOLIMIT" => OrderPostOutcome::refused("card_under_limit"),
            "SAME" => OrderPostOutcome::posted(0),
            _ => OrderPostOutcome::posted(9001),
        }
    }

    pub(super) fn fake_member_points(
        &mut self,
        p: &dl_agent_pda_sync::contracts::wire::MemberPointsBalancePayload,
    ) -> Result<Decimal, String> {
        self.owner.call(format!("points {}", p.member_id));
        if p.member_id == "M1" {
            Ok("125.50".parse().expect("decimal"))
        } else {
            Err("member_not_found".to_owned())
        }
    }
}
