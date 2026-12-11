//! The money batches (ADR 0174, RT-1297) against the C# text and the parameters the SQL
//! unit binds (`SqlOrderCommandUnit.Money.cs`).

use dl_decimal::Decimal;
use dl_tds::ParamValue;

use super::sql::{bound, cs_consts, free, param};
use crate::commands::batches_money as b;
use crate::commands::params as p;
use crate::contracts::wire::{
    OrderCheckClosePayload, OrderRoomChargePayload, OrderTenderAddPayload, OrderTenderRemovePayload,
};

const CS_MONEY: &str =
    include_str!("../../../testdata/cs/Commands/OrderCommandSql.BatchesMoney.cs");

fn tender() -> OrderTenderAddPayload {
    OrderTenderAddPayload {
        rvc_no: 3,
        check_no: 7001,
        cashier: "clerk-7".into(),
        payment_type: " CASH ".into(),
        amount: Decimal::from(250_000),
        tendered: Decimal::from(300_000),
        reference: None,
        card_type: None,
        bill_no: Some("   ".into()),
        trn_code: None,
        trn_sub: None,
    }
}

fn room_charge() -> OrderRoomChargePayload {
    OrderRoomChargePayload {
        rvc_no: 3,
        check_no: 7001,
        cashier: "clerk-7".into(),
        room_no: "0501".into(),
        folio_num: 0,
        amount: Decimal::from(250_000),
        reference: None,
        trn_code: None,
        trn_sub: None,
    }
}

#[test]
fn every_money_batch_is_the_csharp_text_byte_for_byte() {
    let cs = cs_consts(CS_MONEY);
    // TenderAdd moved past the C# text too (SQL Server 2008 R2: TRY_CAST of BillNoLength; the pin
    // files hold it). CheckClose and RoomChargeAdd moved past the C# text (RT-1558 S028 folio guards, RT-1766
    // reopen sharing the close's PostToSmile block): `sql_money_folio` holds them by their guards.
    let rust: &[(&str, &str)] = &[("TenderRemove", b::TENDER_REMOVE)];
    assert_eq!(
        cs.len(),
        rust.len() + 3,
        "every C# batch has its Rust constant"
    );
    for (name, text) in rust {
        assert_eq!(cs.get(*name).map(String::as_str), Some(*text), "{name}");
    }
}

#[test]
fn each_money_batch_is_bound_exactly_its_free_parameters() {
    let remove = OrderTenderRemovePayload {
        rvc_no: 3,
        check_no: 7001,
        trn_seq: 4,
        cashier: "clerk-7".into(),
    };
    let close = OrderCheckClosePayload {
        rvc_no: 3,
        check_no: 7001,
        cashier: "clerk-7".into(),
    };
    let cases = [
        ("tender", b::TENDER_ADD, p::tender_add_parameters(&tender())),
        (
            "untender",
            b::TENDER_REMOVE,
            p::tender_remove_parameters(&remove),
        ),
        ("close", b::CHECK_CLOSE, p::check_close_parameters(&close)),
        (
            "roomcharge",
            b::ROOM_CHARGE_ADD,
            p::room_charge_parameters(&room_charge()),
        ),
    ];
    for (name, sql, params) in cases {
        let mut free = free(sql, true);
        if name == "untender" {
            // The C# unit binds @Cashier on the remove too; the batch does not read it.
            assert!(free.insert("cashier".into()));
        }
        assert_eq!(bound(&params), free, "{name}");
    }
}

#[test]
fn the_tender_binds_the_trimmed_type_an_empty_reference_and_no_blank_bill_number() {
    let params = p::tender_add_parameters(&tender());
    assert_eq!(
        param(&params, "PaymentType"),
        &ParamValue::String(Some("CASH".into()))
    );
    assert_eq!(
        param(&params, "Reference"),
        &ParamValue::String(Some(String::new()))
    );
    assert_eq!(param(&params, "BillNo"), &ParamValue::VarChar(None));
    assert_eq!(param(&params, "CardType"), &ParamValue::I32(None));
    assert_eq!(param(&params, "CfgTrnCode"), &ParamValue::I32(None));
    assert_eq!(param(&params, "CfgTrnSub"), &ParamValue::I32(None));

    let mut with_bill = tender();
    with_bill.bill_no = Some(" 0000123 ".into());
    with_bill.card_type = Some(2);
    with_bill.trn_code = Some(400);
    with_bill.trn_sub = Some(1);
    let params = p::tender_add_parameters(&with_bill);
    assert_eq!(param(&params, "CfgTrnCode"), &ParamValue::I32(Some(400)));
    assert_eq!(param(&params, "CfgTrnSub"), &ParamValue::I32(Some(1)));
    assert_eq!(
        param(&params, "BillNo"),
        &ParamValue::VarChar(Some("0000123".into()))
    );
    assert_eq!(param(&params, "CardType"), &ParamValue::I32(Some(2)));
}

/// RT-2195 gap4: POS WIN calls Add_Pmt (tmpPayment + LastPayment) only in the cash branch of
/// frmPayCash; a card or QR tender is a tmpTrn line only (frmPayCash 101518-101547, 101598-101636).
#[test]
fn only_a_cash_tender_writes_a_payment_row() {
    let sql = b::TENDER_ADD;
    let guard = sql
        .find("IF @AP_IsCash = 1\nBEGIN")
        .expect("the cash guard");
    let end = guard
        + sql[guard..]
            .find("\nEND;")
            .expect("the end of the cash guard");
    for write in ["'LastPayment'", "INSERT INTO dbo.tmpPayment"] {
        assert_eq!(sql.matches(write).count(), 1, "{write}");
        let at = sql.find(write).unwrap();
        assert!(guard < at && at < end, "{write} outside the cash guard");
    }
}
