//! `module.logs_tail` (RT-2172): the last N lines of one module's log, redacted, so the hub can
//! read why a module is unhappy without a diagnostics zip.
//!
//! - Arguments `{module, lines}` (`lines` default [`DEFAULT_LINES`], at most [`MAX_LINES`]).
//! - A module's lines are the lines of the agent's log files (`<data>/logs`) that name it
//!   (`module=<name>`, `"module":"<name>"` or `[<name>]`), plus every line of the `*.log` files in
//!   the module's own folder (`<data>/modules/<name>/logs`). Only the end of the newest files is
//!   read ([`READ_BYTES`] each, three files at most).
//! - Every line goes through `dl_log::scrub` (passwords, tokens, connection strings) and is cut
//!   at [`MAX_LINE`] characters. The hub scrubs again before RT sees it.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use dl_json::{Value, json};

/// The command kind.
pub const KIND: &str = "module.logs_tail";
/// Lines returned when none is asked for.
pub const DEFAULT_LINES: usize = 100;
/// Most lines returned.
pub const MAX_LINES: usize = 500;
/// Bytes read from the end of each file.
pub const READ_BYTES: u64 = 256 * 1024;
/// Longest line kept.
pub const MAX_LINE: usize = 1000;
/// Files read per folder.
pub const MAX_FILES: usize = 3;

/// A module name: 1 to 64 letters, digits, `.`, `_` or `-`.
pub fn module_ok(m: &str) -> bool {
    (1..=64).contains(&m.len())
        && m.starts_with(|c: char| c.is_ascii_alphanumeric())
        && m.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

/// Checks the arguments.
///
/// # Errors
/// What is wrong, as text (never a value).
pub fn parse(args: &Value) -> Result<(String, usize), String> {
    let module = args.get("module").and_then(Value::as_str).unwrap_or("");
    if !module_ok(module) {
        return Err(format!(
            "{KIND}: module must be 1-64 letters, digits, . _ -"
        ));
    }
    let lines = match args.get("lines") {
        None | Some(Value::Null) => DEFAULT_LINES,
        Some(v) => match v.as_u64() {
            Some(n) if (1..=MAX_LINES as u64).contains(&n) => n as usize,
            _ => return Err(format!("{KIND}: lines must be 1 to {MAX_LINES}")),
        },
    };
    Ok((module.to_string(), lines))
}

/// Whether a log line names the module.
pub fn names_module(line: &str, module: &str) -> bool {
    ["module=", "module=\"", "\"module\":\"", "["]
        .iter()
        .any(|prefix| {
            let needle = format!("{prefix}{module}");
            line.match_indices(&needle).any(|(i, _)| {
                line[i + needle.len()..]
                    .chars()
                    .next()
                    .is_none_or(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-')))
            })
        })
}

fn newest_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<_> = rd
        .filter_map(Result::ok)
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .filter(|(_, p)| p.is_file())
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    files.into_iter().take(MAX_FILES).map(|f| f.1).collect()
}

/// The end of a file, from a line start.
fn tail(path: &Path) -> Vec<String> {
    let Ok(mut f) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let size = f.metadata().map_or(0, |m| m.len());
    let start = size.saturating_sub(READ_BYTES);
    if f.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut bytes = Vec::new();
    if f.take(READ_BYTES).read_to_end(&mut bytes).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    if start > 0 && !lines.is_empty() {
        lines.remove(0); // a cut first line
    }
    lines
}

/// The log lines of a module, oldest first, at most `n`, redacted.
pub fn read(data_dir: &Path, module: &str, n: usize) -> Vec<String> {
    // Files newest first; within each file the lines are in time order. Collect newest file
    // first, then reverse the groups so the result reads oldest to newest.
    let mut groups: Vec<Vec<String>> = Vec::new();
    for p in newest_files(&data_dir.join("logs")) {
        groups.push(
            tail(&p)
                .into_iter()
                .filter(|l| names_module(l, module))
                .collect(),
        );
    }
    let own = data_dir.join("modules").join(module).join("logs");
    for p in newest_files(&own)
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "log"))
    {
        groups.push(tail(&p));
    }
    let mut lines: Vec<String> = groups.into_iter().rev().flatten().collect();
    if lines.len() > n {
        lines.drain(..lines.len() - n);
    }
    lines
        .into_iter()
        .map(|l| {
            let clean = dl_log::scrub(&l)
                .chars()
                .filter(|c| !c.is_control() || *c == '\t')
                .collect::<String>();
            clean.chars().take(MAX_LINE).collect()
        })
        .collect()
}

