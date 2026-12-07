//! Sync parity reports of the PDA site (RT-2351, request-tracking `docs/SYNC_PARITY.md`):
//! every 5 minutes, per tenant, the count and canonical checksum (primary key + change time
//! only) of `orders`, `order_items`, `payments` and `menu_items` as read from `SMILE_POS`,
//! posted with side `onprem` to the hub's `/hooks/sync/pda-order/<key>`.
//!
//! On only when `DL_AGENT_SYNC_PARITY_KEY` holds the project's alert-hook key (see
//! [`dl_agent::sync_parity::HookConfig::from_env`]). SELECT-only reads at low deadlock
//! priority; a failure is a short error code in the report and a log line, never a crash.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dl_agent::sync_parity::{
    self as sp, HookConfig, Item, LocalTime, ParityQuery, Report, TableSpec,
};

use super::cli::Unhandled;
use super::host::{AgentServices, RuntimeParts, site_time_zone};
use super::services::{FnService, LoopService, PeriodicTicks};
use crate::config::sql::agent_connection_for;
use crate::contracts::time::{TimeZone, UNIX_EPOCH_TICKS, ticks_from_civil};
use crate::reporting::{Logger, Value};
use crate::util::ctx::Ctx;

/// The contract's module name.
pub const MODULE: &str = "pda-sync";
/// The RT project whose alert hook takes the reports (the PDA watchdog posts there too).
pub const PROJECT: &str = "pda-order";
/// First report this long after the service starts.
const FIRST_DELAY: Duration = Duration::from_secs(60);
/// Command timeout of the parity reads.
const SQL_TIMEOUT: Duration = Duration::from_secs(120);
/// Post attempts per report (retries back off 2 s, 4 s, 8 s).
const ATTEMPTS: u32 = 4;

/// The data types of `pda-sync` and the `SMILE_POS` tables they are read from: closed
/// checks, closed check lines, payments and the item master. A change time falls back to
/// the next column when NULL; a record with none counts at 0.
pub const SPECS: [TableSpec; 4] = [
    TableSpec {
        data_type: "orders",
        table: "Invoice",
        key_columns: &["CheckNo"],
        time_columns: &["LastChgTime", "CloseTime"],
    },
    TableSpec {
        data_type: "order_items",
        table: "Trn",
        key_columns: &["TrnSeq"],
        time_columns: &["TrnTime"],
    },
    TableSpec {
        data_type: "payments",
        table: "Payment",
        key_columns: &["PaymentNo"],
        time_columns: &["PayTime"],
    },
    TableSpec {
        data_type: "menu_items",
        table: "ItemDef",
        key_columns: &["ICode"],
        time_columns: &["LastChangeTime"],
    },
];

/// A site-local wall time in UTC epoch ms under `zone`; `None` for a time the zone skips.
pub fn utc_ms(zone: &TimeZone, t: &LocalTime) -> Option<i64> {
    let local = ticks_from_civil(t.year, t.month, t.day, t.hour, t.minute, t.second)?
        + i64::from(t.milli) * 10_000;
    let utc = zone.convert_time_to_utc(local)?;
    Some((utc - UNIX_EPOCH_TICKS).div_euclid(10_000))
}

/// The items of every data type read through `q` up to `as_of_ms`.
pub fn collect(q: &mut dyn ParityQuery, zone: &TimeZone, as_of_ms: i64) -> Vec<Item> {
    let to_utc = |t: &LocalTime| utc_ms(zone, t);
    SPECS
        .iter()
        .map(|spec| match sp::read_records(q, spec, &to_utc) {
            Ok(records) => Item::of(spec.data_type, &records, as_of_ms),
            Err(code) => Item::failed(spec.data_type, &code),
        })
        .collect()
}

/// A report of `tenant` with `items`.
pub fn report(tenant: &str, as_of_ms: i64, error_code: &str, items: Vec<Item>) -> Report {
    Report {
        tenant_id: tenant.to_owned(),
        module: MODULE.to_owned(),
        side: "onprem".to_owned(),
        as_of_ms,
        error_code: error_code.to_owned(),
        items,
    }
}

