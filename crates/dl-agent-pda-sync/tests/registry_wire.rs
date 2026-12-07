//! RT-2017 R5: the recorded-wire diff of the read-only verbs. Every scenario runs twice against a
//! scripted TDS server, once with `sql_mode: legacy` and once with `registry`; the statements each
//! path sends (text, parameter name, declared type, value, order) must be identical, and so must
//! what the verb made of the answers (ok or the error).
//!
//! The registry path wraps each statement in its read transaction (`BEGIN`, the statement,
//! `ROLLBACK`); that is not a statement of the module, so the wires compare the statements only.
//! The fake server answers every request with `DONE`, so each statement reads no rows: a verb stops
//! where it needs a row (a database name, a flag). The texts behind such a row (the Front Office,
//! A/R and picture reads) are then sent one by one through the same store path, in both modes, with
//! the parameters the module builds for them.

use std::sync::{Arc, Mutex};

use dl_agent_pda_sync::commands::fo_guest_picture;
use dl_agent_pda_sync::commands::sqlreg::samples as reads;
use dl_agent_pda_sync::commands::sqlreg::{SqlMode, WireCall, WireLog};
use dl_agent_pda_sync::commands::{
    ConfigSource, FoArSource, FoHotelDateSource, FoInHouseSource, FoMealSource, PoNumberReadSource,
    PosBillSource, PosRevenueSource, SqlFoInHouseSource, SqlSiteCommandStore,
};
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_tds::Param;
use dl_tds::fake::{FakeServer, Script};

struct Fake {
    _srv: FakeServer,
    config: ConfigSource,
}

fn fake() -> Fake {
    let srv = FakeServer::start(Script {
        never_encrypt: true,
        ..Script::default()
    })
    .expect("fake server");
    let dsn = format!(
        "Server=127.0.0.1,{};Database=SMILE_POS;Encrypt=false;Connect Timeout=5;User ID=pda_sync;Password=p",
        srv.addr().port()
    );
    let cfg: dl_tds::Config = dsn.parse().expect("a connection string");
    Fake {
        _srv: srv,
        config: Arc::new(move || Ok(cfg.clone())),
    }
}

struct Outcome {
    wire: Vec<WireCall>,
    results: Vec<String>,
    /// Requests the scripted server received after login, over every connection: the real wire.
    requests: usize,
}

fn shown<T, E: std::fmt::Display>(r: Result<T, E>) -> String {
    match r {
        Ok(_) => "ok".to_owned(),
        Err(e) => format!("error: {e}"),
    }
}

/// The parts a scenario runs on, in one mode.
struct Parts {
    store: Arc<SqlSiteCommandStore>,
    inhouse: SqlFoInHouseSource,
}

fn run(mode: SqlMode, f: &dyn Fn(&Parts, &Ctx) -> Vec<String>) -> Outcome {
    let fake = fake();
    let wire: WireLog = Arc::new(Mutex::new(Vec::new()));
    let store = Arc::new(
        SqlSiteCommandStore::new(fake.config.clone())
            .with_sql_mode(mode)
            .with_wire_recorder(Arc::clone(&wire)),
    );
    assert_eq!(store.sql_mode(), mode);
    let inhouse = SqlFoInHouseSource::new(fake.config.clone())
        .with_sql_mode(mode)
        .with_wire_recorder(Arc::clone(&wire));
    let results = f(&Parts { store, inhouse }, &Ctx::background());
    let wire = wire.lock().unwrap().clone();
    let requests = fake._srv.attempts().iter().map(|a| a.requests).sum();
    Outcome {
        wire,
        results,
        requests,
    }
}

