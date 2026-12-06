//! `order.check_split` wire contract (RT-2107 S3): the golden JSON the cloud's
//! `OrderCheckSplitPayload` writes byte for byte (`CheckSplitCommandContractTests`), the
//! `problem` texts and the delivery.

use crate::contracts::json::WireJson;
use crate::contracts::wire::*;

const PAYLOAD: &str = r#"{"rvc_no":3,"check_no":300000012,"kind":"seats","trn_seqs":[5,7],"cashier":"clerk-7","state_fingerprint":"cs1:abc"}"#;

fn payload() -> OrderCheckSplitPayload {
    OrderCheckSplitPayload {
        rvc_no: 3,
        check_no: 300_000_012,
        kind: check_split_kinds::SEATS.to_owned(),
        trn_seqs: vec![5, 7],
        cashier: "clerk-7".to_owned(),
        state_fingerprint: "cs1:abc".to_owned(),
    }
}

#[test]
fn the_verb_is_an_interactive_table_verb() {
    assert_eq!(table_command_types::CHECK_SPLIT, "order.check_split");
    assert!(table_command_types::ALL.contains(&table_command_types::CHECK_SPLIT));
    assert!(!table_command_types::MULTI_CHECK.contains(&table_command_types::CHECK_SPLIT));
    let spec = site_command_contract::find(Some(table_command_types::CHECK_SPLIT)).unwrap();
    assert_eq!(spec.delivery, SiteCommandDelivery::Interactive);
    assert_eq!(table_command_reasons::SPLIT_TAKES_ALL, "split_takes_all");
    assert_eq!(
        check_split_kinds::ALL,
        ["items", "seats", "guests", "amount"]
    );
}

#[test]
fn the_payload_reads_and_writes_the_dotnet_json() {
    assert_eq!(payload().to_json(), PAYLOAD);
    assert_eq!(
        OrderCheckSplitPayload::from_json(PAYLOAD).unwrap(),
        payload()
    );
    assert_eq!(payload().problem(), None);
}

#[test]
fn every_problem_has_the_dotnet_text() {
    let cases: Vec<(OrderCheckSplitPayload, &str)> = vec![
        (
            OrderCheckSplitPayload {
                rvc_no: 0,
                ..payload()
            },
            "rvc_no must be positive",
        ),
        (
            OrderCheckSplitPayload {
                check_no: 0,
                ..payload()
            },
            "check_no must be positive",
        ),
        (
            OrderCheckSplitPayload {
                kind: "half".into(),
                ..payload()
            },
            "kind must be items, seats, guests or amount",
        ),
        (
            OrderCheckSplitPayload {
                trn_seqs: vec![],
                ..payload()
            },
            "trn_seqs must list 1..200 lines",
        ),
        (
            OrderCheckSplitPayload {
                trn_seqs: vec![1; 201],
                ..payload()
            },
            "trn_seqs must list 1..200 lines",
        ),
        (
            OrderCheckSplitPayload {
                trn_seqs: vec![0],
                ..payload()
            },
            "trn_seqs must be positive",
        ),
        (
            OrderCheckSplitPayload {
                cashier: " ".into(),
                ..payload()
            },
            "cashier is required",
        ),
        (
            OrderCheckSplitPayload {
                state_fingerprint: " ".into(),
                ..payload()
            },
            "state_fingerprint must be 1..128 characters",
        ),
        (
            OrderCheckSplitPayload {
                state_fingerprint: "x".repeat(129),
                ..payload()
            },
            "state_fingerprint must be 1..128 characters",
        ),
    ];
    for (p, want) in cases {
        assert_eq!(p.problem(), Some(want));
    }
}
