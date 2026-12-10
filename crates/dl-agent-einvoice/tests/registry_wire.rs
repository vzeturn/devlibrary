//! RT-2055 R2: the recorded-wire diff. Every scenario runs twice against a scripted TDS
//! server, once with `sql_mode: legacy` and once with `registry`; the statements each path
//! sends (text, parameter name, declared type, value, order) must be identical, and so must
//! what the module made of the answers (ok or error).
//!
//! The registry path wraps each statement in its transaction (`BEGIN`, the statement,
//! `COMMIT`/`ROLLBACK`), so its script answers three requests where the legacy one answers one.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use dl_agent_einvoice::agent_config::AgentConfig;
use dl_agent_einvoice::profile::PosItemName;
use dl_agent_einvoice::sql::{CollectKey, Sql, SqlMode, WireCall, WritebackApply};
use dl_tds::fake::{FakeServer, Script};
use dl_time::{DateTime, OffsetDateTime};

const T: Duration = Duration::from_secs(5);

fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn done(count: u64) -> Vec<u8> {
    let mut t = vec![0xFD, 0x10, 0, 0xC1, 0];
    t.extend_from_slice(&count.to_le_bytes());
    t
}

/// A `DONE` that says another result set follows (`DONE_MORE | DONE_COUNT`).
fn done_more() -> Vec<u8> {
    let mut t = vec![0xFD, 0x11, 0, 0xC1, 0];
    t.extend_from_slice(&0u64.to_le_bytes());
    t
}

/// Two result sets without rows: what `sp_FetchPOS` answers for a check with no lines.
fn two_empty_sets() -> Vec<u8> {
    let mut first = set(vec![col_fixed("a", 0x38)], Vec::new());
    first.truncate(first.len() - done(0).len());
    first.extend(done_more());
    first.extend(set(vec![col_fixed("a", 0x38)], Vec::new()));
    first
}

fn col_nvarchar(name: &str) -> Vec<u8> {
    let mut c = vec![
        0,
        0,
        0,
        0,
        1,
        0,
        0xE7,
        40,
        0,
        9,
        4,
        0xD0,
        0,
        52,
        name.len() as u8,
    ];
    c.extend_from_slice(&utf16(name));
    c
}

fn col_fixed(name: &str, ty: u8) -> Vec<u8> {
    let mut c = vec![0, 0, 0, 0, 0, 0, ty, name.len() as u8];
    c.extend_from_slice(&utf16(name));
    c
}

fn set(cols: Vec<Vec<u8>>, rows: Vec<Vec<u8>>) -> Vec<u8> {
    let mut t = vec![0x81, cols.len() as u8, 0];
    for c in cols {
        t.extend(c);
    }
    let n = rows.len() as u64;
    for r in rows {
        t.push(0xD1);
        t.extend(r);
    }
    t.extend(done(n));
    t
}

/// A one-row INT answer (the `@Mode` probe: the procedure takes it).
fn count_one() -> Vec<u8> {
    set(
        vec![col_fixed("n", 0x38)],
        vec![1u32.to_le_bytes().to_vec()],
    )
}

/// The write-back rights row: database, login, user, then seven flags.
fn rights_row(table_exists: bool) -> Vec<u8> {
    let mut row = Vec::new();
    for s in ["SMILE_FO", "svc", "svc"] {
        row.extend_from_slice(&((s.len() * 2) as u16).to_le_bytes());
        row.extend(utf16(s));
    }
    // ProcExists, TableExists, CanExec, CanUpdate, SameOwner, CanInstall, ReadWrite
    for b in [true, table_exists, true, true, true, true, true] {
        row.push(u8::from(b));
    }
    let mut cols = vec![
        col_nvarchar("Db"),
        col_nvarchar("LoginName"),
        col_nvarchar("UserName"),
    ];
    for n in [
        "ProcExists",
        "TableExists",
        "CanExec",
        "CanUpdate",
        "SameOwner",
        "CanInstall",
        "ReadWrite",
    ] {
        cols.push(col_fixed(n, 0x32));
    }
    set(cols, vec![row])
}

