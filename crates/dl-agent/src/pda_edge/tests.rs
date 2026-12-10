//! Tests with fakes for every outside effect; nothing here touches Windows, DPAPI or Postgres.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use dl_hash::{Digest, Sha256};
use dl_json::json;

use super::install::{self, Inputs, Tools};
use super::manifest::{self, Manifest, Pin};
use super::preflight::{
    self, HostProbe, OsProbe, PortOwner, PortProbe, PortState, parse_netstat, parse_tasklist,
};
use super::secrets::{self, Sealer, Secret};
use super::services::{Services, SvcState};
use super::upgrade::{self, Database, Health};
use super::{EdgeError, Layout, SERVICE_API, SERVICE_PG, code, read_state, status};
use crate::store::testdir::TestDir;

const GIB: u64 = 1 << 30;

struct Port(PortState);
impl PortProbe for Port {
    fn state(&self, _: u16) -> Result<PortState, String> {
        Ok(self.0.clone())
    }
}
struct Host(u64, u64);
impl HostProbe for Host {
    fn free_ram(&self) -> Result<u64, String> {
        Ok(self.0)
    }
    fn free_disk(&self, _: &Path) -> Result<u64, String> {
        Ok(self.1)
    }
}
struct Os(Option<u32>);
impl OsProbe for Os {
    fn windows_build(&self) -> Result<Option<u32>, String> {
        Ok(self.0)
    }
}

/// Reversible fake: XOR with a byte, so a sealed blob differs from the plain text.
struct XorSealer;
impl Sealer for XorSealer {
    fn seal(&self, d: &[u8]) -> Result<Vec<u8>, EdgeError> {
        Ok(d.iter().map(|b| b ^ 0x5a).collect())
    }
    fn unseal(&self, d: &[u8]) -> Result<Vec<u8>, EdgeError> {
        self.seal(d)
    }
}

#[derive(Default)]
struct FakeSvc {
    states: RefCell<HashMap<String, SvcState>>,
    log: RefCell<Vec<String>>,
}
impl Services for FakeSvc {
    fn state(&self, n: &str) -> Result<SvcState, EdgeError> {
        Ok(self
            .states
            .borrow()
            .get(n)
            .copied()
            .unwrap_or(SvcState::Missing))
    }
    fn create(&self, n: &str, _: &str, _: &str) -> Result<(), EdgeError> {
        self.log.borrow_mut().push(format!("create {n}"));
        self.states.borrow_mut().insert(n.into(), SvcState::Stopped);
        Ok(())
    }
    fn start(&self, n: &str) -> Result<(), EdgeError> {
        self.log.borrow_mut().push(format!("start {n}"));
        self.states.borrow_mut().insert(n.into(), SvcState::Running);
        Ok(())
    }
    fn stop(&self, n: &str) -> Result<(), EdgeError> {
        self.log.borrow_mut().push(format!("stop {n}"));
        self.states.borrow_mut().insert(n.into(), SvcState::Stopped);
        Ok(())
    }
}

struct FakeTools;
impl Tools for FakeTools {
    fn extract(&self, _: &Path, dest: &Path) -> Result<(), EdgeError> {
        fs::create_dir_all(dest).map_err(|e| super::io_err(code::INSTALL_FAILED, "x", e))
    }
    fn initdb(&self, l: &Layout, _: &Secret) -> Result<(), EdgeError> {
        fs::create_dir_all(l.pgdata()).map_err(|e| super::io_err(code::INSTALL_FAILED, "x", e))?;
        fs::write(l.pgdata().join("postgresql.conf"), "# base\n")
            .map_err(|e| super::io_err(code::INSTALL_FAILED, "x", e))
    }
    fn provision(&self, _: &Layout, _: &Secret, _: &Secret) -> Result<(), EdgeError> {
        Ok(())
    }
}

#[derive(Default)]
struct FakeDb {
    log: RefCell<Vec<String>>,
    fail_dump: Cell<bool>,
}
impl Database for FakeDb {
    fn dump(&self, f: &Path) -> Result<(), EdgeError> {
        if self.fail_dump.get() {
            return Err(EdgeError::new(code::BACKUP_FAILED, "disk full"));
        }
        self.log.borrow_mut().push("dump".into());
        fs::write(f, b"dump").map_err(|e| super::io_err(code::BACKUP_FAILED, "x", e))
    }
    fn restore(&self, f: &Path) -> Result<(), EdgeError> {
        assert!(f.exists(), "restore of a dump that does not exist");
        self.log.borrow_mut().push("restore".into());
        Ok(())
    }
    fn migrate(&self, _: &Path) -> Result<(), EdgeError> {
        self.log.borrow_mut().push("migrate".into());
        Ok(())
    }
}

