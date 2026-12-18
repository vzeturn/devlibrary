//! The pda-sync ops of `ops-registry.json` (`module_ops`, profile `azolo-pda-order`) are what the
//! code registers (RT-2017 R5), the statement texts are the pinned ones, and the names follow the
//! registry's closed lists. Refresh the registry on purpose:
//! `DL_DUMP_MODULE_OPS=/tmp/pda-sync-ops.json cargo test -p dl-agent-pda-sync --test registry_ops`
//! then `go run -C tools/dlops . ops-registry merge /tmp/pda-sync-ops.json azolo-pda-order`.

use dl_agent_pda_sync::commands::sqlreg::export::{
    MODULE, PROFILE, registry_op_names, registry_ops_json,
};
use dl_json::Value;

const REGISTRY: &str = include_str!("../../dl-agent-pms/assets/ops-registry.json");

fn registry() -> Value {
    dl_json::parse(REGISTRY).expect("ops-registry.json parses")
}

fn generated() -> Value {
    dl_json::parse(&registry_ops_json()).expect("the generated ops are JSON")
}

fn ops_of(v: &Value) -> Vec<Value> {
    v.as_array().expect("an array").clone()
}

fn mine(reg: &Value) -> Vec<Value> {
    ops_of(&reg["module_ops"])
        .into_iter()
        .filter(|o| o["module"].as_str() == Some(MODULE))
        .collect()
}

#[test]
fn dump_for_the_registry_merge() {
    if let Ok(path) = std::env::var("DL_DUMP_MODULE_OPS") {
        std::fs::write(path, registry_ops_json()).expect("write the dump");
    }
}

#[test]
fn the_registry_lists_exactly_the_ops_the_code_registers() {
    let want = ops_of(&generated());
    let have = mine(&registry());
    assert_eq!(
        have.len(),
        want.len(),
        "module_ops is stale: run the dump and merge steps in this file's header"
    );
    for (h, w) in have.iter().zip(&want) {
        assert_eq!(h, w, "{} differs from the code", w["name"]);
    }
    assert_eq!(want.len(), OPS, "the pda-sync ops");
}

/// 18 read ops of R5, 19 of R6a (13 money writes, 6 reads they make or the money card balance),
/// 49 of R6b (22 writes, 27 reads of the txn, FO post, A/R and read verbs), 75 of R6c (39 writes,
/// 36 reads of the order, table, KDS, reservation, master, meal check, tip group and stock verbs).
const OPS: usize = 167;

#[test]
fn the_azolo_pda_order_profile_lists_every_pda_sync_op() {
    let reg = registry();
    let p = &reg["profiles"][PROFILE];
    assert_eq!(p["module"].as_str(), Some(MODULE));
    let listed: Vec<String> = p["ops"]
        .as_array()
        .expect("ops")
        .iter()
        .map(|n| n.as_str().expect("a name").to_owned())
        .collect();
    assert_eq!(listed, registry_op_names());
    assert!(
        reg["profiles"]["azolo-pda-sync"].is_null(),
        "the profile is named after the cloud, not the module"
    );
}

#[test]
fn names_use_the_closed_lists_and_the_family_is_the_database() {
    let reg = registry();
    let list = |v: &Value| -> Vec<String> {
        v.as_array()
            .expect("array")
            .iter()
            .map(|x| x.as_str().expect("str").to_owned())
            .collect()
    };
    let verbs = list(&reg["verbs"]);
    for op in mine(&reg) {
        let name = op["name"].as_str().unwrap();
        let family = op["family"].as_str().unwrap();
        let area = op["area"].as_str().unwrap();
        let verb = op["verb"].as_str().unwrap();
        assert!(
            list(&reg["areas"][family]).iter().any(|a| a == area),
            "{name}: area {area} is not a {family} area"
        );
        assert!(verbs.iter().any(|v| v == verb), "{name}: verb {verb}");
        let want_db = match family {
            "fo" => "SMILE_FO",
            "bo" => "SMILE_BO",
            _ => "SMILE_POS",
        };
        assert_eq!(op["target_db"].as_str(), Some(want_db), "{name}");
        let lower = area.to_ascii_lowercase();
        assert!(
            !lower.starts_with("pda") && !lower.starts_with("sync"),
            "{name}: the module is never an area"
        );
        let kind = op["kind"].as_str();
        assert!(
            kind == Some("read") || kind == Some("write"),
            "{name}: a module op reads or writes"
        );
        if kind == Some("write") {
            assert!(
                WRITES.contains(&name),
                "{name}: only the write verbs of R6a, R6b and R6c write"
            );
        }
        assert_eq!(
            format!("{family}.{area}.{verb}.{}", op["sub"].as_str().unwrap()),
            name
        );
        assert!(name.len() <= 100, "{name}");
    }
}

