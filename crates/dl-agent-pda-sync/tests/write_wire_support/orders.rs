//! The order, table, KDS and reservation scenarios of `registry_write_wire` (RT-2017 R6c): rows
//! that carry each verb through its writes and the read-back of the check.

use dl_agent_pda_sync::contracts::wire::{CheckStateFingerprint, CheckStateHeader, CheckStateLine};
use dl_decimal::Decimal;

use super::{Scenario, V, done, framed, one, rows, sets};

const TABLE: &str = "12";

fn header(check: i64) -> Vec<u8> {
    rows(
        &["CheckNo", "TableNo", "Guests", "SubTotal", "TotalPaid"],
        &[&[V::I(check), V::S(TABLE), V::I(2), V::I(50_000), V::I(0)]],
    )
}

/// The check as `CHECK_STATE` reads it: the header and no line.
fn state(check: i64) -> Vec<u8> {
    sets(&[header(check), rows(&["TrnSeq"], &[])])
}

/// The fingerprint of [`state`].
pub fn fingerprint(check: i64) -> String {
    let h = CheckStateHeader {
        check_no: check,
        table_no: Some(TABLE.to_owned()),
        guests: 2,
        sub_total: Decimal::from(50_000),
        total_paid: Decimal::ZERO,
    };
    CheckStateFingerprint::compute(&h, std::iter::empty::<&CheckStateLine>())
}

fn line(seq: i64) -> [V; 11] {
    [
        V::I(seq),
        V::S("100"),
        V::S("COKE"),
        V::NullI,
        V::I(2),
        V::I(25_000),
        V::I(50_000),
        V::I(1),
        V::S("AN"),
        V::I(0),
        V::NullI,
    ]
}

/// The read-back of a check (`read_check`): header, the `CGTrn` probe (absent) and the lines.
fn read(check: i64) -> Vec<Vec<u8>> {
    let (a, b) = (line(2), line(3));
    vec![
        header(check),
        one(V::I4(0)),
        rows(
            &[
                "TrnSeq", "TrnCode", "ItemCode", "TrnDesc", "TrnQty", "Price", "Amount", "Seat",
                "Cashier", "Sent", "Note",
            ],
            &[&a, &b],
        ),
    ]
}

fn open() -> Vec<u8> {
    one(V::I4(1))
}

fn posted(seq: i64) -> Vec<u8> {
    rows(
        &["IsOut", "MessageResult", "TrnSeq"],
        &[&[V::I4(0), V::S("OK"), V::I(seq)]],
    )
}

/// `LINE_EDIT_FACTS` of line 2: an item line, `sent`, two units of COKE at 25,000, seat 1.
fn facts(sent: bool) -> Vec<u8> {
    rows(
        &[
            "TrnCode", "Sent", "Disc", "Child", "ItemCode", "Qty", "Price", "Seat", "Open", "Desc",
        ],
        &[&[
            V::S("100"),
            V::I4(i32::from(sent)),
            V::I4(0),
            V::I4(0),
            V::S("COKE"),
            V::I(2),
            V::I(25_000),
            V::I4(1),
            V::I4(0),
            V::NullI,
        ]],
    )
}

fn lock(check: i64) -> Vec<u8> {
    rows(&["CheckNo", "Status"], &[&[V::I(check), V::I4(1)]])
}

fn no_money() -> Vec<u8> {
    rows(
        &["Paid", "Tender", "Discount"],
        &[&[V::I(0), V::I4(0), V::I4(0)]],
    )
}

fn recalc() -> Vec<u8> {
    rows(
        &["RecalcFailed", "Total", "Message"],
        &[&[V::I4(0), V::I4(0), V::S("")]],
    )
}

fn item_lines() -> Vec<u8> {
    rows(&["TrnSeq"], &[&[V::I(2)], &[V::I(3)]])
}

/// The rows that move with line `seq` (order.items_move's group read).
fn group_of(seq: i64) -> Vec<u8> {
    rows(&["Seq"], &[&[V::I(seq)]])
}

fn with(mut head: Vec<Vec<u8>>, tail: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    head.extend(tail);
    head
}

