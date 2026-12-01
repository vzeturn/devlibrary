//! `txn.fo_post_batch` (RT-1558 S027, ADR 0217) through the executor on the in-memory fake:
//! a batch posts every line to its folio at the hotel date once per post key, the
//! `MM_PosFolioPostGuard` guards hold it, an unbalanced batch or an unusable interface is
//! refused with nothing written, a vendor error rolls the whole batch back, and a reversal posts
//! the negated lines to where the batch went (or voids both keys when the batch never landed).
//! The SQL text is pinned in the crate's unit tests.

mod commands_support;

use std::sync::Arc;

use commands_support::{FakeStore, clock};
use dl_agent_pda_sync::commands::{
    FoFolioFacts, FoInterface, SiteCommandExecutor, runnable_order_types,
};
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, SyncCommand, SyncCommandResult, TxnFoPostBatchPayload, TxnFoPostBatchResult,
    TxnFoPostLine, order_command_reasons, txn_fo_post_outcomes as outcomes,
    txn_fo_post_reasons as reasons, txn_fo_post_scope, txn_fo_post_types,
};
use dl_agent_pda_sync::contracts::{DateTime, WireJson};
use dl_agent_pda_sync::reporting::Logger;
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_decimal::Decimal;
use dl_uuid::Uuid;

const RVC: i32 = 3;
const CHECK: i64 = 880_001;
const FOLIO: i64 = 5001;

fn money(s: &str) -> Decimal {
    s.parse().expect("a decimal")
}

fn in_house() -> FoFolioFacts {
    FoFolioFacts {
        status: Some(2),
        ..FoFolioFacts::default()
    }
}

fn store() -> Arc<FakeStore> {
    let store = FakeStore::new();
    store.state().fo_post.folios.insert(FOLIO, in_house());
    store
}

fn line(amount: &str) -> TxnFoPostLine {
    let mut sts = vec![String::new(); 7];
    sts.push(RVC.to_string());
    TxnFoPostLine {
        trn_code: 12,
        trn_sub_code: 3,
        ref_number: CHECK.to_string(),
        amount: money(amount),
        sub_amount: money(amount),
        tax_amount: Decimal::ZERO,
        tax_code: String::new(),
        service_amount: Decimal::ZERO,
        service_code: String::new(),
        count: 1,
        meal_period: 1,
        comment: "POS 3".into(),
        origin_amount: money(amount),
        origin_currency: "VND".into(),
        ex_rate: Decimal::ONE,
        sts_codes: sts,
        stax_amount: None,
        stax_code: String::new(),
    }
}

fn batch(batch_no: i32, lines: Vec<TxnFoPostLine>) -> TxnFoPostBatchPayload {
    let mut p = TxnFoPostBatchPayload {
        rvc: RVC,
        check_no: CHECK,
        batch_no,
        post_key: txn_fo_post_scope::post_key(RVC, CHECK, batch_no),
        reverses: None,
        folio_num: FOLIO,
        balance_code: "A".into(),
        offset: Decimal::ZERO,
        lines,
        actor: "cashier".into(),
    };
    p.offset = -p.total();
    p
}

fn bill() -> TxnFoPostBatchPayload {
    batch(1, vec![line("100000"), line("8000")])
}

/// Batch `batch_no` reversing `of` (its lines negated).
fn reversal(batch_no: i32, of: &TxnFoPostBatchPayload) -> TxnFoPostBatchPayload {
    let mut p = batch(
        batch_no,
        of.lines.iter().map(TxnFoPostLine::negated).collect(),
    );
    p.reverses = Some(of.post_key.clone());
    p
}

