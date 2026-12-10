//! RT-2352 S8: with `edge_authority = site` the tenant-data routes (batch ingest, commands,
//! staff PIN key, site events, print relay) go to the store instance; by default, and for any
//! other value, they stay on the cloud.

mod support;

use dl_agent_pda_sync::commands::cashier::CashierCommandSupport;
use dl_agent_pda_sync::config::time::{ManualClock, Timestamp};
use dl_agent_pda_sync::config::{
    AgentIdentity, AgentOptions, AgentPaths, AgentStatus, Configuration,
};
use dl_agent_pda_sync::contracts::wire::{SyncBatch, SyncMode, wire_version};
use dl_agent_pda_sync::hosting::HostContext;
use dl_agent_pda_sync::hosting::cli::Unhandled;
use dl_agent_pda_sync::hosting::host::{
    AgentServices, CapturePlugin, NoCapture, RuntimeHooks, RuntimeParts, build_host,
    command_services,
};
use dl_agent_pda_sync::hosting::services::{FnService, LoopService, ServiceError};
use dl_agent_pda_sync::printrelay::service::services as print_relay;
use dl_agent_pda_sync::reporting::{Logger, SiteEventLogBridge};
use dl_agent_pda_sync::security::{FileSecretStore, names};
use dl_agent_pda_sync::staff::hosting::cashier_support;
use dl_agent_pda_sync::staff::nudge::StaffSyncNudge;
use dl_agent_pda_sync::util::ctx::Ctx;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use support::FakeSyncServer;

const CLOUD: &str = "http://127.0.0.1:9/";
const STORE: &str = "https://store.example.test/";

struct Dir(PathBuf);

impl Dir {
    fn new() -> Dir {
        let d = std::env::temp_dir()
            .join("pda-sync-agent-tests")
            .join(dl_uuid::Uuid::new_v4().simple().to_string());
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn build(
    dir: &Dir,
    cloud: &str,
    authority: Option<&str>,
    store: Option<&str>,
) -> Result<AgentServices, Unhandled> {
    let paths = AgentPaths::new(dir.0.join("data"));
    paths.ensure_created().unwrap();
    let host = HostContext {
        configuration: Configuration::new(),
        options: AgentOptions {
            data_dir: Some(paths.data_dir().to_string_lossy().into_owned()),
            edge_authority: authority.map(str::to_owned),
            edge_site_url: store.map(str::to_owned),
            ..Default::default()
        },
        paths,
    };
    let secrets = Arc::new(FileSecretStore::new(host.paths.secrets_dir()));
    let identity = AgentIdentity {
        agent_id: dl_uuid::Uuid::new_v4(),
        tenant_id: "tenant-1".into(),
        cloud_url: cloud.into(),
        machine_id: "m".into(),
        sql_instance: None,
        sql_database: None,
    };
    AgentServices::build(
        &host,
        identity,
        "agent-test".into(),
        Logger::none(),
        secrets,
    )
}

#[test]
fn default_and_unknown_authority_keep_the_cloud_target() {
    for authority in [
        None,
        Some(""),
        Some("cloud"),
        Some("switching"),
        Some("sites"),
    ] {
        let d = Dir::new();
        let s = build(&d, CLOUD, authority, Some(STORE)).unwrap();
        assert!(Arc::ptr_eq(&s.sync_http, &s.http), "{authority:?}");
        assert!(Arc::ptr_eq(&s.sync_tokens, &s.tokens), "{authority:?}");
        assert_eq!(s.sync_http.base_url().host(), "127.0.0.1");
    }
}

#[test]
fn site_authority_targets_the_store_and_leaves_the_cloud_client_alone() {
    for authority in ["site", " SITE "] {
        let d = Dir::new();
        let s = build(&d, CLOUD, Some(authority), Some(STORE)).unwrap();
        assert_eq!(s.sync_http.base_url().host(), "store.example.test");
        assert_eq!(s.http.base_url().host(), "127.0.0.1");
        assert!(!Arc::ptr_eq(&s.sync_tokens, &s.tokens));
    }
}

#[test]
fn site_authority_without_a_usable_store_url_refuses_to_start() {
    for store in [
        None,
        Some("  "),
        Some("not a url"),
        Some("http://store.example.test/"),
    ] {
        let d = Dir::new();
        assert!(build(&d, CLOUD, Some("site"), store).is_err(), "{store:?}");
    }
}

fn idle_capture(_: &AgentServices) -> Result<CapturePlugin, Unhandled> {
    Ok(CapturePlugin {
        service: Box::new(FnService::new("Capture", |ctx: &Ctx| {
            while !ctx.is_done() {
                ctx.sleep(Duration::from_millis(5));
            }
            Ok::<(), ServiceError>(())
        })),
        status: Arc::new(NoCapture),
        nudge: None,
        upload_wake: None,
    })
}

fn saw(server: &FakeSyncServer, prefix: &str) -> bool {
    let state = server.state.lock().unwrap();
    state.requests.iter().any(|r| r.target.starts_with(prefix))
}

/// Runs the uploader and the command channel with one queued batch until the expected
/// target has received both (or 20 s pass), then checks the other one got neither.
fn run_against(site: bool) {
    let clock = || Arc::new(ManualClock::new(Timestamp::now_utc()));
    let cloud = FakeSyncServer::start(clock());
    let store = FakeSyncServer::start(clock());
    let d = Dir::new();
    let services = build(&d, &cloud.base, site.then_some("site"), Some(&store.base)).unwrap();
    let (target, other) = if site {
        (&store, &cloud)
    } else {
        (&cloud, &store)
    };
    target.state.lock().unwrap().agent_key = Some(services.key.public_key());
    services
        .secrets
        .save(names::AGENT_TOKEN, target.agent_token.as_bytes())
        .unwrap();
    services
        .outbox
        .enqueue(
            "ItemDef",
            |seq| SyncBatch {
                agent_id: "agent".into(),
                stream: "ItemDef".into(),
                seq,
                mapper_ver: wire_version::MAPPER,
                table: "ItemDef".into(),
                mode: SyncMode::Snapshot,
                rows: vec![],
                tombstones: vec![],
                watermark: None,
                hops: Default::default(),
            },
            true,
        )
        .unwrap();

    let hooks = RuntimeHooks {
        capture: Some(idle_capture),
        before_capture: vec![command_services],
        after_capture: vec![],
    };
    let agent = build_host(&services, &hooks, None).unwrap();
    let stop = dl_winsvc::StopSignal::new();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let deadline = Instant::now() + Duration::from_secs(20);
            while Instant::now() < deadline
                && !(saw(target, "/sync/v1/batches") && saw(target, "/sync/v1/commands/"))
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            stop.stop();
        });
        agent
            .with_shutdown_timeout(Duration::from_secs(20))
            .run(&stop)
            .unwrap();
    });

    assert!(saw(target, "/sync/v1/batches"), "no batch at the target");
    assert!(
        saw(target, "/sync/v1/commands/"),
        "no command call at the target"
    );
    assert!(
        !saw(other, "/sync/v1/batches"),
        "batch at the wrong instance"
    );
    assert!(
        !saw(other, "/sync/v1/commands/"),
        "commands at the wrong instance"
    );
}

