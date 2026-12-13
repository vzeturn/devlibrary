//! RT-2107 slice 2: `order.item_note` / `order.item_qty` on SQL Server as the `pda_sync` login the real bootstrap
//! creates, on the SMILE_POS fixture of `live_support`. An unsent line is voided and posted again (new `TrnSeq`, the
//! old one archived to `VoidTrn`, same price, seat and note); a sent line keeps its row (note in place, extra units on a
//! new unsent line, a lower quantity refused); a discounted line, a closed check and a missing line are refused with
//! nothing written. Every command is delivered twice and writes once.
//!
//! Gated on `PDA_SYNC_TEST_SQL`; run with `--test-threads=1` (the `pda_sync` login is server-wide).

mod live_support;

use dl_agent_pda_sync::commands::params::{LINE_EDIT_SET_QTY, set_qty_parameters};
use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    OrderCheckOpenPayload, OrderCheckResult, OrderItemNotePayload, OrderItemPostPayload,
    OrderItemQtyPayload, OrderSendPayload, SyncCommand, check_aggregate, order_aggregate,
    order_command_reasons as order, order_command_types as o,
};
use dl_tds::Param;
use live_support::orders::{CLERK, Live, command, dec};

const RVC: i32 = 25;

fn key(check: i64) -> String {
    check_aggregate::key(RVC, check)
}

fn open(t: &Live) -> i64 {
    let p = OrderCheckOpenPayload {
        rvc_no: RVC,
        table_no: "T9".into(),
        num_guest: 2,
        cashier: CLERK.into(),
    };
    t.applied(&command(
        o::CHECK_OPEN,
        p.to_element(),
        &order_aggregate::open(RVC, dl_uuid::Uuid::new_v4()),
        None,
    ))
    .check_no
}

fn post(t: &Live, check: i64, qty: &str, note: Option<&str>) -> OrderCheckResult {
    let p = OrderItemPostPayload {
        rvc_no: RVC,
        check_no: check,
        cashier: CLERK.into(),
        item_code: "CF01".into(),
        qty: dec(qty),
        seat_no: 1,
        price: dec("25000"),
        note: note.map(str::to_owned),
        open_name: None,
        allow_zero_open_price: false,
    };
    t.applied(&command(o::ITEM_POST, p.to_element(), &key(check), None))
}

fn send(t: &Live, check: i64) {
    let p = OrderSendPayload {
        rvc_no: RVC,
        check_no: check,
        table_no: None,
        cashier: CLERK.into(),
        pda_handled: None,
    };
    t.applied(&command(o::SEND, p.to_element(), &key(check), None));
}

fn note_cmd(check: i64, seq: i64, note: Option<&str>, expected: Option<&str>) -> SyncCommand {
    let p = OrderItemNotePayload {
        rvc_no: RVC,
        check_no: check,
        trn_seq: seq,
        note: note.map(str::to_owned),
        cashier: CLERK.into(),
    };
    command(o::ITEM_NOTE, p.to_element(), &key(check), expected)
}

fn qty_cmd(check: i64, seq: i64, qty: &str) -> SyncCommand {
    let p = OrderItemQtyPayload {
        rvc_no: RVC,
        check_no: check,
        trn_seq: seq,
        qty: dec(qty),
        cashier: CLERK.into(),
    };
    command(o::ITEM_QTY, p.to_element(), &key(check), None)
}

fn lines(t: &Live, check: i64) -> Vec<String> {
    t.rows(
        "SELECT CAST(t.TrnSeq AS bigint), t.ItemCode, CAST(t.TrnQty AS decimal(18, 2)), t.ItemPrice, \
         CAST(t.BaseTTL AS decimal(18, 0)), ISNULL(t.MealPeriod, 0), \
         ISNULL((SELECT TOP 1 g.CGName FROM dbo.CGTrn g WHERE g.TrnNo = t.TrnSeq AND g.CGCode = 0), '') \
         FROM dbo.tmpTrn t WHERE t.CheckNo = @c ORDER BY t.TrnSeq",
        &[Param::new("c", check)],
    )
}

