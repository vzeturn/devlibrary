//! `master.upsert` entity `rvc_item_price` (RT-2108): the outlet sell price of an item (`dbo.RVCItem`), the wire shape the
//! cloud mirrors (golden JSON), the key text and the allow-list (update only, the two price columns).

use crate::commands::master::find_entity;
use crate::contracts::json::WireJson;
use crate::contracts::map::str_map;
use crate::contracts::wire::*;

const EDIT: &str = r#"{"entity":"rvc_item_price","key":"25:CF01","fields":{"Price":"45000"},"expected_hash":"9f2c","actor":"admin-1"}"#;
const BOTH: &str = r#"{"entity":"rvc_item_price","key":"25:CF01","fields":{"Price":"45000","WPrice":"40000"},"expected_hash":"9f2c","actor":"admin-1"}"#;
const DONE: &str = r#"{"entity":"rvc_item_price","key":"25:CF01","row_hash":"a1b2"}"#;

fn edit(fields: &[(&str, &str)]) -> MasterUpsertPayload {
    MasterUpsertPayload {
        entity: "rvc_item_price".into(),
        key: "25:CF01".into(),
        fields: str_map(fields.iter().map(|(k, v)| (*k, Some(*v)))),
        expected_hash: Some("9f2c".into()),
        actor: "admin-1".into(),
    }
}

#[test]
fn the_payload_and_result_write_and_read_the_golden_json() {
    let one = edit(&[("Price", "45000")]);
    assert_eq!(one.to_json(), EDIT);
    assert_eq!(MasterUpsertPayload::from_json(EDIT).unwrap(), one);
    let both = edit(&[("Price", "45000"), ("WPrice", "40000")]);
    assert_eq!(both.to_json(), BOTH);
    assert_eq!(MasterUpsertPayload::from_json(BOTH).unwrap(), both);
    let done = MasterUpsertResult {
        entity: "rvc_item_price".into(),
        key: "25:CF01".into(),
        row_hash: "a1b2".into(),
    };
    assert_eq!(done.to_json(), DONE);
    assert_eq!(MasterUpsertResult::from_json(DONE).unwrap(), done);
}

#[test]
fn the_entity_is_update_only_on_the_two_price_columns_of_rvc_item() {
    let e = find_entity("rvc_item_price").unwrap();
    assert_eq!(e.table, "RVCItem");
    assert!(e.insert_sql.is_none(), "no create");
    assert!(e.keeps_missing, "a field left out keeps the store value");
    let cols: Vec<&str> = e.writable.iter().map(|c| c.name).collect();
    assert_eq!(cols, ["Price", "WPrice"]);
    assert_eq!(e.key_predicate(), "RVC = @Rvc AND ItemCode = @Key");
    assert_eq!(
        e.update_sql,
        "UPDATE dbo.RVCItem SET Price = COALESCE(@Price, Price), WPrice = COALESCE(@WPrice, WPrice) WHERE RVC = @Rvc AND ItemCode = @Key;"
    );
    for ok in ["25:CF01", "1:A"] {
        assert!(e.parse_key(ok).is_some(), "{ok}");
    }
    for bad in ["CF01", "x:CF01", "25:CF01:M1"] {
        assert!(e.parse_key(bad).is_none(), "{bad}");
    }
    let price = &e.writable[0];
    assert!(price.problem("45000").is_none());
    assert!(price.problem("45000.5").is_some(), "whole units only");
    assert!(price.problem("-1").is_some(), "never negative");
}