struct FakeHealth(Cell<bool>);
impl Health for FakeHealth {
    fn wait_ready(&self, _: u64) -> bool {
        self.0.get()
    }
}

fn sha_hex(b: &[u8]) -> String {
    dl_encoding::hex::encode(Sha256::digest(b))
}

/// A release folder with one file and a matching artifact.json.
fn release(dir: &Path, body: &str) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    fs::write(dir.join("MM.PdaOrder.Api.dll"), body).unwrap();
    let h = manifest::artifact_sha256(dir).unwrap();
    crate::store::write_json(&dir.join("artifact.json"), &json!({"artifactSha256": h})).unwrap();
    dir.to_path_buf()
}

struct World {
    _t: TestDir,
    layout: Layout,
    data: PathBuf,
    inputs: Inputs,
    svc: FakeSvc,
    db: FakeDb,
    work: PathBuf,
}

fn world(tag: &str) -> World {
    let t = TestDir::new(tag);
    let work = t.0.join("work");
    fs::create_dir_all(&work).unwrap();
    let rz = work.join("runtime.zip");
    let pz = work.join("pg.zip");
    fs::write(&rz, b"runtime-bytes").unwrap();
    fs::write(&pz, b"pg-bytes").unwrap();
    let pin = |n: &str, b: &[u8]| Pin {
        name: n.into(),
        version: "1".into(),
        url: "u".into(),
        sha256: sha_hex(b),
    };
    let data = t.0.join("data");
    fs::create_dir_all(&data).unwrap();
    let artifact = release(&work.join("rel1"), "v1");
    World {
        layout: Layout::new(&data),
        data,
        inputs: Inputs {
            runtime_zip: rz,
            postgres_zip: pz,
            artifact,
            manifest: Manifest {
                runtime: pin("rt", b"runtime-bytes"),
                postgres: pin("pg", b"pg-bytes"),
            },
        },
        svc: FakeSvc::default(),
        db: FakeDb::default(),
        work,
        _t: t,
    }
}

fn do_install(w: &World, port: &Port, host: &Host, os: &Os) -> Result<(), EdgeError> {
    install::install(
        &install::Env {
            layout: &w.layout,
            data: &w.data,
            svc: &w.svc,
            sealer: &XorSealer,
            tools: &FakeTools,
            db: &w.db,
            port,
            host,
            os,
        },
        &w.inputs,
    )
}

fn ok_port() -> Port {
    Port(PortState::Free)
}
fn ok_host() -> Host {
    Host(8 * GIB, 100 * GIB)
}
fn ok_os() -> Os {
    Os(Some(17763))
}

fn upgrade_env<'a>(w: &'a World, h: &'a FakeHealth) -> upgrade::Env<'a> {
    upgrade::Env {
        layout: &w.layout,
        svc: &w.svc,
        db: &w.db,
        health: h,
    }
}

#[test]
fn pda_edge_preflight_port_busy_names_owner() {
    let p = Port(PortState::Busy(Some(PortOwner {
        pid: 4,
        process: "nginx.exe".into(),
    })));
    let f = preflight::run(&p, &ok_host(), &ok_os(), Path::new("C:\\"));
    assert_eq!(f.len(), 1);
    assert_eq!(f[0].code, code::PORT_443_BUSY);
    assert!(f[0].message.contains("nginx.exe"));
}

#[test]
fn pda_edge_preflight_host_too_small() {
    let f = preflight::run(
        &ok_port(),
        &Host(2 * GIB, 100 * GIB),
        &ok_os(),
        Path::new("C:\\"),
    );
    assert_eq!(f[0].code, code::HOST_TOO_SMALL);
    let f = preflight::run(
        &ok_port(),
        &Host(8 * GIB, 10 * GIB),
        &ok_os(),
        Path::new("C:\\"),
    );
    assert_eq!(f[0].code, code::HOST_TOO_SMALL);
}

