//! RT-2107 S3: `order.check_split` on SQL Server as the `pda_sync` login of the real bootstrap
//! (`080`/`090` grants), on the SMILE_POS fixture of `live_support`. The check is opened,
//! posted and sent by the order verbs themselves; POS WIN's payments and discounts are admin
//! writes. Each command is delivered twice: one new check, one `Pda_SyncCommandLog` row, the
//! same answer; a paid, discounted or changed check, a line it does not hold and a split of every
//! line are logged refusals that write nothing. Every split kind (items, seats, guests, amount) reaches the store as the
//! lines to move and runs the same batch.
//!
//! Gated on `PDA_SYNC_TEST_SQL`; run with `--test-threads=1`.

mod live_support;

use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    OrderCheckOpenPayload, OrderCheckSplitPayload, OrderItemPostPayload, OrderSendPayload,
    SyncCommand, check_aggregate, check_split_kinds, order_aggregate,
    order_command_reasons as order, order_command_types as o, site_command_reasons,
    table_command_reasons as table, table_command_types as tt,
};
use dl_tds::Param;
use live_support::orders::{CLERK, Live, command, dec};

const RVC: i32 = 3;

/// An open check on `table` with two guests and one sent item line per price.
fn seed(t: &Live, table: &str, prices: &[&str]) -> (i64, Vec<i64>) {
    let open = OrderCheckOpenPayload {
        rvc_no: RVC,
        table_no: table.to_owned(),
        num_guest: 2,
        cashier: CLERK.to_owned(),
    };
    let check = t
        .applied(&command(
            o::CHECK_OPEN,
            open.to_element(),
            &order_aggregate::open(RVC, dl_uuid::Uuid::new_v4()),
            None,
        ))
        .check_no;
    let key = check_aggregate::key(RVC, check);
    let mut seqs = Vec::new();
    for price in prices {
        let p = OrderItemPostPayload {
            rvc_no: RVC,
            check_no: check,
            cashier: CLERK.to_owned(),
            item_code: "C".to_owned(),
            qty: dec("1"),
            seat_no: 0,
            price: dec(price),
            note: None,
            open_name: None,
            allow_zero_open_price: false,
        };
        let posted = t.applied(&command(o::ITEM_POST, p.to_element(), &key, None));
        seqs.push(posted.trn_seq.unwrap());
    }
    let send = OrderSendPayload {
        rvc_no: RVC,
        check_no: check,
        table_no: None,
        cashier: CLERK.to_owned(),
        pda_handled: None,
    };
    t.applied(&command(o::SEND, send.to_element(), &key, None));
    (check, seqs)
}

fn split(t: &Live, check: i64, seqs: &[i64], seen: Option<&str>) -> SyncCommand {
    split_as(t, check, seqs, seen, check_split_kinds::ITEMS)
}

fn split_as(t: &Live, check: i64, seqs: &[i64], seen: Option<&str>, kind: &str) -> SyncCommand {
    let p = OrderCheckSplitPayload {
        rvc_no: RVC,
        check_no: check,
        kind: kind.to_owned(),
        trn_seqs: seqs.to_vec(),
        cashier: CLERK.to_owned(),
        state_fingerprint: seen.map_or_else(|| t.seen(check), str::to_owned),
    };
    command(
        tt::CHECK_SPLIT,
        p.to_element(),
        &check_aggregate::key(RVC, check),
        None,
    )
}

fn lines_of(t: &Live, check: i64) -> Vec<String> {
    t.rows(
        "SELECT CAST(TrnSeq AS bigint) FROM dbo.tmpTrn WHERE CheckNo = @c ORDER BY TrnSeq",
        &[Param::new("c", check)],
    )
}

fn info_of(t: &Live, check: i64) -> Vec<String> {
    t.rows(
        "SELECT CAST(TrnNo AS bigint) FROM dbo.tmpTrnInfo WHERE CheckNo = @c ORDER BY TrnNo",
        &[Param::new("c", check)],
    )
}

fn texts(seqs: &[i64]) -> Vec<String> {
    let mut v: Vec<i64> = seqs.to_vec();
    v.sort_unstable();
    v.iter().map(i64::to_string).collect()
}

