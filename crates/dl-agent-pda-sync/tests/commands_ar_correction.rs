//! `txn.ar_unapply` and `txn.ar_folio_transfer` (RT-1772, ADR 0239) through the executor on the
//! in-memory fake: an unapply removes the payment's application rows and refreshes the balance
//! once per key, a transfer moves every row of the invoice and refreshes both balances, a
//! delete moves it back (or voids both keys when the transfer never landed), a resend replays,
//! an unconfirmed AR schema, an unusable database, `ARNotPostToDB`, a missing account or a
//! store figure that differs is refused with nothing written, and a vendor error rolls
//! everything back. The SQL text is pinned below; it is unrun against a real AR database.

mod commands_support;

use std::sync::Arc;

use commands_support::{FakeApply, FakeDetail, FakeStore, clock};
use dl_agent_pda_sync::commands::{SiteCommandExecutor, params, runnable_order_types};
use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, SyncCommand, SyncCommandResult, TxnArFolioTransferPayload,
    TxnArFolioTransferResult, TxnArUnapplyPayload, TxnArUnapplyResult, site_command_contract,
    txn_ar_correction_outcomes as outcomes, txn_ar_correction_reasons as reasons,
    txn_ar_correction_scope as scope, txn_ar_correction_types as types,
};
use dl_agent_pda_sync::reporting::Logger;
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_decimal::Decimal;
use dl_uuid::Uuid;

const RVC: i32 = 3;
const ACCOUNT: i64 = 70_012;
const OTHER: i64 = 70_099;
const INVOICE: i64 = 501;
const PAYMENT: i64 = 640;

fn money(s: &str) -> Decimal {
    s.parse().expect("a decimal")
}

/// Two A/R accounts; invoice 501 (115,500 in two rows) on the first with payment 640 applied
/// for 15,500.
fn store() -> Arc<FakeStore> {
    let store = FakeStore::new();
    {
        let mut s = store.state();
        s.ar_post.accounts.insert(ACCOUNT);
        s.ar_post.accounts.insert(OTHER);
        for amount in ["100000", "15500"] {
            s.ar_correction.details.push(FakeDetail {
                invoice_num: INVOICE,
                account_no: ACCOUNT,
                flag: 1,
                amount: money(amount),
            });
        }
        s.ar_correction.applies.push(FakeApply {
            account_no: ACCOUNT,
            invoice_num: INVOICE,
            payment_num: PAYMENT,
            amount: money("15500"),
        });
    }
    store
}

/// The store with no payment applied to the invoice (a transfer may then move it).
fn unapplied_store() -> Arc<FakeStore> {
    let store = store();
    store.state().ar_correction.applies.clear();
    store
}

fn unapply(id: i64) -> TxnArUnapplyPayload {
    TxnArUnapplyPayload {
        rvc: RVC,
        correction_id: id,
        correction_key: scope::correction_key(RVC, id),
        account_no: ACCOUNT,
        invoice_num: INVOICE,
        payment_num: PAYMENT,
        amount: money("15500"),
        reason: "applied to the wrong invoice".into(),
        actor: "c1".into(),
        approver: "M1".into(),
    }
}

fn transfer(id: i64, reverses: Option<i64>) -> TxnArFolioTransferPayload {
    TxnArFolioTransferPayload {
        rvc: RVC,
        correction_id: id,
        correction_key: scope::correction_key(RVC, id),
        reverses: reverses.map(|n| scope::correction_key(RVC, n)),
        from_account: ACCOUNT,
        to_account: OTHER,
        invoice_num: INVOICE,
        amount: money("115500"),
        reason: "billed to the parent company".into(),
        actor: "c1".into(),
    }
}

fn command(type_: &str, id: i64, payload: dl_json::Value) -> SyncCommand {
    SyncCommand {
        command_id: Uuid::new_v4(),
        type_: type_.into(),
        aggregate_key: scope::aggregate_key(RVC, id),
        expected_hash: None,
        payload,
        created_by: "cloud".into(),
        expires_at_utc: None,
        contract_version: 1,
        aggregate_seq: None,
        idempotency_key: None,
        tenant_id: None,
    }
}

