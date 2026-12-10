//! The command loops of the running agent (`AgentHost.AddAgentRuntime` registrations of
//! `SqlSiteCommandStore`, `ResnapshotCommandHandler`, `VerifyCommandHandler`, `BootstrapGrantsRepair`,
//! `OrderGrantsMonitor`, `TableSchemaGuard`, `SiteCommandExecutor`, `CommandChannel`, and
//! the hosted `CommandService` and `OrderGrantsService`).

use std::sync::Arc;

use super::change_tracking::ChangeTrackingMonitor;
use super::channel::{CommandChannel, CommandChannelParts};
use super::executor::SiteCommandExecutor;
use super::grants::{BootstrapGrantsRepair, GrantsRepair, OrderGrantsMonitor, OrderGrantsService};
use super::resnapshot::ResnapshotCommandHandler;
use super::schema_guard::{LogOnlyEvents, TableSchemaGuard};
use super::sql_store::{ConfigSource, SqlSiteCommandStore};
use super::verify::{VerifyCommandHandler, VerifyParts};
use super::verify_manifest::HttpCloudManifestSource;
use crate::bootstrap::SqlOrderGrantsProbe;
use crate::contracts::SyncCatalog;
use crate::contracts::mapping::{CatalogRowMapper, MapperOptions};
use crate::contracts::time::TimeZone;
use crate::hosting::cli::Unhandled;
use crate::hosting::host::AgentServices;
use crate::hosting::services::{LoopService, ServiceError};
use crate::outbox::CaptureStatus;
use crate::reporting::site_event_store::DEFAULT_CAPACITY;
use crate::reporting::{Logger, SiteEventStore, SiteEvents, SqliteSiteEventStore, Value};
use crate::util::ctx::Ctx;

/// `CommandService`: the command channel as a resilient loop (`Commands`).
pub struct CommandService {
    channel: Arc<CommandChannel>,
}

impl CommandService {
    /// The loop of `channel`.
    pub fn new(channel: Arc<CommandChannel>) -> CommandService {
        CommandService { channel }
    }
}

impl LoopService for CommandService {
    fn name(&self) -> &'static str {
        "Commands"
    }

    fn run_loop(&mut self, ctx: &Ctx) -> Result<(), ServiceError> {
        self.channel
            .run(ctx)
            .map_err(|e| Box::new(e) as ServiceError)
    }
}

/// What the commands need from the host beyond [`AgentServices`]: the site events (the
/// schema guard and the grants monitor report through them) and the capture nudge
/// (read-your-writes). `None` falls back to logging the events and not nudging.
#[derive(Default, Clone)]
pub struct CommandExtras {
    /// The host's site events.
    pub events: Option<Arc<dyn SiteEvents>>,
    /// The capture runner's nudge.
    pub nudge: Option<Arc<dyn crate::capture::CaptureNudge>>,
    /// The staff sync's wake-up; with it `master.upsert` entity `cashier` runs (ADR 0150),
    /// without it the entity is unsupported.
    pub staff_nudge: Option<Arc<crate::staff::StaffSyncNudge>>,
    /// Where the session client takes its commands from (RT-1318 S7); `None`: the
    /// channel serves the command socket and long-poll only.
    pub session_commands: Option<crate::session::CommandSlot>,
}

