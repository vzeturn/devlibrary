//! RT-3590 slice 11: the pure logic of `services/agent-hub/src/domain/{demo,bench}.ts`. The demo module table
//! (`demo_modules.json`, the single source) lives here: the Worker reads it once through the `modules` answer;
//! the PowerShell `$DemoTable` block, the operator variable list, the module selection, the PowerShell literal and
//! the bench bundle's SQL name / parts / grant helpers are answered from it. Lists travel as `\n`-joined text
//! (module names and variables hold no line break); SQL names, which may, as `\x1f`-joined text.

use crate::json::{self, Json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::OnceLock;

pub(crate) const TABLE: &str = include_str!("demo_modules.json");

struct Item {
    from: String,
    to: String,
    required: bool,
}

struct Module {
    module: String,
    setup: String,
    secrets: Vec<Item>,
    options: Vec<Item>,
    note: String,
}

fn text(j: &Json, k: &str) -> String {
    match j.get(k) {
        Some(Json::Str(s)) => s.clone(),
        _ => String::new(),
    }
}

fn items(j: &Json, k: &str, to: &str) -> Vec<Item> {
    let Some(Json::Arr(xs)) = j.get(k) else {
        return Vec::new();
    };
    xs.iter()
        .map(|x| Item {
            from: text(x, "from"),
            to: text(x, to),
            required: x.get("required") == Some(&Json::Bool(true)),
        })
        .collect()
}

fn modules() -> &'static [Module] {
    static M: OnceLock<Vec<Module>> = OnceLock::new();
    M.get_or_init(|| {
        let Some(Json::Arr(xs)) = json::parse(TABLE) else {
            return Vec::new();
        };
        xs.iter()
            .map(|m| Module {
                module: text(m, "module"),
                setup: text(m, "setup"),
                secrets: items(m, "secrets", "to"),
                options: items(m, "options", "flag"),
                note: text(m, "note"),
            })
            .collect()
    })
}

/// `psLiteral`: a PowerShell single-quoted literal (typographic quotes count as quotes there).
fn quote(v: &str) -> String {
    let mut o = String::with_capacity(v.len() + 2);
    o.push('\'');
    for c in v.chars() {
        o.push(c);
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
            o.push(c);
        }
    }
    o.push('\'');
    o
}

fn list<'a>(xs: impl Iterator<Item = &'a str>) -> String {
    format!("@({})", xs.map(quote).collect::<Vec<_>>().join(", "))
}

/// The catalogue entries for `names`, in the order given; an unknown name has none.
fn pick(names: &[&str]) -> Vec<&'static Module> {
    names
        .iter()
        .filter_map(|n| modules().iter().find(|m| m.module == *n))
        .collect()
}

thread_local! {
    static RENDERED: RefCell<HashMap<String, String>> = RefCell::new(HashMap::new());
}

/// `table` memoised per module list: the catalogue is static, so a list renders once per isolate.
fn cached_table(names: &[&str]) -> String {
    let key = names.join("\u{1f}");
    RENDERED.with(|c| {
        let mut c = c.borrow_mut();
        if let Some(s) = c.get(&key) {
            return s.clone();
        }
        if c.len() >= 64 {
            c.clear();
        }
        let s = table(names);
        c.insert(key, s.clone());
        s
    })
}

fn table(names: &[&str]) -> String {
    let rows: Vec<String> = pick(names)
        .iter()
        .map(|m| {
            [
                format!(
                    "  @{{ Module = {}; Setup = {}",
                    quote(&m.module),
                    quote(&m.setup)
                ),
                format!(
                    "SecretFrom = {}; SecretTo = {}",
                    list(m.secrets.iter().map(|x| x.from.as_str())),
                    list(m.secrets.iter().map(|x| x.to.as_str()))
                ),
                format!(
                    "SecretNeed = {}",
                    list(
                        m.secrets
                            .iter()
                            .filter(|x| x.required)
                            .map(|x| x.from.as_str())
                    )
                ),
                format!(
                    "OptionFrom = {}; OptionFlag = {}",
                    list(m.options.iter().map(|x| x.from.as_str())),
                    list(m.options.iter().map(|x| x.to.as_str()))
                ),
                format!(
                    "OptionNeed = {}; Note = {} }}",
                    list(
                        m.options
                            .iter()
                            .filter(|x| x.required)
                            .map(|x| x.from.as_str())
                    ),
                    quote(&m.note)
                ),
            ]
            .join("; ")
        })
        .collect();
    format!("$DemoTable = @(\n{}\n)", rows.join(",\n"))
}

