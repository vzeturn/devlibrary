use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use crate::exec::restrict::{NOT_ALLOWED_MESSAGE, Restricted};
use crate::journal::exec::Journaled;
use crate::journal::{Journal, Limits};
use crate::log::Logger;
use crate::telemetry::Telemetry;
use crate::wire;

const ID: &str = "6f1c2b7e-8d4a-4c3b-9e2f-1a2b3c4d5e6f";

/// Counts the runs and remembers the names it was given.
#[derive(Default)]
struct Probe {
    runs: AtomicUsize,
    seen: Mutex<Vec<String>>,
}

impl Executor for Probe {
    fn execute(&self, _: &Ctx, op: &Op) -> OpResult {
        self.runs.fetch_add(1, Ordering::SeqCst);
        self.seen.lock().unwrap().push(op.op.clone());
        OpResult {
            id: op.id.clone(),
            status: wire::STATUS_APPLIED.into(),
            sets: Vec::new(),
            rowcounts: Vec::new(),
            outputs: BTreeMap::new(),
            error: None,
            replayed: None,
        }
    }

    fn contract_max(&self) -> i64 {
        1
    }
}

fn op(name: &str, key: Option<&str>, replay: bool) -> Op {
    Op {
        id: ID.into(),
        op: name.into(),
        contract_ver: 1,
        target_db: "SMILE_BO".into(),
        args: dl_json::Value::Object(dl_json::Map::new()),
        request_key: key.map(str::to_owned),
        expected_stamp: None,
        deadline_ms: 1000,
        replay: replay.then_some(true),
    }
}

struct Dir(std::path::PathBuf);

