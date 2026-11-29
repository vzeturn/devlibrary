//! RT-1557 (ADR 0186): `rvc_link_code` writes the FO posting link of an existing
//! `dbo.RVCLinkCode` row: LinkCode from 100 (PostToSmile refuses less), never a create.

use dl_agent_pda_sync::commands::master::find_entity;

#[test]
fn rvc_link_code_is_update_only_and_keys_on_outlet_meal_and_item() {
    let entity = find_entity("rvc_link_code").expect("allow-listed");
    assert_eq!(entity.table, "RVCLinkCode");
    assert!(entity.insert_sql.is_none());
    assert!(entity.keeps_missing);
    assert_eq!(
        entity.key_predicate(),
        "RVC = @Rvc AND MealPeriod = @Meal AND LinkItem = @Key"
    );
    assert!(entity.parse_key("1:2:10").is_some());
    for bad in ["1:2", "1:x:10", "1:2: 10", "1:2:10:0"] {
        assert!(entity.parse_key(bad).is_none(), "{bad}");
    }
}

#[test]
fn link_code_below_100_is_refused() {
    let entity = find_entity("rvc_link_code").unwrap();
    let code = entity
        .writable
        .iter()
        .find(|c| c.name == "LinkCode")
        .unwrap();
    assert!(code.problem("99").is_some());
    assert!(code.problem("100").is_none());
    assert!(code.problem("5101").is_none());
}

#[test]
fn trn_link_is_update_only_and_keys_on_outlet_and_transaction_code() {
    let entity = find_entity("trn_link").expect("allow-listed");
    assert_eq!(entity.table, "TrnLinkByRVC");
    assert!(entity.insert_sql.is_none());
    assert!(entity.keeps_missing);
    assert_eq!(
        entity.key_predicate(),
        "RVC = @Rvc AND TrnCode = @TrnCode AND TrnSubCode = @Key"
    );
    assert!(entity.parse_key("1:900:1").is_some());
    for bad in ["1:900", "1:x:1", "1:900:1:0"] {
        assert!(entity.parse_key(bad).is_none(), "{bad}");
    }
    let column = |name: &str| entity.writable.iter().find(|c| c.name == name).unwrap();
    assert!(column("LinkCode").problem("99").is_some());
    assert!(column("LinkCode").problem("90001").is_none());
    assert!(column("LinkTaxCode").problem("VAT10").is_none());
    assert!(column("LinkTaxCode").problem("ABCDEFGHIJK").is_some());
}

#[test]
fn discount_detail_link_is_update_only_and_never_writes_the_discount_rate() {
    let entity = find_entity("discount_detail_link").expect("allow-listed");
    assert_eq!(entity.table, "DiscountDtl");
    assert!(entity.insert_sql.is_none());
    assert!(entity.keeps_missing);
    assert_eq!(
        entity.key_predicate(),
        "RVC = @Rvc AND MealPeriod = @Meal AND DscCode = @Dsc AND ClsCode = @Key"
    );
    assert!(entity.parse_key("1:2:SALE:10").is_some());
    for bad in ["1:2:SALE", "1:2: SALE:10", "1:2:SALE:x"] {
        assert!(entity.parse_key(bad).is_none(), "{bad}");
    }
    assert!(entity.writable.iter().all(|c| c.name != "Discount"));
    let code = entity
        .writable
        .iter()
        .find(|c| c.name == "LinkCode")
        .unwrap();
    assert!(code.problem("99").is_some());
    assert!(code.problem("71001").is_none());
}

#[test]
fn tax_special_tax_and_surcharge_links_are_update_only_and_never_write_the_rate() {
    for (wire, table, key, links) in [
        (
            "tax_class_link",
            "TaxClassDef",
            "TaxCode = @Key",
            &["PreAccLink", "MidAccLink", "PostAccLink"][..],
        ),
        (
            "special_tax_link",
            "STaxDef",
            "STaxCode = @Key",
            &["LinkCode"][..],
        ),
        (
            "surcharge_link",
            "SurChgDef",
            "SurChgCode = @Key",
            &["PreAccLink", "MidAccLink", "PostAccLink"][..],
        ),
    ] {
        let entity = find_entity(wire).expect("allow-listed");
        assert_eq!(entity.table, table);
        assert!(entity.insert_sql.is_none(), "{wire}");
        assert!(entity.keeps_missing, "{wire}");
        assert_eq!(entity.key_predicate(), key);
        assert!(entity.parse_key("2").is_some());
        assert!(entity.parse_key("x").is_none());
        let names: Vec<&str> = entity.writable.iter().map(|c| c.name).collect();
        assert_eq!(names, links, "{wire}");
        assert!(!entity.update_sql.contains("Rate"), "{wire}");
        let link = &entity.writable[0];
        assert!(link.problem("VAT10").is_none());
        assert!(link.problem("ABCDEFGHIJK").is_some(), "{wire}: at most 10");
    }
}