fn voided(t: &Live, seq: i64) -> String {
    t.one(
        "SELECT CAST(COUNT(*) AS int) FROM dbo.VoidTrn WHERE TrnSeq = @s",
        &[Param::new("s", seq)],
    )
}

fn sub_total(t: &Live, check: i64) -> String {
    t.one(
        "SELECT CAST(SubTotal AS decimal(18, 0)) FROM dbo.tmpInvoice WHERE CheckNo = @c",
        &[Param::new("c", check)],
    )
}

#[test]
fn an_unsent_line_is_posted_again_with_its_new_note_or_quantity() {
    let Some(t) = Live::start() else { return };
    let check = open(&t);
    let first = post(&t, check, "2", Some("it da")).trn_seq.unwrap();
    assert_eq!(sub_total(&t, check), "50000");

    // Note: the line is voided and posted again (new seq, the new note, same qty/price/seat).
    let noted = t.applied(&note_cmd(
        check,
        first,
        Some(" nhieu da "),
        Some(&t.seen(check)),
    ));
    let second = noted.trn_seq.unwrap();
    assert!(second > first, "a new line number");
    assert_eq!(
        lines(&t, check),
        [format!("{second}|CF01|2|25000|50000|1|nhieu da")]
    );
    // An unfired line of a check never re-opened leaves no VoidTrn row (RT-2195, frmCheck.cs:5004-5081).
    assert_eq!(voided(&t, first), "0");
    assert_eq!(noted.lines[0].note.as_deref(), Some("nhieu da"));
    assert_eq!(sub_total(&t, check), "50000");

    // Quantity: written in place as POS WIN does, same line number, nothing archived.
    let more = t.applied(&qty_cmd(check, second, "3"));
    assert_eq!(more.trn_seq, Some(second));
    let third = second;
    assert_eq!(voided(&t, second), "0");
    assert_eq!(
        lines(&t, check),
        [format!("{third}|CF01|3|25000|75000|1|nhieu da")]
    );
    assert_eq!(sub_total(&t, check), "75000");

    // The same quantity or note again changes nothing.
    let before = t.rows("SELECT CAST(COUNT(*) AS int) FROM dbo.VoidTrn", &[]);
    assert_eq!(t.applied(&qty_cmd(check, third, "3")).trn_seq, Some(third));
    assert_eq!(
        t.applied(&note_cmd(check, third, Some("nhieu da"), None))
            .trn_seq,
        Some(third)
    );
    assert_eq!(
        t.rows("SELECT CAST(COUNT(*) AS int) FROM dbo.VoidTrn", &[]),
        before
    );

    // Clearing the note re-posts without one.
    let cleared = t
        .applied(&note_cmd(check, third, None, None))
        .trn_seq
        .unwrap();
    assert_eq!(
        lines(&t, check),
        [format!("{cleared}|CF01|3|25000|75000|1|")]
    );
}

#[test]
fn a_sent_line_keeps_its_row_grows_by_a_new_line_and_never_shrinks() {
    let Some(t) = Live::start() else { return };
    let check = open(&t);
    let seq = post(&t, check, "2", Some("it da")).trn_seq.unwrap();
    send(&t, check);

    // Note in place.
    let noted = t.applied(&note_cmd(check, seq, Some("khong da"), None));
    assert_eq!(noted.trn_seq, Some(seq));
    assert_eq!(
        lines(&t, check),
        [format!("{seq}|CF01|2|25000|50000|1|khong da")]
    );
    assert_eq!(voided(&t, seq), "0");

    // More units: a new unsent line for the extra, same note; the kitchen's line untouched.
    let grown = t.applied(&qty_cmd(check, seq, "5"));
    let extra = grown.trn_seq.unwrap();
    assert!(extra > seq);
    assert_eq!(
        lines(&t, check),
        [
            format!("{seq}|CF01|2|25000|50000|1|khong da"),
            format!("{extra}|CF01|3|25000|75000|1|khong da"),
        ]
    );
    assert!(
        !grown
            .lines
            .iter()
            .find(|l| l.line_seq == extra)
            .unwrap()
            .sent
    );
    assert_eq!(sub_total(&t, check), "125000");

    // Fewer units of a sent line: refused, nothing written.
    t.refused(&qty_cmd(check, seq, "1"), order::SENT_QTY_DECREASE);
    assert_eq!(sub_total(&t, check), "125000");
    assert_eq!(voided(&t, seq), "0");
}