impl Dir {
    fn new(tag: &str) -> Dir {
        static N: AtomicUsize = AtomicUsize::new(0);
        Dir(std::env::temp_dir().join(format!(
            "pms-names-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        )))
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn reg() -> Arc<Registry> {
    Arc::new(Registry::parse(crate::registry::EMBEDDED, "2026-12-04").unwrap())
}

/// A renamed write op: (old name, new name).
fn renamed_write(r: &Registry) -> (String, String) {
    let m = crate::ops::Manifest::load().unwrap();
    for o in r.ops() {
        let kind = &m.lookup(&o.manifest_name).unwrap().kind;
        if o.manifest_name != o.name && kind == crate::ops::KIND_WRITE {
            return (o.manifest_name.clone(), o.name.clone());
        }
    }
    panic!("no renamed write op");
}

/// The chain the agent builds, over `probe` (which stands for the SQL executor).
fn chain(probe: &Arc<Probe>, dir: &Dir, r: &Arc<Registry>, tel: &Arc<Telemetry>) -> Journaled {
    let journal = Arc::new(Journal::open_dir(&dir.0, Limits::default()).unwrap());
    let renamed = Arc::new(Renamed::new(probe.clone(), r.clone()));
    let aliased = Arc::new(Aliased::new(renamed, r.clone(), Some(tel.clone())));
    Journaled::new(aliased, Some(journal), Logger::discard(), None).with_names(r.clone())
}

#[test]
fn an_old_name_runs_the_new_op_and_counts_alias_hit() {
    let (r, tel, dir) = (reg(), Arc::new(Telemetry::new(None)), Dir::new("hit"));
    let probe = Arc::new(Probe::default());
    let ex = chain(&probe, &dir, &r, &tel);
    let (old, new) = renamed_write(&r);
    let manifest = r.manifest_name(&new).unwrap().to_owned();
    assert!(
        ex.execute(&Ctx::background(), &op(&old, None, false))
            .status
            == wire::STATUS_APPLIED
    );
    assert!(
        ex.execute(&Ctx::background(), &op(&new, None, false))
            .status
            == wire::STATUS_APPLIED
    );
    // Both reach the SQL executor under the manifest name of the one op.
    assert_eq!(*probe.seen.lock().unwrap(), [manifest.clone(), manifest]);
    // Only the old name counts.
    let hits = tel.snapshot().alias_hit;
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits.get(&old), Some(&1));
    assert_eq!(
        tel.snapshot()
            .to_map()
            .get("alias_hit")
            .unwrap()
            .get(&old)
            .and_then(|v| v.as_u64()),
        Some(1)
    );
}

/// A keyed write journaled under one name is replayed, never applied again, under the other.
#[test]
fn replay_under_alias_is_never_applied_twice() {
    let (r, tel) = (reg(), Arc::new(Telemetry::new(None)));
    let (old, new) = renamed_write(&r);
    let ctx = Ctx::background();

    // Applied under the new name, asked again under the old name (a replay and a plain resend).
    let (probe, dir) = (Arc::new(Probe::default()), Dir::new("new-old"));
    let ex = chain(&probe, &dir, &r, &tel);
    assert_eq!(
        ex.execute(&ctx, &op(&new, Some("rk-1"), false)).replayed,
        None
    );
    let again = ex.execute(&ctx, &op(&old, Some("rk-1"), true));
    assert_eq!(
        (again.status.as_str(), again.replayed),
        (wire::STATUS_APPLIED, Some(true))
    );
    let resend = ex.execute(&ctx, &op(&old, Some("rk-1"), false));
    assert_eq!(resend.replayed, Some(true));
    assert_eq!(probe.runs.load(Ordering::SeqCst), 1);

    // An entry an agent of the old release journaled under the old name answers the new name.
    let (probe, dir) = (Arc::new(Probe::default()), Dir::new("old-new"));
    let before = Journal::open_dir(&dir.0, Limits::default()).unwrap();
    let mut first = Probe::default().execute(&ctx, &op(&old, Some("rk-2"), false));
    first.id = ID.into();
    before.put("rk-2", &old, &first).unwrap();
    drop(before);
    let ex = chain(&probe, &dir, &r, &tel);
    let replay = ex.execute(&ctx, &op(&new, Some("rk-2"), true));
    assert_eq!(
        (replay.status.as_str(), replay.replayed),
        (wire::STATUS_APPLIED, Some(true))
    );
    let resend = ex.execute(&ctx, &op(&new, Some("rk-2"), false));
    assert_eq!(resend.replayed, Some(true));
    assert_eq!(probe.runs.load(Ordering::SeqCst), 0);

    // A key reused for a different op is still a conflict.
    let other = r
        .ops()
        .iter()
        .find(|o| o.name != new && o.manifest_name != old)
        .unwrap()
        .name
        .clone();
    let clash = ex.execute(&ctx, &op(&other, Some("rk-2"), false));
    assert_eq!(clash.error.unwrap().message, "request_key_conflict");
}

/// The journal keeps the wire name the request arrived with, so the previous release (which compares names
/// exactly) can read what this one wrote and the other way round.
#[test]
fn the_journal_entry_carries_the_wire_name_in_both_directions() {
    let (r, tel) = (reg(), Arc::new(Telemetry::new(None)));
    let (old, new) = renamed_write(&r);
    let ctx = Ctx::background();
    for (sent, tag) in [(&old, "wire-old"), (&new, "wire-new")] {
        let (probe, dir) = (Arc::new(Probe::default()), Dir::new(tag));
        let ex = chain(&probe, &dir, &r, &tel);
        assert_eq!(
            ex.execute(&ctx, &op(sent, Some("rk-w"), false)).replayed,
            None
        );
        let stored = Journal::open_dir(&dir.0, Limits::default())
            .unwrap()
            .get("rk-w")
            .unwrap()
            .unwrap();
        assert_eq!(&stored.op, sent, "stored under the name that arrived");
        // The other name still replays from it.
        let other = if sent == &old { &new } else { &old };
        assert_eq!(
            ex.execute(&ctx, &op(other, Some("rk-w"), true)).replayed,
            Some(true)
        );
        assert_eq!(probe.runs.load(Ordering::SeqCst), 1);
    }
}

#[test]
fn the_profile_refuses_an_op_outside_it_under_either_name() {
    let (r, tel, dir) = (reg(), Arc::new(Telemetry::new(None)), Dir::new("profile"));
    let probe = Arc::new(Probe::default());
    let allowed = r.effective(Some("azolo-pur"), &[]).unwrap();
    let ex =
        Restricted::new(Arc::new(chain(&probe, &dir, &r, &tel)), &allowed).with_names(r.clone());
    let pms_only = r
        .effective(Some("smile-pms"), &[])
        .unwrap()
        .into_iter()
        .find(|n| !allowed.contains(n))
        .unwrap();
    let old = r.manifest_name(&pms_only).unwrap().to_owned();
    for name in [&pms_only, &old] {
        let res = ex.execute(&Ctx::background(), &op(name, Some("rk-3"), false));
        assert_eq!(res.status, wire::STATUS_REJECTED);
        let err = res.error.unwrap();
        assert_eq!(
            (err.code.as_str(), err.message.as_str()),
            (wire::ERR_OP_REJECTED, NOT_ALLOWED_MESSAGE)
        );
    }
    assert_eq!(probe.runs.load(Ordering::SeqCst), 0);
    let inside = &allowed[0];
    assert_eq!(
        ex.execute(&Ctx::background(), &op(inside, None, false))
            .status,
        wire::STATUS_APPLIED
    );
}

#[test]
fn unknown_and_in_process_names_pass_through_untouched() {
    let (r, tel, dir) = (reg(), Arc::new(Telemetry::new(None)), Dir::new("pass"));
    let probe = Arc::new(Probe::default());
    let ex = chain(&probe, &dir, &r, &tel);
    ex.execute(&Ctx::background(), &op("pos.checkVersion.get", None, false));
    ex.execute(&Ctx::background(), &op("nope.not.here", None, false));
    assert_eq!(
        *probe.seen.lock().unwrap(),
        ["pos.checkVersion.get", "nope.not.here"]
    );
    assert!(tel.snapshot().alias_hit.is_empty());
}