fn marks_row() -> Vec<u8> {
    let mut row = 7i64.to_le_bytes().to_vec();
    row.extend(3i64.to_le_bytes());
    set(
        vec![col_fixed("Marked", 0x7F), col_fixed("Invoiced", 0x7F)],
        vec![row],
    )
}

/// What each path answers: legacy one request per statement; registry begin, statement, end.
fn script(mode: SqlMode, answers: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    match mode {
        SqlMode::Legacy => answers,
        SqlMode::Registry => answers
            .into_iter()
            .flat_map(|a| [Vec::new(), a, Vec::new()])
            .collect(),
    }
}

struct Outcome {
    wire: Vec<WireCall>,
    results: Vec<bool>,
}

fn run(mode: SqlMode, answers: Vec<Vec<u8>>, f: impl FnOnce(&mut Sql) -> Vec<bool>) -> Outcome {
    let srv = FakeServer::start(Script {
        never_encrypt: true,
        responses: script(mode, answers),
        ..Script::default()
    })
    .expect("fake server");
    let dsn = format!(
        "Server=127.0.0.1,{};Encrypt=false;Connect Timeout=5;User ID=u;Password=p",
        srv.addr().port()
    );
    let mut sp = AgentConfig::default().sp_names();
    // A DBA-named select procedure keeps the module from upgrading it (an install, not a read).
    sp.select_fo = "dbo.Site_SelectFO".into();
    sp.select_pos = "Site_SelectPOS".into();
    let wire = Arc::new(Mutex::new(Vec::new()));
    let mut sql = Sql::new(&dsn, "", sp)
        .with_mode(mode)
        .expect("the mode opens")
        .with_wire_recorder(Arc::clone(&wire))
        .with_pending_clock(Box::new(|| {
            OffsetDateTime::parse_rfc3339("2026-12-04T12:00:00+07:00").unwrap()
        }));
    assert_eq!(sql.mode(), mode);
    let results = f(&mut sql);
    let wire = wire.lock().unwrap().clone();
    Outcome { wire, results }
}

/// Runs the scenario in both modes and checks the wires are equal.
fn same(
    name: &str,
    answers: impl Fn() -> Vec<Vec<u8>>,
    f: impl Fn(&mut Sql) -> Vec<bool>,
) -> Vec<WireCall> {
    let legacy = run(SqlMode::Legacy, answers(), &f);
    let registry = run(SqlMode::Registry, answers(), &f);
    assert!(!legacy.wire.is_empty(), "{name}: nothing was sent");
    assert_eq!(legacy.results, registry.results, "{name}: outcomes differ");
    assert_eq!(
        legacy.wire.len(),
        registry.wire.len(),
        "{name}: statement count differs"
    );
    for (i, (l, r)) in legacy.wire.iter().zip(&registry.wire).enumerate() {
        assert_eq!(l, r, "{name}: statement {i} differs");
    }
    legacy.wire
}

fn at(s: &str) -> OffsetDateTime {
    OffsetDateTime::parse_rfc3339(s).unwrap()
}

fn naive(s: &str) -> DateTime {
    s.parse().unwrap()
}

