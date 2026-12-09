//! `txn.ar_post_invoice` (RT-1558 S031) through the executor on the in-memory fake: a posting
//! writes one A/R invoice and refreshes the account balance once per post key, a reversal
//! deletes exactly that invoice (or voids both keys when the posting never landed),
//! `ARNotPostToDB` skips, an unusable AR database or a non-A/R account is refused with nothing
//! written and a vendor error rolls everything back. The SQL text is pinned below.

mod commands_support;

use std::sync::Arc;

use commands_support::{FakeStore, clock};
use dl_agent_pda_sync::commands::{SiteCommandExecutor, params, runnable_order_types};
use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, SyncCommand, SyncCommandResult, TxnArPostInvoicePayload, TxnArPostInvoiceResult,
    site_command_contract, txn_ar_post_outcomes as outcomes, txn_ar_post_reasons as reasons,
    txn_ar_post_scope, txn_ar_post_types,
};
use dl_agent_pda_sync::reporting::Logger;
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_decimal::Decimal;
use dl_uuid::Uuid;

const RVC: i32 = 3;
const CHECK: i64 = 880_001;
const ACCOUNT: i64 = 70_012;

fn money(s: &str) -> Decimal {
    s.parse().expect("a decimal")
}

fn store() -> Arc<FakeStore> {
    let store = FakeStore::new();
    store.state().ar_post.accounts.insert(ACCOUNT);
    store
}

fn posting(posting_id: i64, reverses: Option<i64>) -> TxnArPostInvoicePayload {
    TxnArPostInvoicePayload {
        rvc: RVC,
        check_no: CHECK,
        posting_id,
        post_key: txn_ar_post_scope::post_key(RVC, CHECK, posting_id),
        reverses: reverses.map(|n| txn_ar_post_scope::post_key(RVC, CHECK, n)),
        account_no: ACCOUNT,
        reference: "INV-001".into(),
        amount: money("115500"),
        actor: "cashier-with-a-long-name-here".into(),
    }
}

fn command(p: &TxnArPostInvoicePayload) -> SyncCommand {
    SyncCommand {
        command_id: Uuid::new_v4(),
        type_: txn_ar_post_types::AR_POST_INVOICE.into(),
        aggregate_key: txn_ar_post_scope::aggregate_key(p.rvc, p.check_no, p.posting_id),
        expected_hash: None,
        payload: p.to_element(),
        created_by: "cloud".into(),
        expires_at_utc: None,
        contract_version: 1,
        aggregate_seq: None,
        idempotency_key: None,
        tenant_id: None,
    }
}

fn run(store: &Arc<FakeStore>, p: &TxnArPostInvoicePayload) -> SyncCommandResult {
    SiteCommandExecutor::new(store.clone(), clock(1_795_507_200), &Logger::none())
        .execute(&command(p), &Ctx::background())
        .expect("a result")
}

fn applied(r: &SyncCommandResult) -> TxnArPostInvoiceResult {
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    TxnArPostInvoiceResult::from_element(r.result.as_ref().expect("a result"))
        .expect("a posting result")
}

fn refused(store: &Arc<FakeStore>, r: &SyncCommandResult, reason: &str) {
    assert_eq!(r.status, CommandStatus::Rejected);
    assert_eq!(r.reason.as_deref(), Some(reason));
    let s = store.state();
    assert!(s.ar_post.invoices.is_empty(), "{:?}", s.ar_post.invoices);
    assert!(s.ar_post.log.is_empty(), "{:?}", s.ar_post.log);
    assert!(s.ar_post.recalculated.is_empty());
}