/// The executor, channel and grants check of the running agent.
pub fn build(
    s: &AgentServices,
    extras: &CommandExtras,
) -> Result<Vec<Box<dyn LoopService>>, Unhandled> {
    let log: &Logger = &s.log;
    let events: Arc<dyn SiteEvents> = extras
        .events
        .clone()
        .unwrap_or_else(|| Arc::new(LogOnlyEvents(log.for_category(super::executor::CATEGORY))));

    let identity = s.identity.clone();
    let secrets = s.secrets.clone();
    let config: ConfigSource = Arc::new(move || {
        crate::config::sql::agent_connection_for(&identity, &*secrets).map_err(Into::into)
    });
    // fo.inhouse_search (RT-1296) reads the RVC's Front Office database on its own
    // connection; it never writes and keeps no command-log row.
    // One registry executor for the module (RT-2017 R5 review L4): the store and the in-house
    // search share its pools, at most 4 sessions per SMILE family.
    let registry = super::sqlreg::RegistryCell::default();
    let fo_inhouse = Arc::new(super::fo_inhouse::FoInHouseSearchCommandHandler::new(
        Arc::new(
            super::fo_inhouse::SqlFoInHouseSource::new(config.clone())
                .with_sql_mode(s.options.sql_mode)
                .with_registry(registry.clone()),
        ),
        s.clock.clone(),
        log,
    ));
    // One idle store connection per command worker (RT-1318).
    let workers = usize::try_from(s.options.command_workers).unwrap_or(1);
    // The read-only verbs follow `modules.pda-sync.sql_mode` (RT-2017 R5); the writes do not.
    let store = Arc::new(
        SqlSiteCommandStore::new(config)
            .with_max_idle(workers)
            .with_sql_mode(s.options.sql_mode)
            .with_registry(registry),
    );
    // The read-only POS verbs (RT-1427) share the keyed store pool; they keep no log row.
    let revenue = super::pos_revenue::source_of(&store);
    let bills = super::pos_bills::source_of(&store);
    let stock_balance = super::pos_stock::stock_source_of(&store);

    let residue = super::order_residue::source_of(&store);
    let po_number_reads = super::po_number_read::source_of(&store);
    let money_card_reads = super::money_card::source_of(&store);
    // The read-only Front Office verbs (RT-1558, RT-1610, RT-1737, RT-1738) share the pool too.
    let fo_ar = super::fo_ar::source_of(&store);
    let fo_hotel_date = super::fo_hotel_date::source_of(&store);
    let fo_meal = super::meal_check::source_of(&store);
    let fo_picture =
        super::fo_guest_picture::source_of(&store, s.options.picture_database.as_deref());
    let catalog = SyncCatalog::load().map_err(|e| e.to_string())?;
    // txn.snapshot (ADR 0159) hashes the re-read rows with the catalog mapper capture uses.
    let zone = crate::hosting::host::site_time_zone(s.options.site_time_zone.as_deref())
        .unwrap_or_else(|_| TimeZone::local());
    let mapper = Arc::new(CatalogRowMapper::new(
        catalog.clone(),
        MapperOptions::new((*zone).clone()),
    ));
    let resnapshot = Arc::new(ResnapshotCommandHandler::new(
        s.outbox.clone(),
        s.clock.clone(),
        log,
        catalog,
    ));
    // sync.verify (ADR 0126) compares the shadow with the cloud manifest; it reads no store
    // table. Its own capture state connection (WAL) reads beside the capture session's and
    // is dropped after each run.
    let state_path = s.paths.capture_state_db();
    let verify = Arc::new(VerifyCommandHandler::new(
        VerifyParts {
            outbox: s.outbox.clone(),
            open_state: Arc::new(move || {
                Ok(
                    Arc::new(crate::capture::SqliteCaptureState::open(&state_path)?)
                        as Arc<dyn crate::capture::CaptureState>,
                )
            }),
            cloud: Arc::new(HttpCloudManifestSource::new(
                s.sync_http.clone(),
                s.sync_tokens.clone(),
            )),
            clock: s.clock.clone(),
            catalog: Arc::new(catalog.clone()),
            config: Some(s.runtime_config.clone()),
        },
        log,
    ));
    // The repair runs as each identity `pda-enroll` tries (Windows, then the SMILE
    // default login) and only ever applies pda_sync's objects and grants (RT-1309).
    let repair: Option<Arc<dyn GrantsRepair>> = Some(Arc::new(BootstrapGrantsRepair::new(
        s.secrets.clone(),
        s.identity.clone(),
        s.paths.data_dir().to_path_buf(),
        log,
    )));
    let grants = Arc::new(OrderGrantsMonitor::new(
        events.clone(),
        Arc::new(SqlOrderGrantsProbe),
        s.identity.clone(),
        s.secrets.clone(),
        s.clock.clone(),
        log,
        repair,
    ));
    // Change Tracking (RT-1318) is probed and enabled beside the grants only with the flag
    // capture.change_tracking on; off, it issues no statement.
    let change_tracking = Arc::new(ChangeTrackingMonitor::real(
        s.options.capture.change_tracking,
        crate::capture::plan::captured_tables(catalog),
        events.clone(),
        s.identity.clone(),
        s.secrets.clone(),
        log,
    ));
    let schema = Arc::new(TableSchemaGuard::new(events.clone(), log));
    let legacy_export = Arc::new(crate::legacy_export::LegacyExportCommandHandler::new(
        legacy_export_env(s, events.clone()),
        log,
    ));
    let mut executor = SiteCommandExecutor::new(store, s.clock.clone(), log)
        .with_resnapshot(resnapshot)
        .with_verify(verify)
        .with_legacy_export(legacy_export.clone())
        .with_residue(residue)
        .with_po_number_reads(po_number_reads)
        .with_money_card_reads(money_card_reads)
        .with_fo_inhouse(fo_inhouse)
        .with_fo_ar(fo_ar)
        .with_fo_hotel_date(fo_hotel_date)
        .with_fo_meal(fo_meal)
        .with_fo_picture(fo_picture)
        .with_revenue(revenue)
        .with_bills(bills)
        .with_stock_balance(stock_balance)
        .with_grants(grants.clone())
        .with_schema(schema)
        .with_events(events.clone())
        .with_mapper(mapper);
    if let Some(n) = &extras.nudge {
        executor = executor.with_nudge(n.clone());
    }
    if let Some(n) = &extras.staff_nudge {
        executor = executor.with_cashiers(Arc::new(crate::staff::hosting::cashier_support(
            s,
            n.clone(),
        )));
    }
    let channel = Arc::new(CommandChannel::new(
        CommandChannelParts {
            http: s.sync_http.clone(),
            tokens: s.sync_tokens.clone(),
            executor: Arc::new(executor),
            retry: s.retry.clone(),
            options: s.options.clone(),
            clock: s.clock.clone(),
            tenant_id: Some(s.identity.tenant_id.clone()),
        },
        log,
    ));
    if let Some(slot) = &extras.session_commands
        && slot.set(channel.clone()).is_err()
    {
        log.debug(
            "Session commands already have a command channel; this one serves the socket only",
            &[],
        );
    }
    Ok(vec![
        Box::new(CommandService::new(channel)),
        Box::new(crate::legacy_export::auto::AutoMigrateService::new(
            legacy_export,
            s.options.legacy_auto_migrate,
        )),
        Box::new(OrderGrantsService::new(grants).with_change_tracking(change_tracking)),
    ])
}