/// Every operator variable (`demoVariables`): per module its secrets, then its options.
fn variables(names: &[&str]) -> String {
    let v: Vec<&str> = pick(names)
        .iter()
        .flat_map(|m| m.secrets.iter().chain(&m.options).map(|x| x.from.as_str()))
        .collect();
    v.join("\n")
}

/// The module names selected by `names` in catalogue order (all when `given` is false).
fn select(given: bool, names: &[&str]) -> String {
    let all = modules().iter().map(|m| m.module.as_str());
    all.filter(|n| !given || names.contains(n))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Database names of `{{SQL:<name>}}` placeholders in `s`, like `matchAll(/\{\{SQL:([^{}]*)\}\}/g)` (empty names skipped).
fn placeholders<'a>(s: &'a str, out: &mut Vec<&'a str>) {
    let mut at = 0;
    while let Some(i) = s[at..].find("{{SQL:") {
        let start = at + i + 6;
        let run = s[start..].find(['{', '}']).unwrap_or(s.len() - start);
        let end = start + run;
        if s[end..].starts_with("}}") {
            if run > 0 {
                out.push(&s[start..end]);
            }
            at = end + 2;
        } else {
            at += i + 1;
        }
    }
}

fn add<'a>(set: &mut Vec<&'a str>, n: &'a str) {
    if !set.contains(&n) {
        set.push(n);
    }
}

/// `sqlNamesOf`: args are the registered count, those names, the fixup count, those databases, then every env value.
fn sql_names(a: &[&str]) -> String {
    let n = a
        .first()
        .and_then(|x| x.parse::<usize>().ok())
        .unwrap_or(0)
        .min(a.len().saturating_sub(1));
    let (dbs, rest) = a.get(1..).unwrap_or_default().split_at(n);
    let m = rest
        .first()
        .and_then(|x| x.parse::<usize>().ok())
        .unwrap_or(0)
        .min(rest.len().saturating_sub(1));
    let (fix, env) = rest.get(1..).unwrap_or_default().split_at(m);
    let mut set: Vec<&str> = Vec::new();
    for d in dbs.iter().chain(fix) {
        add(&mut set, d);
    }
    for v in env {
        let mut found = Vec::new();
        placeholders(v, &mut found);
        for f in found {
            add(&mut set, f);
        }
    }
    set.join("\x1f")
}

/// `usesSqlParts`: any env value holds one of the connection parts.
fn sql_parts(env: &[&str]) -> bool {
    env.iter().any(|v| {
        ["SQL_SERVER", "SQL_USER", "SQL_PASSWORD", "SQL_AUTH"]
            .iter()
            .any(|p| v.contains(&format!("{{{{{p}}}}}")))
    })
}