/// Runs the scenario in both modes and checks the wires and the outcomes are equal.
fn same(name: &str, f: impl Fn(&Parts, &Ctx) -> Vec<String>) -> Vec<WireCall> {
    let legacy = run(SqlMode::Legacy, &f);
    let registry = run(SqlMode::Registry, &f);
    assert!(!legacy.wire.is_empty(), "{name}: nothing was sent");
    assert!(
        legacy.wire.iter().all(|w| !w.text.starts_with("refused")),
        "{name}: a statement was refused"
    );
    assert_eq!(legacy.results, registry.results, "{name}: outcomes differ");
    let heads = |w: &[WireCall]| -> Vec<String> {
        w.iter()
            .map(|c| c.text.chars().take(80).collect())
            .collect()
    };
    assert_eq!(
        legacy.wire.len(),
        registry.wire.len(),
        "{name}: statement count differs\nlegacy: {:#?}\nregistry: {:#?}",
        heads(&legacy.wire),
        heads(&registry.wire)
    );
    for (i, (l, r)) in legacy.wire.iter().zip(&registry.wire).enumerate() {
        assert_eq!(l, r, "{name}: statement {i} differs");
    }
    // The server side (R5 review M1): legacy sends each statement as one request; registry wraps it
    // in its read transaction (BEGIN with SET LOCK_TIMEOUT, SET LOCK_TIMEOUT -1, the statement,
    // ROLLBACK), four requests. The recorder sits where each mode sends, so these counts prove
    // the recorded statements are the ones the server received.
    assert_eq!(
        legacy.requests,
        legacy.wire.len(),
        "{name}: legacy requests at the server"
    );
    assert_eq!(
        registry.requests,
        4 * registry.wire.len(),
        "{name}: registry requests at the server"
    );
    legacy.wire
}

#[test]
fn recorded_wire_legacy_equals_registry() {
    let mut all: Vec<WireCall> = Vec::new();

    all.extend(same("the POS reads", |p, ctx| {
        vec![
            shown(p.store.daily(5, "2026-12-01", "2026-12-07", ctx)),
            shown(p.store.bills(5, "2026-12-07", 500, ctx)),
            shown(PoNumberReadSource::read(&*p.store, None, 50, ctx)),
            shown(PoNumberReadSource::read(&*p.store, Some(42), 1, ctx)),
        ]
    }));
    all.extend(same(
        "the Front Office and A/R reads up to their first row",
        |p, ctx| {
            let picture = fo_guest_picture::source_of(&p.store, None);
            vec![
                shown(FoHotelDateSource::read(&*p.store, 5, ctx)),
                shown(p.store.search(5, "1001", 20, ctx)),
                shown(picture.picture(5, "101", 7, ctx)),
                shown(p.store.meal_packages(5, "101", "2026-12-07", ctx)),
                shown(p.store.meal_groups(5, "2026-12-07", None, ctx)),
                shown(p.store.meal_groups(5, "2026-12-07", Some("G1"), ctx)),
            ]
        },
    ));
    // The in-house search opens its own connection; the scripted server serves one connection at
    // a time, so it runs without the store's pooled one beside it.
    all.extend(same("the in-house searches", |p, ctx| {
        vec![
            shown(p.inhouse.search(5, "101", 20, ctx)),
            shown(p.inhouse.search(5, "nguyen", 20, ctx)),
        ]
    }));
    // One scenario per text: the registry keeps one session pool per SMILE family and the
    // scripted server serves one connection at a time, so families never share a fake.
    for (i, (text, params)) in reads::behind_a_row().into_iter().enumerate() {
        all.extend(same(&format!("the text behind a row #{i}"), |p, ctx| {
            vec![shown(p.store.read_statement(&text, &params, ctx))]
        }));
    }

    eprintln!("{} statements compared", all.len());
    assert!(all.len() >= 30, "only {} statements compared", all.len());
}

#[test]
fn the_registry_refuses_a_text_it_does_not_know_before_sql_server() {
    let text = "DELETE FROM dbo.Para WHERE RVC = @Rvc;";
    let params = [Param::new("Rvc", 5)];
    let legacy = run(SqlMode::Legacy, &|p, ctx| {
        vec![shown(p.store.read_statement(text, &params, ctx))]
    });
    let registry = run(SqlMode::Registry, &|p, ctx| {
        vec![shown(p.store.read_statement(text, &params, ctx))]
    });
    assert_eq!(legacy.results, ["ok"], "legacy sends anything");
    assert!(
        registry.results[0].contains("not a registered statement"),
        "{:?}",
        registry.results
    );
    assert_eq!(legacy.requests, 1, "legacy sent it");
    assert_eq!(registry.requests, 0, "nothing reached the server");
    assert!(
        registry.wire.is_empty(),
        "a refused text is never recorded as sent"
    );
}
