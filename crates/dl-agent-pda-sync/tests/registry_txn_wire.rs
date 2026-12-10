//! RT-2017 R6b: the recorded-wire diff of the txn, FO post, A/R and the two read verbs, as for
//! the money verbs of R6a (`registry_money_wire.rs`): each verb runs through the command executor
//! in `sql_mode: legacy` and `registry` against a scripted TDS server. The server answers each
//! verb's reads with the rows that carry it through every write it makes (the review of R6b found
//! the first version stopped at the first read, so no write ever reached the registry): live
//! columns, applied versions, the Front Office interface, folios, A/R schema and applications. Both
//! modes must send the same requests (the server's count: transaction control and the command log
//! included) and the same statements, end the same way, and reach the verb's writes. The
//! mid-verb failure tests break a verb after it wrote and check nothing commits.

use std::sync::{Arc, Mutex};

use dl_agent_pda_sync::commands::order_residue::source_of;
use dl_agent_pda_sync::commands::sqlreg::{R6B_VERBS, SqlMode, WireCall, WireLog};
use dl_agent_pda_sync::commands::{
    ConfigSource, SiteCommandExecutor, SqlSiteCommandStore, stock_source_of,
};
use dl_agent_pda_sync::config::SystemClock;
use dl_agent_pda_sync::contracts::mapping::{CatalogRowMapper, MapperOptions};
use dl_agent_pda_sync::contracts::time::TimeZone;
use dl_agent_pda_sync::contracts::wire::{
    PosOrderResiduePayload, PosStockBalancePayload, SyncCommand, TxnArFolioTransferPayload,
    TxnArPostInvoicePayload, TxnArUnapplyPayload, TxnCashPayload, TxnCounterFloor,
    TxnCountersPayload, TxnFoPostBatchPayload, TxnFoPostLine, TxnRoomChargePayload,
    TxnRoomChargeVoidPayload, TxnShiftMoneyLine, TxnShiftPayload, txn_ar_correction_scope,
    txn_ar_post_scope, txn_fo_post_scope,
};
use dl_agent_pda_sync::contracts::{SyncCatalog, WireJson};
use dl_agent_pda_sync::reporting::Logger;
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_agent_pda_sync::util::stj;
use dl_decimal::Decimal;
use dl_json::Value as Json;
use dl_tds::fake::{FakeServer, Script};
use dl_uuid::Uuid;

const RVC: i32 = 4;
const CHECK: i64 = 9001;

fn d(s: &str) -> Decimal {
    s.parse().unwrap()
}

fn fake(responses: Vec<Vec<u8>>) -> (FakeServer, ConfigSource) {
    let srv = FakeServer::start(Script {
        never_encrypt: true,
        responses,
        ..Script::default()
    })
    .expect("fake server");
    let dsn = format!(
        "Server=127.0.0.1,{};Database=SMILE_POS;Encrypt=false;Connect Timeout=5;User ID=pda_sync;Password=p",
        srv.addr().port()
    );
    let cfg: dl_tds::Config = dsn.parse().expect("a connection string");
    (srv, Arc::new(move || Ok(cfg.clone())))
}

fn mapper() -> Arc<CatalogRowMapper> {
    Arc::new(CatalogRowMapper::new(
        SyncCatalog::load().unwrap().clone(),
        MapperOptions::new(TimeZone::fixed("UTC", 0)),
    ))
}

fn fo_line() -> TxnFoPostLine {
    let mut sts = vec![String::new(); 7];
    sts.push(RVC.to_string());
    TxnFoPostLine {
        trn_code: 12,
        trn_sub_code: 3,
        ref_number: CHECK.to_string(),
        amount: d("100000"),
        sub_amount: d("100000"),
        count: 1,
        meal_period: 1,
        comment: "POS 3".into(),
        origin_amount: d("100000"),
        origin_currency: "VND".into(),
        ex_rate: Decimal::ONE,
        sts_codes: sts,
        ..TxnFoPostLine::default()
    }
}