#[test]
fn pda_edge_preflight_os_unsupported_and_pass() {
    let f = preflight::run(&ok_port(), &ok_host(), &Os(Some(10586)), Path::new("C:\\"));
    assert_eq!(f[0].code, code::OS_UNSUPPORTED);
    assert!(preflight::run(&ok_port(), &ok_host(), &ok_os(), Path::new("C:\\")).is_empty());
}

#[test]
fn pda_edge_parsers() {
    let ns = "  TCP    0.0.0.0:443    0.0.0.0:0    LISTENING    1234\n  TCP    0.0.0.0:8443    0.0.0.0:0    LISTENING    99\n";
    assert_eq!(parse_netstat(ns, 443), Some(1234));
    assert_eq!(parse_netstat(ns, 80), None);
    assert_eq!(
        parse_tasklist("\"nginx.exe\",\"1234\",\"Services\"\n").as_deref(),
        Some("nginx.exe")
    );
    assert_eq!(parse_tasklist("INFO: no tasks"), None);
}

#[test]
fn pda_edge_pin_unset_and_mismatch() {
    let t = TestDir::new("pin");
    let f = t.0.join("a.zip");
    fs::write(&f, b"abc").unwrap();
    let mut pin = Pin {
        name: "n".into(),
        version: "1".into(),
        url: "u".into(),
        sha256: String::new(),
    };
    assert_eq!(
        manifest::verify_pin(&pin, &f).unwrap_err().code,
        code::PIN_UNSET
    );
    pin.sha256 = sha_hex(b"other");
    assert_eq!(
        manifest::verify_pin(&pin, &f).unwrap_err().code,
        code::HASH_MISMATCH
    );
    pin.sha256 = sha_hex(b"abc");
    manifest::verify_pin(&pin, &f).unwrap();
}

#[test]
fn pda_edge_embedded_manifest_is_unpinned() {
    let m = Manifest::embedded().unwrap();
    assert_eq!(m.runtime.sha256, "");
    assert_eq!(m.postgres.sha256, "");
}

#[test]
fn pda_edge_artifact_good_and_tampered() {
    let t = TestDir::new("art");
    let d = release(&t.0.join("r"), "v1");
    assert_eq!(manifest::verify_artifact(&d).unwrap().len(), 64);
    fs::write(d.join("MM.PdaOrder.Api.dll"), "tampered").unwrap();
    assert_eq!(
        manifest::verify_artifact(&d).unwrap_err().code,
        code::HASH_MISMATCH
    );
    fs::remove_file(d.join("artifact.json")).unwrap();
    assert_eq!(
        manifest::verify_artifact(&d).unwrap_err().code,
        code::ARTIFACT_INVALID
    );
}

#[test]
fn pda_edge_secrets_sealed_and_redacted() {
    let t = TestDir::new("sec");
    let l = Layout::new(&t.0);
    let s = secrets::generate().unwrap();
    secrets::save(&l, &XorSealer, &s).unwrap();
    let mig = secrets::load_mig(&l, &XorSealer).unwrap();
    assert_eq!(mig.expose(), s.mig.expose());
    assert_ne!(s.mig.expose(), s.app.expose());
    assert!(format!("{s:?}").contains("redacted"));
    assert!(!format!("{s:?}").contains(s.mig.expose()));
    // Nothing under the root holds the plain password.
    fn scan(p: &Path, needle: &[u8]) -> bool {
        fs::read_dir(p).unwrap().any(|e| {
            let p = e.unwrap().path();
            if p.is_dir() {
                scan(&p, needle)
            } else {
                fs::read(&p)
                    .unwrap()
                    .windows(needle.len())
                    .any(|w| w == needle)
            }
        })
    }
    assert!(!scan(&t.0, s.mig.expose().as_bytes()));
    assert!(!scan(&t.0, s.app.expose().as_bytes()));
}

#[test]
fn pda_edge_install_refuses_before_writing() {
    let w = world("inst-refuse");
    let e = do_install(&w, &Port(PortState::Busy(None)), &ok_host(), &ok_os()).unwrap_err();
    assert_eq!(e.code, code::PORT_443_BUSY);
    assert!(!w.layout.root.exists());
    assert!(w.svc.log.borrow().is_empty());
}