fn execute(store: &Arc<FakeStore>, c: &SyncCommand) -> SyncCommandResult {
    SiteCommandExecutor::new(store.clone(), clock(1_795_507_200), &Logger::none())
        .execute(c, &Ctx::background())
        .expect("a result")
}

fn run_unapply(store: &Arc<FakeStore>, p: &TxnArUnapplyPayload) -> SyncCommandResult {
    execute(
        store,
        &command(types::AR_UNAPPLY, p.correction_id, p.to_element()),
    )
}

fn run_transfer(store: &Arc<FakeStore>, p: &TxnArFolioTransferPayload) -> SyncCommandResult {
    execute(
        store,
        &command(types::AR_FOLIO_TRANSFER, p.correction_id, p.to_element()),
    )
}

fn unapplied(r: &SyncCommandResult) -> TxnArUnapplyResult {
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    TxnArUnapplyResult::from_element(r.result.as_ref().expect("a result")).expect("a result")
}

fn transferred(r: &SyncCommandResult) -> TxnArFolioTransferResult {
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    TxnArFolioTransferResult::from_element(r.result.as_ref().expect("a result")).expect("a result")
}

/// Refused with `reason`, and the AR rows, the log and the balances are as before.
fn refused(store: &Arc<FakeStore>, r: &SyncCommandResult, reason: &str, applies: usize) {
    assert_eq!(r.status, CommandStatus::Rejected);
    assert_eq!(r.reason.as_deref(), Some(reason));
    let s = store.state();
    assert_eq!(s.ar_correction.applies.len(), applies);
    assert_eq!(s.ar_correction.owners(INVOICE), vec![ACCOUNT, ACCOUNT]);
    assert!(s.ar_correction.log.is_empty(), "{:?}", s.ar_correction.log);
    assert!(s.ar_post.recalculated.is_empty());
}

#[test]
fn an_unapply_removes_the_application_refreshes_the_balance_and_logs_the_key() {
    let store = store();

    let r = unapplied(&run_unapply(&store, &unapply(7)));

    assert_eq!(
        (
            r.correction_key.as_str(),
            r.outcome.as_str(),
            r.replayed,
            r.rows
        ),
        ("arcorr:3:7", outcomes::UNAPPLIED, false, 1)
    );
    assert_eq!(
        (r.account_no, r.invoice_num, r.payment_num, r.amount),
        (ACCOUNT, INVOICE, PAYMENT, money("15500"))
    );
    let s = store.state();
    assert!(s.ar_correction.applies.is_empty());
    assert_eq!(s.ar_post.recalculated, vec![ACCOUNT]);
    let log = &s.ar_correction.log["arcorr:3:7"];
    assert_eq!(
        (log.logged.kind.as_str(), log.logged.database.as_str()),
        ("unapply", "SMILE_BO")
    );
    assert_eq!(
        (
            log.reason.as_str(),
            log.actor.as_str(),
            log.approver.as_deref()
        ),
        ("applied to the wrong invoice", "c1", Some("M1"))
    );
}

#[test]
fn a_resent_unapply_replays_and_writes_nothing_again() {
    let store = store();
    unapplied(&run_unapply(&store, &unapply(7)));
    store.state().ar_correction.applies.push(FakeApply {
        account_no: ACCOUNT,
        invoice_num: INVOICE,
        payment_num: PAYMENT,
        amount: money("15500"),
    });

    let again = unapplied(&run_unapply(&store, &unapply(7)));

    assert!(again.replayed);
    assert_eq!(again.rows, 1);
    assert_eq!(
        store.state().ar_correction.applies.len(),
        1,
        "the re-applied row stays"
    );
    assert_eq!(store.state().ar_post.recalculated.len(), 1);
}

#[test]
fn an_unapply_of_a_payment_not_applied_or_of_another_amount_is_refused() {
    let store = store();
    let mut p = unapply(7);
    p.payment_num = 641;
    refused(&store, &run_unapply(&store, &p), reasons::NOT_APPLIED, 1);

    let mut p = unapply(8);
    p.amount = money("15000");
    refused(
        &store,
        &run_unapply(&store, &p),
        reasons::AMOUNT_MISMATCH,
        1,
    );
}

