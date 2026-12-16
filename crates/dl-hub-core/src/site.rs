//! Site readiness (PROTOCOL §9.5): a product's requirements checked against an agent's last survey,
//! the port of `checkSite` in `services/agent-hub/src/domain/site.ts` (RT-3590 slice 7).
//!
//! The requirement and the survey arrive as JSON text; the answer is `count, (code, hasDb, db, detail)*` packed.

use crate::health::pack;
use crate::js::{js_num_str, js_to_number};
use crate::json::{parse, Json};

/// Names every plain JS object inherits: `databases[name]` finds them even with no own key.
const INHERITED: [&str; 12] = [
    "constructor",
    "__proto__",
    "hasOwnProperty",
    "isPrototypeOf",
    "propertyIsEnumerable",
    "toString",
    "toLocaleString",
    "valueOf",
    "__defineGetter__",
    "__defineSetter__",
    "__lookupGetter__",
    "__lookupSetter__",
];

struct Reason {
    code: &'static str,
    database: Option<String>,
    detail: String,
}

/// JS `String(v)` for a parsed JSON value.
fn js_str(v: &Json) -> String {
    match v {
        Json::Null => "null".into(),
        Json::Bool(b) => b.to_string(),
        Json::Num(n) => js_num_str(*n),
        Json::Str(s) => s.clone(),
        Json::Arr(items) => items
            .iter()
            .map(|i| if matches!(i, Json::Null) { String::new() } else { js_str(i) })
            .collect::<Vec<_>>()
            .join(","),
        Json::Obj(_) => "[object Object]".into(),
    }
}

/// `String(v ?? '?')`.
fn or_q(v: Option<&Json>) -> String {
    match v {
        None | Some(Json::Null) => "?".into(),
        Some(v) => js_str(v),
    }
}

fn get<'a>(v: Option<&'a Json>, key: &str) -> Option<&'a Json> {
    v.and_then(|v| v.get(key))
}

fn num(v: Option<&Json>) -> Option<f64> {
    match v {
        Some(Json::Num(n)) if n.is_finite() => Some(*n),
        _ => None,
    }
}