/// The environment of `legacy.export` (RT-0390): the site events go to the queue of the
/// agent under the sources `legacy-export` and `legacy-upload`; when that queue cannot be
/// opened they go through the host's reporter.
fn legacy_export_env(
    s: &AgentServices,
    fallback: Arc<dyn SiteEvents>,
) -> crate::legacy_export::LegacyExportEnv {
    let queue: Option<Arc<dyn SiteEventStore>> = match SqliteSiteEventStore::try_open(
        s.paths.events_db(),
        DEFAULT_CAPACITY,
    ) {
        Ok(q) => Some(Arc::new(q)),
        Err(error) => {
            s.log.warn(
                    "The site event queue {Path} could not be opened for legacy.export ({Error}); its events go through the agent's reporter",
                    &[
                        Value::from(s.paths.events_db().display().to_string()),
                        Value::from(error),
                    ],
                );
            None
        }
    };
    let zone = crate::hosting::host::site_time_zone(s.options.site_time_zone.as_deref())
        .unwrap_or_else(|_| TimeZone::local());
    crate::legacy_export::production_env(crate::legacy_export::ProductionParts {
        work_dir: s.paths.data_dir().join("legacy-export"),
        identity: s.identity.clone(),
        secrets: s.secrets.clone(),
        http: s.sync_http.clone(),
        tokens: s.sync_tokens.clone(),
        clock: s.clock.clone(),
        zone,
        events: crate::legacy_export::events::queue_events_factory(
            queue,
            fallback,
            s.log.clone(),
            s.clock.clone(),
        ),
        exporter: format!("PdaSyncAgent {}", crate::hosting::agent_version()),
    })
}