/// A report whose every data type failed with `code` (database not reached).
pub fn failed_report(tenant: &str, as_of_ms: i64, code: &str) -> Report {
    let items = SPECS
        .iter()
        .map(|s| Item::failed(s.data_type, code))
        .collect();
    report(tenant, as_of_ms, code, items)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// What one tick needs.
struct Tick {
    services_identity: crate::config::AgentIdentity,
    secrets: crate::security::SharedSecretStore,
    zone_id: Option<String>,
    hook: HookConfig,
    transport: dl_agent::hub::HttpTransport,
    log: Logger,
}

impl Tick {
    fn read(&self, as_of_ms: i64) -> Report {
        let tenant = self.services_identity.tenant_id.as_str();
        let Ok(zone) = site_time_zone(self.zone_id.as_deref()) else {
            return failed_report(tenant, as_of_ms, "TIME_ZONE");
        };
        let Ok(cfg) = agent_connection_for(&self.services_identity, &*self.secrets) else {
            return failed_report(tenant, as_of_ms, "SQL_CONFIG");
        };
        let mut c = match dl_tds::Client::connect(&cfg) {
            Ok(c) => c,
            Err(_) => return failed_report(tenant, as_of_ms, "SQL_CONNECT"),
        };
        let prepared = c
            .set_timeout(Some(SQL_TIMEOUT))
            .and_then(|()| c.execute("SET DEADLOCK_PRIORITY LOW; SET LOCK_TIMEOUT 10000;", &[]));
        if prepared.is_err() {
            c.close();
            return failed_report(tenant, as_of_ms, "SQL_SETUP");
        }
        let items = collect(&mut c, &zone, as_of_ms);
        c.close();
        report(tenant, as_of_ms, "", items)
    }

    fn run(&self, ctx: &Ctx) {
        let as_of = sp::cutoff_ms(now_ms());
        let report = self.read(as_of);
        let failed: Vec<String> = report
            .items
            .iter()
            .filter(|i| !i.error_code.is_empty())
            .map(|i| format!("{}={}", i.data_type, i.error_code))
            .collect();
        if !failed.is_empty() {
            self.log.warn(
                "Sync parity: data types not read: {Codes}",
                &[Value::from(failed.join(","))],
            );
        }
        match sp::post_report(&self.transport, &self.hook, &report, ATTEMPTS, &|d| {
            ctx.sleep(d)
        }) {
            Ok(()) => self.log.debug(
                "Sync parity report sent for {AsOf}",
                &[Value::from(sp::iso_utc(as_of))],
            ),
            Err(sp::PostError::Cancelled) => {}
            Err(e) => self.log.warn(
                "Sync parity report not taken: {Reason}",
                &[Value::from(e.to_string())],
            ),
        }
    }
}

/// The `SyncParity` loop when a hook key is configured, else none.
pub fn services(
    s: &AgentServices,
    _rt: &RuntimeParts,
) -> Result<Vec<Box<dyn LoopService>>, Unhandled> {
    let log = s
        .log
        .for_category("MM.PdaOrder.SyncAgent.Hosting.SyncParity");
    let Some(hook) = HookConfig::from_env(&|n| std::env::var(n).ok(), PROJECT) else {
        log.info(
            "Sync parity reports off: {Variable} not set",
            &[Value::from(sp::ENV_KEY)],
        );
        return Ok(Vec::new());
    };
    let tick = Tick {
        services_identity: s.identity.clone(),
        secrets: s.secrets.clone(),
        zone_id: s.options.site_time_zone.clone(),
        hook,
        transport: dl_agent::hub::HttpTransport::with_timeout(Duration::from_secs(30)),
        log,
    };
    let svc = FnService::new("SyncParity", move |ctx: &Ctx| {
        if !ctx.sleep(FIRST_DELAY) {
            return Ok(());
        }
        let mut ticks = PeriodicTicks::new(Duration::from_millis(sp::PERIOD_MS.unsigned_abs()));
        loop {
            tick.run(ctx);
            if !ticks.wait(ctx) {
                return Ok(());
            }
        }
    });
    Ok(vec![Box::new(svc)])
}

#[cfg(test)]
#[path = "sync_parity_tests.rs"]
mod tests;