pub(crate) fn run(a: &[&str]) -> String {
    match a {
        ["modules"] => TABLE.to_string(),
        ["pslit", v] => quote(v),
        ["ps", names @ ..] => cached_table(names),
        ["vars", names @ ..] => variables(names),
        ["select", given, names @ ..] => select(*given == "1", names),
        ["sqlnames", rest @ ..] => sql_names(rest),
        ["sqlparts", env @ ..] => u8::from(sql_parts(env)).to_string(),
        // Check-In installs its SMILE_PICTURE tables from `master`: grant it when an arrival-enroll step exists.
        ["grant", arrival, listed] => if *arrival == "1" && *listed != "1" {
            "SMILE_PICTURE"
        } else {
            ""
        }
        .to_string(),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOLDEN: &str = include_str!("../../../services/agent-hub/test/golden/demoBench.json");

    fn strs(j: Option<&Json>) -> Vec<String> {
        match j {
            Some(Json::Arr(xs)) => xs
                .iter()
                .map(|x| {
                    if let Json::Str(s) = x {
                        s.clone()
                    } else {
                        String::new()
                    }
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    fn one(j: Option<&Json>) -> String {
        if let Some(Json::Str(s)) = j {
            s.clone()
        } else {
            String::new()
        }
    }

    fn lines(s: &str) -> Vec<String> {
        if s.is_empty() {
            Vec::new()
        } else {
            s.split('\n').map(String::from).collect()
        }
    }

    fn selected(n: Option<&Json>) -> Vec<String> {
        let given = !matches!(n, Some(Json::Null));
        let names = strs(n);
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        lines(&select(given, &names))
    }

    fn env_values(o: Option<&Json>) -> Vec<String> {
        match o {
            Some(Json::Obj(kv)) => kv.iter().map(|(_, v)| one(Some(v))).collect(),
            _ => Vec::new(),
        }
    }

    fn flag(j: Option<&Json>) -> bool {
        j == Some(&Json::Bool(true))
    }

    fn arrival_answer(setup: &str, dbs: &[String]) -> String {
        let listed = dbs.iter().any(|d| d == "SMILE_PICTURE");
        run(&[
            "grant",
            if setup == "arrival-enroll" { "1" } else { "0" },
            if listed { "1" } else { "0" },
        ])
    }

    /// Every captured answer of the TypeScript original, byte for byte.
    #[test]
    fn matches_the_typescript_goldens() {
        let Some(Json::Arr(rows)) = json::parse(GOLDEN) else {
            panic!("golden")
        };
        let mut seen = 0;
        for row in &rows {
            let Json::Arr(r) = row else { panic!("row") };
            let at = |i: usize| r.get(i);
            seen += 1;
            match one(at(0)).as_str() {
                "modules" => assert_eq!(json::parse(&run(&["modules"])).as_ref(), at(1)),
                "names" => assert_eq!(selected(Some(&Json::Null)), strs(at(1))),
                "psLiteral" => assert_eq!(run(&["pslit", &one(at(1))]), one(at(2))),
                "select" => assert_eq!(selected(at(1)), strs(at(2))),
                kind @ ("vars" | "ps") => {
                    let sel = selected(at(1));
                    let names: Vec<&str> = sel.iter().map(String::as_str).collect();
                    let mut v = vec![kind];
                    v.extend(names);
                    let got = run(&v);
                    if kind == "ps" {
                        assert_eq!(got, one(at(2)))
                    } else {
                        assert_eq!(lines(&got), strs(at(2)))
                    }
                }
                "varsDefault" | "psDefault" => {
                    let sel = selected(Some(&Json::Null));
                    let mut v = vec![if one(at(0)) == "psDefault" {
                        "ps"
                    } else {
                        "vars"
                    }];
                    v.extend(sel.iter().map(String::as_str));
                    let got = run(&v);
                    if one(at(0)) == "psDefault" {
                        assert_eq!(got, one(at(1)))
                    } else {
                        assert_eq!(lines(&got), strs(at(1)))
                    }
                }
                "sqlNames" => {
                    let p = json::parse(&one(at(1))).expect("input");
                    let dbs = strs(p.get("sql_databases"));
                    let fix: Vec<String> = match p.get("sql_fixups") {
                        Some(Json::Arr(xs)) => xs.iter().map(|x| one(x.get("database"))).collect(),
                        _ => Vec::new(),
                    };
                    let env: Vec<String> = match p.get("steps") {
                        Some(Json::Arr(st)) => {
                            st.iter().flat_map(|s| env_values(s.get("env"))).collect()
                        }
                        _ => Vec::new(),
                    };
                    let mut a = vec![dbs.len().to_string()];
                    a.extend(dbs);
                    a.push(fix.len().to_string());
                    a.extend(fix);
                    a.extend(env);
                    let mut v = vec!["sqlnames"];
                    v.extend(a.iter().map(String::as_str));
                    let got = run(&v);
                    assert_eq!(
                        if got.is_empty() {
                            Vec::new()
                        } else {
                            got.split('\x1f').map(String::from).collect()
                        },
                        strs(at(2))
                    );
                }
                "usesSqlParts" => {
                    let env = env_values(at(1));
                    let mut v = vec!["sqlparts"];
                    v.extend(env.iter().map(String::as_str));
                    let got = run(&v) == "1";
                    for exp in &r[2..] {
                        assert_eq!(got, flag(Some(exp)), "{env:?}");
                    }
                }
                "grant" => {
                    let want = strs(r.last());
                    if r.len() == 3 {
                        assert_eq!(lines(&run(&["grant", "0", "0"])), want);
                    } else {
                        assert_eq!(lines(&arrival_answer(&one(at(1)), &strs(at(2)))), want);
                    }
                }
                other => panic!("unknown golden row {other}"),
            }
        }
        assert!(seen > 400, "{seen}");
    }

    #[test]
    fn placeholder_scan_follows_the_regex() {
        let mut out = Vec::new();
        placeholders("{{SQL:a{{SQL:B}} {{SQL:}} {{{SQL:c}}}} {{SQL:x}", &mut out);
        assert_eq!(out, ["B", "c"]);
    }
}
