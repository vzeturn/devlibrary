//! Typed views of hub payloads.
#![allow(missing_docs)]

use dl_json::{Map, Value};

fn s(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(x)) => x.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// A project with its repository path.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub repo_path: String,
}

impl Project {
    pub(crate) fn from_json(v: &Value) -> Project {
        Project {
            id: s(v, "id"),
            name: s(v, "name"),
            repo_path: s(v, "repo_path"),
        }
    }
}

/// The recorded automated test run of a delivery.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TestRun {
    pub command: String,
    pub passed: u64,
    pub failed: u64,
}

impl TestRun {
    pub(crate) fn from_json(v: &Value) -> TestRun {
        TestRun {
            command: s(v, "command"),
            passed: v.get("passed").and_then(Value::as_u64).unwrap_or(0),
            failed: v.get("failed").and_then(Value::as_u64).unwrap_or(0),
        }
    }

    pub(crate) fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("command", Value::from(self.command.as_str()));
        m.insert("passed", Value::from(self.passed));
        m.insert("failed", Value::from(self.failed));
        Value::Object(m)
    }
}

/// The part of a request the dispatchers read.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RtRequest {
    pub id: String,
    pub code: String,
    pub project_id: String,
    pub title: String,
    pub status: String,
    pub priority: String,
    pub waiting_on: String,
    pub waiting_until: String,
    pub updated_at: String,
    pub delivered_at: String,
    pub verification: String,
    pub self_checked: bool,
    /// One criterion per entry: the hub sends free text (one per line) or a list of `{id,text}`.
    pub criteria: Vec<String>,
    /// The test run, from `tests` or else `test_report`.
    pub tests: Option<TestRun>,
}

impl RtRequest {
    pub(crate) fn from_json(v: &Value) -> RtRequest {
        let criteria = match v.get("acceptance_criteria") {
            Some(Value::String(t)) => t
                .lines()
                .map(|l| {
                    l.trim()
                        .trim_start_matches(['-', '*', '\u{2022}', ' '])
                        .trim()
                        .to_owned()
                })
                .filter(|l| !l.is_empty())
                .collect(),
            Some(Value::Array(a)) => a
                .iter()
                .map(|c| s(c, "text"))
                .filter(|t| !t.is_empty())
                .collect(),
            _ => Vec::new(),
        };
        let tests = ["tests", "test_report"]
            .iter()
            .filter_map(|k| v.get(k))
            .find(|t| t.is_object())
            .map(TestRun::from_json);
        RtRequest {
            id: s(v, "id"),
            code: s(v, "code"),
            project_id: s(v, "project_id"),
            title: s(v, "title"),
            status: s(v, "status"),
            priority: s(v, "priority"),
            waiting_on: s(v, "waiting_on"),
            waiting_until: s(v, "waiting_until"),
            updated_at: s(v, "updated_at"),
            delivered_at: s(v, "delivered_at"),
            verification: s(v, "verification"),
            self_checked: v
                .get("self_checked")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            criteria,
            tests,
        }
    }
}
