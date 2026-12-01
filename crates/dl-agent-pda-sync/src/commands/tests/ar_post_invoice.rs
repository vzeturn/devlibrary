//! The `txn.ar_post_invoice` SQL (RT-1558 S031): every value is a parameter, the AR database is
//! the only interpolated text, the write is the invoice head plus one 903 detail, the delete is
//! narrowed to the invoice the agent wrote, and the log row is the agent's own
//! `dbo.Pda_ArPostLog` in the POS database.

use dl_decimal::Decimal;
use dl_tds::{Param, ParamValue};

use super::super::ar_post_invoice::ArInvoiceCall;
use super::super::sql_ar_post_invoice::*;
use super::super::sql_fo_ar::AR_DATABASE_SQL;
use super::super::sql_txn_room_charge::fo;
use super::sql::{bound, free, param};

fn call() -> ArInvoiceCall<'static> {
    ArInvoiceCall {
        account_no: 7001,
        amount: Decimal::from(250_000),
        check_no: 880_001,
        clerk: "AIT",
    }
}

#[test]
fn every_statement_is_bound_exactly_its_free_parameters() {
    let invoice = invoice_parameters(&call());
    assert_eq!(free(&fo(INVOICE_SQL, "SMILE_AR"), true), bound(&invoice));
    let account = [Param::new("Account", ParamValue::I64(Some(7001)))];
    assert_eq!(free(&fo(ACCOUNT_SQL, "SMILE_AR"), true), bound(&account));
    // The vendor procedure's own parameter name (`@ClientFolioNum`) is named beside the bound
    // `@Account`.
    let mut named = bound(&account);
    named.insert("clientfolionum".to_owned());
    assert_eq!(free(&fo(RECALC_SQL, "SMILE_AR"), true), named);
    let delete = [
        Param::new("Inv", ParamValue::I64(Some(501))),
        Param::new("Account", ParamValue::I64(Some(7001))),
    ];
    assert_eq!(free(&fo(DELETE_SQL, "SMILE_AR"), true), bound(&delete));
    let key = [Param::new(
        "Key",
        ParamValue::VarChar(Some("ar:3:1:1".into())),
    )];
    assert_eq!(free(LOCK_LOG_SQL, true), bound(&key));
    let save = [
        "key",
        "outcome",
        "accountno",
        "amount",
        "invoice",
        "database",
        "reference",
        "reverses",
        "commandid",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    assert_eq!(free(SAVE_LOG_SQL, true), save);
    assert_eq!(free(NOT_POSTED_SQL, true), bound(&[Param::new("Rvc", 3)]));
    assert_eq!(free(AR_DATABASE_SQL, true), bound(&[Param::new("Rvc", 3)]));
    assert!(free(&fo(SCHEMA_SQL, "SMILE_AR"), true).is_empty());
}

#[test]
fn the_values_are_typed_as_the_write_declares_them() {
    let p = invoice_parameters(&call());
    assert!(matches!(param(&p, "Account"), ParamValue::I64(Some(7001))));
    assert!(
        matches!(param(&p, "Amount"), ParamValue::Decimal(Some(v)) if *v == Decimal::from(250_000))
    );
    assert!(matches!(param(&p, "Ref"), ParamValue::VarChar(Some(v)) if v == "880001"));
    assert!(matches!(param(&p, "Clerk"), ParamValue::VarChar(Some(v)) if v == "AIT"));
}

#[test]
fn only_the_ar_database_name_is_interpolated_and_the_write_is_head_plus_903_detail() {
    for sql in [ACCOUNT_SQL, SCHEMA_SQL, INVOICE_SQL, DELETE_SQL, RECALC_SQL] {
        assert!(
            sql.contains("{0}.dbo.") || sql.contains("{0}.sys."),
            "{sql}"
        );
        for never in ["{1}", "ALTER", "CREATE", "DROP", "TRUNCATE", "Pda_"] {
            assert!(!sql.contains(never), "{never} in {sql}");
        }
    }
    let bracketed = fo(INVOICE_SQL, "SMILE_AR");
    assert!(bracketed.contains("INSERT INTO [SMILE_AR].dbo.ARInvoicePayment DEFAULT VALUES;"));
    assert!(bracketed.contains("INSERT INTO [SMILE_AR].dbo.ARTransactionDetail"));
    assert!(bracketed.contains("'A', 1, 903, @Amount"));
    assert_eq!(INVOICE_SQL.matches("INSERT INTO").count(), 2);
    // The delete removes the 903 detail of one invoice of one account, then its head.
    assert!(DELETE_SQL.contains("InvoicePaymentNum = @Inv AND TransactionCode = 903"));
    assert_eq!(DELETE_SQL.matches("DELETE FROM").count(), 2);
    assert!(RECALC_SQL.contains("ARReCalculateBalance @ClientFolioNum = @Account"));
    for sql in [LOCK_LOG_SQL, SAVE_LOG_SQL] {
        assert!(
            sql.contains("dbo.Pda_ArPostLog") && !sql.contains("{0}"),
            "{sql}"
        );
    }
    assert!(LOCK_LOG_SQL.contains("WITH (UPDLOCK, HOLDLOCK)"));
    assert!(NOT_POSTED_SQL.contains("ParaName = 'ARNotPostToDB'"));
    assert!(AR_DATABASE_SQL.contains("ParaName = 'ARDatabase'"));
}

#[test]
fn the_schema_probe_counts_the_nine_detail_columns_the_write_names() {
    let columns = [
        "ClientFolioNum",
        "InvoicePaymentNum",
        "FolioBalanceCode",
        "InvoicePaymentFlag",
        "TransactionCode",
        "TransactionAmount",
        "RefNumber",
        "TransactionDate",
        "PostingClerkID",
    ];
    let insert = INVOICE_SQL
        .split("INSERT INTO {0}.dbo.ARTransactionDetail (")
        .nth(1)
        .and_then(|rest| rest.split(')').next())
        .expect("the detail column list");
    let written: Vec<&str> = insert.split(',').map(str::trim).collect();
    assert_eq!(written, columns);
    for c in columns {
        assert!(SCHEMA_SQL.contains(&format!("N'{c}'")), "{c}");
    }
}
