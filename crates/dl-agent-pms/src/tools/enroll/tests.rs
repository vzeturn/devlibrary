use std::sync::Mutex;

use super::*;
use crate::acl::AclError;
use crate::keystore::{FileProtector, Store};

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let p = std::env::temp_dir().join(format!("pms-enr-{tag}-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&p).unwrap();
        TempDir(p)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Records what was checked; every path counts as restricted.
#[derive(Default)]
struct FakeGuard(Mutex<Vec<PathBuf>>);

impl Guard for FakeGuard {
    fn restrict(&self, _: &Path) -> Result<(), AclError> {
        Ok(())
    }

    fn check(&self, path: &Path) -> Result<(), AclError> {
        self.0.lock().unwrap().push(path.to_owned());
        Ok(())
    }
}

fn no_env(_: &str) -> String {
    String::new()
}

const CODE: &str = "SECRET-CODE-123";

fn args(cfg: &Path, state: Option<&Path>, force: bool) -> Args {
    Args {
        cloud_url: "https://pms.example.com".into(),
        code: CODE.into(),
        config: Some(cfg.to_owned()),
        state_dir: state.map(Path::to_owned),
        force,
        ..Args::default()
    }
}

fn run_with(a: &Args, guard: &FakeGuard) -> (Result<(), String>, String) {
    let mut out = Vec::new();
    let r = run_args(a, &mut out, guard, &no_env);
    (r, String::from_utf8(out).unwrap())
}

#[test]
fn grammar_takes_the_documented_flags() {
    let cmd = grammar(Command::new(NAME));
    cmd.debug_assert();
    let m = cmd
        .parse_from([
            NAME,
            "--cloud-url",
            " https://pms.example.com ",
            "--code",
            "C1",
            "--state-dir",
            "s",
            "--force",
        ])
        .unwrap();
    let a = Args::from_matches(&m);
    assert_eq!(a.cloud_url, "https://pms.example.com");
    assert_eq!(a.code, "C1");
    assert_eq!(a.state_dir, Some(PathBuf::from("s")));
    assert!(a.force && a.config.is_none());
    // The URL is checked when the tool runs (it is optional for `--remove`).
    let m = cmd.parse_from([NAME, "--code", "C1"]).unwrap();
    let mut out = Vec::new();
    let err = run_args(
        &Args::from_matches(&m),
        &mut out,
        &FakeGuard::default(),
        &no_env,
    )
    .unwrap_err();
    assert!(err.contains("cloud_url is required"), "{err}");
}

#[test]
fn the_code_may_come_from_the_environment_and_the_argument_wins() {
    let cmd = grammar(Command::new(NAME));
    let env = |k: &str| (k == CODE_ENV).then(|| "FROM-ENV".to_owned());
    let url = ["--cloud-url", "https://pms.example.com"];
    let m = cmd
        .parse_from_with_env([&[NAME][..], &url].concat(), env)
        .unwrap();
    assert_eq!(Args::from_matches(&m).code, "FROM-ENV");
    let m = cmd
        .parse_from_with_env([&[NAME][..], &url, &["--code", "C1"]].concat(), env)
        .unwrap();
    assert_eq!(Args::from_matches(&m).code, "C1");
    let m = cmd
        .parse_from_with_env([&[NAME][..], &url].concat(), |_| None)
        .unwrap();
    assert!(Args::from_matches(&m).code.is_empty());
}

#[test]
fn writes_a_new_config_sorted_restricted_and_never_prints_the_code() {
    let d = TempDir::new("new");
    let cfg = d.0.join("Agent").join("config.json");
    let state = d.0.join("state");
    let g = FakeGuard::default();
    let (r, out) = run_with(&args(&cfg, Some(&state), false), &g);
    r.unwrap();
    assert!(!out.contains(CODE), "{out}");
    let text = std::fs::read_to_string(&cfg).unwrap();
    let (u, c, s) = (
        text.find("\"cloud_url\"").unwrap(),
        text.find("\"enrollment_code\"").unwrap(),
        text.find("\"state_dir\"").unwrap(),
    );
    assert!(u < c && c < s, "{text}");
    assert!(state.is_dir());
    let checked = g.0.lock().unwrap().clone();
    assert!(
        checked.iter().any(|p| p.ends_with("config.json.tmp")),
        "{checked:?}"
    );
    assert!(checked.contains(&state), "{checked:?}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&cfg).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let loaded = config::load(Some(&cfg), &no_env).unwrap();
    assert_eq!(loaded.enrollment_code, CODE);
    assert_eq!(loaded.state_dir, state);
}

#[test]
fn keeps_the_other_keys_of_an_existing_config() {
    let d = TempDir::new("merge");
    let cfg = d.0.join("config.json");
    let state = d.0.join("st");
    std::fs::write(
        &cfg,
        format!(
            r#"{{"log_level":"debug","cloud_url":"https://old.example.com","state_dir":{}}}"#,
            json::quote(&state.to_string_lossy())
        ),
    )
    .unwrap();
    let (r, _) = run_with(&args(&cfg, None, false), &FakeGuard::default());
    r.unwrap();
    let loaded = config::load(Some(&cfg), &no_env).unwrap();
    assert_eq!(loaded.log_level, "debug");
    assert_eq!(loaded.cloud_url, "https://pms.example.com");
    assert_eq!(loaded.state_dir, state);
    assert_eq!(loaded.enrollment_code, CODE);
}

#[test]
fn an_enrolled_site_is_left_alone_unless_forced() {
    let d = TempDir::new("enrolled");
    let cfg = d.0.join("config.json");
    let state = d.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join(IDENTITY_FILE), r#"{"agent_id":"a"}"#).unwrap();
    std::fs::write(
        state.join(KEY_FILE),
        r#"{"scheme":"file-0600","sealed":""}"#,
    )
    .unwrap();

    let (r, out) = run_with(&args(&cfg, Some(&state), false), &FakeGuard::default());
    r.unwrap();
    assert!(out.contains("already enrolled"), "{out}");
    assert!(!cfg.exists());
    assert!(state.join(IDENTITY_FILE).exists());
    assert!(state.join(KEY_FILE).exists());

    let (r, out) = run_with(&args(&cfg, Some(&state), true), &FakeGuard::default());
    r.unwrap();
    assert!(
        out.contains(IDENTITY_FILE) && out.contains(KEY_FILE),
        "{out}"
    );
    assert!(!state.join(IDENTITY_FILE).exists());
    assert!(!state.join(KEY_FILE).exists());
    assert_eq!(
        config::load(Some(&cfg), &no_env).unwrap().enrollment_code,
        CODE
    );
}

#[test]
fn force_replaces_a_key_left_behind_without_identity() {
    // RT-0465: a forced re-enroll that already deleted identity.json once, then was refused
    // because the old key is registered to the old agent; running it again must drop the key.
    let d = TempDir::new("stale-key");
    let cfg = d.0.join("config.json");
    let state = d.0.join("state");
    let store = Store::open_with(&state, Box::new(FileProtector)).unwrap();
    let (old, created) = store.key().unwrap();
    assert!(created);

    let (r, _) = run_with(&args(&cfg, Some(&state), false), &FakeGuard::default());
    r.unwrap();
    assert!(
        state.join(KEY_FILE).exists(),
        "without --force the key is kept"
    );

    let (r, out) = run_with(&args(&cfg, Some(&state), true), &FakeGuard::default());
    r.unwrap();
    assert!(out.contains(KEY_FILE), "{out}");
    assert!(!state.join(KEY_FILE).exists());
    let (new, created) = store.key().unwrap();
    assert!(created);
    assert_ne!(old.seed(), new.seed());
}

#[test]
fn force_on_an_empty_state_dir_succeeds() {
    let d = TempDir::new("force-empty");
    let cfg = d.0.join("config.json");
    let state = d.0.join("state");
    let (r, out) = run_with(&args(&cfg, Some(&state), true), &FakeGuard::default());
    r.unwrap();
    assert!(!out.contains("removed"), "{out}");
    assert_eq!(
        config::load(Some(&cfg), &no_env).unwrap().enrollment_code,
        CODE
    );
}

#[test]
fn refuses_a_bad_url_an_empty_code_and_a_broken_config() {
    let d = TempDir::new("bad");
    let cfg = d.0.join("config.json");
    let g = FakeGuard::default();
    let mut a = args(&cfg, Some(&d.0.join("s")), false);
    a.cloud_url = "ftp://pms.example.com".into();
    assert!(run_with(&a, &g).0.is_err());
    let mut a = args(&cfg, Some(&d.0.join("s")), false);
    a.code = String::new();
    assert!(run_with(&a, &g).0.is_err());
    std::fs::write(&cfg, "[1]").unwrap();
    let (r, out) = run_with(&args(&cfg, Some(&d.0.join("s")), false), &g);
    assert!(r.unwrap_err().contains("not a JSON object"));
    assert!(out.is_empty());
    assert!(!cfg.exists() || std::fs::read_to_string(&cfg).unwrap() == "[1]");
}

// ---- bindings (RT-2016) ----

fn bargs(cfg: &Path, name: &str) -> Args {
    Args {
        binding: Some(name.to_owned()),
        ..args(cfg, None, false)
    }
}

#[test]
fn a_binding_gets_its_own_config_and_state_and_leaves_the_default_alone() {
    let d = TempDir::new("bind");
    let cfg = d.0.join("config.json");
    let g = FakeGuard::default();
    run_with(&args(&cfg, Some(&d.0.join("state")), false), &g)
        .0
        .unwrap();
    let before = std::fs::read_to_string(&cfg).unwrap();

    let mut a = bargs(&cfg, "pur");
    a.cloud_url = "https://pur.example.com".into();
    a.code = "PUR-CODE".into();
    a.ops = vec!["fo.hotelDate.get".into()];
    let (r, out) = run_with(&a, &g);
    r.unwrap();
    assert!(!out.contains("PUR-CODE"), "{out}");
    assert_eq!(
        std::fs::read_to_string(&cfg).unwrap(),
        before,
        "default untouched"
    );
    let dir = d.0.join("bindings").join("pur");
    let s = binding::named_settings(&dir);
    let c = config::load(s.config_path.as_deref(), &no_env).unwrap();
    assert_eq!(c.cloud_url, "https://pur.example.com");
    assert_eq!(c.enrollment_code, "PUR-CODE");
    assert_eq!(c.allowed_ops, ["fo.hotelDate.get"]);
    assert!(dir.join("state").is_dir());
}

#[test]
fn force_on_a_binding_keeps_every_other_binding_enrolled() {
    let d = TempDir::new("bind-force");
    let cfg = d.0.join("config.json");
    let state = d.0.join("state");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::write(state.join(IDENTITY_FILE), "{}").unwrap();
    std::fs::write(state.join(KEY_FILE), "{}").unwrap();
    let pur = d.0.join("bindings/pur/state");
    std::fs::create_dir_all(&pur).unwrap();
    std::fs::write(pur.join(IDENTITY_FILE), "{}").unwrap();
    std::fs::write(pur.join(KEY_FILE), "{}").unwrap();
    let mut a = bargs(&cfg, "pur");
    a.force = true;
    run_with(&a, &FakeGuard::default()).0.unwrap();
    assert!(!pur.join(IDENTITY_FILE).exists() && !pur.join(KEY_FILE).exists());
    assert!(state.join(IDENTITY_FILE).exists() && state.join(KEY_FILE).exists());
}

#[test]
fn an_enrolled_binding_is_left_alone_without_force() {
    let d = TempDir::new("bind-enrolled");
    let cfg = d.0.join("config.json");
    let st = d.0.join("bindings/pur/state");
    std::fs::create_dir_all(&st).unwrap();
    std::fs::write(st.join(IDENTITY_FILE), "{}").unwrap();
    let (r, out) = run_with(&bargs(&cfg, "pur"), &FakeGuard::default());
    r.unwrap();
    assert!(out.contains("already enrolled"), "{out}");
}

#[test]
fn remove_deletes_only_that_binding() {
    let d = TempDir::new("bind-remove");
    let cfg = d.0.join("config.json");
    std::fs::write(&cfg, "{}").unwrap();
    for n in ["pur", "bo"] {
        let dir = d.0.join("bindings").join(n);
        std::fs::create_dir_all(dir.join("state")).unwrap();
        std::fs::write(dir.join("config.json"), "{}").unwrap();
    }
    let mut a = bargs(&cfg, "pur");
    a.remove = true;
    a.cloud_url = String::new();
    a.code = String::new();
    let (r, out) = run_with(&a, &FakeGuard::default());
    r.unwrap();
    assert!(out.contains("removed binding pur"), "{out}");
    assert!(!d.0.join("bindings/pur").exists());
    assert!(d.0.join("bindings/bo/config.json").exists());
    assert!(cfg.exists());
    // Again: nothing to do, still success (the hub may retry).
    let (r, out) = run_with(&a, &FakeGuard::default());
    r.unwrap();
    assert!(out.contains("nothing changed"), "{out}");
}

#[test]
fn bad_binding_requests_are_refused() {
    let d = TempDir::new("bind-bad");
    let cfg = d.0.join("config.json");
    let g = FakeGuard::default();
    for name in ["../x", "A", "a b", ""] {
        assert!(run_with(&bargs(&cfg, name), &g).0.is_err(), "{name:?}");
    }
    let mut a = bargs(&cfg, "pur");
    a.state_dir = Some(d.0.join("s"));
    assert!(run_with(&a, &g).0.unwrap_err().contains("--state-dir"));
    let mut a = bargs(&cfg, "pur");
    a.ops = vec!["nope.op".into()];
    assert!(run_with(&a, &g).0.unwrap_err().contains("nope.op"));
    let mut a = args(&cfg, None, false);
    a.remove = true;
    assert!(run_with(&a, &g).0.unwrap_err().contains("--binding"));
    assert!(!d.0.join("bindings").exists());
}
