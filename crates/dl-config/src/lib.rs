#![doc = include_str!("../README.md")]
#![forbid(unsafe_code)]
#![allow(missing_docs)] // error variant fields are self-describing

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use dl_json::Value;

/// Why a configuration step failed.
#[derive(Debug)]
#[non_exhaustive]
pub enum Error {
    /// The file could not be read.
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    /// The file is not a JSON object.
    Parse { path: PathBuf, reason: String },
    /// A required key is absent.
    Missing(String),
    /// A key holds a value of the wrong shape.
    Invalid { key: String, expected: &'static str },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Error::Parse { path, reason } => write!(f, "{}: {reason}", path.display()),
            Error::Missing(k) => write!(f, "missing config key {k}"),
            Error::Invalid { key, expected } => write!(f, "config key {key}: expected {expected}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// A flat key/value configuration built from layers. Later layers override earlier ones.
#[derive(Clone, Default)]
pub struct Config {
    values: BTreeMap<String, String>,
}

impl fmt::Debug for Config {
    /// Keys only: values may be tokens.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.values.keys()).finish()
    }
}

impl Config {
    /// An empty configuration.
    pub fn new() -> Config {
        Config::default()
    }

    /// Sets a value only when no layer set the key yet (the lowest layer).
    pub fn set_default(&mut self, key: &str, value: &str) {
        self.values
            .entry(key.to_owned())
            .or_insert_with(|| value.to_owned());
    }

    /// Sets a value, replacing any earlier layer.
    pub fn set(&mut self, key: &str, value: &str) {
        self.values.insert(key.to_owned(), value.to_owned());
    }

    /// Merges a JSON object file over the current values.
    ///
    /// # Errors
    /// [`Error::Io`] if unreadable, [`Error::Parse`] if it is not a JSON object.
    pub fn load_file(&mut self, path: impl AsRef<Path>) -> Result<(), Error> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path).map_err(|source| Error::Io {
            path: path.to_path_buf(),
            source,
        })?;
        self.load_json(&text).map_err(|reason| Error::Parse {
            path: path.to_path_buf(),
            reason,
        })
    }

    /// Like [`Config::load_file`], but a file that does not exist is not an error.
    /// Returns whether the file was found.
    ///
    /// # Errors
    /// As [`Config::load_file`] for any failure other than "not found".
    pub fn load_file_optional(&mut self, path: impl AsRef<Path>) -> Result<bool, Error> {
        match self.load_file(path) {
            Ok(()) => Ok(true),
            Err(Error::Io { source, .. }) if source.kind() == std::io::ErrorKind::NotFound => {
                Ok(false)
            }
            Err(e) => Err(e),
        }
    }

    /// Merges a JSON object given as text.
    ///
    /// # Errors
    /// The parse problem as text if `text` is not a JSON object.
    pub fn load_json(&mut self, text: &str) -> Result<(), String> {
        let v = dl_json::parse(text).map_err(|e| e.to_string())?;
        if !v.is_object() {
            return Err("not a JSON object".to_owned());
        }
        flatten("", &v, &mut self.values);
        Ok(())
    }

    /// Merges the process environment: `PREFIX_A__B_C` sets `a.b_c`.
    pub fn load_env(&mut self, prefix: &str) {
        self.load_env_from(prefix, std::env::vars());
    }

    /// [`Config::load_env`] over an explicit variable list (tests).
    pub fn load_env_from<I: IntoIterator<Item = (String, String)>>(
        &mut self,
        prefix: &str,
        vars: I,
    ) {
        for (name, value) in vars {
            if let Some(rest) = name.strip_prefix(prefix) {
                if rest.is_empty() {
                    continue;
                }
                self.values
                    .insert(rest.to_ascii_lowercase().replace("__", "."), value);
            }
        }
    }

    /// The value of `key`.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    /// The value of `key` or `default`.
    pub fn get_or<'a>(&'a self, key: &str, default: &'a str) -> &'a str {
        self.get(key).unwrap_or(default)
    }

    /// The value of `key`, which must be present and non-empty.
    ///
    /// # Errors
    /// [`Error::Missing`].
    pub fn require(&self, key: &str) -> Result<&str, Error> {
        match self.get(key) {
            Some(v) if !v.is_empty() => Ok(v),
            _ => Err(Error::Missing(key.to_owned())),
        }
    }

