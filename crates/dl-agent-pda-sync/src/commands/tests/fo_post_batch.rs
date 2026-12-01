//! The `txn.fo_post_batch` SQL (RT-1558 S027, ADR 0217): the vendor call names the same
//! procedure parameters, in the same order, as the PostToSmile port of `order.check_close`
//! (ADR 0179); every value is a parameter, the Front Office database is the only interpolated
//! text, the Front Office is only read (the vendor procedure does the write) and the log row
//! is the agent's own `dbo.Pda_FoPostLog`.

use std::collections::BTreeSet;

use dl_decimal::Decimal;
use dl_tds::{Param, ParamValue};

use super::super::batches_money::CHECK_CLOSE;
use super::super::fo_post_batch::FoPostCall;
use super::super::sql_fo_post_batch::*;
use super::super::sql_txn_room_charge::fo;
use super::sql::{bound, free};
use crate::contracts::DateTime;
use crate::contracts::wire::TxnFoPostLine;

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// The `@Name = @Value` pairs of the first `PostInterfaceTransactionToFolio @FolioNum ...;` call.
fn vendor_pairs(sql: &str) -> Vec<(String, String)> {
    let (start, _) = sql
        .match_indices("PostInterfaceTransactionToFolio")
        .find(|(i, m)| sql[i + m.len()..].trim_start().starts_with("@FolioNum"))
        .expect("a vendor call");
    let call = &sql[start..];
    let call = &call[..call.find(';').expect("the end of the call")];
    call.split(',')
        .map(|piece| {
            let (left, right) = piece.split_once('=').expect("a named argument");
            let name: String = left[left.rfind('@').expect("a name") + 1..]
                .chars()
                .take_while(|c| is_word(*c))
                .collect();
            let value: String = right[right.find('@').expect("a value") + 1..]
                .chars()
                .take_while(|c| is_word(*c))
                .collect();
            (name, value)
        })
        .collect()
}

fn line() -> TxnFoPostLine {
    TxnFoPostLine {
        trn_code: 12,
        trn_sub_code: 3,
        ref_number: "880001".into(),
        amount: Decimal::from(100_000),
        sub_amount: Decimal::from(100_000),
        count: 1,
        meal_period: 1,
        comment: "POS 3".into(),
        origin_amount: Decimal::from(100_000),
        origin_currency: "VND".into(),
        ex_rate: Decimal::ONE,
        sts_codes: (1..=8).map(|i| format!("S{i}")).collect(),
        ..TxnFoPostLine::default()
    }
}

fn params(line: &TxnFoPostLine) -> Vec<Param> {
    post_parameters(&FoPostCall {
        folio_num: 5001,
        balance_code: "B",
        line,
        at: DateTime::try_parse_invariant("2026-11-28T00:00:00").unwrap(),
    })
    .expect("parameters")
}

fn value<'a>(params: &'a [Param], name: &str) -> &'a ParamValue {
    params
        .iter()
        .find(|p| p.name() == name)
        .unwrap_or_else(|| panic!("no @{name}"))
        .value()
}

#[test]
fn the_vendor_call_names_the_post_to_smile_parameters_in_order() {
    let names =
        |sql: &str| -> Vec<String> { vendor_pairs(sql).into_iter().map(|(n, _)| n).collect() };
    let ours = names(POST_SQL);
    assert_eq!(ours.len(), 28);
    assert_eq!(ours, names(CHECK_CLOSE));
    assert!(!POST_SQL.contains("ClerkID") && !POST_SQL.contains("GuestID"));
}

