//! RT-2017 R6c: the recorded-wire diff of the remaining write verbs, as R6a and R6b did for
//! theirs (`registry_money_wire.rs`, `registry_txn_wire.rs`): the order and table verbs, KDS,
//! reservations, master writes (a plain entity, a `keeps_missing` one and the cashier), the meal
//! check post, the tip group snapshot and the five stock writes each run through the command
//! executor in `sql_mode: legacy` and `registry` against a scripted TDS server. The server
//! answers each verb's reads with rows that carry it through every write it makes and its
//! read-back. Both modes must send the same requests (the server's count: transaction control and
//! the command log included) and the same statements, end the same way, and reach the verb's
//! writes. `sync.verify` and `sync.resnapshot` send no store statement (the verify handler reads
//! the cloud manifest and the shadow, the resnapshot handler only marks capture), so their registry
//! scope admits nothing and has nothing to admit. The mid-verb failure tests break a verb after it
//! wrote and check nothing commits.

mod write_wire_support;

use dl_agent_pda_sync::commands::sqlreg::{R6C_VERBS, SqlMode};
use write_wire_support::{Scenario, both, command, done, orders, run, stock};

/// The `row_hash` of a `master.upsert` result as the executor answered it.
fn row_hash(result: &str) -> String {
    let needle = "\"row_hash\": String(\"";
    let at = result.find(needle).expect("a row hash") + needle.len();
    result[at..].split('"').next().unwrap().to_owned()
}

/// Every scenario: the fixed ones, then the master updates whose expected hash is the hash the
/// create of the same row answered.
fn all() -> Vec<Scenario> {
    let mut v = orders::scenarios();
    v.extend(stock::scenarios());
    for (create, update) in [
        (
            "master.upsert (table_area create)",
            stock::area_update as fn(&str) -> Scenario,
        ),
        ("master.upsert (table create)", stock::table_update),
    ] {
        let s = v.iter().find(|s| s.name == create).expect("the create");
        let out = run(
            SqlMode::Legacy,
            &command(s.type_, &s.payload, None),
            s.answers.clone(),
        );
        v.push(update(&row_hash(&out.result)));
    }
    v
}

/// The verbs with no store statement: covered, nothing to drive on the wire.
const NO_STORE_SQL: [&str; 2] = ["sync.verify", "sync.resnapshot"];

#[test]
fn recorded_wire_legacy_equals_registry_for_every_r6c_verb() {
    let all = all();
    let mut types: Vec<&str> = all.iter().map(|s| s.type_).collect();
    types.extend(NO_STORE_SQL);
    types.sort_unstable();
    types.dedup();
    let mut covered = R6C_VERBS.to_vec();
    covered.sort_unstable();
    assert_eq!(types, covered, "a scenario per R6c verb");
    let (mut statements, mut writes) = (0, 0);
    for s in &all {
        let c = command(s.type_, &s.payload, None);
        let (legacy, registry) = both(&c, &s.answers);
        let name = s.name;
        assert!(
            legacy.result.starts_with("Applied None"),
            "{name}: the scripted store must carry the verb to its end: {}",
            legacy.result
        );
        assert_eq!(legacy.result, registry.result, "{name}: outcomes differ");
        assert_eq!(legacy.wire, registry.wire, "{name}: the statements differ");
        assert!(!s.reached.is_empty(), "{name}: names the writes it reaches");
        let texts: Vec<&str> = registry.wire.iter().map(|w| w.text.as_str()).collect();
        for want in s.reached {
            assert!(
                texts.iter().any(|t| t.contains(want)),
                "{name}: never sent {want}"
            );
        }
        writes += s.reached.len();
        // BEGIN and the command log lock before the verb's statements, the command log row
        // and COMMIT after them; the registry adds no request.
        assert_eq!(
            legacy.requests,
            registry.wire.len() + 4,
            "{name}: requests at the server (legacy)"
        );
        assert_eq!(
            legacy.requests, registry.requests,
            "{name}: requests at the server"
        );
        statements += legacy.wire.len();
    }
    eprintln!(
        "{statements} statements compared over {} scenarios, {writes} writes reached",
        all.len()
    );
}

#[test]
fn the_verbs_without_store_sql_send_nothing_in_either_mode() {
    // Without their handlers both are unknown to the executor; with them they still open no
    // store transaction. Either way the registry scope has no statement to admit.
    for type_ in NO_STORE_SQL {
        let payload = if type_ == "sync.verify" {
            r#"{"tables":["ItemDef"],"buckets":16,"reason":"check"}"#
        } else {
            r#"{"streams":["menu"],"reason":"check"}"#
        };
        let (legacy, registry) = both(&command(type_, payload, None), &[]);
        assert_eq!(legacy.result, registry.result, "{type_}");
        assert!(
            legacy.wire.is_empty() && registry.wire.is_empty(),
            "{type_}"
        );
        assert_eq!((legacy.requests, registry.requests), (0, 0), "{type_}");
    }
}

/// `name`'s scenario with the answer at `at` (0-based, after the frame) replaced.
fn broken(name: &str, at: usize, with: Vec<u8>) -> Scenario {
    let mut s = all().into_iter().find(|s| s.name == name).expect(name);
    s.answers[at + 2] = with;
    s
}

#[test]
fn a_verb_that_fails_after_its_writes_rolls_them_back_in_both_modes() {
    // order.items_move: the line moved, then its info row update is refused mid-move as a
    // vanished line (the second move statement answers no row) -- written: the line;
    // txn.stock_deplete: the voucher was written and posted, then INVUpdateGLAvg left it
    // un-posted. Both modes send the same statements and end with ROLLBACK (BEGIN, the command
    // log lock, the statements, ROLLBACK): no command log row, no COMMIT.
    let cases = [
        (
            broken("order.items_move", 8, done(0)),
            "SELECT TrnSeq FROM dbo.TmpTrn WITH (UPDLOCK, HOLDLOCK)",
            "UPDATE dbo.tmpTrnInfo SET CheckNo",
        ),
        (
            broken(
                "txn.stock_deplete",
                12,
                write_wire_support::rows(
                    &["PdaCheck", "Rc", "Left"],
                    &[&[
                        write_wire_support::V::I4(1),
                        write_wire_support::V::I4(-1),
                        write_wire_support::V::I4(1),
                    ]],
                ),
            ),
            "EXEC @rc = [SMILE_BO].dbo.INVUpdateGLAvg",
            "Pda_TxnApplied SET",
        ),
    ];
    for (s, written, never) in cases {
        let name = s.name;
        let (legacy, registry) = both(&command(s.type_, &s.payload, None), &s.answers);
        assert!(
            registry.result.starts_with("error:"),
            "{name}: {}",
            registry.result
        );
        assert!(
            !registry.result.contains("registry:"),
            "{name}: {}",
            registry.result
        );
        assert_eq!(legacy.result, registry.result, "{name}");
        assert_eq!(legacy.wire, registry.wire, "{name}");
        let texts: Vec<&str> = registry.wire.iter().map(|w| w.text.as_str()).collect();
        assert!(
            texts.iter().any(|t| t.contains(written)),
            "{name}: {texts:?}"
        );
        assert!(
            texts.iter().all(|t| !t.contains(never)),
            "{name}: {texts:?}"
        );
        for out in [&legacy, &registry] {
            assert_eq!(
                out.requests,
                out.wire.len() + 3,
                "{name}: ends with ROLLBACK"
            );
        }
    }
}
