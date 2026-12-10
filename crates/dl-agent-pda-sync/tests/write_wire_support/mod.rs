//! The scripted TDS server, the executor and the answers of `registry_write_wire` (RT-2017
//! R6c): the same encoding as `registry_txn_wire.rs`, shared by the order, site and stock
//! scenarios.
#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use dl_agent_pda_sync::commands::sqlreg::{SqlMode, WireCall, WireLog};
use dl_agent_pda_sync::commands::{
    CashierCommandSupport, ConfigSource, SiteCommandExecutor, SqlSiteCommandStore,
};
use dl_agent_pda_sync::config::SystemClock;
use dl_agent_pda_sync::contracts::SyncCatalog;
use dl_agent_pda_sync::contracts::mapping::{CatalogRowMapper, MapperOptions};
use dl_agent_pda_sync::contracts::time::TimeZone;
use dl_agent_pda_sync::contracts::wire::SyncCommand;
use dl_agent_pda_sync::reporting::Logger;
use dl_agent_pda_sync::staff::{StaffError, StaffPinKey};
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_agent_pda_sync::util::stj;
use dl_tds::fake::{FakeServer, Script};
use dl_uuid::Uuid;

pub fn fake(responses: Vec<Vec<u8>>) -> (FakeServer, ConfigSource) {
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

/// The tenant PIN key of the scenarios.
pub const PIN_KEY: [u8; 32] = [7; 32];

/// The staff sync of the host: always the one PIN key.
struct PinKey;

impl CashierCommandSupport for PinKey {
    fn pin_key(
        &self,
        _key_id: Option<&str>,
        _ctx: &Ctx,
    ) -> std::result::Result<Option<StaffPinKey>, StaffError> {
        Ok(Some(StaffPinKey {
            key: PIN_KEY.to_vec(),
            key_id: "k1".to_owned(),
        }))
    }

    fn clerks_changed(&self) {}
}

pub mod orders;
pub mod stock;

/// One scenario: a verb (`name` adds the path it takes), its payload, the server's answers after
/// the store's frame (BEGIN and the command log lock) and the statements it must reach.
pub struct Scenario {
    pub name: &'static str,
    pub type_: &'static str,
    pub payload: String,
    pub answers: Vec<Vec<u8>>,
    pub reached: &'static [&'static str],
}

/// A scenario in the store's command transaction.
pub fn framed(
    name: &'static str,
    type_: &'static str,
    payload: &str,
    answers: Vec<Vec<u8>>,
    reached: &'static [&'static str],
) -> Scenario {
    let mut all = vec![done(0), done(0)];
    all.extend(answers);
    Scenario {
        name,
        type_,
        payload: payload.to_owned(),
        answers: all,
        reached,
    }
}

/// Several result sets in one answer: every DONE but the last says more follow.
pub fn sets(parts: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        let mut p = p.clone();
        if i + 1 < parts.len() {
            let at = p.len() - 12;
            p[at] |= 0x01;
        }
        out.extend(p);
    }
    out
}

pub fn command(type_: &str, payload: &str, expected: Option<&str>) -> SyncCommand {
    SyncCommand {
        // The same id in both modes: a verb log row carries it on the wire.
        command_id: Uuid::from_u128(0x2017_6c00_0000_4000_8000_0000_0000_0001),
        type_: type_.into(),
        aggregate_key: String::new(),
        expected_hash: expected.map(str::to_owned),
        payload: stj::parse(payload).expect("a JSON payload"),
        created_by: "cloud".into(),
        expires_at_utc: None,
        contract_version: 1,
        aggregate_seq: None,
        idempotency_key: None,
        tenant_id: None,
    }
}

pub struct Outcome {
    pub wire: Vec<WireCall>,
    pub result: String,
    pub requests: usize,
}

/// Runs `command` in `mode` against a server that answers `responses` in order (then DONE).
pub fn run(mode: SqlMode, command: &SyncCommand, responses: Vec<Vec<u8>>) -> Outcome {
    let (srv, config) = fake(responses);
    let wire: WireLog = Arc::new(Mutex::new(Vec::new()));
    let store = Arc::new(
        SqlSiteCommandStore::new(config)
            .with_sql_mode(mode)
            .with_wire_recorder(Arc::clone(&wire)),
    );
    let executor = SiteCommandExecutor::new(store, SystemClock::shared(), &Logger::none())
        .with_mapper(mapper())
        .with_cashiers(Arc::new(PinKey));
    let result = match executor.execute(command, &Ctx::background()) {
        Ok(r) => format!("{:?} {:?} {:?}", r.status, r.reason, r.result),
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

/// Both modes' outcomes of one scenario.
pub fn both(command: &SyncCommand, responses: &[Vec<u8>]) -> (Outcome, Outcome) {
    (
        run(SqlMode::Legacy, command, responses.to_vec()),
        run(SqlMode::Registry, command, responses.to_vec()),
    )
}

/// One cell of a scripted row: a bigint or int (INTN), a text (NVARCHAR), a `datetime` (days
/// since 1900-01-01, midnight) or a NULL int.
#[derive(Clone, Copy)]
pub enum V {
    I(i64),
    I4(i32),
    S(&'static str),
    Dt(i32),
    NullI,
    B(bool),
}

pub fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// `DONE` with a row count: what an INSERT/UPDATE/DELETE answers.
pub fn done(count: u64) -> Vec<u8> {
    let mut t = vec![0xFD, 0x10, 0, 0xC1, 0];
    t.extend_from_slice(&count.to_le_bytes());
    t
}

pub fn col(name: &str, cell: V) -> Vec<u8> {
    let mut c = vec![0, 0, 0, 0, 1, 0];
    match cell {
        V::I(_) | V::NullI => c.extend_from_slice(&[0x26, 8]),
        V::I4(_) => c.extend_from_slice(&[0x26, 4]),
        V::S(_) => c.extend_from_slice(&[0xE7, 0x40, 0x1F, 9, 4, 0xD0, 0, 52]),
        V::Dt(_) => c.extend_from_slice(&[0x6F, 8]),
        V::B(_) => c.extend_from_slice(&[0x68, 1]),
    }
    c.push(name.encode_utf16().count() as u8);
    c.extend(utf16(name));
    c
}

pub fn cell(v: V) -> Vec<u8> {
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
        V::B(b) => vec![1, u8::from(b)],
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
pub fn rows(names: &[&str], data: &[&[V]]) -> Vec<u8> {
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
pub fn one(v: V) -> Vec<u8> {
    rows(&["v"], &[&[v]])
}

/// A live column as `COLUMNS_SQL` reads it: name, type, length, precision, scale and whether
/// the store generates it (identity); every other column is nullable without a default.
pub type Col = (&'static str, &'static str, i64, i64, i64, bool);

pub const BIGINT: (&str, i64, i64, i64) = ("bigint", 8, 19, 0);
pub const INT: (&str, i64, i64, i64) = ("int", 4, 10, 0);
pub const VARCHAR: (&str, i64, i64, i64) = ("varchar", 50, 0, 0);
pub const NVARCHAR: (&str, i64, i64, i64) = ("nvarchar", 200, 0, 0);
pub const DATETIME: (&str, i64, i64, i64) = ("datetime", 8, 23, 3);
pub const MONEY: (&str, i64, i64, i64) = ("decimal", 9, 19, 4);

pub fn c(name: &'static str, t: (&'static str, i64, i64, i64)) -> Col {
    (name, t.0, t.1, t.2, t.3, false)
}

pub fn identity(name: &'static str) -> Col {
    (name, "bigint", 8, 19, 0, true)
}

pub fn live(cols: &[Col]) -> Vec<u8> {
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