#[test]
fn every_statement_is_bound_exactly_its_free_parameters() {
    let l = line();
    let post = params(&l);
    let sql = fo(POST_SQL, "SMILE_FO");
    let pairs = vendor_pairs(&sql);
    let values: BTreeSet<String> = pairs.iter().map(|(_, v)| v.to_ascii_lowercase()).collect();
    assert_eq!(values, bound(&post));
    let named: BTreeSet<String> = pairs
        .iter()
        .flat_map(|(n, v)| [n.to_ascii_lowercase(), v.to_ascii_lowercase()])
        .collect();
    assert_eq!(free(&sql, true), named);

    let key = [Param::new(
        "Key",
        ParamValue::VarChar(Some("fo:3:1:1".into())),
    )];
    assert_eq!(free(LOCK_LOG_SQL, true), bound(&key));
    let save: BTreeSet<String> = [
        "key",
        "outcome",
        "folionum",
        "balancecode",
        "lines",
        "total",
        "reverses",
        "commandid",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    assert_eq!(free(SAVE_LOG_SQL, true), save);
    assert_eq!(free(INTERFACE_SQL, true), bound(&[Param::new("Rvc", 3)]));
    let folio = [Param::new("FolioNum", ParamValue::I64(Some(5001)))];
    assert_eq!(free(&fo(FOLIO_SQL, "SMILE_FO"), true), bound(&folio));
    let code = [Param::new("Code", ParamValue::VarChar(Some("B".into())))];
    assert_eq!(free(&fo(BALANCE_CODE_SQL, "SMILE_FO"), true), bound(&code));
    for none in [DECIMALS_SQL, HOTEL_DATE_SQL] {
        assert!(free(&fo(none, "SMILE_FO"), true).is_empty(), "{none}");
    }
}

#[test]
fn the_front_office_is_only_read_and_only_its_name_is_interpolated() {
    for sql in [
        DECIMALS_SQL,
        FOLIO_SQL,
        BALANCE_CODE_SQL,
        HOTEL_DATE_SQL,
        POST_SQL,
    ] {
        assert!(sql.contains("{0}.dbo."), "{sql}");
        for never in [
            "{1}", "INSERT", "UPDATE ", "DELETE", "ALTER", "CREATE", "DROP", "Pda_",
        ] {
            assert!(!sql.contains(never), "{never} in {sql}");
        }
    }
    let bracketed = fo(FOLIO_SQL, "SMILE_FO");
    assert!(
        bracketed.contains("FROM [SMILE_FO].dbo.Folio"),
        "{bracketed}"
    );
    for sql in [LOCK_LOG_SQL, SAVE_LOG_SQL] {
        assert!(
            sql.contains("dbo.Pda_FoPostLog") && !sql.contains("{0}"),
            "{sql}"
        );
    }
    for locked in [LOCK_LOG_SQL, FOLIO_SQL] {
        assert!(locked.contains("WITH (UPDLOCK, HOLDLOCK)"), "{locked}");
    }
    assert!(INTERFACE_SQL.contains("ParaName = 'InterfaceType'"));
    assert!(INTERFACE_SQL.contains("ParaName = 'InterfaceDB'"));
    assert!(DECIMALS_SQL.contains("WHERE IsBase = 1), 2)"));
}

#[test]
fn the_values_are_typed_as_the_post_to_smile_port_declares_them() {
    let mut l = line();
    let p = params(&l);
    assert!(matches!(value(&p, "FolioNum"), ParamValue::VarChar(Some(v)) if v == "5001"));
    assert!(matches!(value(&p, "Bal"), ParamValue::VarChar(Some(v)) if v == "B"));
    assert!(matches!(value(&p, "Major"), ParamValue::VarChar(Some(v)) if v == "12"));
    assert!(matches!(value(&p, "Minor"), ParamValue::VarChar(Some(v)) if v == "3"));
    assert!(
        matches!(value(&p, "Amount"), ParamValue::Decimal(Some(v)) if *v == Decimal::from(100_000))
    );
    assert!(matches!(value(&p, "Count"), ParamValue::I32(Some(1))));
    assert!(matches!(value(&p, "Comment"), ParamValue::String(Some(v)) if v == "POS 3"));
    assert!(matches!(value(&p, "At"), ParamValue::DateTime(Some(_))));
    assert!(matches!(value(&p, "S8"), ParamValue::VarChar(Some(v)) if v == "S8"));
    assert!(matches!(value(&p, "STax"), ParamValue::Decimal(None)));

    l.stax_amount = Some(Decimal::from(500));
    let taxed = params(&l);
    assert!(
        matches!(value(&taxed, "STax"), ParamValue::Decimal(Some(v)) if *v == Decimal::from(500))
    );
}