#[test]
fn split_opens_a_check_on_the_same_table_and_moves_the_lines_exactly_once() {
    let Some(t) = Live::start() else { return };
    let (from, seqs) = seed(&t, "T4", &["10000", "30000", "40000"]);
    let (kept, a, b) = (seqs[0], seqs[1], seqs[2]);
    let checks_before = t.one("SELECT COUNT(*) FROM dbo.tmpInvoice", &[]);

    let r = t.applied_multi(&split(&t, from, &[b, a, a], None));

    assert!(r.removed.is_empty());
    assert_eq!(r.checks.len(), 2);
    let new_check = r.checks[1].check_no;
    assert_ne!(new_check, from);
    assert_eq!(
        t.one("SELECT COUNT(*) FROM dbo.tmpInvoice", &[]),
        (checks_before.parse::<i64>().unwrap() + 1).to_string(),
        "one new check, even on redelivery"
    );
    assert_eq!(r.check(from).unwrap().fingerprint_after, t.seen(from));
    assert_eq!(
        r.check(new_check).unwrap().fingerprint_after,
        t.seen(new_check)
    );
    assert_eq!(r.check(from).unwrap().sub_total, dec("10000"));
    assert_eq!(r.check(new_check).unwrap().sub_total, dec("70000"));
    assert_eq!(lines_of(&t, from), texts(&[kept]));
    assert_eq!(info_of(&t, from), texts(&[kept]));
    assert_eq!(lines_of(&t, new_check), texts(&[a, b]));
    assert_eq!(info_of(&t, new_check), texts(&[a, b]));
    // A split check has no guests of its own (mdlMain.CopyCheck 162033, split.yaml; RT-2195).
    assert_eq!(
        t.one(
            "SELECT TableNo, CAST(NGuest AS int), Status, RVC, OpenBy FROM dbo.tmpInvoice WHERE CheckNo = @c",
            &[Param::new("c", new_check)]
        ),
        format!("T4|0|1|{RVC}|{CLERK}")
    );
    assert_eq!(
        t.rows(
            "SELECT CAST(CheckNo AS bigint), CAST(ToCheckNo AS bigint), CAST(TrnNo AS bigint), ActCode, ActName, \
             CAST(TrnAmount AS int), Cashier FROM dbo.TrnActivities WHERE ToCheckNo = @c ORDER BY TrnNo",
            &[Param::new("c", new_check)]
        ),
        [
            format!("{from}|{new_check}|{a}|3|MOVE|30000|{CLERK}"),
            format!("{from}|{new_check}|{b}|3|MOVE|40000|{CLERK}"),
        ],
        "the redelivery wrote no second audit"
    );
}

/// The cloud resolves seats, guests and amount splits to the lines that move (RT-2107 test POS run): on the store every
/// kind is the same move, so each one opens one new check holding exactly the lines it names.
#[test]
fn every_split_kind_moves_the_lines_it_names() {
    let Some(t) = Live::start() else { return };
    for (table, kind) in [
        ("T21", check_split_kinds::SEATS),
        ("T22", check_split_kinds::GUESTS),
        ("T23", check_split_kinds::AMOUNT),
    ] {
        let (from, seqs) = seed(&t, table, &["10000", "30000"]);
        let r = t.applied_multi(&split_as(&t, from, &[seqs[1]], None, kind));
        assert_eq!(r.checks.len(), 2, "{kind}");
        let new_check = r.checks[1].check_no;
        assert_eq!(lines_of(&t, from), texts(&[seqs[0]]), "{kind}");
        assert_eq!(lines_of(&t, new_check), texts(&[seqs[1]]), "{kind}");
        assert_eq!(r.check(from).unwrap().sub_total, dec("10000"), "{kind}");
        assert_eq!(
            r.check(new_check).unwrap().sub_total,
            dec("30000"),
            "{kind}"
        );
        assert_eq!(
            r.check(new_check).unwrap().fingerprint_after,
            t.seen(new_check),
            "{kind}"
        );
    }
}

#[test]
fn refusals_are_logged_and_write_nothing() {
    let Some(t) = Live::start() else { return };
    let (paid, paid_seqs) = seed(&t, "T6", &["30000", "20000"]);
    let (discounted, discounted_seqs) = seed(&t, "T8", &["30000", "20000"]);
    let (plain, plain_seqs) = seed(&t, "T9", &["30000", "20000"]);
    t.admin(
        "UPDATE dbo.tmpInvoice SET TotalPaid = 10000 WHERE CheckNo = @c",
        &[Param::new("c", paid)],
    );
    t.admin(
        "INSERT dbo.tmpTrn (CheckNo, TrnSeq, RVC, TrnCode, ItemCode, ItemPrice, TrnQty) VALUES (@c, @c * 10 + 1, 3, 150, 'DSC10', 3000, 1)",
        &[Param::new("c", discounted)],
    );
    let all = [paid, discounted, plain];
    let state = || -> Vec<String> {
        let mut v: Vec<String> = all
            .iter()
            .flat_map(|&n| {
                let mut v = lines_of(&t, n);
                v.extend(info_of(&t, n));
                v.push(t.one(
                    "SELECT TableNo, Status, TotalPaid FROM dbo.tmpInvoice WHERE CheckNo = @c",
                    &[Param::new("c", n)],
                ));
                v
            })
            .collect();
        v.push(t.one("SELECT COUNT(*) FROM dbo.tmpInvoice", &[]));
        v.push(t.one("SELECT COUNT(*) FROM dbo.TrnActivities", &[]));
        v
    };
    let before = state();

    t.refused(
        &split(&t, paid, &paid_seqs[..1], None),
        table::BILL_HAS_PAYMENT,
    );
    t.refused(
        &split(&t, discounted, &discounted_seqs[..1], None),
        table::DISCOUNT_PRESENT,
    );
    t.refused(
        &split(&t, plain, &plain_seqs[..1], Some("cs1:0000")),
        site_command_reasons::CHECK_CHANGED,
    );
    t.refused(&split(&t, plain, &[999_999], None), order::ITEM_NOT_FOUND);
    t.refused(&split(&t, plain, &plain_seqs, None), table::SPLIT_TAKES_ALL);
    t.refused(
        &split(&t, 399_999_999, &[1], Some("cs1:x")),
        order::CHECK_NOT_FOUND,
    );

    assert_eq!(state(), before);
}