fn strings(v: Option<&Json>) -> Vec<&str> {
    match v {
        Some(Json::Arr(items)) => items
            .iter()
            .filter_map(|i| match i {
                Json::Str(s) => Some(s.as_str()),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn is_true(v: Option<&Json>) -> bool {
    matches!(v, Some(Json::Bool(true)))
}

/// `ntBelow`: component-wise numeric compare, a missing component counts 0, NaN never orders.
fn nt_below(actual: &str, min: &str) -> bool {
    let a: Vec<f64> = actual.split('.').map(js_to_number).collect();
    for (i, y) in min.split('.').map(js_to_number).enumerate() {
        let x = a.get(i).copied().unwrap_or(0.0);
        if x != y {
            return x < y;
        }
    }
    false
}

/// `checkSite`: args are requirement JSON, survey JSON (`""`: none), surveyAt (`""`: none), now, stale seconds.
pub fn check(a: &[String]) -> String {
    let g = |i: usize| a.get(i).map_or("", String::as_str);
    let Some(req) = parse(g(0)) else {
        return String::new();
    };
    let survey = match g(1) {
        "" | "null" => None,
        text => Some(parse(text).unwrap_or(Json::Null)),
    };
    let (Some(survey), false) = (survey, g(2).is_empty()) else {
        return out(&[Reason { code: "no_survey", database: None, detail: "the agent has not sent a site survey yet".into() }]);
    };
    let (at, now, stale) = (js_to_number(g(2)), js_to_number(g(3)), js_to_number(g(4)));
    let mut reasons = Vec::new();
    if now - at > stale {
        let days = js_num_str(((now - at) / 86400.0).floor());
        reasons.push(Reason { code: "survey_stale", database: None, detail: format!("last survey {days} days old") });
    }
    let host = survey.get("host");
    let family = match get(host, "family") {
        Some(Json::Str(s)) => Some(s.as_str()),
        _ => None,
    };
    let req_host = req.get("host");
    if let Some(Json::Arr(families)) = get(req_host, "families") {
        let names: Vec<String> = families.iter().map(|f| if matches!(f, Json::Null) { String::new() } else { js_str(f) }).collect();
        if !family.is_some_and(|f| names.iter().any(|n| n == f)) {
            let detail = format!("os {} not in {}", family.unwrap_or("unknown"), names.join(", "));
            reasons.push(Reason { code: "os_family", database: None, detail });
        }
    }
    if let (Some(Json::Str(min)), Some("windows")) = (get(req_host, "min_nt_version"), family) {
        if !min.is_empty() {
            let nt = match get(host, "nt_version") {
                Some(Json::Str(s)) => Some(s.as_str()),
                _ => None,
            };
            if nt.is_none_or(|nt| nt_below(nt, min)) {
                reasons.push(Reason { code: "windows_too_old", database: None, detail: format!("Windows NT {} < {min}", nt.unwrap_or("unknown")) });
            }
        }
    }

    let databases = survey.get("databases");
    if let Some(Json::Obj(wanted)) = req.get("databases") {
        for (name, need) in wanted {
            let own = get(databases, name);
            if own.is_none() && !INHERITED.contains(&name.as_str()) {
                reasons.push(Reason { code: "database_not_surveyed", database: Some(name.clone()), detail: format!("{name}: not declared or never reached") });
                continue;
            }
            database(&mut reasons, name, need, own);
        }
    }
    out(&reasons)
}

fn database(reasons: &mut Vec<Reason>, name: &str, need: &Json, d: Option<&Json>) {
    let mut push = |code: &'static str, detail: String| reasons.push(Reason { code, database: Some(name.to_string()), detail });
    let major = num(get(get(d, "engine"), "major"));
    if let Some(Json::Num(min)) = need.get("min_engine_major") {
        if major.is_none_or(|m| m < *min) {
            push("engine_too_old", format!("{name}: SQL Server major {} < {}", major.map_or("?".into(), js_num_str), js_num_str(*min)));
        }
    }
    let compat = num(get(get(d, "database"), "compatibility_level"));
    if let Some(Json::Num(min)) = need.get("min_compatibility") {
        if compat.is_none_or(|c| c < *min) {
            push("compatibility_too_low", format!("{name}: compat {} < {}", compat.map_or("?".into(), js_num_str), js_num_str(*min)));
        }
    }
    let grants = get(d, "grants");
    let owner = is_true(get(grants, "sysadmin")) || is_true(get(grants, "db_owner"));
    let missing: Vec<&str> = if owner { Vec::new() } else { strings(need.get("grants")).into_iter().filter(|g| !is_true(get(grants, g))).collect() };
    if !missing.is_empty() {
        push("grant_missing", format!("{name}: login lacks {}", missing.join(", ")));
    }
    let warnings = strings(get(d, "warnings"));
    let forbidden: Vec<&str> = strings(need.get("forbid_warnings")).into_iter().filter(|w| warnings.contains(w)).collect();
    if !forbidden.is_empty() {
        push("warning", format!("{name}: {}", forbidden.join(", ")));
    }
    if is_true(need.get("probe_ok")) {
        match get(d, "probe") {
            None => push("probe_absent", format!("{name}: schema not probed yet (run sql.probe)")),
            Some(probe) if !is_true(probe.get("ok")) => {
                let items: &[Json] = match probe.get("missing") {
                    Some(Json::Arr(items)) => items,
                    _ => &[],
                };
                let list: Vec<String> = items.iter().take(5).map(|m| format!("{} {}", or_q(m.get("kind")), or_q(m.get("name")))).collect();
                push("schema_missing", format!("{name}: missing {} ({})", items.len(), list.join(", ")));
            }
            Some(_) => {}
        }
    }
}

fn out(reasons: &[Reason]) -> String {
    let mut parts = vec![reasons.len().to_string()];
    for r in reasons {
        parts.push(r.code.to_string());
        parts.push(if r.database.is_some() { "1" } else { "0" }.to_string());
        parts.push(r.database.clone().unwrap_or_default());
        parts.push(r.detail.clone());
    }
    pack(&parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(req: &str, survey: &str, at: &str, now: &str) -> Vec<String> {
        let a = [req, survey, at, now, "259200"].map(String::from);
        let text = check(&a);
        let (head, body) = text.split_once('\n').unwrap();
        let mut at = 0;
        let mut out = Vec::new();
        for n in head.split(',') {
            let n: usize = n.parse().unwrap();
            let end = body.char_indices().nth(at + n).map_or(body.len(), |(i, _)| i);
            let from = body.char_indices().nth(at).map_or(body.len(), |(i, _)| i);
            out.push(body[from..end].to_string());
            at += n;
        }
        out
    }

    #[test]
    fn no_survey_and_ready() {
        assert_eq!(run("{}", "", "", "5")[1..], ["no_survey", "0", "", "the agent has not sent a site survey yet"]);
        assert_eq!(run("{\"host\":{},\"databases\":{}}", "{}", "0", "5"), ["0"]);
    }

    #[test]
    fn stale_family_nt_and_databases() {
        let req = r#"{"host":{"min_nt_version":"6.1","families":["windows"]},"databases":{"a":{"min_engine_major":10,"grants":["execute"],"forbid_warnings":["w"],"probe_ok":true},"toString":{"grants":[]},"b":{}}}"#;
        let survey = r#"{"host":{"family":"windows","nt_version":"6.0"},"databases":{"a":{"engine":{"major":9},"grants":{},"warnings":["w"],"probe":{"ok":false,"missing":[{"kind":"proc","name":"p"},{}]}}}}"#;
        let r = run(req, survey, "0", "345600");
        let codes: Vec<&str> = r[1..].chunks(4).map(|c| c[0].as_str()).collect();
        assert_eq!(codes, ["survey_stale", "windows_too_old", "engine_too_old", "grant_missing", "warning", "schema_missing", "database_not_surveyed"]);
        assert!(r.contains(&"a: missing 2 (proc p, ? ?)".to_string()));
        assert!(r.contains(&"Windows NT 6.0 < 6.1".to_string()));
    }

    #[test]
    fn nt_compare() {
        assert!(nt_below("6.0", "6.1"));
        assert!(!nt_below("10", "6.1"));
        assert!(!nt_below("x.0", "6.1"));
        assert!(!nt_below("6.1.5", "6.1"));
    }
}