fn command(p: &TxnFoPostBatchPayload) -> SyncCommand {
    SyncCommand {
        command_id: Uuid::new_v4(),
        type_: txn_fo_post_types::FO_POST_BATCH.into(),
        aggregate_key: txn_fo_post_scope::aggregate_key(p.rvc, p.check_no, p.batch_no),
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

fn exec(store: &Arc<FakeStore>, c: &SyncCommand) -> SyncCommandResult {
    SiteCommandExecutor::new(store.clone(), clock(1_795_507_200), &Logger::none())
        .execute(c, &Ctx::background())
        .expect("a result")
}

fn run(store: &Arc<FakeStore>, p: &TxnFoPostBatchPayload) -> SyncCommandResult {
    exec(store, &command(p))
}

fn applied(r: &SyncCommandResult) -> TxnFoPostBatchResult {
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    TxnFoPostBatchResult::from_element(r.result.as_ref().expect("a result"))
        .expect("a batch result")
}

fn refused(r: &SyncCommandResult, reason: &str) {
    assert_eq!(r.status, CommandStatus::Rejected);
    assert_eq!(r.reason.as_deref(), Some(reason));
}

/// Nothing was posted or logged.
fn untouched(store: &Arc<FakeStore>) {
    let s = store.state();
    assert!(s.fo_post.posts.is_empty(), "{:?}", s.fo_post.posts);
    assert!(s.fo_post.log.is_empty(), "{:?}", s.fo_post.log);
}

#[test]
fn posts_every_line_to_the_folio_at_the_hotel_date_and_logs_the_key() {
    let store = store();
    let p = bill();

    let r = applied(&run(&store, &p));

    assert_eq!(r.post_key, "fo:3:880001:1");
    assert_eq!(r.outcome, outcomes::POSTED);
    assert!(!r.replayed);
    assert_eq!((r.folio_num, r.balance_code.as_str()), (FOLIO, "A"));
    assert_eq!((r.lines, r.total), (2, money("108000")));
    let s = store.state();
    let hotel = DateTime::try_parse_invariant("2026-11-28T00:00:00").unwrap();
    let posted: Vec<_> = s
        .fo_post
        .posts
        .iter()
        .map(|x| {
            (
                x.database.as_str(),
                x.folio,
                x.balance_code.as_str(),
                x.line.amount,
                x.at,
            )
        })
        .collect();
    assert_eq!(
        posted,
        vec![
            ("SMILE_FO", FOLIO, "A", money("100000"), hotel),
            ("SMILE_FO", FOLIO, "A", money("8000"), hotel),
        ]
    );
    let log = &s.fo_post.log["fo:3:880001:1"];
    assert_eq!(log.logged.outcome, outcomes::POSTED);
    assert_eq!((log.logged.lines, log.logged.total), (2, money("108000")));
    assert_eq!(log.reverses, None);
}

#[test]
fn a_resent_batch_answers_the_logged_post_and_posts_nothing_again() {
    let store = store();
    let p = bill();
    applied(&run(&store, &p));

    let again = applied(&run(&store, &p));

    assert!(again.replayed);
    assert_eq!(again.outcome, outcomes::POSTED);
    assert_eq!((again.lines, again.total), (2, money("108000")));
    assert_eq!(store.state().fo_post.posts.len(), 2);
}

#[test]
fn a_folio_not_in_house_holds_the_batch() {
    for status in [None, Some(1), Some(3), Some(4)] {
        let store = store();
        store.state().fo_post.folios.insert(
            FOLIO,
            FoFolioFacts {
                status,
                ..FoFolioFacts::default()
            },
        );

        refused(&run(&store, &bill()), reasons::HELD_FOLIO_CLOSED);

        untouched(&store);
    }
    assert!(reasons::is_held(reasons::HELD_FOLIO_CLOSED));
}

#[test]
fn a_folio_in_status_6_takes_the_post() {
    let store = store();
    store.state().fo_post.folios.insert(
        FOLIO,
        FoFolioFacts {
            status: Some(6),
            ..FoFolioFacts::default()
        },
    );

    applied(&run(&store, &bill()));
}

#[test]
fn a_no_post_folio_holds_the_batch() {
    let store = store();
    store.state().fo_post.folios.insert(
        FOLIO,
        FoFolioFacts {
            no_post: true,
            ..in_house()
        },
    );

    refused(&run(&store, &bill()), reasons::HELD_NO_POST);
    untouched(&store);
}

#[test]
fn a_batch_over_the_credit_limit_is_held_one_up_to_it_posts() {
    let limit = |balance: &str| FoFolioFacts {
        credit_limit: money("1000000"),
        balance: money(balance),
        ..in_house()
    };
    let store = store();
    store.state().fo_post.folios.insert(FOLIO, limit("892001"));
    refused(&run(&store, &bill()), reasons::HELD_CREDIT_LIMIT);
    untouched(&store);

    store.state().fo_post.folios.insert(FOLIO, limit("892000"));
    applied(&run(&store, &bill()));
}

#[test]
fn a_refund_batch_is_never_held_by_the_credit_limit() {
    let store = store();
    store.state().fo_post.folios.insert(
        FOLIO,
        FoFolioFacts {
            credit_limit: money("100"),
            balance: money("5000000"),
            ..in_house()
        },
    );

    applied(&run(&store, &batch(1, vec![line("-50000")])));
}

#[test]
fn an_unbalanced_batch_is_refused_at_the_base_currency_decimals() {
    let store = store();
    let mut p = bill();
    p.offset = money("-107999");
    refused(&run(&store, &p), reasons::UNBALANCED);
    untouched(&store);

    // 100.40 + 100.40 balances at 2 decimals, not at 0 (100 + 100 - 200.80).
    let cents = batch(1, vec![line("100.40"), line("100.40")]);
    store.state().fo_post.decimals = 0;
    refused(&run(&store, &cents), reasons::UNBALANCED);
    store.state().fo_post.decimals = 2;
    applied(&run(&store, &cents));
}

#[test]
fn an_interface_off_or_unreachable_is_refused() {
    for (interface, reason) in [
        (FoInterface::Off, reasons::INTERFACE_OFF),
        (FoInterface::Unreachable, reasons::INTERFACE_UNREACHABLE),
    ] {
        let store = store();
        store.state().fo_post.interface = interface;

        refused(&run(&store, &bill()), reason);

        untouched(&store);
    }
}

#[test]
fn a_known_balance_code_is_kept_an_unknown_or_void_one_falls_back_to_a() {
    for (asked, used) in [
        ("b", "B"),
        (" B ", "B"),
        ("Z", "A"),
        ("V", "A"),
        ("P", "A"),
        ("", "A"),
    ] {
        let store = store();
        let mut p = bill();
        p.balance_code = asked.into();

        let r = applied(&run(&store, &p));

        assert_eq!(r.balance_code, used, "{asked:?}");
        assert!(
            store
                .state()
                .fo_post
                .posts
                .iter()
                .all(|x| x.balance_code == used)
        );
    }
}

#[test]
fn a_missing_hotel_date_is_refused() {
    let store = store();
    store.state().fo_post.hotel_date = None;

    refused(&run(&store, &bill()), reasons::HOTEL_DATE_MISSING);
    untouched(&store);
}

#[test]
fn a_vendor_error_on_any_line_rolls_the_whole_batch_back() {
    let store = store();
    store.state().fo_post.fail_post = Some((1, 50_001));

    refused(&run(&store, &bill()), reasons::POST_FAILED);

    untouched(&store);
}

#[test]
fn a_transient_sql_error_stays_an_error_the_cloud_retries() {
    for number in [1205, 1222] {
        let store = store();
        store.state().fo_post.fail_post = Some((1, number));

        // An Err (not a Rejected result): the channel reports a failed command the cloud retries.
        let r = SiteCommandExecutor::new(store.clone(), clock(1_795_507_200), &Logger::none())
            .execute(&command(&bill()), &Ctx::background());
        assert!(r.is_err(), "{number}: {r:?}");

        untouched(&store);
    }
}

#[test]
fn a_missing_grant_is_the_terminal_grants_reject() {
    let store = store();
    store.state().fo_post.fail_post = Some((0, 229));

    refused(
        &run(&store, &bill()),
        order_command_reasons::SQL_GRANTS_MISSING,
    );

    untouched(&store);
}

#[test]
fn a_reversal_posts_the_negated_lines_where_the_batch_went() {
    let store = store();
    let mut p = bill();
    p.balance_code = "B".into();
    applied(&run(&store, &p));
    // The guest moved: the reversal names another folio and code, the post goes back to the
    // folio and code the batch was posted to.
    let mut r = reversal(2, &p);
    r.folio_num = 7777;

    let answer = applied(&run(&store, &r));

    assert_eq!(answer.outcome, outcomes::POSTED);
    assert_eq!(
        (answer.folio_num, answer.balance_code.as_str()),
        (FOLIO, "B")
    );
    assert_eq!((answer.lines, answer.total), (2, money("-108000")));
    let s = store.state();
    let reversed: Vec<_> = s.fo_post.posts[2..]
        .iter()
        .map(|x| {
            (
                x.folio,
                x.balance_code.as_str(),
                x.line.amount,
                x.line.count,
            )
        })
        .collect();
    assert_eq!(
        reversed,
        vec![
            (FOLIO, "B", money("-100000"), -1),
            (FOLIO, "B", money("-8000"), -1)
        ]
    );
    assert_eq!(
        s.fo_post.log["fo:3:880001:2"].reverses.as_deref(),
        Some("fo:3:880001:1")
    );
}

#[test]
fn a_reversal_that_does_not_negate_the_batch_is_refused() {
    let store = store();
    let p = bill();
    applied(&run(&store, &p));
    let mut r = reversal(2, &p);
    r.lines.pop();
    r.offset = -r.total();

    refused(&run(&store, &r), reasons::REVERSAL_MISMATCH);

    assert_eq!(store.state().fo_post.posts.len(), 2);
    assert!(!store.state().fo_post.log.contains_key("fo:3:880001:2"));
}

#[test]
fn a_reversal_of_a_posted_batch_still_checks_the_folio() {
    let store = store();
    let p = bill();
    applied(&run(&store, &p));
    store.state().fo_post.folios.insert(
        FOLIO,
        FoFolioFacts {
            status: Some(3),
            ..FoFolioFacts::default()
        },
    );

    refused(&run(&store, &reversal(2, &p)), reasons::HELD_FOLIO_CLOSED);
}

#[test]
fn a_reversal_before_its_batch_voids_both_keys_and_the_late_batch_posts_nothing() {
    let store = store();
    let p = bill();

    let r = applied(&run(&store, &reversal(2, &p)));

    assert_eq!(r.outcome, outcomes::VOIDED);
    assert_eq!((r.lines, r.total), (0, Decimal::ZERO));
    {
        let s = store.state();
        assert!(s.fo_post.posts.is_empty());
        assert_eq!(
            s.fo_post.log["fo:3:880001:1"].logged.outcome,
            outcomes::VOIDED
        );
        assert_eq!(
            s.fo_post.log["fo:3:880001:2"].logged.outcome,
            outcomes::VOIDED
        );
    }

    let late = applied(&run(&store, &p));

    assert!(late.replayed);
    assert_eq!(late.outcome, outcomes::VOIDED);
    assert!(store.state().fo_post.posts.is_empty());
}

#[test]
fn a_reversal_of_a_voided_batch_posts_nothing() {
    let store = store();
    let p = bill();
    applied(&run(&store, &reversal(2, &p)));

    let r = applied(&run(&store, &reversal(3, &p)));

    assert_eq!(r.outcome, outcomes::VOIDED);
    assert!(store.state().fo_post.posts.is_empty());
    assert_eq!(store.state().fo_post.log.len(), 3);
}

#[test]
fn a_malformed_batch_or_a_foreign_aggregate_is_rejected_unrun() {
    let store = store();
    let mut wrong_key = bill();
    wrong_key.post_key = "fo:3:880001:9".into();
    let mut later = bill();
    later.reverses = Some("fo:3:880001:1".into());
    let mut no_lines = bill();
    no_lines.lines.clear();
    let mut foreign = command(&bill());
    foreign.aggregate_key = txn_fo_post_scope::aggregate_key(RVC, CHECK, 2);

    for c in [
        command(&wrong_key),
        command(&later),
        command(&no_lines),
        foreign,
    ] {
        assert_eq!(exec(&store, &c).status, CommandStatus::Rejected);
    }

    assert_eq!(store.work_runs(), 0);
    untouched(&store);
}

#[test]
fn the_verb_is_advertised_in_the_heartbeat_commands() {
    assert!(
        runnable_order_types()
            .iter()
            .any(|t| t == txn_fo_post_types::FO_POST_BATCH)
    );
}