#[test]
fn an_unconfirmed_schema_an_unusable_database_ar_off_or_a_missing_account_is_refused() {
    let store = store();
    store.state().ar_correction.schema_confirmed = false;
    refused(
        &store,
        &run_unapply(&store, &unapply(7)),
        reasons::SCHEMA_UNCONFIRMED,
        1,
    );
    refused(
        &store,
        &run_transfer(&store, &transfer(8, None)),
        reasons::SCHEMA_UNCONFIRMED,
        1,
    );
    store.state().ar_correction.schema_confirmed = true;

    store.state().ar_post.database = None;
    refused(
        &store,
        &run_unapply(&store, &unapply(9)),
        reasons::DATABASE_INVALID,
        1,
    );
    store.state().ar_post.database = Some("SMILE_BO".into());

    store.state().ar_post.not_posted = true;
    refused(
        &store,
        &run_transfer(&store, &transfer(10, None)),
        reasons::AR_OFF,
        1,
    );
    store.state().ar_post.not_posted = false;

    store.state().ar_post.accounts.remove(&OTHER);
    refused(
        &store,
        &run_transfer(&store, &transfer(11, None)),
        reasons::ACCOUNT_MISSING,
        1,
    );
}

#[test]
fn a_vendor_error_rolls_the_correction_back() {
    let store = store();
    store.state().ar_correction.fail_write = Some(547);

    refused(
        &store,
        &run_unapply(&store, &unapply(7)),
        reasons::FAILED,
        1,
    );
}

#[test]
fn a_transfer_moves_every_row_of_the_invoice_and_refreshes_both_balances() {
    let store = unapplied_store();

    let r = transferred(&run_transfer(&store, &transfer(7, None)));

    assert_eq!(
        (
            r.outcome.as_str(),
            r.replayed,
            r.from_account,
            r.to_account,
            r.rows
        ),
        (outcomes::TRANSFERRED, false, ACCOUNT, OTHER, 2)
    );
    let s = store.state();
    assert_eq!(s.ar_correction.owners(INVOICE), vec![OTHER, OTHER]);
    assert_eq!(s.ar_post.recalculated, vec![ACCOUNT, OTHER]);
    assert_eq!(
        s.ar_correction.log["arcorr:3:7"].logged.to_account_no,
        Some(OTHER)
    );
    drop(s);

    let again = transferred(&run_transfer(&store, &transfer(7, None)));
    assert!(again.replayed);
    assert_eq!(
        store.state().ar_post.recalculated.len(),
        2,
        "a replay writes nothing"
    );
}

#[test]
fn a_transfer_of_an_applied_split_or_other_amount_invoice_is_refused() {
    let store = store();
    refused(
        &store,
        &run_transfer(&store, &transfer(7, None)),
        reasons::INVOICE_APPLIED,
        1,
    );

    let store = unapplied_store();
    let mut p = transfer(8, None);
    p.amount = money("100000");
    refused(
        &store,
        &run_transfer(&store, &p),
        reasons::AMOUNT_MISMATCH,
        0,
    );
    let mut p = transfer(9, None);
    p.invoice_num = 502;
    refused(
        &store,
        &run_transfer(&store, &p),
        reasons::INVOICE_MISSING,
        0,
    );

    store.state().ar_correction.details.push(FakeDetail {
        invoice_num: INVOICE,
        account_no: OTHER,
        flag: 1,
        amount: money("1"),
    });
    let r = run_transfer(&store, &transfer(10, None));
    assert_eq!(
        r.reason.as_deref(),
        Some(reasons::INVOICE_MISSING),
        "not wholly on the account"
    );
}

