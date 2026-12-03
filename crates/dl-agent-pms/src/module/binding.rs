//! Bindings (RT-2016, ADR 0012): one dl-agent install serves several SMILE PMS style clouds
//! at once (PMS, Purchasing, Back Office, ...). A binding is one cloud with its own config
//! file, state directory, Ed25519 key, identity, op journal and optional op allow-list.
//!
//! * `default` is the binding every older install has: the config file the module's settings
//!   point at (or the `SmilePmsAgent` one) and the `PMS_AGENT_*` environment. Nothing about
//!   it changes.
//! * A named binding lives in `<dir of the default config>/bindings/<name>/`: `config.json`
//!   and `state/`. `dl-agent pms-enroll --binding <name>` creates it, `--remove` deletes it.
//!   The module looks at that directory every 30 s, so a binding is added or removed without
//!   a restart and without touching the streams of the others.

use std::path::{Path, PathBuf};

use crate::config;

use super::settings::Settings;

/// The name of the binding older installs have.
pub const DEFAULT: &str = "default";
/// The directory (next to the default config) that holds the named bindings.
pub const DIR: &str = "bindings";
/// The config file name inside a binding directory.
pub const CONFIG_FILE: &str = "config.json";
/// The state directory name inside a binding directory.
pub const STATE_DIR: &str = "state";

/// One cloud this install is bound to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Binding {
    /// `default` or the name given to `pms-enroll --binding`.
    pub name: String,
    /// Where its config and state are.
    pub settings: Settings,
}

impl Binding {
    /// True for the binding older installs have.
    pub fn is_default(&self) -> bool {
        self.name == DEFAULT
    }
}

/// A binding name: 1 to 32 characters of `a-z`, `0-9` and `-`, starting with a letter or digit
/// (it becomes a directory name and a metric prefix).
pub fn valid_name(name: &str) -> bool {
    let b = name.as_bytes();
    !b.is_empty()
        && b.len() <= 32
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

/// `<dir of the default config>/bindings`.
pub fn root_of(default_config: &Path) -> PathBuf {
    default_config.parent().unwrap_or(Path::new("")).join(DIR)
}

/// The directory of the named binding `name`.
pub fn dir_of(default_config: &Path, name: &str) -> PathBuf {
    root_of(default_config).join(name)
}

/// The settings of the named binding in `dir`.
pub fn named_settings(dir: &Path) -> Settings {
    Settings {
        config_path: Some(dir.join(CONFIG_FILE)),
        state_dir: Some(dir.join(STATE_DIR)),
        isolated: true,
    }
}

/// The bindings now: the default one (always when it is alone, else once its config file
/// exists) and every named one whose `config.json` exists, default first, the rest by name.
pub fn discover(s: &Settings, getenv: &dyn Fn(&str) -> String) -> Vec<Binding> {
    let default_config = config::resolve_path(s.config_path.as_deref(), getenv);
    let mut named: Vec<Binding> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(root_of(&default_config)) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let dir = e.path();
            if name != DEFAULT && valid_name(&name) && dir.join(CONFIG_FILE).is_file() {
                named.push(Binding {
                    name,
                    settings: named_settings(&dir),
                });
            }
        }
    }
    named.sort_by(|a, b| a.name.cmp(&b.name));
    let mut out = Vec::with_capacity(named.len() + 1);
    if named.is_empty() || default_config.exists() {
        out.push(Binding {
            name: DEFAULT.to_owned(),
            settings: s.clone(),
        });
    }
    out.extend(named);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let p = std::env::temp_dir().join(format!("pms-bind-{tag}-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn no_env(_: &str) -> String {
        String::new()
    }

    #[test]
    fn names() {
        for ok in ["pur", "bo", "pms-2", "9a", "a-b-c"] {
            assert!(valid_name(ok), "{ok}");
        }
        for bad in ["", "-a", "A", "a_b", "a/b", "..", "a b", &"x".repeat(33)] {
            assert!(!valid_name(bad), "{bad}");
        }
    }

    #[test]
    fn an_install_without_bindings_has_only_the_default_even_when_not_enrolled() {
        let d = tmp("legacy");
        let s = Settings {
            config_path: Some(d.join("config.json")),
            ..Settings::default()
        };
        let b = discover(&s, &no_env);
        assert_eq!(b.len(), 1);
        assert!(b[0].is_default());
        assert_eq!(b[0].settings, s);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn named_bindings_come_after_the_default_by_name() {
        let d = tmp("many");
        let cfg = d.join("config.json");
        std::fs::write(&cfg, "{}").unwrap();
        for n in ["pur", "bo", "Bad", "default"] {
            std::fs::create_dir_all(d.join("bindings").join(n)).unwrap();
            std::fs::write(d.join("bindings").join(n).join("config.json"), "{}").unwrap();
        }
        // A directory without config.json is not a binding.
        std::fs::create_dir_all(d.join("bindings").join("empty")).unwrap();
        let s = Settings {
            config_path: Some(cfg),
            ..Settings::default()
        };
        let names: Vec<String> = discover(&s, &no_env).into_iter().map(|b| b.name).collect();
        assert_eq!(names, ["default", "bo", "pur"]);
        let pur = discover(&s, &no_env).pop().unwrap();
        assert!(pur.settings.isolated);
        assert_eq!(pur.settings.state_dir, Some(d.join("bindings/pur/state")));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_default_without_a_config_file_is_skipped_once_a_named_binding_exists() {
        let d = tmp("pur-only");
        std::fs::create_dir_all(d.join("bindings/pur")).unwrap();
        std::fs::write(d.join("bindings/pur/config.json"), "{}").unwrap();
        let s = Settings {
            config_path: Some(d.join("config.json")),
            ..Settings::default()
        };
        let names: Vec<String> = discover(&s, &no_env).into_iter().map(|b| b.name).collect();
        assert_eq!(names, ["pur"]);
        let _ = std::fs::remove_dir_all(&d);
    }
}