/// One command of every R6b verb, with a payload that passes the verb's own checks.
fn commands() -> Vec<(&'static str, Json)> {
    let shift = TxnShiftPayload {
        shift_key: 77,
        version: 1,
        rvc: RVC,
        cashier: "cashier-1".into(),
        start_time: "2026-11-24T08:00:00".into(),
        open_date: "2026-11-24T00:00:00".into(),
        shift_status: 1,
        cash_open: d("2000000"),
        cash_in: Decimal::ZERO,
        cash_out: Decimal::ZERO,
        cash_end: None,
        end_time: None,
        close_date: None,
        notes: None,
        money: Some(vec![TxnShiftMoneyLine {
            cr_code: 1,
            note_name: "500K".into(),
            qty: 4,
            amount: 2_000_000,
            trn_code: 1,
            trn_time: "2026-11-24T08:00:00".into(),
        }]),
        actor: "cashier-1".into(),
    };
    let close = TxnShiftPayload {
        shift_status: 2,
        cash_end: Some(d("2000000")),
        end_time: Some("2026-11-24T17:00:00".into()),
        close_date: Some("2026-11-24T00:00:00".into()),
        ..shift.clone()
    };
    let cash = TxnCashPayload {
        shift_key: 77,
        version: 2,
        movement_key: 1,
        rvc: RVC,
        cashier: "cashier-1".into(),
        amount: d("50000"),
        reason: "float".into(),
        business_date: "2026-11-24T00:00:00".into(),
        at: "2026-11-24T10:30:15".into(),
        shift_cash_in: d("50000"),
        shift_cash_out: Decimal::ZERO,
        actor: "cashier-1".into(),
    };
    let snapshot = format!(
        r#"{{"scope":"bill","scope_key":{CHECK},"version":1,"tables":[{{"table":"TmpInvoice","rows":[{{"CheckNo":{CHECK}}}]}},{{"table":"TmpTrn","rows":[{{"CheckNo":{CHECK}}}]}},{{"table":"TmpPayment","rows":[]}},{{"table":"Invoice","rows":[]}},{{"table":"Trn","rows":[]}},{{"table":"Payment","rows":[]}}],"actor":"cashier-1"}}"#
    );
    let mut fo = TxnFoPostBatchPayload {
        rvc: RVC,
        check_no: CHECK,
        batch_no: 1,
        post_key: txn_fo_post_scope::post_key(RVC, CHECK, 1),
        reverses: None,
        folio_num: 5001,
        balance_code: "A".into(),
        offset: Decimal::ZERO,
        lines: vec![fo_line()],
        actor: "cashier".into(),
    };
    fo.offset = -fo.total();
    vec![
        ("txn.snapshot", stj::parse(&snapshot).unwrap()),
        ("txn.shift_open", shift.to_element()),
        ("txn.shift_close", close.to_element()),
        ("txn.cash_in", cash.to_element()),
        ("txn.cash_out", cash.to_element()),
        (
            "txn.counters",
            TxnCountersPayload {
                rvc_no: RVC,
                counters: vec![TxnCounterFloor {
                    name: "LastTrn".into(),
                    floor: 120,
                }],
                actor: "handover".into(),
            }
            .to_element(),
        ),
        (
            "txn.room_charge",
            TxnRoomChargePayload {
                rvc: RVC,
                check_no: CHECK,
                version: 1,
                room_no: "101".into(),
                folio_num: 0,
                trn_code: 9,
                trn_sub: 1,
                amount: d("250000"),
                meal_period: 0,
                comment: None,
                cashier: "AN".into(),
                at: "2026-11-24T10:15:00".into(),
                actor: "cloud".into(),
                link_code: None,
            }
            .to_element(),
        ),
        (
            "txn.room_charge_void",
            TxnRoomChargeVoidPayload {
                rvc: RVC,
                check_no: CHECK,
                version: 2,
                reason: "bill voided".into(),
                actor: "cloud".into(),
            }
            .to_element(),
        ),
        ("txn.fo_post_batch", fo.to_element()),
        (
            "txn.ar_post_invoice",
            TxnArPostInvoicePayload {
                rvc: RVC,
                check_no: CHECK,
                posting_id: 3,
                post_key: txn_ar_post_scope::post_key(RVC, CHECK, 3),
                reverses: None,
                account_no: 7001,
                reference: "INV-001".into(),
                amount: d("115500"),
                actor: "cashier".into(),
            }
            .to_element(),
        ),
        (
            "txn.ar_unapply",
            TxnArUnapplyPayload {
                rvc: RVC,
                correction_id: 1,
                correction_key: txn_ar_correction_scope::correction_key(RVC, 1),
                account_no: 7001,
                invoice_num: 31,
                payment_num: 41,
                amount: d("15500"),
                reason: "applied to the wrong invoice".into(),
                actor: "c1".into(),
                approver: "M1".into(),
            }
            .to_element(),
        ),
        (
            "txn.ar_folio_transfer",
            TxnArFolioTransferPayload {
                rvc: RVC,
                correction_id: 2,
                correction_key: txn_ar_correction_scope::correction_key(RVC, 2),
                reverses: None,
                from_account: 7001,
                to_account: 7002,
                invoice_num: 31,
                amount: d("115500"),
                reason: "billed to the parent company".into(),
                actor: "c1".into(),
            }
            .to_element(),
        ),
        (
            "pos.stock_balance",
            PosStockBalancePayload {
                store_code: 3,
                item_codes: vec!["A1".into(), "B2".into()],
                reason: None,
            }
            .to_element(),
        ),
        (
            "pos.order_residue",
            PosOrderResiduePayload {
                min_age_minutes: 120,
                reason: None,
            }
            .to_element(),
        ),
    ]
}

