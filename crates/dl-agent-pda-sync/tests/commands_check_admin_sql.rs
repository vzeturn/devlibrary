//! RT-2724: order.check_owner and order.check_lock T-SQL on a real SQL Server.

mod live_support;

use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, OrderCheckLockPayload, OrderCheckOpenPayload, OrderCheckOwnerPayload,
    OrderCheckResult, SyncCommand, check_aggregate, order_aggregate,
    order_command_reasons as order, order_command_types as o,
};
use dl_tds::Param;
use live_support::orders::{CLERK, Live, command};

const RVC: i32 = 25;

fn open_check(live: &Live) -> i64 {
    let open = OrderCheckOpenPayload {
        rvc_no: RVC,
        table_no: "T1".into(),
        num_guest: 2,
        cashier: CLERK.into(),
    };
    let r = live.run(&command(
        o::CHECK_OPEN,
        open.to_element(),
        &order_aggregate::open(RVC, dl_uuid::Uuid::new_v4()),
        None,
    ));
    assert_eq!(r.status, CommandStatus::Applied, "{r:?}");
    OrderCheckResult::result_from(r.result.as_ref())
        .expect("an opened check")
        .check_no
}

fn owner(check: i64, new_owner: &str) -> SyncCommand {
    let p = OrderCheckOwnerPayload {
        rvc_no: RVC,
        check_no: check,
        new_owner: new_owner.into(),
        cashier: "mgr-1".into(),
    };
    command(
        o::CHECK_OWNER,
        p.to_element(),
        &check_aggregate::key(RVC, check),
        None,
    )
}

fn lock(check: i64, mode: &str, cashier: &str, pc: &str) -> SyncCommand {
    let p = OrderCheckLockPayload {
        rvc_no: RVC,
        check_no: check,
        mode: mode.into(),
        cashier: cashier.into(),
        workstation: Some(pc.into()),
    };
    command(
        o::CHECK_LOCK,
        p.to_element(),
        &check_aggregate::key(RVC, check),
        None,
    )
}

fn applied(live: &Live, cmd: &SyncCommand) {
    let r = live.once(cmd);
    assert_eq!(r.status, CommandStatus::Applied, "{r:?}");
}

fn owner_of(live: &Live, check: i64) -> String {
    live.one(
        "SELECT RTRIM(OpenBy) + '/' + RTRIM(ISNULL(LastChgCashier, '')) FROM dbo.tmpInvoice WHERE CheckNo = @c",
        &[Param::new("c", check)],
    )
}

fn holds(live: &Live, check: i64) -> Vec<String> {
    live.rows(
        "SELECT RTRIM(OpenBy), RTRIM(OpenPC), CAST(CAST(isOpen AS int) AS varchar(2)) \
         FROM dbo.checkopenlog WHERE CheckNo = @c ORDER BY nSeq",
        &[Param::new("c", check)],
    )
}

fn cashiers(live: &Live, extra_cols: &str, extra_vals: &str) {
    for (initial, disabled, trainee, not_cashier) in [
        ("NEW1", 0, 0, 0),
        ("DIS1", 1, 0, 0),
        ("TRN1", 0, 1, 0),
        ("NOC1", 0, 0, 1),
    ] {
        live.admin(
            &format!(
                "INSERT INTO dbo.CashierDef (Initial, IsDisable, IsTrainee, NotCashier{extra_cols}) \
                 VALUES ('{initial}', {disabled}, {trainee}, {not_cashier}{extra_vals})"
            ),
            &[],
        );
    }
}

fn owner_scenario(live: &Live) {
    let check = open_check(live);
    applied(live, &owner(check, "NEW1"));
    assert_eq!(owner_of(live, check), "NEW1/mgr-1");
    for bad in ["NOBODY", "DIS1", "TRN1", "NOC1"] {
        live.refused(&owner(check, bad), order::OWNER_UNKNOWN);
    }
    assert_eq!(owner_of(live, check), "NEW1/mgr-1");
    live.refused(&owner(999_999, "NEW1"), order::CHECK_NOT_FOUND);
    live.admin(
        "UPDATE dbo.tmpInvoice SET Status = 2 WHERE CheckNo = @c",
        &[Param::new("c", check)],
    );
    live.refused(&owner(check, "NEW1"), order::BILL_NOT_OPEN);
}

/// Takes a hold, renews it, refuses a second cashier, lets a force take it, unlocks own only.
fn lock_scenario(live: &Live) -> i64 {
    let check = open_check(live);
    // The open itself may leave a hold of the opening clerk: release it so the scenario starts clean.
    applied(live, &lock(check, "unlock", CLERK, "NTPDA"));
    let base = holds(live, check).len();
    applied(live, &lock(check, "lock", "an", "PDA-01"));
    applied(live, &lock(check, "lock", "an", "PDA-01"));
    assert_eq!(holds(live, check)[base..], ["an|PDA-01|1"]);
    live.refused(&lock(check, "lock", "binh", "PDA-02"), order::CHECK_HELD);
    assert_eq!(holds(live, check)[base..], ["an|PDA-01|1"]);
    applied(live, &lock(check, "unlock", "binh", "PDA-02"));
    assert_eq!(holds(live, check)[base..], ["an|PDA-01|1"]);
    applied(live, &lock(check, "force", "binh", "PDA-02"));
    assert_eq!(holds(live, check)[base..], ["an|PDA-01|0", "binh|PDA-02|1"]);
    live.admin(
        "UPDATE dbo.tmpInvoice SET Status = 2 WHERE CheckNo = @c",
        &[Param::new("c", check)],
    );
    live.refused(&lock(check, "lock", "an", "PDA-01"), order::BILL_NOT_OPEN);
    applied(live, &lock(check, "unlock", "binh", "PDA-02"));
    assert_eq!(holds(live, check)[base..], ["an|PDA-01|0", "binh|PDA-02|0"]);
    check
}

fn override_row(live: &Live, check: i64) -> Vec<String> {
    live.rows(
        "SELECT RTRIM(OverrideBy), RTRIM(OverridePC), CASE WHEN OverrideTime IS NULL THEN '0' ELSE '1' END \
         FROM dbo.checkopenlog WHERE CheckNo = @c AND OverrideBy IS NOT NULL",
        &[Param::new("c", check)],
    )
}

#[test]
fn check_owner_on_the_vendor_schema() {
    let Some(live) = Live::start_vendor() else {
        return;
    };
    cashiers(&live, ", Class, Security", ", 1, 1");
    owner_scenario(&live);
}

#[test]
fn check_lock_on_the_vendor_schema_writes_the_override_columns() {
    let Some(live) = Live::start_vendor() else {
        return;
    };
    let check = lock_scenario(&live);
    assert_eq!(override_row(&live, check), ["binh|PDA-02|1"]);
}

/// A store whose checkopenlog has no override columns: the vendor schema with them dropped.
#[test]
fn check_lock_without_override_columns_still_takes_the_bill() {
    let Some(live) = Live::start_vendor() else {
        return;
    };
    live.admin(
        "ALTER TABLE dbo.checkopenlog DROP COLUMN OverrideBy, OverridePC, OverrideTime",
        &[],
    );
    lock_scenario(&live);
}
