//! RT-2108: `master.upsert` entity `rvc_item_price` (`dbo.RVCItem`, the outlet sell price POS WIN reads) on a real SQL
//! Server through the full executor: the edit applies on the hash capture sent and answers the hash capture will mirror, a
//! field left out keeps the store value, a POS edit after the read refuses the cloud edit (`master_changed`), a create, a
//! non-price field, a decimal price and a missing row are refused, and `pda_sync` may update the two price columns only
//! (no INSERT, no DELETE, no other column). Synthetic rows only. Gated on `PDA_SYNC_TEST_SQL`; each test creates its own
//! `CT_RT2108_*` database and drops it afterwards.

use std::sync::Arc;

use dl_agent_pda_sync::capture::plan;
use dl_agent_pda_sync::capture::{
    CaptureSource, SourceQuery, SqlServerCaptureSource, SqlServerSourceOptions,
};
use dl_agent_pda_sync::commands::{ConfigSource, SiteCommandExecutor, SqlSiteCommandStore};
use dl_agent_pda_sync::config::SystemClock;
use dl_agent_pda_sync::contracts::mapping::{CatalogRowMapper, MapperOptions, RawValue};
use dl_agent_pda_sync::contracts::time::TimeZone;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, MasterUpsertResult, SyncCommand, SyncCommandResult, site_command_types,
};
use dl_agent_pda_sync::contracts::{SyncCatalog, WireJson};
use dl_agent_pda_sync::reporting::Logger;
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_agent_pda_sync::util::stj;
use dl_uuid::Uuid;

const COMMAND_LOG: &str = include_str!("../assets/sql/030_command_log.sql");
const MASTER_GRANTS: &str = include_str!("../assets/sql/110_master_grants.sql");

/// The catalog columns of `RVCItem` (vendor types UNVERIFIED: prices as `ItemDef.Price`, the name TCVN3 bytes).
const SCHEMA: &str = "
CREATE TABLE dbo.RVCItem (RVC int NOT NULL, ItemCode varchar(30) NOT NULL, PrintName char(70) NULL, Active bit NULL,
    Price numeric(16,0) NULL, WPrice numeric(16,0) NULL, Status int NULL, OpenPrice bit NULL, OpenItem bit NULL,
    PRIMARY KEY (RVC, ItemCode));
INSERT dbo.RVCItem VALUES (1, 'A1', 'Coffee', 1, 30000, 28000, 1, 0, 0), (2, 'A1', 'Coffee', 1, 35000, 33000, 1, 0, 0);
";

fn admin_url() -> Option<String> {
    std::env::var("PDA_SYNC_TEST_SQL")
        .ok()
        .filter(|s| !s.trim().is_empty())
}

fn mapper() -> Arc<CatalogRowMapper> {
    Arc::new(CatalogRowMapper::new(
        SyncCatalog::load().unwrap().clone(),
        MapperOptions::new(TimeZone::fixed("ICT", 7 * 60)),
    ))
}

struct Store {
    admin: dl_tds::Config,
    database: String,
}

impl Store {
    fn create(url: &str) -> Store {
        let admin: dl_tds::Config = url.parse().expect("PDA_SYNC_TEST_SQL is a dl-tds URL");
        let tag = Uuid::new_v4().simple().to_string();
        let s = Store {
            admin: admin.with_database("master"),
            database: format!("CT_RT2108_{}", &tag[..10]),
        };
        s.exec_in("master", &format!("CREATE DATABASE [{}];", s.database));
        s.exec(COMMAND_LOG);
        s.exec(SCHEMA);
        s
    }