    /// The value of `key` as an unsigned integer; `None` if absent.
    ///
    /// # Errors
    /// [`Error::Invalid`] if present but not an integer.
    pub fn get_u64(&self, key: &str) -> Result<Option<u64>, Error> {
        self.get(key)
            .map(|v| {
                v.trim().parse().map_err(|_| Error::Invalid {
                    key: key.to_owned(),
                    expected: "unsigned integer",
                })
            })
            .transpose()
    }

    /// The value of `key` as a bool (`true`/`false`/`1`/`0`/`yes`/`no`); `None` if absent.
    ///
    /// # Errors
    /// [`Error::Invalid`] for any other text.
    pub fn get_bool(&self, key: &str) -> Result<Option<bool>, Error> {
        match self.get(key).map(|v| v.trim().to_ascii_lowercase()) {
            None => Ok(None),
            Some(v) if ["true", "1", "yes"].contains(&v.as_str()) => Ok(Some(true)),
            Some(v) if ["false", "0", "no"].contains(&v.as_str()) => Ok(Some(false)),
            Some(_) => Err(Error::Invalid {
                key: key.to_owned(),
                expected: "boolean",
            }),
        }
    }
}

fn flatten(prefix: &str, v: &Value, out: &mut BTreeMap<String, String>) {
    match v {
        Value::Object(map) => {
            for (k, child) in map.iter() {
                let key = if prefix.is_empty() {
                    k.to_owned()
                } else {
                    format!("{prefix}.{k}")
                };
                flatten(&key, child, out);
            }
        }
        Value::Null => {}
        Value::String(s) => {
            out.insert(prefix.to_owned(), s.clone());
        }
        other => {
            out.insert(prefix.to_owned(), dl_json::to_string(other));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layers_override_in_order() {
        let mut c = Config::new();
        c.set_default("rt.timeout_secs", "25");
        c.set_default("rt.url", "http://default");
        c.load_json(r#"{"rt":{"url":"http://file","n":3,"on":true,"skip":null,"l":[1,2]}}"#)
            .unwrap();
        c.load_env_from(
            "APP_",
            [
                ("APP_RT__URL".to_owned(), "http://env".to_owned()),
                ("OTHER".to_owned(), "x".to_owned()),
            ],
        );
        assert_eq!(c.get("rt.url"), Some("http://env"));
        assert_eq!(c.get_u64("rt.timeout_secs").unwrap(), Some(25));
        assert_eq!(c.get_u64("rt.n").unwrap(), Some(3));
        assert_eq!(c.get_bool("rt.on").unwrap(), Some(true));
        assert_eq!(c.get("rt.skip"), None);
        assert_eq!(c.get("rt.l"), Some("[1,2]"));
        assert_eq!(c.get("other"), None);
    }

    #[test]
    fn defaults_do_not_override_and_errors_name_the_key() {
        let mut c = Config::new();
        c.set("a", "1");
        c.set_default("a", "2");
        assert_eq!(c.get("a"), Some("1"));
        assert!(matches!(c.require("b"), Err(Error::Missing(k)) if k == "b"));
        c.set("n", "x");
        assert!(matches!(c.get_u64("n"), Err(Error::Invalid { .. })));
        assert!(c.load_json("[1]").is_err());
        assert!(c.load_json("{").is_err());
    }

    #[test]
    fn file_loading_and_optional_missing() {
        let dir = std::env::temp_dir().join(format!("dl-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("c.json");
        std::fs::write(&f, r#"{"k":"v"}"#).unwrap();
        let mut c = Config::new();
        assert!(c.load_file_optional(&f).unwrap());
        assert_eq!(c.get("k"), Some("v"));
        assert!(!c.load_file_optional(dir.join("none.json")).unwrap());
        assert!(matches!(
            c.load_file(dir.join("none.json")),
            Err(Error::Io { .. })
        ));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn debug_hides_values() {
        let mut c = Config::new();
        c.set("rt.token", "SECRETVALUE");
        assert!(!format!("{c:?}").contains("SECRETVALUE"));
    }
}