/// The [`RuntimeHooks::before_capture`](crate::hosting::host::RuntimeHooks) factory:
/// `CommandService` and `OrderGrantsService`. The hook passes no site events or capture
/// nudge yet, so events are logged and capture is not nudged (see [`build`]).
pub fn services(
    s: &AgentServices,
    _capture: &Arc<dyn CaptureStatus>,
) -> Result<Vec<Box<dyn LoopService>>, Unhandled> {
    build(s, &CommandExtras::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AgentIdentity, AgentOptions, AgentPaths, Configuration};
    use crate::contracts::legacy::bundle::LegacyBundleManifest;
    use crate::contracts::legacy::bundle_files::VerifiedLegacyBundle;
    use crate::hosting::HostContext;
    use crate::legacy_export::upload::{BundleUploader, BundleZip, UploadQuery};
    use crate::security::{FileSecretStore, names};
    use crate::util::ctx::Ctx;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::Mutex;

    /// A loopback instance that rejects everything and keeps the request lines.
    fn instance() -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]);
                let line = text.lines().next().unwrap_or_default().to_owned();
                log.lock().unwrap().push(line);
                let _ = stream.write_all(
                    b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        (base, seen)
    }

    #[test]
    fn the_legacy_export_upload_goes_to_the_sync_target_only() {
        for site in [true, false] {
            let (cloud, cloud_seen) = instance();
            let (store, store_seen) = instance();
            let dir = std::env::temp_dir()
                .join("pda-sync-agent-tests")
                .join(dl_uuid::Uuid::new_v4().simple().to_string());
            let paths = AgentPaths::new(dir.join("data"));
            paths.ensure_created().unwrap();
            let host = HostContext {
                configuration: Configuration::new(),
                options: AgentOptions {
                    data_dir: Some(paths.data_dir().to_string_lossy().into_owned()),
                    edge_authority: site.then(|| "site".to_owned()),
                    edge_site_url: Some(store),
                    ..Default::default()
                },
                paths,
            };
            let secrets = Arc::new(FileSecretStore::new(host.paths.secrets_dir()));
            let identity = AgentIdentity {
                agent_id: dl_uuid::Uuid::new_v4(),
                tenant_id: "tenant-1".into(),
                cloud_url: cloud,
                machine_id: "m".into(),
                sql_instance: None,
                sql_database: None,
            };
            let services = AgentServices::build(
                &host,
                identity,
                "agent-test".into(),
                Logger::none(),
                secrets,
            )
            .unwrap();
            services
                .secrets
                .save(names::AGENT_TOKEN, b"synthetic-token")
                .unwrap();
            let manifest = LegacyBundleManifest::from_json(
                r#"{"format":"x","formatVersion":1,"files":[],"leftOut":[]}"#,
            )
            .unwrap()
            .unwrap();
            let zip = BundleZip {
                bundle: VerifiedLegacyBundle {
                    dir: dir.clone(),
                    manifest,
                    manifest_sha256: "0".repeat(64),
                },
                path: dir.join("bundle.zip"),
                sha256: "0".repeat(64),
                length: 0,
                rows: 0,
            };
            let env = legacy_export_env(&services, Arc::new(LogOnlyEvents(Logger::none())));
            let sent = env.uploader.send(
                &zip,
                true,
                UploadQuery::new(false, false),
                &Ctx::background(),
            );
            assert!(sent.is_err(), "site={site}");
            let (target, other) = if site {
                (&store_seen, &cloud_seen)
            } else {
                (&cloud_seen, &store_seen)
            };
            assert!(!target.lock().unwrap().is_empty(), "site={site}");
            assert!(other.lock().unwrap().is_empty(), "site={site}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }
}