    fn exec_in(&self, database: &str, sql: &str) {
        let mut c = dl_tds::Client::connect(&self.admin.clone().with_database(database)).unwrap();
        c.batch(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
        c.close();
    }

    fn exec(&self, sql: &str) {
        self.exec_in(&self.database, sql);
    }

    fn config(&self) -> dl_tds::Config {
        self.admin.clone().with_database(&self.database)
    }

    fn text(&self, sql: &str) -> String {
        let mut c = dl_tds::Client::connect(&self.config()).unwrap();
        let r = c.query(sql, &[]).unwrap();
        let v: Option<String> = r.rows()[0].get(0).unwrap();
        c.close();
        v.unwrap_or_else(|| "NULL".into())
    }

    fn prices(&self, rvc: i32) -> String {
        self.text(&format!(
            "SELECT CONVERT(varchar(20), Price) + '|' + CONVERT(varchar(20), WPrice) + '|' + RTRIM(PrintName) FROM dbo.RVCItem WHERE RVC = {rvc} AND ItemCode = 'A1'"
        ))
    }

    fn run(&self, c: &SyncCommand) -> SyncCommandResult {
        let cfg = self.config();
        let source: ConfigSource = Arc::new(move || Ok(cfg.clone()));
        SiteCommandExecutor::new(
            Arc::new(SqlSiteCommandStore::new(source)),
            SystemClock::shared(),
            &Logger::none(),
        )
        .with_mapper(mapper())
        .execute(c, &Ctx::background())
        .unwrap()
    }

    /// The row hash capture sends to the cloud for outlet `rvc`, item A1.
    fn hash(&self, rvc: i32) -> String {
        let m = mapper();
        let t = m.catalog().find("RVCItem").unwrap();
        let source = SqlServerCaptureSource::new(SqlServerSourceOptions::new(self.config()));
        let mut q = SourceQuery::new("RVCItem");
        q.exclude_columns = Some(plan::exclude_of(m.catalog(), t));
        q.bytes_columns = t.transforms.as_ref().and_then(|x| x.tcvn3_decode.clone());
        q.where_ = Some(vec![
            ("RVC".to_owned(), RawValue::I32(rvc)),
            ("ItemCode".to_owned(), RawValue::String("A1".into())),
        ]);
        let rows = source.query(&q, &Ctx::background()).unwrap();
        assert_eq!(rows.len(), 1);
        m.canonicalize("RVCItem", &rows[0]).unwrap().hash
    }

    /// Runs `sql` as the bootstrap's `pda_sync` user (reader + script 110); the error text when refused.
    fn as_agent(&self, sql: &str) -> Result<(), String> {
        let mut c = dl_tds::Client::connect(&self.config()).unwrap();
        c.batch("EXECUTE AS USER = 'pda_sync';").unwrap();
        let r = c.batch(sql).map_err(|e| e.to_string());
        c.close();
        r.map(|_| ())
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        if let Ok(mut c) = dl_tds::Client::connect(&self.admin) {
            let _ = c.batch(&format!(
                "IF DB_ID(N'{db}') IS NOT NULL BEGIN ALTER DATABASE [{db}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [{db}]; END;",
                db = self.database
            ));
            c.close();
        }
    }
}

fn upsert(key: &str, fields: &str, expected: Option<&str>) -> SyncCommand {
    let expected = expected.map_or(String::new(), |h| format!(r#","expected_hash":"{h}""#));
    let payload = stj::parse(&format!(
        r#"{{"entity":"rvc_item_price","key":"{key}","fields":{fields}{expected},"actor":"admin-1"}}"#
    ))
    .unwrap();
    SyncCommand {
        command_id: Uuid::new_v4(),
        type_: site_command_types::MASTER_UPSERT.into(),
        aggregate_key: format!("master:rvc_item_price:{key}"),
        expected_hash: None,
        payload,
        created_by: "admin-1".into(),
        expires_at_utc: None,
        contract_version: 1,
        aggregate_seq: None,
        idempotency_key: None,
        tenant_id: None,
    }
}

fn refused(r: &SyncCommandResult, reason: &str) {
    assert_eq!(r.status, CommandStatus::Rejected, "{:?}", r.reason);
    assert_eq!(r.reason.as_deref(), Some(reason));
}

macro_rules! store {
    () => {{
        let Some(url) = admin_url() else {
            eprintln!("skipped: PDA_SYNC_TEST_SQL is not set");
            return;
        };
        Store::create(&url)
    }};
}

#[test]
fn an_edit_applies_on_the_capture_hash_keeps_the_left_out_price_and_touches_one_outlet() {
    let db = store!();
    let seen = db.hash(1);
    let r = db.run(&upsert("1:A1", r#"{"Price":"32000"}"#, Some(&seen)));
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    let res = MasterUpsertResult::from_element(r.result.as_ref().unwrap()).unwrap();
    assert_eq!(db.prices(1), "32000|28000|Coffee");
    assert_eq!(
        db.prices(2),
        "35000|33000|Coffee",
        "the other outlet keeps its price"
    );
    assert_eq!(res.row_hash, db.hash(1), "result hash = next capture hash");
    assert_ne!(res.row_hash, seen);
    // Both columns on the new hash.
    let r = db.run(&upsert(
        "1:A1",
        r#"{"Price":"33000","WPrice":"31000"}"#,
        Some(&res.row_hash),
    ));
    assert_eq!(r.status, CommandStatus::Applied, "{:?}", r.reason);
    assert_eq!(db.prices(1), "33000|31000|Coffee");
}

#[test]
fn a_pos_edit_after_the_read_refuses_the_cloud_edit_and_writes_nothing() {
    let db = store!();
    let seen = db.hash(1);
    db.exec("UPDATE dbo.RVCItem SET Price = 29000 WHERE RVC = 1 AND ItemCode = 'A1';");
    refused(
        &db.run(&upsert("1:A1", r#"{"Price":"32000"}"#, Some(&seen))),
        "master_changed",
    );
    assert_eq!(db.prices(1), "29000|28000|Coffee");
    // A POS edit of a non-price column moves the hash too.
    let seen = db.hash(1);
    db.exec("UPDATE dbo.RVCItem SET Active = 0 WHERE RVC = 1 AND ItemCode = 'A1';");
    refused(
        &db.run(&upsert("1:A1", r#"{"Price":"32000"}"#, Some(&seen))),
        "master_changed",
    );
    assert_eq!(db.prices(1), "29000|28000|Coffee");
}

#[test]
fn a_create_a_non_price_field_a_decimal_price_and_a_missing_row_are_refused() {
    let db = store!();
    let seen = db.hash(1);
    refused(
        &db.run(&upsert("1:B2", r#"{"Price":"1000"}"#, None)),
        "master_create_unsupported",
    );
    refused(
        &db.run(&upsert("1:A1", r#"{"PrintName":"Tea"}"#, Some(&seen))),
        "master_field_not_allowed",
    );
    let decimal = db.run(&upsert("1:A1", r#"{"Price":"32000.5"}"#, Some(&seen)));
    assert_eq!(
        decimal.status,
        CommandStatus::Rejected,
        "{:?}",
        decimal.reason
    );
    assert!(
        decimal
            .reason
            .as_deref()
            .is_some_and(|r| r.starts_with("invalid_payload")),
        "{:?}",
        decimal.reason
    );
    refused(
        &db.run(&upsert("1:NONE", r#"{"Price":"1000"}"#, Some("h"))),
        "master_row_not_found",
    );
    assert_eq!(db.prices(1), "30000|28000|Coffee");
    assert_eq!(
        db.text("SELECT CONVERT(varchar(10), COUNT(*)) FROM dbo.RVCItem"),
        "2"
    );
}

#[test]
fn pda_sync_may_update_the_two_prices_only() {
    let db = store!();
    db.exec(
        "CREATE USER [pda_sync] WITHOUT LOGIN; ALTER ROLE db_datareader ADD MEMBER [pda_sync];",
    );
    db.exec(MASTER_GRANTS);
    for col in ["Price", "WPrice"] {
        db.as_agent(&format!("UPDATE dbo.RVCItem SET {col} = {col}"))
            .unwrap_or_else(|e| panic!("{col}: {e}"));
    }
    for sql in [
        "UPDATE dbo.RVCItem SET PrintName = PrintName",
        "UPDATE dbo.RVCItem SET Active = Active",
        "INSERT dbo.RVCItem (RVC, ItemCode) VALUES (3, 'Z9')",
        "DELETE dbo.RVCItem",
    ] {
        let r = db.as_agent(sql);
        assert!(
            r.as_ref().is_err_and(|e| e.contains("permission")),
            "{sql}: must be denied, got {r:?}"
        );
    }
    // Running the grants again is a no-op.
    db.exec(MASTER_GRANTS);
}