/// Runs the verb; returns `(ok, answer)`.
pub fn handle(args: &Value, data_dir: &Path) -> (bool, String) {
    match parse(args) {
        Ok((module, n)) => {
            let lines = read(data_dir, &module, n);
            let v = json!({"verb": KIND, "module": module, "lines": lines, "count": lines.len()});
            (true, v.to_string())
        }
        Err(why) => {
            let v = json!({"verb": KIND, "code": "BAD_ARGUMENTS", "error": why});
            (false, v.to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::testdir::TestDir;

    const CONTRACT: &str = include_str!("../../../docs/contracts/rt-verbs.json");

    /// The fixture entry of one verb: what the hub delivers and a sample answer.
    fn contract(kind: &str) -> (Value, Value) {
        let fx = dl_json::parse(CONTRACT).unwrap();
        let k = &fx["kinds"][kind];
        assert_eq!(k["hub_to_agent"]["kind"].as_str(), Some(kind));
        (k["hub_to_agent"]["args"].clone(), k["agent_result"].clone())
    }

    fn keys(v: &Value) -> Vec<String> {
        let mut k: Vec<String> = v
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, _)| k.to_string())
            .collect();
        k.sort();
        k
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn takes_the_module_lines_only_oldest_first_and_cuts_to_n() {
        let d = TestDir::new("logs-tail");
        let log = "a module=pda-sync one\nb module=einvoice other\nc module=pda-sync two\nd [pda-sync] three\nplain line\n";
        write(&d.0.join("logs/agent.log"), log);
        let got = read(&d.0, "pda-sync", 10);
        assert_eq!(
            got,
            [
                "a module=pda-sync one",
                "c module=pda-sync two",
                "d [pda-sync] three"
            ]
        );
        assert_eq!(
            read(&d.0, "pda-sync", 2),
            ["c module=pda-sync two", "d [pda-sync] three"]
        );
        assert!(read(&d.0, "nobody", 10).is_empty());
    }

    #[test]
    fn a_module_name_is_not_a_prefix_match() {
        assert!(names_module("x module=pda-sync y", "pda-sync"));
        assert!(!names_module("x module=pda-sync-2 y", "pda-sync"));
        assert!(names_module("{\"module\":\"speaker\"}", "speaker"));
        assert!(!names_module("{\"module\":\"speaker2\"}", "speaker"));
    }

    #[test]
    fn module_own_log_files_are_read_whole() {
        let d = TestDir::new("logs-tail-own");
        write(
            &d.0.join("modules/pda-sync/logs/run.log"),
            "first\nsecond\n",
        );
        write(&d.0.join("modules/pda-sync/logs/notes.txt"), "not a log\n");
        assert_eq!(read(&d.0, "pda-sync", 10), ["first", "second"]);
    }

    #[test]
    fn secrets_are_redacted_and_long_lines_cut() {
        let d = TestDir::new("logs-tail-redact");
        let long = "x".repeat(5000);
        write(
            &d.0.join("logs/agent.log"),
            &format!(
                "module=pda-sync connect Server=.;Password=hunter2;User Id=sa\nmodule=pda-sync {long}\n"
            ),
        );
        let got = read(&d.0, "pda-sync", 10);
        assert!(!got[0].contains("hunter2"), "{}", got[0]);
        assert_eq!(got[1].chars().count(), MAX_LINE);
    }

    #[test]
    fn only_the_end_of_a_big_file_is_read() {
        let d = TestDir::new("logs-tail-big");
        let mut text = String::new();
        for i in 0..30_000 {
            text.push_str(&format!("module=pda-sync line {i:06}\n"));
        }
        write(&d.0.join("logs/agent.log"), &text);
        let got = read(&d.0, "pda-sync", 3);
        assert_eq!(
            got,
            [
                "module=pda-sync line 029997",
                "module=pda-sync line 029998",
                "module=pda-sync line 029999"
            ]
        );
    }

    #[test]
    fn contract_fixture_args_are_taken_and_the_answer_has_the_fixture_keys() {
        let (args, sample) = contract(KIND);
        let d = TestDir::new("logs-tail-contract");
        write(
            &d.0.join("logs/agent.log"),
            "module=pda-sync capture pass done\n",
        );
        let (ok, out) = handle(&args, &d.0);
        assert!(ok, "{out}");
        let v = dl_json::parse(&out).unwrap();
        assert_eq!(keys(&v), keys(&sample));
        assert_eq!(v["lines"], sample["lines"]);
    }

    #[test]
    fn arguments_are_checked() {
        assert_eq!(
            parse(&json!({"module": "pda-sync"})).unwrap(),
            ("pda-sync".to_string(), DEFAULT_LINES)
        );
        assert_eq!(parse(&json!({"module": "m", "lines": 500})).unwrap().1, 500);
        for bad in [
            json!({}),
            json!({"module": "../x"}),
            json!({"module": "a b"}),
            json!({"module": "m", "lines": 0}),
            json!({"module": "m", "lines": 501}),
            json!({"module": "m", "lines": "5"}),
        ] {
            assert!(parse(&bad).is_err(), "{bad}");
        }
        let d = TestDir::new("logs-tail-bad");
        let (ok, out) = handle(&json!({"module": ".."}), &d.0);
        assert!(!ok && out.contains("BAD_ARGUMENTS"));
    }
}