#[test]
fn the_ops_are_never_wire_ops() {
    // Module ops never enter a hello, the alias table or registry_hash.
    let reg = registry();
    let wire: Vec<&str> = reg["ops"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|o| o["name"].as_str())
        .collect();
    for name in registry_op_names() {
        assert!(!wire.contains(&name.as_str()), "{name} is a wire op");
    }
}

/// The write ops (RT-2017 R6a, R6b, R6c): each runs only inside its command's own transaction.
const WRITES: [&str; 79] = [
    "pos.check.save.appliedVersion",
    "pos.check.hold.snapshot",
    "pos.check.remove.snapshotRows",
    "pos.check.add.snapshotRow",
    "pos.shift.add.row",
    "pos.shift.update.row",
    "pos.outlet.open.counter",
    "pos.outlet.change.counter",
    "fo.transaction.post.roomCharge",
    "fo.transaction.unpost.roomCharge",
    "pos.payment.save.folioPostLog",
    "fo.transaction.post.interfaceLine",
    "pos.payment.save.arPostLog",
    "bo.ar.post.invoice",
    "bo.ar.delete.invoice",
    "bo.ar.rebalance.account",
    "pos.payment.save.arCorrectionLog",
    "bo.ar.remove.application",
    "bo.ar.change.invoiceAccount",
    "pos.check.cancel.emptyCheck",
    "pos.check.remove.orphanInfo",
    "pos.check.close.openLog",
    "pos.payment.add.tender",
    "pos.payment.add.foc",
    "pos.payment.add.roomCharge",
    "pos.payment.remove.tender",
    "pos.payment.add.tip",
    "pos.check.change.rounding",
    "pos.check.apply.discount",
    "pos.check.remove.discount",
    "pos.check.close.bill",
    "pos.check.reopen.bill",
    "pos.check.cancel.closedBill",
    "pos.payment.create.moneyCard",
    "pos.payment.add.moneyCardTopUp",
    "pos.payment.pay.moneyCard",
    "pos.payment.add.giftCard",
    "pos.payment.add.currency",
    "pos.payment.add.deposit",
    "pos.payment.add.depositTender",
    "pos.check.open.bill",
    "pos.check.change.owner",
    "pos.check.change.lock",
    "pos.check.change.lineNote",
    "pos.check.add.item",
    "pos.check.send.order",
    "pos.check.remove.line",
    "pos.check.change.covers",
    "pos.check.add.combo",
    "pos.check.change.poNumber",
    "pos.check.change.table",
    "pos.check.change.tableTransfer",
    "pos.check.change.merge",
    "pos.check.change.lineCheck",
    "pos.check.hold.moveAudit",
    "pos.check.audit.move",
    "pos.check.update.totals",
    "pos.check.change.kdsLine",
    "pos.outlet.save.tableReservation",
    "pos.outlet.delete.tableReservation",
    "pos.outlet.post.mealCheck",
    "pos.outlet.remove.mealCheck",
    "pos.outlet.remove.tipGroups",
    "pos.outlet.add.tipGroups",
    "pos.cashier.create.clerk",
    "pos.cashier.update.clerk",
    "pos.cashier.remove.outlets",
    "pos.cashier.add.outlet",
    "pos.cashier.save.permission",
    "pos.outlet.hold.masterCreate",
    "pos.outlet.update.masterRow",
    "pos.outlet.create.masterRow",
    "pos.check.save.stockApplied",
    "pos.check.remove.stockHeld",
    "pos.check.add.stockHeld",
    "bo.inventory.create.voucher",
    "bo.inventory.post.stockVoucher",
    "bo.inventory.create.countSession",
    "bo.receiving.post.receipt",
];

/// The calls: fixed texts, templates over a database placeholder.
#[test]
fn every_call_has_its_sha256_and_typed_parameters() {
    let (mut fixed, mut on_db, mut holes) = (0, 0, 0);
    for op in mine(&registry()) {
        for call in op["calls"].as_array().unwrap() {
            assert_eq!(call["sha256"].as_str().map(str::len), Some(64));
            assert!(call["params"].as_array().is_some());
            if call.get("dynamic_dbs").is_some() {
                on_db += 1;
            } else if call.get("holes").is_some() {
                holes += 1;
            } else {
                fixed += 1;
            }
        }
    }
    assert_eq!(
        (fixed, on_db, holes),
        (211, 47, 52),
        "fixed texts, texts over a database, templates with typed holes (RT-2017 R6c)"
    );
}
