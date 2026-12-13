//! `order.check_split` (RT-2107 S3) on the in-memory fake: a new check on the source's table
//! for one guest takes the chosen lines in one transaction; every refusal writes nothing.

mod commands_support;

use std::sync::Arc;

use commands_support::{CountingNudge, FakeStore, clock};
use dl_agent_pda_sync::commands::{SiteCommandExecutor, reasons};
use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, OrderCheckOpenPayload, OrderCheckResult, OrderCheckSplitPayload,
    OrderItemPostPayload, OrderMultiCheckResult, SyncCommand, SyncCommandResult, order_aggregate,
    order_command_reasons as order, order_command_types as o, site_command_reasons,
    table_command_reasons as table, table_command_types as t,
};
use dl_agent_pda_sync::reporting::Logger;
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_decimal::Decimal;
use dl_json::Value as Json;
use dl_uuid::Uuid;

const RVC: i32 = 3;

struct T {
    store: Arc<FakeStore>,
}

impl T {
    fn new() -> T {
        T {
            store: FakeStore::new(),
        }
    }

    fn exec(&self, c: &SyncCommand) -> SyncCommandResult {
        SiteCommandExecutor::new(self.store.clone(), clock(1_794_729_600), &Logger::none())
            .with_nudge(Arc::new(CountingNudge::default()))
            .execute(c, &Ctx::background())
            .expect("the command runs")
    }

    fn seen(&self, check: i64) -> String {
        self.store
            .state()
            .fingerprints
            .get(&check)
            .cloned()
            .unwrap_or_else(|| "cs1:0000".to_owned())
    }

    fn open(&self, table: &str, items: &[&str]) -> i64 {
        let p = OrderCheckOpenPayload {
            rvc_no: RVC,
            table_no: table.to_owned(),
            num_guest: 4,
            cashier: "clerk-7".to_owned(),
        };
        let opened = self.exec(&command(
            o::CHECK_OPEN,
            p.to_element(),
            &order_aggregate::open(RVC, Uuid::new_v4()),
            None,
        ));
        let check = OrderCheckResult::result_from(opened.result.as_ref())
            .unwrap()
            .check_no;
        for item in items {
            let p = OrderItemPostPayload {
                rvc_no: RVC,
                check_no: check,
                cashier: "clerk-7".to_owned(),
                item_code: (*item).to_owned(),
                qty: Decimal::ONE,
                seat_no: 0,
                price: Decimal::from(50_000),
                note: None,
                open_name: None,
                allow_zero_open_price: false,
            };
            let posted = self.exec(&command(o::ITEM_POST, p.to_element(), &key(check), None));
            assert_eq!(posted.status, CommandStatus::Applied);
        }
        check
    }

    fn split(&self, check: i64, seqs: &[i64], seen: Option<&str>) -> SyncCommand {
        let p = OrderCheckSplitPayload {
            rvc_no: RVC,
            check_no: check,
            kind: "items".to_owned(),
            trn_seqs: seqs.to_vec(),
            cashier: "clerk-7".to_owned(),
            state_fingerprint: seen.map_or_else(|| self.seen(check), str::to_owned),
        };
        command(t::CHECK_SPLIT, p.to_element(), &key(check), None)
    }
}

fn command(type_: &str, payload: Json, aggregate: &str, expected: Option<&str>) -> SyncCommand {
    SyncCommand {
        command_id: Uuid::new_v4(),
        type_: type_.to_owned(),
        aggregate_key: aggregate.to_owned(),
        expected_hash: expected.map(str::to_owned),
        payload,
        created_by: "clerk-7".to_owned(),
        expires_at_utc: None,
        contract_version: 1,
        aggregate_seq: None,
        idempotency_key: None,
        tenant_id: None,
    }
}

fn key(check: i64) -> String {
    format!("check:{RVC}:{check}")
}

fn refused(r: &SyncCommandResult, reason: &str) {
    assert_eq!(r.status, CommandStatus::Rejected, "{:?}", r.reason);
    assert_eq!(r.reason.as_deref(), Some(reason));
}

#[test]
fn the_verb_is_advertised_as_an_order_verb() {
    assert_eq!(t::CHECK_SPLIT, "order.check_split");
    assert!(
        dl_agent_pda_sync::commands::runnable_order_types().contains(&t::CHECK_SPLIT.to_owned())
    );
    assert!(dl_agent_pda_sync::commands::is_order_verb(t::CHECK_SPLIT));
}