/// Two fake instances and the agent's services, enrolled at the one that should be used.
struct Pair {
    cloud: FakeSyncServer,
    store: FakeSyncServer,
    services: AgentServices,
    _dir: Dir,
}

impl Pair {
    fn new(site: bool) -> Pair {
        let clock = || Arc::new(ManualClock::new(Timestamp::now_utc()));
        let cloud = FakeSyncServer::start(clock());
        let store = FakeSyncServer::start(clock());
        let dir = Dir::new();
        let services = build(&dir, &cloud.base, site.then_some("site"), Some(&store.base)).unwrap();
        let target = if site { &store } else { &cloud };
        target.state.lock().unwrap().agent_key = Some(services.key.public_key());
        services
            .secrets
            .save(names::AGENT_TOKEN, target.agent_token.as_bytes())
            .unwrap();
        Pair {
            cloud,
            store,
            services,
            _dir: dir,
        }
    }

    /// The instance that should get the traffic, then the one that should not.
    fn sides(&self, site: bool) -> (&FakeSyncServer, &FakeSyncServer) {
        if site {
            (&self.store, &self.cloud)
        } else {
            (&self.cloud, &self.store)
        }
    }
}

#[test]
fn staff_pin_key_is_asked_from_the_sync_target_only() {
    for site in [true, false] {
        let pair = Pair::new(site);
        let (target, other) = pair.sides(site);
        // The fake has no PIN key: only where the request lands matters here.
        let _ = cashier_support(&pair.services, Arc::new(StaffSyncNudge::new()))
            .pin_key(None, &Ctx::background());
        assert!(saw(target, "/sync/v1/staff/pin-key"), "site={site}");
        assert!(!saw(other, "/sync/v1/"), "site={site}");
    }
}

fn one_error_event(
    _: &AgentServices,
    rt: &RuntimeParts,
) -> Result<Vec<Box<dyn LoopService>>, Unhandled> {
    rt.site_events
        .report("error", "TEST_EVENT", "synthetic", None);
    Ok(vec![])
}

#[test]
fn site_events_and_the_print_relay_use_the_sync_target_only() {
    for site in [true, false] {
        let pair = Pair::new(site);
        let (target, other) = pair.sides(site);
        let hooks = RuntimeHooks {
            capture: Some(idle_capture),
            before_capture: vec![],
            after_capture: vec![one_error_event, print_relay],
        };
        let bridge = Arc::new(SiteEventLogBridge::new(pair.services.clock.clone()));
        let agent = build_host(&pair.services, &hooks, Some(&bridge)).unwrap();
        let done = || saw(target, "/sync/v1/events") && saw(target, "/hubs/order");
        let stop = dl_winsvc::StopSignal::new();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let deadline = Instant::now() + Duration::from_secs(40);
                while Instant::now() < deadline && !done() {
                    std::thread::sleep(Duration::from_millis(20));
                }
                stop.stop();
            });
            agent
                .with_shutdown_timeout(Duration::from_secs(20))
                .run(&stop)
                .unwrap();
        });
        assert!(saw(target, "/sync/v1/events"), "events, site={site}");
        assert!(saw(target, "/hubs/order"), "print relay, site={site}");
        assert!(!saw(other, "/sync/v1/events"), "events, site={site}");
        assert!(!saw(other, "/sync/v1/print/"), "print queues, site={site}");
        assert!(!saw(other, "/hubs/order"), "print relay, site={site}");
    }
}

#[test]
fn only_a_cloud_rejection_asks_for_a_new_enrollment() {
    for site in [true, false] {
        let pair = Pair::new(site);
        let (target, _) = pair.sides(site);
        target.state.lock().unwrap().revoke_agent = true;
        let result = pair
            .services
            .sync_tokens
            .get_access_token(&Ctx::background());
        assert!(result.is_err(), "site={site}");
        let state = AgentStatus::try_read(&pair.services.paths)
            .unwrap()
            .map(|s| s.state);
        assert_eq!(
            state.as_deref() == Some("reenroll_required"),
            !site,
            "site={site} state={state:?}"
        );
    }
}

#[test]
fn with_site_authority_ingest_and_commands_reach_the_store_only() {
    run_against(true);
}

#[test]
fn by_default_ingest_and_commands_reach_the_cloud_only() {
    run_against(false);
}