#[test]
fn item_class_and_currency_links_are_update_only_and_never_write_name_or_rate() {
    let class = find_entity("item_class_link").expect("allow-listed");
    assert_eq!(class.table, "IClassDef");
    assert_eq!(class.key_predicate(), "ClsCode = @Key");
    let currency = find_entity("currency_link").expect("allow-listed");
    assert_eq!(currency.table, "CurrencyDef");
    assert_eq!(
        currency.key_predicate(),
        "ISNULL(RVC, 0) = @Rvc AND CrCode = @Key"
    );
    assert!(currency.parse_key("1:2").is_some());
    assert!(currency.parse_key("2").is_none());
    assert!(
        currency.guard_column.is_none(),
        "a link may be set on the base currency too"
    );
    for entity in [class, currency] {
        assert!(entity.insert_sql.is_none());
        assert!(entity.keeps_missing);
        let names: Vec<&str> = entity.writable.iter().map(|c| c.name).collect();
        assert_eq!(names, ["PreAccLink", "MidAccLink", "PostAccLink"]);
        assert!(!entity.update_sql.contains("ClsName") && !entity.update_sql.contains("ExRate"));
    }
}

#[test]
fn card_type_link_is_update_only_keyed_by_card_type_number() {
    let card = find_entity("card_type_link").expect("allow-listed");
    assert_eq!(card.table, "CCardDef");
    assert_eq!(card.key_predicate(), "CCardNo = @Key");
    assert!(card.parse_key("4").is_some());
    assert!(card.parse_key("1:4").is_none());
    assert!(card.insert_sql.is_none());
    assert!(card.keeps_missing);
    let names: Vec<&str> = card.writable.iter().map(|c| c.name).collect();
    assert_eq!(names, ["PreAccLink", "MidAccLink", "PostAccLink"]);
    for never in ["Contact", "Tel", "Address", "Company"] {
        assert!(!card.update_sql.contains(never), "{never}");
    }
}

#[test]
fn payment_mode_link_is_update_only_and_never_writes_the_code_or_name() {
    let entity = find_entity("payment_mode_link").expect("allow-listed");
    assert_eq!(entity.table, "PaymentMode");
    assert!(entity.insert_sql.is_none());
    assert!(entity.keeps_missing);
    assert_eq!(entity.key_predicate(), "PNo = @Key");
    for never in ["PMode", "PDesc", "PType", "PNo"] {
        assert!(entity.writable.iter().all(|c| c.name != never), "{never}");
    }
    let column = |name: &str| entity.writable.iter().find(|c| c.name == name).unwrap();
    assert!(column("VoidTax").problem("2").is_some());
    assert!(column("VoidTax").problem("1").is_none());
    assert!(column("TrnCode").problem("-1").is_some());
    assert!(column("IntFolio").problem("1001").is_none());
}

#[test]
fn tender_mid_acc_link_is_blank_or_an_fo_link_number_from_100() {
    // PostToSmile books a card / currency tender to MidAccLink as the FO link number and
    // refuses a link below 100 (RT-1557, ADR 0199); the other AccLinks are codes or a folio.
    for wire in ["card_type_link", "currency_link"] {
        let entity = find_entity(wire).expect("allow-listed");
        let column = |name: &str| entity.writable.iter().find(|c| c.name == name).unwrap();
        let mid = column("MidAccLink");
        for ok in ["", "100", "90001", "999999999"] {
            assert!(mid.problem(ok).is_none(), "{wire} {ok:?}");
        }
        for bad in [
            "99",
            "0",
            "-100",
            "1000000000",
            "9000 1",
            "ABC",
            " 100",
            "1e3",
            "100.5",
        ] {
            assert!(mid.problem(bad).is_some(), "{wire} {bad:?}");
        }
        assert!(column("PreAccLink").problem("VND").is_none(), "{wire}");
        assert!(column("PostAccLink").problem("80001").is_none(), "{wire}");
    }
    for wire in ["tax_class_link", "surcharge_link", "item_class_link"] {
        let entity = find_entity(wire).expect("allow-listed");
        let mid = entity
            .writable
            .iter()
            .find(|c| c.name == "MidAccLink")
            .unwrap();
        assert!(mid.problem("ABC").is_none(), "{wire}: not a link number");
    }
}