#[test]
fn pda_edge_install_refuses_unpinned_and_bad_hash() {
    let mut w = world("inst-pin");
    w.inputs.manifest.runtime.sha256 = String::new();
    assert_eq!(
        do_install(&w, &ok_port(), &ok_host(), &ok_os())
            .unwrap_err()
            .code,
        code::PIN_UNSET
    );
    w.inputs.manifest.runtime.sha256 = sha_hex(b"wrong");
    assert_eq!(
        do_install(&w, &ok_port(), &ok_host(), &ok_os())
            .unwrap_err()
            .code,
        code::HASH_MISMATCH
    );
    assert!(read_state(&w.layout).unwrap().is_none());
}

#[test]
fn pda_edge_install_happy_path_and_status() {
    let w = world("inst-ok");
    do_install(&w, &ok_port(), &ok_host(), &ok_os()).unwrap();
    assert_eq!(
        *w.svc.log.borrow(),
        [
            "create AzoloPdaEdgePg",
            "create AzoloPdaEdge",
            "start AzoloPdaEdgePg"
        ]
    );
    assert_eq!(*w.db.log.borrow(), ["migrate"]);
    let conf = fs::read_to_string(w.layout.pgdata().join("postgresql.conf")).unwrap();
    assert!(
        conf.contains("listen_addresses = 'localhost'")
            || conf.contains("listen_addresses='localhost'")
    );
    assert!(conf.contains("5440"));
    assert!(w.layout.app_current().join("MM.PdaOrder.Api.dll").exists());
    // Second install is refused.
    assert!(do_install(&w, &ok_port(), &ok_host(), &ok_os()).is_err());

    let s = status::status(&w.layout, &w.svc).unwrap();
    assert_eq!(s.get("installed").and_then(|v| v.as_bool()), Some(true));
    assert_eq!(
        s.get("services")
            .and_then(|v| v.get(SERVICE_PG))
            .and_then(|v| v.as_str()),
        Some("running")
    );
    assert_eq!(
        s.get("services")
            .and_then(|v| v.get(SERVICE_API))
            .and_then(|v| v.as_str()),
        Some("stopped")
    );
    let want = manifest::artifact_sha256(&w.inputs.artifact).unwrap();
    assert_eq!(
        s.get("artifactSha256").and_then(|v| v.as_str()),
        Some(want.as_str())
    );
    assert_eq!(
        s.get("pins")
            .and_then(|v| v.get("runtime"))
            .and_then(|v| v.get("version"))
            .and_then(|v| v.as_str()),
        Some("1")
    );
}

#[test]
fn pda_edge_status_before_install() {
    let t = TestDir::new("st0");
    let s = status::status(&Layout::new(&t.0), &FakeSvc::default()).unwrap();
    assert_eq!(s.get("installed").and_then(|v| v.as_bool()), Some(false));
    assert_eq!(
        s.get("services")
            .and_then(|v| v.get(SERVICE_API))
            .and_then(|v| v.as_str()),
        Some("missing")
    );
}

#[test]
fn pda_edge_upgrade_ok_keeps_previous() {
    let w = world("up-ok");
    do_install(&w, &ok_port(), &ok_host(), &ok_os()).unwrap();
    let old = read_state(&w.layout)
        .unwrap()
        .unwrap()
        .get("artifactSha256")
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let r2 = release(&w.work.join("rel2"), "v2");
    let h = FakeHealth(Cell::new(true));
    let got = upgrade::upgrade(&upgrade_env(&w, &h), &r2).unwrap();
    let st = read_state(&w.layout).unwrap().unwrap();
    assert_eq!(
        st.get("artifactSha256").and_then(|v| v.as_str()),
        Some(got.as_str())
    );
    assert_eq!(
        st.get("previousArtifactSha256").and_then(|v| v.as_str()),
        old.as_deref()
    );
    assert_eq!(
        fs::read_to_string(w.layout.app_current().join("MM.PdaOrder.Api.dll")).unwrap(),
        "v2"
    );
    assert_eq!(
        fs::read_to_string(w.layout.app_previous().join("MM.PdaOrder.Api.dll")).unwrap(),
        "v1"
    );
    // Dump comes before migrate.
    let log = w.db.log.borrow();
    let d = log.iter().position(|x| x == "dump").unwrap();
    let m = log.iter().rposition(|x| x == "migrate").unwrap();
    assert!(d < m);
}