#[test]
fn split_opens_a_check_on_the_same_table_and_moves_the_chosen_lines_once() {
    let t = T::new();
    let from = t.open("T4", &["CF01", "TEA", "CF01"]);
    let seeded = t.store.calls().len();
    let cmd = t.split(from, &[3, 2, 3], None);

    let first = t.exec(&cmd);
    let replay = t.exec(&cmd);

    assert_eq!(first.status, CommandStatus::Applied, "{:?}", first.reason);
    let r = OrderMultiCheckResult::multi_result_from(first.result.as_ref()).unwrap();
    assert!(r.removed.is_empty());
    assert_eq!(r.checks.len(), 2);
    let new_check = r.checks[1].check_no;
    assert_ne!(new_check, from);
    let seqs = |n: i64| {
        r.check(n)
            .unwrap()
            .lines
            .iter()
            .map(|l| l.line_seq)
            .collect::<Vec<_>>()
    };
    assert_eq!(seqs(from), [1]);
    assert_eq!(seqs(new_check), [2, 3]);
    assert_eq!(r.check(new_check).unwrap().table_no.as_deref(), Some("T4"));
    assert_eq!(r.check(new_check).unwrap().guests, 1);
    assert_eq!(r.check(from).unwrap().fingerprint_after, t.seen(from));
    assert_eq!(
        r.check(new_check).unwrap().fingerprint_after,
        t.seen(new_check)
    );
    let calls = t.store.calls();
    assert_eq!(calls[seeded], format!("lock {from}"));
    assert!(
        calls[seeded..].contains(&format!("move {from}->{new_check} 3,2")),
        "{calls:?}"
    );
    assert_eq!(replay, first, "a redelivery answers the logged result");
    assert_eq!(
        t.store.calls().len(),
        calls.len(),
        "and writes nothing again"
    );
}

#[test]
fn refusals_come_before_any_write() {
    let t = T::new();
    let from = t.open("T4", &["CF01", "TEA"]);
    let opened_before = t.store.state().orders.checks.len();
    refused(
        &t.exec(&t.split(424_242, &[1], Some("cs1:x"))),
        order::CHECK_NOT_FOUND,
    );
    refused(
        &t.exec(&t.split(from, &[1], Some("cs1:0000"))),
        site_command_reasons::CHECK_CHANGED,
    );
    refused(&t.exec(&t.split(from, &[9], None)), order::ITEM_NOT_FOUND);
    refused(
        &t.exec(&t.split(from, &[1, 2], None)),
        table::SPLIT_TAKES_ALL,
    );
    t.store.knobs().discounted_checks.insert(from);
    refused(&t.exec(&t.split(from, &[1], None)), table::DISCOUNT_PRESENT);
    t.store.knobs().paid_checks.insert(from);
    refused(&t.exec(&t.split(from, &[1], None)), table::BILL_HAS_PAYMENT);
    t.store.knobs().paid_checks.clear();
    t.store.knobs().discounted_checks.clear();
    if let Some(c) = t.store.state().orders.checks.get_mut(&(RVC, from)) {
        c.status = 2;
    }
    refused(&t.exec(&t.split(from, &[1], None)), order::BILL_NOT_OPEN);
    assert_eq!(
        t.store.state().orders.checks.len(),
        opened_before,
        "no check was opened"
    );
    assert!(!t.store.calls().iter().any(|c| c.starts_with("move")));
}

#[test]
fn a_head_line_whose_group_is_the_whole_check_is_refused() {
    let t = T::new();
    let from = t.open("T4", &["CF01", "TEA", "CF01"]);
    // Line 1 carries line 2 as a paid modifier and line 3 as a package component.
    t.store.knobs().move_groups.insert(1, vec![2, 3]);
    let opened_before = t.store.state().orders.checks.len();
    refused(&t.exec(&t.split(from, &[1], None)), table::SPLIT_TAKES_ALL);
    assert_eq!(
        t.store.state().orders.checks.len(),
        opened_before,
        "no check was opened"
    );
    assert!(!t.store.calls().iter().any(|c| c.starts_with("move")));
}

#[test]
fn a_bad_payload_or_an_envelope_hash_is_invalid_without_opening_the_store() {
    let t = T::new();
    let runs = t.store.work_runs();
    let mut bad = OrderCheckSplitPayload {
        rvc_no: RVC,
        check_no: 7001,
        kind: "half".to_owned(),
        trn_seqs: vec![1],
        cashier: "clerk-7".to_owned(),
        state_fingerprint: "cs1:abc".to_owned(),
    };
    let r = t.exec(&command(t::CHECK_SPLIT, bad.to_element(), &key(7001), None));
    assert!(r.reason.unwrap().starts_with(reasons::INVALID_PAYLOAD));
    bad.kind = "seats".to_owned();
    let r = t.exec(&command(
        t::CHECK_SPLIT,
        bad.to_element(),
        &key(7001),
        Some("cs1:abc"),
    ));
    assert!(r.reason.unwrap().starts_with(reasons::INVALID_PAYLOAD));
    assert_eq!(t.store.work_runs(), runs);
}
