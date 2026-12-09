//! `order.check_owner` / `order.check_lock` wire contract (RT-2107 gaps 2): the golden snake_case JSON the .NET side
//! mirrors, the round trip, the problems, the delivery and the advertised verbs.

use crate::commands::runnable_order_types;
use crate::contracts::json::WireJson;
use crate::contracts::wire::*;

const OWNER: &str = r#"{"rvc_no":4,"check_no":7001,"new_owner":"clerk-9","cashier":"mgr-1"}"#;
const LOCK: &str =
    r#"{"rvc_no":4,"check_no":7001,"mode":"force","cashier":"mgr-1","workstation":"PDA-03"}"#;
const UNLOCK: &str = r#"{"rvc_no":4,"check_no":7001,"mode":"unlock","cashier":"mgr-1"}"#;

fn owner() -> OrderCheckOwnerPayload {
    OrderCheckOwnerPayload {
        rvc_no: 4,
        check_no: 7001,
        new_owner: "clerk-9".into(),
        cashier: "mgr-1".into(),
    }
}

fn lock() -> OrderCheckLockPayload {
    OrderCheckLockPayload {
        rvc_no: 4,
        check_no: 7001,
        mode: "force".into(),
        cashier: "mgr-1".into(),
        workstation: Some("PDA-03".into()),
    }
}

#[test]
fn both_verbs_are_interactive_advertised_order_verbs() {
    assert_eq!(order_command_types::CHECK_OWNER, "order.check_owner");
    assert_eq!(order_command_types::CHECK_LOCK, "order.check_lock");
    let advertised = runnable_order_types();
    for verb in [
        order_command_types::CHECK_OWNER,
        order_command_types::CHECK_LOCK,
    ] {
        assert!(order_command_types::ALL.contains(&verb), "{verb}");
        assert!(
            advertised.iter().any(|t| t == verb),
            "{verb} in the heartbeat"
        );
        let spec = site_command_contract::find(Some(verb)).unwrap();
        assert_eq!(spec.delivery, SiteCommandDelivery::Interactive, "{verb}");
        assert_eq!(spec.max_attempts, 3, "{verb}");
    }
}

#[test]
fn the_new_reasons_are_snake_case() {
    assert_eq!(order_command_reasons::OWNER_UNKNOWN, "owner_unknown");
    assert_eq!(order_command_reasons::CHECK_HELD, "check_held");
}

#[test]
fn the_payloads_write_and_read_the_golden_json() {
    assert_eq!(owner().to_json(), OWNER);
    assert_eq!(OrderCheckOwnerPayload::from_json(OWNER).unwrap(), owner());
    assert_eq!(lock().to_json(), LOCK);
    assert_eq!(OrderCheckLockPayload::from_json(LOCK).unwrap(), lock());
    let unlock = OrderCheckLockPayload {
        mode: "unlock".into(),
        workstation: None,
        ..lock()
    };
    assert_eq!(unlock.to_json(), UNLOCK);
    assert_eq!(OrderCheckLockPayload::from_json(UNLOCK).unwrap(), unlock);
    assert_eq!(unlock.workstation_text(), "");
    assert_eq!(lock().workstation_text(), "PDA-03");
}

#[test]
fn owner_problems_in_order() {
    let with = |f: fn(&mut OrderCheckOwnerPayload)| {
        let mut p = owner();
        f(&mut p);
        p.problem()
    };
    assert_eq!(owner().problem(), None);
    assert_eq!(with(|p| p.rvc_no = 0), Some("rvc_no must be positive"));
    assert_eq!(with(|p| p.check_no = 0), Some("check_no must be positive"));
    assert_eq!(
        with(|p| p.new_owner = " ".into()),
        Some("new_owner must be 1..10 characters")
    );
    assert_eq!(
        with(|p| p.new_owner = "12345678901".into()),
        Some("new_owner must be 1..10 characters")
    );
    assert_eq!(
        with(|p| p.cashier = String::new()),
        Some("cashier must be 1..20 characters")
    );
}

#[test]
fn lock_problems_in_order() {
    let with = |f: fn(&mut OrderCheckLockPayload)| {
        let mut p = lock();
        f(&mut p);
        p.problem()
    };
    assert_eq!(lock().problem(), None);
    assert_eq!(with(|p| p.rvc_no = 0), Some("rvc_no must be positive"));
    assert_eq!(with(|p| p.check_no = -1), Some("check_no must be positive"));
    assert_eq!(
        with(|p| p.mode = "steal".into()),
        Some("mode must be lock, force or unlock")
    );
    assert_eq!(
        with(|p| p.cashier = " ".into()),
        Some("cashier must be 1..20 characters")
    );
    assert_eq!(
        with(|p| p.workstation = Some("x".repeat(101))),
        Some("workstation must be at most 100 characters")
    );
    for m in check_lock_modes::ALL {
        let mut p = lock();
        p.mode = (*m).into();
        assert_eq!(p.problem(), None, "{m}");
    }
}