#[test]
fn a_posting_writes_one_invoice_refreshes_the_balance_and_logs_the_key() {
    let store = store();

    let r = applied(&run(&store, &posting(12, None)));

    assert_eq!(
        (r.post_key.as_str(), r.outcome.as_str(), r.replayed),
        ("ar:3:880001:12", outcomes::POSTED, false)
    );
    assert_eq!(
        (r.account_no, r.amount, r.invoice_payment_num),
        (ACCOUNT, money("115500"), Some(501))
    );
    let s = store.state();
    let inv = &s.ar_post.invoices[&501];
    assert_eq!(
        (
            inv.database.as_str(),
            inv.account_no,
            inv.amount,
            inv.check_no
        ),
        ("SMILE_BO", ACCOUNT, money("115500"), CHECK)
    );
    assert_eq!(
        inv.clerk, "cashier-with-a-long-",
        "PostingClerkID is cut to 20"
    );
    assert_eq!(s.ar_post.recalculated, vec![ACCOUNT]);
    assert_eq!(s.ar_post.balance(ACCOUNT), money("115500"));
    let log = &s.ar_post.log["ar:3:880001:12"];
    assert_eq!(
        (log.logged.invoice_payment_num, log.logged.database.as_str()),
        (Some(501), "SMILE_BO")
    );
    assert_eq!(log.reference, "INV-001");
}

#[test]
fn a_resent_posting_replays_and_writes_nothing_again() {
    let store = store();
    applied(&run(&store, &posting(12, None)));

    let again = applied(&run(&store, &posting(12, None)));

    assert!(again.replayed);
    assert_eq!(again.invoice_payment_num, Some(501));
    assert_eq!(store.state().ar_post.invoices.len(), 1);
    assert_eq!(store.state().ar_post.recalculated.len(), 1);
}

#[test]
fn a_reversal_deletes_the_invoice_and_refreshes_the_balance() {
    let store = store();
    applied(&run(&store, &posting(12, None)));

    let r = applied(&run(&store, &posting(13, Some(12))));

    assert_eq!(
        (r.outcome.as_str(), r.invoice_payment_num),
        (outcomes::DELETED, Some(501))
    );
    let s = store.state();
    assert!(s.ar_post.invoices.is_empty());
    assert_eq!(s.ar_post.balance(ACCOUNT), Decimal::ZERO);
    assert_eq!(s.ar_post.recalculated, vec![ACCOUNT, ACCOUNT]);
    assert_eq!(
        s.ar_post.log["ar:3:880001:13"].reverses.as_deref(),
        Some("ar:3:880001:12")
    );
}

#[test]
fn a_reversal_before_its_posting_voids_both_keys_and_the_late_posting_writes_nothing() {
    let store = store();

    let r = applied(&run(&store, &posting(13, Some(12))));
    let late = applied(&run(&store, &posting(12, None)));

    assert_eq!(r.outcome, outcomes::VOIDED);
    assert_eq!(
        (late.outcome.as_str(), late.replayed),
        (outcomes::VOIDED, true)
    );
    assert!(store.state().ar_post.invoices.is_empty());
    assert!(store.state().ar_post.recalculated.is_empty());
}

#[test]
fn a_reversal_naming_another_amount_is_refused() {
    let store = store();
    applied(&run(&store, &posting(12, None)));
    let mut wrong = posting(13, Some(12));
    wrong.amount = money("1000");

    let r = run(&store, &wrong);

    assert_eq!(r.reason.as_deref(), Some(reasons::REVERSAL_MISMATCH));
    assert_eq!(store.state().ar_post.invoices.len(), 1);
    assert!(!store.state().ar_post.log.contains_key("ar:3:880001:13"));
}

#[test]
fn ar_not_post_to_db_skips_with_nothing_written() {
    let store = store();
    store.state().ar_post.not_posted = true;

    let r = applied(&run(&store, &posting(12, None)));

    assert_eq!(
        (r.outcome.as_str(), r.invoice_payment_num),
        (outcomes::SKIPPED, None)
    );
    assert!(store.state().ar_post.invoices.is_empty());
    let undo = applied(&run(&store, &posting(13, Some(12))));
    assert_eq!(undo.outcome, outcomes::VOIDED, "nothing to delete");
}

#[test]
fn an_unusable_database_a_missing_account_or_a_vendor_error_is_refused_with_nothing_written() {
    let store = store();
    store.state().ar_post.database = None;
    refused(
        &store,
        &run(&store, &posting(12, None)),
        reasons::DATABASE_INVALID,
    );

    let store = FakeStore::new();
    refused(
        &store,
        &run(&store, &posting(12, None)),
        reasons::ACCOUNT_MISSING,
    );

    let store = self::store();
    store.state().ar_post.schema_confirmed = false;
    refused(
        &store,
        &run(&store, &posting(12, None)),
        reasons::SCHEMA_UNCONFIRMED,
    );

    let store = self::store();
    store.state().ar_post.fail_write = Some(547);
    refused(
        &store,
        &run(&store, &posting(12, None)),
        reasons::POST_FAILED,
    );
}