#[test]
fn pda_edge_upgrade_unhealthy_rolls_back() {
    let w = world("up-bad");
    do_install(&w, &ok_port(), &ok_host(), &ok_os()).unwrap();
    let before = read_state(&w.layout).unwrap().unwrap();
    let r2 = release(&w.work.join("rel2"), "v2");
    let h = FakeHealth(Cell::new(false));
    let e = upgrade::upgrade(&upgrade_env(&w, &h), &r2).unwrap_err();
    // The rollback itself also waits for health: with a probe that never answers it fails loudly.
    assert_eq!(e.code, code::ROLLBACK_FAILED);
    // Binaries and state are the previous ones, the dump was restored.
    assert_eq!(
        fs::read_to_string(w.layout.app_current().join("MM.PdaOrder.Api.dll")).unwrap(),
        "v1"
    );
    assert!(w.db.log.borrow().iter().any(|x| x == "restore"));
    assert_eq!(read_state(&w.layout).unwrap().unwrap(), before);
}

#[test]
fn pda_edge_upgrade_unhealthy_then_previous_healthy() {
    struct Flip(Cell<u32>);
    impl Health for Flip {
        fn wait_ready(&self, _: u64) -> bool {
            let n = self.0.get();
            self.0.set(n + 1);
            n > 0
        }
    }
    let w = world("up-flip");
    do_install(&w, &ok_port(), &ok_host(), &ok_os()).unwrap();
    let r2 = release(&w.work.join("rel2"), "v2");
    let h = Flip(Cell::new(0));
    let e = upgrade::upgrade(
        &upgrade::Env {
            layout: &w.layout,
            svc: &w.svc,
            db: &w.db,
            health: &h,
        },
        &r2,
    )
    .unwrap_err();
    assert_eq!(e.code, code::UPGRADE_ROLLED_BACK);
    assert_eq!(
        fs::read_to_string(w.layout.app_current().join("MM.PdaOrder.Api.dll")).unwrap(),
        "v1"
    );
    assert!(w.db.log.borrow().iter().any(|x| x == "restore"));
    assert_eq!(w.svc.state(SERVICE_API).unwrap(), SvcState::Running);
}

#[test]
fn pda_edge_upgrade_backup_failure_changes_nothing() {
    let w = world("up-nobak");
    do_install(&w, &ok_port(), &ok_host(), &ok_os()).unwrap();
    w.db.fail_dump.set(true);
    let r2 = release(&w.work.join("rel2"), "v2");
    let h = FakeHealth(Cell::new(true));
    let e = upgrade::upgrade(&upgrade_env(&w, &h), &r2).unwrap_err();
    assert_eq!(e.code, code::BACKUP_FAILED);
    assert_eq!(
        fs::read_to_string(w.layout.app_current().join("MM.PdaOrder.Api.dll")).unwrap(),
        "v1"
    );
    assert!(!w.layout.app_previous().exists());
}

#[test]
fn pda_edge_upgrade_refuses_tampered_artifact() {
    let w = world("up-tamper");
    do_install(&w, &ok_port(), &ok_host(), &ok_os()).unwrap();
    let r2 = release(&w.work.join("rel2"), "v2");
    fs::write(r2.join("MM.PdaOrder.Api.dll"), "evil").unwrap();
    let h = FakeHealth(Cell::new(true));
    assert_eq!(
        upgrade::upgrade(&upgrade_env(&w, &h), &r2)
            .unwrap_err()
            .code,
        code::HASH_MISMATCH
    );
    assert!(!w.db.log.borrow().iter().any(|x| x == "dump"));
}

#[test]
fn pda_edge_manual_rollback() {
    let w = world("rb");
    do_install(&w, &ok_port(), &ok_host(), &ok_os()).unwrap();
    let h = FakeHealth(Cell::new(true));
    assert_eq!(
        upgrade::rollback(&upgrade_env(&w, &h)).unwrap_err().code,
        code::NO_PREVIOUS
    );
    let r2 = release(&w.work.join("rel2"), "v2");
    upgrade::upgrade(&upgrade_env(&w, &h), &r2).unwrap();
    upgrade::rollback(&upgrade_env(&w, &h)).unwrap();
    assert_eq!(
        fs::read_to_string(w.layout.app_current().join("MM.PdaOrder.Api.dll")).unwrap(),
        "v1"
    );
    assert!(!w.layout.app_previous().exists());
    let want = manifest::artifact_sha256(&w.inputs.artifact).unwrap();
    assert_eq!(
        read_state(&w.layout)
            .unwrap()
            .unwrap()
            .get("artifactSha256")
            .and_then(|v| v.as_str()),
        Some(want.as_str())
    );
}