#[test]
fn recorded_wire_legacy_equals_registry() {
    let mut all: Vec<WireCall> = Vec::new();

    // The select procedure takes @Mode: split calls, both sources.
    all.extend(same(
        "select split",
        || vec![count_one()],
        |s| {
            let from = Some(at("2026-12-01T00:00:00+07:00"));
            vec![
                s.select_pending("FO", 50, from, T).is_ok(),
                s.select_pending("POS", 50, None, T).is_ok(),
            ]
        },
    ));
    // A night sweep page with a cursor, and the single old call on a procedure without @Mode.
    all.extend(same(
        "sweep",
        || vec![count_one()],
        |s| {
            vec![
                s.time_sweep_page("FO", 100, Some("0042".into()), T)
                    .1
                    .is_ok(),
                s.peek_pending("POS", 10, Some(at("2026-12-04T00:00:00+07:00")), T)
                    .is_ok(),
            ]
        },
    ));
    all.extend(same(
        "fetch",
        || vec![Vec::new(), two_empty_sets()],
        |s| {
            let mut ok = vec![s.fetch_fo_rows("77", T).is_ok()];
            s.set_pos_item_name(PosItemName::IName1);
            ok.push(s.fetch_pos_raw("123", T).is_ok());
            ok.push(s.fetch_pos_raw("A-9", T).is_ok());
            ok
        },
    ));
    all.extend(same("writes", Vec::new, |s| {
        let key = |src: &str| CollectKey {
            source: src.into(),
            id: "88".into(),
        };
        let wb = |t: &str, when: Option<OffsetDateTime>| WritebackApply {
            bill_id: "88".into(),
            bill_type: t.into(),
            invoice_number: "0000123".into(),
            ky_hieu: "C26TAA".into(),
            ma_cqt: "MCQT".into(),
            issued_at: when,
        };
        vec![
            s.mark_collected(&key("FO"), true, "", T).is_ok(),
            s.mark_collected(&key("POS"), false, "bad tax code", T)
                .is_ok(),
            s.apply_writeback(&wb("FO", Some(at("2026-12-04T09:30:00+07:00"))), T)
                .is_ok(),
            s.apply_writeback(&wb("POS", None), T).is_ok(),
        ]
    }));
    all.extend(same("catalog and probes", Vec::new, |s| {
        vec![
            s.list_trn_types(T).is_ok(),
            s.probe_fo_schema(T).is_ok(),
            s.missing_procs("FO", &["sp_FetchFO", "sp_MarkCollected"], T)
                .is_ok(),
            s.missing_procs("POS", &["sp_FetchPOS"], T).is_ok(),
            s.proc_dates("FO", &["sp_FetchFO"], T).is_ok(),
            s.proc_dates("POS", &["sp_FetchPOS"], T).is_ok(),
            s.verify_fo_charge_code_sync(&["110".into()], T).is_ok(),
        ]
    }));
    all.extend(same("dry run window", Vec::new, |s| {
        let (from, to) = (naive("2026-12-01T00:00:00"), naive("2026-12-02T00:00:00.5"));
        vec![
            s.window("FO", from, to, 200, T).is_ok(),
            s.window("POS", from, to, 200, T).is_ok(),
        ]
    }));
    // The write-back probe reads rights, then marks, then the mark of one bill.
    all.extend(same(
        "writeback probe",
        || vec![rights_row(true), marks_row()],
        |s| {
            vec![
                s.writeback_probe("FO", Some("88"), T).is_ok(),
                s.writeback_probe("POS", None, T).is_ok(),
            ]
        },
    ));

    // Every statement of the table ran at least once, with parameters where it has them.
    let texts: std::collections::BTreeSet<&str> = all.iter().map(|w| w.text.as_str()).collect();
    assert!(
        texts.len() >= 16,
        "{} distinct statements recorded",
        texts.len()
    );
    for needle in [
        "@Mode = @Mode",
        "sp_executesql",
        "dbo.BillInfor",
        "dbo.Invoice i",
        "HAS_PERMS_BY_NAME",
        "MMEI_Collected WHERE Source = @Source AND ID = @ID",
        "sys.sql_modules",
        "sys.objects",
        "sys.parameters",
        "@IssuedAt = @p6",
        "@Ok = @Ok",
        "EXEC sp_ListTrnTypes",
        "EXEC sp_ProbeFOSchema",
    ] {
        assert!(
            all.iter().any(|w| w.text.contains(needle)),
            "no statement has {needle}"
        );
    }
    let typed: Vec<&str> = all
        .iter()
        .flat_map(|w| w.params.iter().map(|p| p.1.as_str()))
        .collect();
    for ty in [
        "tinyint",
        "bigint",
        "datetimeoffset",
        "datetime2",
        "bit",
        "nvarchar",
    ] {
        assert!(
            typed.iter().any(|d| d.contains(ty)),
            "no parameter declared {ty}"
        );
    }
}