/// The schema guard's column probe: nothing missing.
fn columns_ok() -> Vec<u8> {
    done(0)
}

pub fn scenarios() -> Vec<Scenario> {
    let merge_checks = format!(
        r#"[{{"check_no":9001,"expected":"{}"}},{{"check_no":9002,"expected":"{}"}}]"#,
        fingerprint(9001),
        fingerprint(9002)
    );
    vec![
        framed(
            "order.check_owner",
            "order.check_owner",
            r#"{"rvc_no":4,"check_no":9001,"new_owner":"BI","cashier":"AN"}"#,
            with(vec![rows(&["IsOut"], &[&[V::I4(0)]])], read(9001)),
            &["UPDATE dbo.TmpInvoice"],
        ),
        framed(
            "order.check_lock",
            "order.check_lock",
            r#"{"rvc_no":4,"check_no":9001,"mode":"lock","cashier":"AN","workstation":"PDA-03"}"#,
            with(vec![rows(&["IsOut"], &[&[V::I4(0)]])], read(9001)),
            &["INSERT INTO dbo.CheckOpenLog"],
        ),
        framed(
            "order.check_open",
            "order.check_open",
            r#"{"rvc_no":4,"table_no":"12","num_guest":2,"cashier":"AN"}"#,
            with(vec![one(V::I(9001))], read(9001)),
            &["pda.spOpenCheckNo body inlined"],
        ),
        framed(
            "order.item_post",
            "order.item_post",
            r#"{"rvc_no":4,"check_no":9001,"cashier":"AN","item_code":"COKE","qty":2,"seat_no":1,"price":25000,"note":"no ice","open_name":null,"allow_zero_open_price":false}"#,
            with(vec![open(), one(V::I4(1)), posted(2)], read(9001)),
            &["-- For an open-name item"],
        ),
        framed(
            "order.send",
            "order.send",
            r#"{"rvc_no":4,"check_no":9001,"table_no":"12","cashier":"AN","pda_handled":true}"#,
            with(
                vec![open(), rows(&["TrnSeq"], &[&[V::I(2)]]), done(1)],
                read(9001),
            ),
            &["pda.spSendOrder body inlined"],
        ),
        framed(
            "order.item_void (unsent)",
            "order.item_void",
            r#"{"rvc_no":4,"check_no":9001,"trn_seq":2,"cashier":"AN","sent":false,"reason":null,"author_cashier":null}"#,
            with(
                vec![
                    open(),
                    rows(&["TrnCode", "Sent"], &[&[V::S("100"), V::I4(0)]]),
                    done(0),
                    done(1),
                ],
                read(9001),
            ),
            &["-- pda.spVoidItem"],
        ),
        framed(
            "order.item_void (sent)",
            "order.item_void",
            r#"{"rvc_no":4,"check_no":9001,"trn_seq":2,"cashier":"AN","sent":true,"reason":"guest left","author_cashier":null}"#,
            with(
                vec![
                    open(),
                    rows(&["TrnCode", "Sent"], &[&[V::S("100"), V::I4(1)]]),
                    done(0),
                    done(1),
                ],
                read(9001),
            ),
            &["SELECT TOP 1 @TrnCode = TrnCode\nFROM dbo.TmpTrn WITH (NOLOCK)"],
        ),
        framed(
            "order.covers",
            "order.covers",
            r#"{"rvc_no":4,"check_no":9001,"num_guest":3,"num_child":1,"cashier":"AN"}"#,
            with(vec![open(), rows(&["IsOut"], &[&[V::I4(0)]])], read(9001)),
            &["IF @NumGuest < 0 OR @NumChild < 0"],
        ),
        framed(
            "order.combo.post",
            "order.combo.post",
            r#"{"rvc_no":4,"check_no":9001,"cashier":"AN","combo_code":"SET1","qty":1,"seat_no":1,"price":120000,"note":null,"selected_components":null}"#,
            with(vec![open(), posted(5)], read(9001)),
            &["CREATE TABLE #ComboComponents"],
        ),
        framed(
            "order.item_note (unsent: void and post)",
            "order.item_note",
            r#"{"rvc_no":4,"check_no":9001,"trn_seq":2,"note":"less salt","cashier":"AN"}"#,
            with(
                vec![
                    open(),
                    facts(false),
                    one(V::I4(1)),
                    done(0),
                    done(1),
                    posted(4),
                ],
                read(9001),
            ),
            &["-- pda.spVoidItem", "-- For an open-name item"],
        ),
        framed(
            "order.item_note (sent: in place)",
            "order.item_note",
            r#"{"rvc_no":4,"check_no":9001,"trn_seq":2,"note":"less salt","cashier":"AN"}"#,
            with(
                vec![
                    open(),
                    facts(true),
                    one(V::I4(1)),
                    done(0),
                    one(V::I4(1)),
                    rows(&["IsOut"], &[&[V::I4(0)]]),
                ],
                read(9001),
            ),
            &["DELETE FROM dbo.CGTrn WHERE TrnNo = @TrnSeq AND CGCode = 0;"],
        ),
        framed(
            "order.item_qty (unsent: in place)",
            "order.item_qty",
            r#"{"rvc_no":4,"check_no":9001,"trn_seq":2,"qty":3,"cashier":"AN"}"#,
            with(
                vec![
                    open(),
                    facts(false),
                    one(V::I4(0)),
                    rows(&["LineQtyDone"], &[&[V::I4(1)]]),
                ],
                read(9001),
            ),
            &["-- 070 grants these columns"],
        ),
        framed(
            "order.item_qty (sent: the extra units)",
            "order.item_qty",
            r#"{"rvc_no":4,"check_no":9001,"trn_seq":2,"qty":3,"cashier":"AN"}"#,
            with(
                vec![open(), facts(true), one(V::I4(0)), posted(4)],
                read(9001),
            ),
            &["-- For an open-name item"],
        ),
        framed(
            "order.table_change",
            "order.table_change",
            r#"{"rvc_no":4,"check_no":9001,"table_no":"14","num_guest":2,"cashier":"AN"}"#,
            with(vec![columns_ok(), open(), done(1)], read(9001)),
            &["pda.spTableInfo body inlined"],
        ),
        framed(
            "order.table_transfer",
            "order.table_transfer",
            r#"{"rvc_no":4,"check_no":9001,"to_table_no":"14","cashier":"AN"}"#,
            with(
                with(vec![columns_ok(), open()], read(9001)),
                with(vec![done(1), done(2)], read(9001)),
            ),
            &[
                "UPDATE dbo.TmpInvoice SET TableNo = @ToTableNo",
                "UPDATE dbo.tmpTrnInfo SET TableNo = @T WHERE CheckNo = @C",
            ],
        ),
        framed(
            "order.check_merge",
            "order.check_merge",
            &format!(
                r#"{{"rvc_no":4,"target_check_no":9001,"source_check_no":9002,"cashier":"AN","checks":{merge_checks}}}"#
            ),
            with(
                vec![
                    columns_ok(),
                    lock(9001),
                    state(9001),
                    lock(9002),
                    state(9002),
                    no_money(),
                    no_money(),
                    done(2),
                    done(2),
                    done(1),
                    recalc(),
                    recalc(),
                ],
                read(9001),
            ),
            &[
                "UPDATE dbo.TmpTrn SET CheckNo = @Target",
                "UPDATE dbo.tmpTrnInfo SET CheckNo = @Target",
                "DELETE FROM dbo.tmpInvoiceInfo WHERE CheckNo = @CheckNo",
                "EXEC dbo.UpdateTmpInvoice @CheckNo",
            ],
        ),
        framed(
            "order.items_move",
            "order.items_move",
            &format!(
                r#"{{"rvc_no":4,"from_check_no":9001,"to_check_no":9002,"trn_seqs":[2],"cashier":"AN","checks":{merge_checks}}}"#
            ),
            with(
                with(
                    vec![
                        columns_ok(),
                        lock(9001),
                        state(9001),
                        lock(9002),
                        state(9002),
                        no_money(),
                        no_money(),
                        item_lines(),
                        group_of(2),
                        done(1),
                        done(1),
                        done(0),
                        done(1),
                        recalc(),
                        recalc(),
                    ],
                    read(9001),
                ),
                read(9002),
            ),
            &[
                "UPDATE dbo.TmpTrn SET CheckNo = @ToCheckNo",
                "UPDATE dbo.tmpTrnInfo SET CheckNo = @ToCheckNo",
                "SAVE TRANSACTION ow1e_move_audit;",
                "INSERT INTO TrnActivities",
                "EXEC dbo.UpdateTmpInvoice @CheckNo",
            ],
        ),
        framed(
            "order.check_split",
            "order.check_split",
            &format!(
                r#"{{"rvc_no":4,"check_no":9001,"kind":"items","trn_seqs":[2],"cashier":"AN","state_fingerprint":"{}"}}"#,
                fingerprint(9001)
            ),
            with(
                with(
                    with(
                        vec![
                            columns_ok(),
                            lock(9001),
                            state(9001),
                            no_money(),
                            item_lines(),
                            one(V::I(2)),
                        ],
                        read(9001),
                    ),
                    vec![
                        one(V::I(9003)),
                        group_of(2),
                        done(1),
                        done(1),
                        done(0),
                        done(1),
                        recalc(),
                        recalc(),
                    ],
                ),
                with(read(9001), read(9003)),
            ),
            &[
                "pda.spOpenCheckNo body inlined",
                "UPDATE dbo.TmpTrn SET CheckNo = @ToCheckNo",
                "UPDATE dbo.tmpTrnInfo SET CheckNo = @ToCheckNo",
                "SAVE TRANSACTION ow1e_move_audit;",
                "EXEC dbo.UpdateTmpInvoice @CheckNo",
            ],
        ),
        framed(
            "order.check_cancel_empty",
            "order.check_cancel_empty",
            r#"{"rvc_no":4,"check_no":9001,"table_no":"12","cashier":"AN","opened_before":"2026-11-24T10:00:00"}"#,
            vec![
                columns_ok(),
                lock(9001),
                rows(
                    &["TableNo", "Before", "Lines"],
                    &[&[V::S(TABLE), V::I4(1), V::I4(0)]],
                ),
                no_money(),
                done(1),
            ],
            &["pda.spCancelOrder body inlined"],
        ),
        framed(
            "order.po_number",
            "order.po_number",
            r#"{"rvc_no":4,"check_no":9001,"po_number":"PO-77"}"#,
            vec![columns_ok(), open(), done(1)],
            &["DECLARE @PoMax int"],
        ),
        framed(
            "kds.line_state (accept)",
            "kds.line_state",
            r#"{"rvc_no":4,"check_no":9001,"line_seqs":[2,3],"action":"accept","cashier":"AN"}"#,
            vec![one(V::I4(1)), one(V::I4(1)), done(1), done(1)],
            &["UPDATE dbo.tmpTrnInfo SET KdsAcceptedTime = GETDATE()"],
        ),
        framed(
            "kds.line_state (done)",
            "kds.line_state",
            r#"{"rvc_no":4,"check_no":9001,"line_seqs":[2],"action":"done","cashier":"AN"}"#,
            vec![one(V::I4(1)), done(1)],
            &["UPDATE dbo.tmpTrnInfo SET IsDone = 1"],
        ),
        framed(
            "reservation.save",
            "reservation.save",
            r#"{"rvc_no":4,"guest_info":"Nguyen","num_adult":2,"num_child":0,"from_date_time":"2026-11-24T19:00:00","to_date_time":"2026-11-24T21:00:00","table_num":"12","tel_num":"0900","booker":null,"company_name":null,"vat_code":null,"address":null}"#,
            vec![one(V::I4(31))],
            &["INSERT INTO dbo.TableReservation ("],
        ),
        framed(
            "reservation.cancel",
            "reservation.cancel",
            r#"{"rvc_no":4,"id":31,"cancelled_by":"AN"}"#,
            vec![done(1)],
            &["DELETE FROM dbo.TableReservation WHERE"],
        ),
    ]
}