fn command(type_: &str, payload: Json) -> SyncCommand {
    SyncCommand {
        // The same id in both modes: a verb log row carries it on the wire.
        command_id: Uuid::from_u128(0x2017_6b00_0000_4000_8000_0000_0000_0001),
        type_: type_.into(),
        aggregate_key: String::new(),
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

struct Outcome {
    wire: Vec<WireCall>,
    result: String,
    requests: usize,
}

fn run(mode: SqlMode, type_: &str, payload: &Json) -> Outcome {
    run_with(mode, type_, payload, answers(type_))
}

fn run_with(mode: SqlMode, type_: &str, payload: &Json, answers: Vec<Vec<u8>>) -> Outcome {
    // A framed verb's first two requests are the store's: BEGIN and the command log lock (no row).
    let mut responses = if framed(type_) {
        vec![done(0), done(0)]
    } else {
        Vec::new()
    };
    responses.extend(answers);
    let (srv, config) = fake(responses);
    let wire: WireLog = Arc::new(Mutex::new(Vec::new()));
    let store = Arc::new(
        SqlSiteCommandStore::new(config)
            .with_sql_mode(mode)
            .with_wire_recorder(Arc::clone(&wire)),
    );
    let executor = SiteCommandExecutor::new(store.clone(), SystemClock::shared(), &Logger::none())
        .with_mapper(mapper())
        .with_stock_balance(stock_source_of(&store))
        .with_residue(source_of(&store));
    let result = match executor.execute(&command(type_, payload.clone()), &Ctx::background()) {
        Ok(r) => format!("{:?} {:?}", r.status, r.reason),
        Err(e) => format!("error: {e}"),
    };
    let wire = wire.lock().unwrap().clone();
    let requests = srv.attempts().iter().map(|a| a.requests).sum();
    Outcome {
        wire,
        result,
        requests,
    }
}

// ---- scripted answers (RT-2017 R6b review): rows that carry each verb to its writes ----

/// One cell of a scripted row: a bigint or int (INTN), a text (NVARCHAR), a `datetime` (days
/// since 1900-01-01, midnight) or a NULL int.
#[derive(Clone, Copy)]
enum V {
    I(i64),
    I4(i32),
    S(&'static str),
    Dt(i32),
    NullI,
}

fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// `DONE` with a row count: what an INSERT/UPDATE/DELETE answers.
fn done(count: u64) -> Vec<u8> {
    let mut t = vec![0xFD, 0x10, 0, 0xC1, 0];
    t.extend_from_slice(&count.to_le_bytes());
    t
}

fn col(name: &str, cell: V) -> Vec<u8> {
    let mut c = vec![0, 0, 0, 0, 1, 0];
    match cell {
        V::I(_) | V::NullI => c.extend_from_slice(&[0x26, 8]),
        V::I4(_) => c.extend_from_slice(&[0x26, 4]),
        V::S(_) => c.extend_from_slice(&[0xE7, 0x40, 0x1F, 9, 4, 0xD0, 0, 52]),
        V::Dt(_) => c.extend_from_slice(&[0x6F, 8]),
    }
    c.push(name.encode_utf16().count() as u8);
    c.extend(utf16(name));
    c
}

fn cell(v: V) -> Vec<u8> {
    match v {
        V::I(n) => {
            let mut b = vec![8];
            b.extend_from_slice(&n.to_le_bytes());
            b
        }
        V::I4(n) => {
            let mut b = vec![4];
            b.extend_from_slice(&n.to_le_bytes());
            b
        }
        V::NullI => vec![0],
        V::S(s) => {
            let mut b = ((s.encode_utf16().count() * 2) as u16)
                .to_le_bytes()
                .to_vec();
            b.extend(utf16(s));
            b
        }
        V::Dt(days) => {
            let mut b = vec![8];
            b.extend_from_slice(&days.to_le_bytes());
            b.extend_from_slice(&0u32.to_le_bytes());
            b
        }
    }
}

/// One result set; the column types follow the first row (a set with no row is all INT).
fn rows(names: &[&str], data: &[&[V]]) -> Vec<u8> {
    let mut t = vec![0x81];
    t.extend_from_slice(&(names.len() as u16).to_le_bytes());
    for (i, n) in names.iter().enumerate() {
        let typ = data.first().map_or(V::I(0), |r| r[i]);
        t.extend(col(n, typ));
    }
    for r in data {
        t.push(0xD1);
        for v in *r {
            t.extend(cell(*v));
        }
    }
    t.extend(done(data.len() as u64));
    t
}

/// A one-row, one-column answer.
fn one(v: V) -> Vec<u8> {
    rows(&["v"], &[&[v]])
}

/// A live column as `COLUMNS_SQL` reads it: name, type, length, precision, scale and whether
/// the store generates it (identity); every other column is nullable without a default.
type Col = (&'static str, &'static str, i64, i64, i64, bool);

const BIGINT: (&str, i64, i64, i64) = ("bigint", 8, 19, 0);
const INT: (&str, i64, i64, i64) = ("int", 4, 10, 0);
const VARCHAR: (&str, i64, i64, i64) = ("varchar", 50, 0, 0);
const NVARCHAR: (&str, i64, i64, i64) = ("nvarchar", 200, 0, 0);
const DATETIME: (&str, i64, i64, i64) = ("datetime", 8, 23, 3);
const MONEY: (&str, i64, i64, i64) = ("decimal", 9, 19, 4);

fn c(name: &'static str, t: (&'static str, i64, i64, i64)) -> Col {
    (name, t.0, t.1, t.2, t.3, false)
}

fn identity(name: &'static str) -> Col {
    (name, "bigint", 8, 19, 0, true)
}

fn live(cols: &[Col]) -> Vec<u8> {
    let data: Vec<Vec<V>> = cols
        .iter()
        .map(|(n, t, len, p, s, generated)| {
            vec![
                V::S(n),
                V::S(t),
                V::I(*len),
                V::I(*p),
                V::I(*s),
                V::I(i64::from(!generated)),
                V::I(0),
                V::I(i64::from(*generated)),
            ]
        })
        .collect();
    let refs: Vec<&[V]> = data.iter().map(Vec::as_slice).collect();
    rows(
        &[
            "name",
            "type",
            "max_length",
            "precision",
            "scale",
            "is_nullable",
            "has_default",
            "generated",
        ],
        &refs,
    )
}

fn shift_columns() -> Vec<u8> {
    live(&[
        identity("ShiftNo"),
        c("RVCNo", INT),
        c("Cashier", VARCHAR),
        c("StartTime", DATETIME),
        c("OpenDate", DATETIME),
        c("ShiftStatus", INT),
        c("CashOpen", MONEY),
        c("CashIn", MONEY),
        c("CashOut", MONEY),
        c("CashEnd", MONEY),
        c("EndTime", DATETIME),
        c("CloseDate", DATETIME),
        c("ShiftNotes", NVARCHAR),
    ])
}

fn money_columns() -> Vec<u8> {
    live(&[
        c("CrCode", INT),
        c("RVCNo", INT),
        c("POSDate", DATETIME),
        c("ShiftNo", BIGINT),
        c("Cashier", VARCHAR),
        c("NoteName", VARCHAR),
        c("QTy", INT),
        c("Amount", MONEY),
        c("TrnCode", INT),
        c("TrnTime", DATETIME),
    ])
}

fn cash_log_columns() -> Vec<u8> {
    live(&[
        identity("TrnSeq"),
        c("ShiftNo", BIGINT),
        c("TrnDate", DATETIME),
        c("TrnDesc", NVARCHAR),
        c("TrnAmount", MONEY),
        c("PostdBy", VARCHAR),
        c("PostTime", DATETIME),
    ])
}

/// `Pda_TxnApplied`: the applied version and the store key.
fn applied(version: i64, store_key: i64) -> Vec<u8> {
    rows(
        &["Version", "StoreKey"],
        &[&[V::I(version), V::I(store_key)]],
    )
}

/// The folio's active rows of the bill (`ACTIVE_SQL`).
fn active() -> Vec<u8> {
    rows(
        &["TransactionId", "Amount"],
        &[&[V::I(70_001), V::I(250_000)]],
    )
}

const SHIFT_NO: i64 = 5_001;
const FOLIO: i64 = 5_001;
/// 2026-11-24 as days since 1900-01-01.
const HOTEL_DAY: i32 = 46_348;

/// What the server answers each verb after the store's frame, in request order: the rows that
/// carry the verb through its writes (a write answers its row count).
fn answers(type_: &str) -> Vec<Vec<u8>> {
    let interface_db = || one(V::S("SMILE_FO"));
    let access = || one(V::I4(1));
    let ar_head = || {
        vec![
            done(0),        // the verb's log row: none
            one(V::S("0")), // ARNotPostToDB
            one(V::S("SMILE_BO")),
            access(),
        ]
    };
    match type_ {
        "txn.snapshot" => {
            let bill = || live(&[c("CheckNo", BIGINT)]);
            (0..6).map(|_| bill()).collect()
        }
        "txn.shift_open" => vec![
            shift_columns(),
            money_columns(),
            done(0),             // never applied
            one(V::I(SHIFT_NO)), // the header's identity
        ],
        "txn.shift_close" => vec![
            shift_columns(),
            money_columns(),
            applied(0, SHIFT_NO),
            done(1), // the header update
        ],
        "txn.cash_in" | "txn.cash_out" => vec![
            shift_columns(),
            money_columns(),
            cash_log_columns(),
            applied(1, SHIFT_NO),
            done(1),      // the totals update
            one(V::I(9)), // the cash log identity
        ],
        // The counter reads find nothing in use; the floor is raised as asked.
        "txn.counters" => Vec::new(),
        "txn.room_charge" => vec![
            done(0), // never applied
            interface_db(),
            access(),
            one(V::I4(10_601)), // TrnLinkByRVC: 106/01
            rows(&["FolioNum", "RoomCode"], &[&[V::I(FOLIO), V::S("101")]]),
            active(),
            done(1), // the reversal of the earlier rows
            done(1), // the post
            active(),
        ],
        "txn.room_charge_void" => vec![
            applied(1, FOLIO),
            interface_db(),
            access(),
            active(),
            done(1), // the reversal
        ],
        "txn.fo_post_batch" => vec![
            done(0), // the batch log row: none
            rows(
                &["InterfaceType", "InterfaceDB"],
                &[&[V::I4(1), V::S("SMILE_FO")]],
            ),
            access(),
            one(V::I4(2)), // base currency decimals
            rows(&["FolioStatus", "NoPost"], &[&[V::I4(2), V::I4(0)]]),
            rows(&["CreditLimit", "Balance"], &[&[V::I(0), V::I(0)]]),
            one(V::Dt(HOTEL_DAY)),
            done(1), // the post
        ],
        "txn.ar_post_invoice" => {
            let mut v = ar_head();
            v.extend([
                one(V::I(1)), // the account is an A/R client
                rows(
                    &[
                        "HeadIdentity",
                        "HeadRequired",
                        "DetailColumns",
                        "DetailRequired",
                    ],
                    &[&[V::I(1), V::I(0), V::I(9), V::I(0)]],
                ),
                one(V::I(31)), // the new InvoicePaymentNum
            ]);
            v
        }
        "txn.ar_unapply" => {
            let mut v = ar_head();
            v.extend([
                one(V::I(1)),
                ar_schema(),
                rows(&["Rows", "Amount"], &[&[V::I(1), V::I(15_500)]]),
                one(V::I(1)), // rows deleted
            ]);
            v
        }
        "txn.ar_folio_transfer" => {
            let mut v = ar_head();
            v.extend([
                one(V::I(1)),
                one(V::I(1)),
                ar_schema(),
                rows(
                    &["Rows", "OnAccount", "Amount", "Applied"],
                    &[&[V::I(1), V::I(1), V::I(115_500), V::I(0)]],
                ),
                one(V::I(1)), // rows moved
            ]);
            v
        }
        "pos.stock_balance" => vec![
            rows(
                &[
                    "StoreCode",
                    "BoDatabase",
                    "StoreRvc",
                    "WithRvc",
                    "DeptCode",
                    "JType",
                ],
                &[&[
                    V::I4(3),
                    V::S("SMILE_BO"),
                    V::I4(5),
                    V::I4(5),
                    V::S("D1"),
                    V::S("J1"),
                ]],
            ),
            access(),
            one(V::I4(1)), // the ledger is there
            one(V::I4(1)), // the store exists
            rows(
                &["ICode", "Qty"],
                &[&[V::S("A1"), V::I(5)], &[V::S("B2"), V::I(3)]],
            ),
        ],
        "pos.order_residue" => vec![
            rows(
                &["ResultJson"],
                &[&[V::S(r#"{"status":"Applied","result":{"checkNo":9001}}"#)]],
            ),
            rows(
                &["RVC", "CheckNo", "OpenTime"],
                &[&[V::I4(RVC), V::I(CHECK), V::NullI]],
            ),
            rows(
                &["CheckNo", "TrnNo", "Sent"],
                &[&[V::I(CHECK), V::I(2), V::I(0)]],
            ),
            rows(
                &["RVC", "CheckNo", "OpenTime"],
                &[&[V::I4(RVC), V::I(9_002), V::NullI]],
            ),
            one(V::I4(1)), // PDASendOrder exists
            rows(&["CheckNo"], &[&[V::I(9_003)]]),
        ],
        other => panic!("no answers for {other}"),
    }
}

fn ar_schema() -> Vec<u8> {
    rows(
        &["ApplyColumns", "DetailColumns", "HeadKey", "HeadAccount"],
        &[&[V::I(4), V::I(4), V::I(1), V::I(0)]],
    )
}

/// Whether the verb runs in the store's command transaction (BEGIN and the command log first).
fn framed(type_: &str) -> bool {
    !matches!(type_, "pos.stock_balance" | "pos.order_residue")
}

/// What each verb must reach on the wire: its writes (the two reads: their last read), so a
/// scenario that stops early fails here instead of comparing two short wires.
fn reached(type_: &str) -> &'static [&'static str] {
    match type_ {
        "txn.snapshot" => &[
            "SAVE TRANSACTION pda_txn_snapshot;",
            "DELETE FROM dbo.[TmpInvoice] WHERE",
            "INSERT INTO dbo.[TmpInvoice] (",
            "INSERT INTO dbo.[TmpTrn] (",
            "DELETE FROM dbo.[Payment] WHERE",
            "UPDATE dbo.Pda_TxnApplied SET Version",
        ],
        "txn.shift_open" => &[
            "INSERT INTO dbo.[CashierShift] (",
            "DELETE FROM dbo.[ShiftMoney] WHERE",
            "INSERT INTO dbo.[ShiftMoney] (",
            "StoreKey = @StoreKey",
        ],
        "txn.shift_close" => &[
            "UPDATE dbo.[CashierShift] SET [ShiftStatus]",
            "INSERT INTO dbo.[ShiftMoney] (",
            "StoreKey = @StoreKey",
        ],
        "txn.cash_in" | "txn.cash_out" => &[
            "UPDATE dbo.[CashierShift] SET [CashIn]",
            "INSERT INTO dbo.[DailyCashLog] (",
            "StoreKey = @StoreKey",
        ],
        "txn.counters" => &[
            "IF NOT EXISTS (SELECT 1 FROM dbo.Para WITH (UPDLOCK, HOLDLOCK)",
            "UPDATE dbo.Para SET ParaStr",
        ],
        "txn.room_charge" => &[
            "UPDATE [SMILE_FO].dbo.FolioTransaction SET FolioBalanceCode = 'V'",
            "EXEC [SMILE_FO].dbo.PostInterfaceTransactionToFolio",
            "StoreKey = @StoreKey",
        ],
        "txn.room_charge_void" => &[
            "UPDATE [SMILE_FO].dbo.FolioTransaction SET FolioBalanceCode = 'V'",
            "StoreKey = @StoreKey",
        ],
        "txn.fo_post_batch" => &[
            "EXEC [SMILE_FO].dbo.PostInterfaceTransactionToFolio",
            "INSERT INTO dbo.Pda_FoPostLog (",
        ],
        "txn.ar_post_invoice" => &[
            "INSERT INTO [SMILE_BO].dbo.ARInvoicePayment DEFAULT VALUES;",
            "EXEC [SMILE_BO].dbo.ARReCalculateBalance",
            "INSERT INTO dbo.Pda_ArPostLog (",
        ],
        "txn.ar_unapply" => &[
            "DELETE FROM [SMILE_BO].dbo.ARApply WHERE",
            "EXEC [SMILE_BO].dbo.ARReCalculateBalance",
            "INSERT INTO dbo.Pda_ArCorrectionLog (",
        ],
        "txn.ar_folio_transfer" => &[
            "UPDATE [SMILE_BO].dbo.ARTransactionDetail SET ClientFolioNum = @To",
            "EXEC [SMILE_BO].dbo.ARReCalculateBalance",
            "INSERT INTO dbo.Pda_ArCorrectionLog (",
        ],
        // Reads only: the balances of the BO store.
        "pos.stock_balance" => &["FROM [SMILE_BO].dbo.INVTrn t"],
        // Reads only (the cleanup is the CLI's `order-residue --apply`, not this verb).
        "pos.order_residue" => &["FROM dbo.PDASendOrder s"],
        other => panic!("nothing to reach for {other}"),
    }
}

#[test]
fn recorded_wire_legacy_equals_registry_for_every_r6b_verb() {
    let all = commands();
    let mut types: Vec<&str> = all.iter().map(|(t, _)| *t).collect();
    types.sort_unstable();
    let mut covered = R6B_VERBS.to_vec();
    covered.sort_unstable();
    assert_eq!(types, covered, "one scenario per R6b verb");
    let (mut statements, mut writes) = (0, 0);
    for (type_, payload) in &all {
        let legacy = run(SqlMode::Legacy, type_, payload);
        let registry = run(SqlMode::Registry, type_, payload);
        assert!(
            legacy.result.starts_with("Applied None"),
            "{type_}: the scripted store must carry the verb to its end: {}",
            legacy.result
        );
        assert_eq!(legacy.result, registry.result, "{type_}: outcomes differ");
        assert_eq!(legacy.wire, registry.wire, "{type_}: the statements differ");
        let texts: Vec<&str> = registry.wire.iter().map(|w| w.text.as_str()).collect();
        for want in reached(type_) {
            assert!(
                texts.iter().any(|t| t.contains(want)),
                "{type_}: never sent {want}"
            );
        }
        writes += reached(type_).len();
        // The server side records the transaction control the wire does not: a verb in the
        // command transaction sends BEGIN and the command log lock before its statements, and
        // the command log row and COMMIT after them; the two reads send their statements only.
        // The registry adds no request.
        let frame = if framed(type_) { 4 } else { 0 };
        assert_eq!(
            legacy.requests,
            registry.wire.len() + frame,
            "{type_}: requests at the server (legacy)"
        );
        assert_eq!(
            legacy.requests, registry.requests,
            "{type_}: requests at the server"
        );
        statements += legacy.wire.len();
    }
    eprintln!(
        "{statements} statements compared over {} verbs, {writes} writes reached",
        all.len()
    );
}

/// The verb's answers with the one at `at` (0-based, after the frame) replaced.
fn broken(type_: &str, at: usize, with: Vec<u8>) -> Vec<Vec<u8>> {
    let mut v = answers(type_);
    v[at] = with;
    v
}

#[test]
fn a_txn_verb_that_fails_mid_transaction_commits_nothing_in_registry_mode() {
    // txn.fo_post_batch with no row anywhere: BEGIN, the command log lock, the batch log lock and
    // the interface read (admitted) answer nothing, the verb fails before any write. The server
    // then sees only the rollback: no command log row and no COMMIT request.
    let (_, payload) = commands()
        .into_iter()
        .find(|(t, _)| *t == "txn.fo_post_batch")
        .unwrap();
    for mode in [SqlMode::Legacy, SqlMode::Registry] {
        let out = run_with(mode, "txn.fo_post_batch", &payload, Vec::new());
        assert!(out.result.starts_with("error:"), "{}", out.result);
        assert!(!out.result.contains("registry:"), "{}", out.result);
        assert_eq!(out.wire.len(), 2, "the log lock and the interface read");
        assert_eq!(
            out.requests,
            out.wire.len() + 3,
            "BEGIN, the command log read, the verb's statements, ROLLBACK"
        );
    }
}

#[test]
fn a_money_verb_that_fails_after_its_writes_rolls_them_back_in_both_modes() {
    // The failure comes after writes reached the server: the room charge reversed and posted on
    // the folio, then its re-read is unreadable; the A/R post wrote the invoice, then the write
    // answered no InvoicePaymentNum. Both modes send the same statements and end with ROLLBACK
    // (BEGIN, the command log lock, the statements, ROLLBACK): no applied version, no verb log
    // row, no command log row, no COMMIT.
    let null_active = rows(&["TransactionId", "Amount"], &[&[V::NullI, V::I(250_000)]]);
    let cases = [
        (
            "txn.room_charge",
            8,
            null_active,
            "EXEC [SMILE_FO].dbo.PostInterfaceTransactionToFolio",
            "Pda_TxnApplied SET",
        ),
        (
            "txn.ar_post_invoice",
            6,
            done(1),
            "INSERT INTO [SMILE_BO].dbo.ARInvoicePayment",
            "Pda_ArPostLog (",
        ),
    ];
    let all = commands();
    for (type_, at, answer, written, never) in cases {
        let payload = &all.iter().find(|(t, _)| *t == type_).unwrap().1;
        let legacy = run_with(
            SqlMode::Legacy,
            type_,
            payload,
            broken(type_, at, answer.clone()),
        );
        let registry = run_with(SqlMode::Registry, type_, payload, broken(type_, at, answer));
        assert!(
            registry.result.starts_with("error:"),
            "{type_}: {}",
            registry.result
        );
        assert!(
            !registry.result.contains("registry:"),
            "{type_}: {}",
            registry.result
        );
        assert_eq!(legacy.result, registry.result, "{type_}");
        assert_eq!(legacy.wire, registry.wire, "{type_}");
        let texts: Vec<&str> = registry.wire.iter().map(|w| w.text.as_str()).collect();
        assert!(
            texts.iter().any(|t| t.contains(written)),
            "{type_}: {texts:?}"
        );
        assert!(
            texts.iter().all(|t| !t.contains(never)),
            "{type_}: {texts:?}"
        );
        for out in [&legacy, &registry] {
            assert_eq!(
                out.requests,
                out.wire.len() + 3,
                "{type_}: ends with ROLLBACK"
            );
        }
    }
}