#[test]
fn deleting_a_transfer_moves_the_invoice_back() {
    let store = unapplied_store();
    transferred(&run_transfer(&store, &transfer(7, None)));

    let r = transferred(&run_transfer(&store, &transfer(9, Some(7))));

    assert_eq!((r.outcome.as_str(), r.rows), (outcomes::DELETED, 2));
    let s = store.state();
    assert_eq!(s.ar_correction.owners(INVOICE), vec![ACCOUNT, ACCOUNT]);
    assert_eq!(s.ar_post.recalculated, vec![ACCOUNT, OTHER, OTHER, ACCOUNT]);
    assert_eq!(
        s.ar_correction.log["arcorr:3:9"].reverses.as_deref(),
        Some("arcorr:3:7")
    );
}

#[test]
fn a_delete_before_its_transfer_voids_both_keys_and_the_late_transfer_moves_nothing() {
    let store = unapplied_store();

    let r = transferred(&run_transfer(&store, &transfer(9, Some(7))));
    assert_eq!(r.outcome, outcomes::VOIDED);

    let late = transferred(&run_transfer(&store, &transfer(7, None)));
    assert_eq!(
        (late.outcome.as_str(), late.replayed),
        (outcomes::VOIDED, true)
    );
    let s = store.state();
    assert_eq!(s.ar_correction.owners(INVOICE), vec![ACCOUNT, ACCOUNT]);
    assert!(s.ar_post.recalculated.is_empty());
}

#[test]
fn a_delete_naming_another_invoice_or_an_unapply_is_refused() {
    let moved = unapplied_store();
    transferred(&run_transfer(&moved, &transfer(7, None)));
    let mut p = transfer(9, Some(7));
    p.amount = money("1");
    let r = run_transfer(&moved, &p);
    assert_eq!(r.reason.as_deref(), Some(reasons::REVERSAL_MISMATCH));

    let fixed = store();
    unapplied(&run_unapply(&fixed, &unapply(7)));
    let r = run_transfer(&fixed, &transfer(9, Some(7)));
    assert_eq!(r.reason.as_deref(), Some(reasons::REVERSAL_MISMATCH));
    assert_eq!(fixed.state().ar_correction.log.len(), 1);
}

#[test]
fn a_malformed_payload_is_invalid_and_the_verbs_are_advertised_and_durable() {
    let store = store();
    let r = run_transfer(&store, &transfer(7, Some(7)));
    assert_eq!(
        r.reason.as_deref(),
        Some("invalid_payload: Reverses must name an earlier correction of the same RVC.")
    );
    let mut t = transfer(7, None);
    t.to_account = ACCOUNT;
    assert_eq!(
        t.problem(),
        Some("ToAccount must be 1..9999999999 and differ from FromAccount.")
    );
    let mut u = unapply(7);
    u.payment_num = INVOICE;
    assert_eq!(
        u.problem(),
        Some("PaymentNum must be positive and differ from InvoiceNum.")
    );
    u.payment_num = PAYMENT;
    u.approver = " ".into();
    assert_eq!(u.problem(), Some("Approver must hold 1..100 characters."));
    u.approver = "M1".into();
    u.amount = money("1.005");
    assert_eq!(
        u.problem(),
        Some("Amount must be positive, have at most 2 decimals and stay below 10^16.")
    );
    let mut c = command(types::AR_UNAPPLY, 7, unapply(7).to_element());
    c.aggregate_key = scope::aggregate_key(RVC, 8);
    assert_eq!(
        execute(&store, &c).reason.as_deref(),
        Some("invalid_payload: AggregateKey does not match the correction")
    );

    for verb in [types::AR_UNAPPLY, types::AR_FOLIO_TRANSFER] {
        assert!(runnable_order_types().contains(&verb.to_owned()), "{verb}");
        assert_eq!(
            site_command_contract::find(Some(verb))
                .expect("a spec")
                .max_attempts,
            10
        );
    }
}

