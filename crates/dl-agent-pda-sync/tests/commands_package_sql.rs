//! RT-2195: `order.item_post` of a package item (`ItemDef.IsPkg`) on SQL Server: the head, its components by name
//! and the balance line. Gated on `PDA_SYNC_TEST_SQL`; run with `--test-threads=1` (the `pda_sync` login is
//! server-wide). The line values are POS WIN's in `parity_replay_live::replay_pkgitem`.

mod live_support;

use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    OrderCheckOpenPayload, OrderItemPostPayload, check_aggregate, order_aggregate,
    order_command_types as o,
};
use dl_tds::Param;
use live_support::orders::{CLERK, Live, command, dec};

const RVC: i32 = 25;

#[test]
fn a_package_item_posts_its_components_by_name() {
    let Some(t) = Live::start() else { return };
    let open = OrderCheckOpenPayload {
        rvc_no: RVC,
        table_no: "T9".into(),
        num_guest: 2,
        cashier: CLERK.into(),
    };
    let check = t
        .applied(&command(
            o::CHECK_OPEN,
            open.to_element(),
            &order_aggregate::open(RVC, dl_uuid::Uuid::new_v4()),
            None,
        ))
        .check_no;
    let post = OrderItemPostPayload {
        rvc_no: RVC,
        check_no: check,
        cashier: CLERK.into(),
        item_code: "B".into(),
        qty: dec("1"),
        seat_no: 0,
        price: dec("30000"),
        note: None,
        open_name: None,
        allow_zero_open_price: false,
    };
    t.applied(&command(
        o::ITEM_POST,
        post.to_element(),
        &check_aggregate::key(RVC, check),
        None,
    ));
    let rows = t.rows(
        "SELECT RTRIM(ItemCode), TrnDesc FROM dbo.tmpTrn WHERE CheckNo = @c ORDER BY TrnSeq",
        &[Param::new("c", check)],
    );
    assert!(rows.len() > 2, "head, components and balance: {rows:?}");
    assert!(
        rows.iter().all(|r| !r.ends_with('|')),
        "every line is named: {rows:?}"
    );
    assert!(rows.iter().any(|r| r.starts_with("B1|")), "{rows:?}");
}