#[test]
fn a_malformed_payload_is_invalid_and_the_verb_is_advertised_and_durable() {
    let store = store();
    let mut p = posting(12, Some(12));
    let r = run(&store, &p);
    assert_eq!(r.status, CommandStatus::Rejected);
    assert_eq!(
        r.reason.as_deref(),
        Some("invalid_payload: Reverses must name an earlier posting of the same check.")
    );
    p.reverses = None;
    p.reference = " ".into();
    assert_eq!(p.problem(), Some("Reference must hold 1..50 characters."));
    p.reference = "x".into();
    p.amount = money("1.005");
    assert_eq!(
        p.problem(),
        Some("Amount must be positive, have at most 2 decimals and stay below 10^16.")
    );

    assert!(runnable_order_types().contains(&txn_ar_post_types::AR_POST_INVOICE.to_owned()));
    let spec =
        site_command_contract::find(Some(txn_ar_post_types::AR_POST_INVOICE)).expect("a spec");
    assert_eq!(spec.max_attempts, 10);
}

#[test]
fn the_wire_shape_matches_the_cloud() {
    let p = posting(13, Some(12));
    let json = p.to_json();
    assert_eq!(
        json,
        r#"{"rvc":3,"check_no":880001,"posting_id":13,"post_key":"ar:3:880001:13","reverses":"ar:3:880001:12","account_no":70012,"reference":"INV-001","amount":115500,"actor":"cashier-with-a-long-name-here"}"#
    );
    assert_eq!(TxnArPostInvoicePayload::from_json(&json).unwrap(), p);
    let r = r#"{"post_key":"ar:3:880001:13","outcome":"deleted","replayed":false,"account_no":70012,"amount":115500,"invoice_payment_num":501}"#;
    assert_eq!(TxnArPostInvoiceResult::from_json(r).unwrap().to_json(), r);
}

#[test]
fn the_sql_writes_the_903_detail_and_deletes_only_the_invoice_written() {
    assert!(
        params::AR_POST_INVOICE_SQL
            .starts_with("INSERT INTO {0}.dbo.ARInvoicePayment DEFAULT VALUES;")
    );
    assert!(
        params::AR_POST_INVOICE_SQL
            .contains("VALUES (@Account, @Inv, 'A', 1, 903, @Amount, @Ref, GETDATE(), @Clerk);")
    );
    assert!(params::AR_POST_INVOICE_SQL.contains("IF @Inv IS NULL BEGIN RAISERROR(N'[#50031]"));
    assert!(
        params::AR_POST_DELETE_SQL
            .contains("WHERE InvoicePaymentNum = @Inv AND TransactionCode = 903")
    );
    assert!(
        !params::AR_POST_DELETE_SQL.contains("RefNumber"),
        "never every invoice of a check number"
    );
    assert_eq!(
        params::AR_POST_RECALC_SQL,
        "EXEC {0}.dbo.ARReCalculateBalance @ClientFolioNum = @Account;"
    );
    assert!(params::AR_POST_LOCK_LOG_SQL.contains("WITH (UPDLOCK, HOLDLOCK) WHERE PostKey = @Key"));
    assert!(params::AR_POST_NOT_POSTED_SQL.contains("ParaName = 'ARNotPostToDB'"));
    assert!(params::AR_POST_ACCOUNT_SQL.contains("ISNULL(IsAR, 0) = 1 AND ISNULL(Deleted, 0) = 0"));
    assert!(params::AR_POST_SAVE_LOG_SQL.starts_with("INSERT INTO dbo.Pda_ArPostLog"));
    let schema = params::AR_POST_SCHEMA_SQL;
    assert!(schema.contains("c.name = N'InvoicePaymentNum' AND c.is_identity = 1"));
    assert_eq!(
        schema.matches("N'PostingClerkID'").count(),
        2,
        "the detail columns written"
    );
    assert_eq!(
        schema.matches("c.default_object_id = 0").count(),
        2,
        "required columns of head and detail"
    );
}