#[test]
fn the_wire_shape_matches_the_cloud() {
    let u = unapply(7);
    let json = u.to_json();
    assert_eq!(
        json,
        r#"{"rvc":3,"correction_id":7,"correction_key":"arcorr:3:7","account_no":70012,"invoice_num":501,"payment_num":640,"amount":15500,"reason":"applied to the wrong invoice","actor":"c1","approver":"M1"}"#
    );
    assert_eq!(TxnArUnapplyPayload::from_json(&json).unwrap(), u);
    let t = transfer(9, Some(7));
    let json = t.to_json();
    assert_eq!(
        json,
        r#"{"rvc":3,"correction_id":9,"correction_key":"arcorr:3:9","reverses":"arcorr:3:7","from_account":70012,"to_account":70099,"invoice_num":501,"amount":115500,"reason":"billed to the parent company","actor":"c1"}"#
    );
    assert_eq!(TxnArFolioTransferPayload::from_json(&json).unwrap(), t);
    let r = r#"{"correction_key":"arcorr:3:9","outcome":"deleted","replayed":false,"from_account":70012,"to_account":70099,"invoice_num":501,"amount":115500,"rows":2}"#;
    assert_eq!(TxnArFolioTransferResult::from_json(r).unwrap().to_json(), r);
    let r = r#"{"correction_key":"arcorr:3:7","outcome":"unapplied","replayed":true,"account_no":70012,"invoice_num":501,"payment_num":640,"amount":15500,"rows":1}"#;
    assert_eq!(TxnArUnapplyResult::from_json(r).unwrap().to_json(), r);
}

#[test]
fn the_sql_removes_only_the_payment_rows_and_moves_only_the_account_column() {
    assert!(params::AR_CORRECTION_DELETE_APPLICATION_SQL.starts_with(
        "DELETE FROM {0}.dbo.ARApply WHERE CAST(ClientFolioNum AS bigint) = @Account AND InvoicePaymentNum = @Invoice AND PaymentNum = @Payment;"
    ));
    assert!(params::AR_CORRECTION_MOVE_SQL.starts_with(
        "UPDATE {0}.dbo.ARTransactionDetail SET ClientFolioNum = @To WHERE InvoicePaymentNum = @Invoice AND CAST(ClientFolioNum AS bigint) = @From;"
    ));
    for sql in [
        params::AR_CORRECTION_DELETE_APPLICATION_SQL,
        params::AR_CORRECTION_MOVE_SQL,
    ] {
        assert!(sql.ends_with("SELECT @@ROWCOUNT;"));
    }
    for sql in [
        params::AR_CORRECTION_APPLICATION_SQL,
        params::AR_CORRECTION_INVOICE_SQL,
        params::AR_CORRECTION_LOCK_LOG_SQL,
    ] {
        assert!(sql.contains("WITH (UPDLOCK, HOLDLOCK)"), "{sql}");
    }
    assert!(params::AR_CORRECTION_INVOICE_SQL.contains("d.InvoicePaymentFlag = 1"));
    assert!(params::AR_CORRECTION_SAVE_LOG_SQL.starts_with("INSERT INTO dbo.Pda_ArCorrectionLog"));
    let schema = params::AR_CORRECTION_SCHEMA_SQL;
    for column in [
        "N'PaymentNum'",
        "N'ApplyAmount'",
        "N'InvoicePaymentFlag'",
        "N'TransactionAmount'",
    ] {
        assert!(schema.contains(column), "{column}");
    }
    assert!(schema.contains("dbo.ARInvoicePayment', N'U') AND c.name = N'ClientFolioNum'"));
    let all = [
        params::AR_CORRECTION_APPLICATION_SQL,
        params::AR_CORRECTION_DELETE_APPLICATION_SQL,
        params::AR_CORRECTION_INVOICE_SQL,
        params::AR_CORRECTION_MOVE_SQL,
        params::AR_CORRECTION_SCHEMA_SQL,
        params::AR_CORRECTION_LOCK_LOG_SQL,
        params::AR_CORRECTION_SAVE_LOG_SQL,
    ]
    .join("\n")
    .to_ascii_uppercase();
    for word in [
        "ALTER ",
        "DROP ",
        "TRUNCATE",
        "MERGE",
        "INSERT INTO {0}",
        "CREATE ",
    ] {
        assert!(!all.contains(word), "{word}");
    }
}