#[test]
fn a_discounted_line_a_closed_check_and_a_missing_line_are_refused_without_a_write() {
    let Some(t) = Live::start() else { return };
    let check = open(&t);
    let seq = post(&t, check, "2", None).trn_seq.unwrap();
    let c = [Param::new("c", check)];

    t.refused(&qty_cmd(check, seq + 1000, "3"), order::LINE_NOT_FOUND);
    t.refused(
        &note_cmd(check, seq + 1000, Some("x"), None),
        order::LINE_NOT_FOUND,
    );

    t.admin("UPDATE dbo.tmpTrn SET DscRef = 1 WHERE CheckNo = @c", &c);
    t.refused(&qty_cmd(check, seq, "3"), order::DISCOUNT_ON_LINE);
    t.refused(
        &note_cmd(check, seq, Some("x"), None),
        order::DISCOUNT_ON_LINE,
    );
    t.admin("UPDATE dbo.tmpTrn SET DscRef = NULL WHERE CheckNo = @c", &c);

    // A state the user did not see: the envelope's expected_hash guard.
    t.refused(
        &note_cmd(check, seq, Some("x"), Some("cs1:00")),
        "check_changed",
    );

    t.admin(
        "UPDATE dbo.tmpInvoice SET Status = 2 WHERE CheckNo = @c",
        &c,
    );
    t.refused(&qty_cmd(check, seq, "3"), order::BILL_NOT_OPEN);
    t.refused(&note_cmd(check, seq, Some("x"), None), order::BILL_NOT_OPEN);
    assert_eq!(lines(&t, check), [format!("{seq}|CF01|2|25000|50000|1|")]);
    assert_eq!(voided(&t, seq), "0");
}

/// POS WIN's `SplitTrn` rounds the removed share with VB `Math.Round`: a half goes to the even number.
#[test]
fn a_halved_odd_amount_rounds_half_even_as_pos_win_does() {
    let Some(t) = Live::start() else { return };
    let check = open(&t);
    let seq = post(&t, check, "2", None).trn_seq.unwrap();
    // Halves of 5 and 7 are 2.5 and 3.5: half-even removes 2 and 4.
    t.admin(
        "UPDATE dbo.tmpTrn SET TrnBase = 5, TrnPref = 7 WHERE TrnSeq = @s",
        &[Param::new("s", seq)],
    );
    assert_eq!(t.applied(&qty_cmd(check, seq, "1")).trn_seq, Some(seq));
    assert_eq!(
        t.rows(
            "SELECT CAST(TrnBase AS int), CAST(TrnPref AS int) FROM dbo.tmpTrn WHERE TrnSeq = @s",
            &[Param::new("s", seq)],
        ),
        ["3|3"]
    );
}

/// The quantity the line already holds writes nothing, whoever runs the batch.
#[test]
fn the_current_quantity_writes_nothing() {
    let Some(t) = Live::start() else { return };
    let check = open(&t);
    let seq = post(&t, check, "2", None).trn_seq.unwrap();
    t.admin(
        "IF OBJECT_ID(N'dbo.TrnActivities') IS NULL CREATE TABLE dbo.TrnActivities (tTime datetime, RVC int, Cashier varchar(10), CheckNo bigint, ToCheckNo bigint, TrnNo bigint, ActCode int, ActName varchar(20), TrnAmount float)",
        &[],
    );
    let count = || {
        t.one(
            "SELECT CAST((SELECT COUNT(*) FROM dbo.TrnActivities WHERE TrnNo = @s) + (SELECT COUNT(*) FROM dbo.tmpTrn WHERE TrnSeq = @s AND Split = 1) AS int)",
            &[Param::new("s", seq)],
        )
    };
    let before = count();
    t.admin(
        LINE_EDIT_SET_QTY,
        &set_qty_parameters(RVC, check, seq, dec("2"), CLERK),
    );
    assert_eq!(count(), before);
}
