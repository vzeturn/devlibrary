//! Remote attach and attach services (RT-3590 slice 21): services/remoteAttach.ts and services/attach.ts over the
//! same repo ops in the same order. Ids and 'now' arrive as arguments; bodies arrive as the JSON text of the
//! validated request. An error with extras travels as 'http:<status>:<code>:<json extra>'.

use super::super::{Arg, Step};
use super::{Ctx, DEFAULT_CONFIG_BODY, Json, Stop, bad, http, parsed, put, s, text};
use crate::js::js_num_str;

const ATTACH_KIND: &str = "attach";
/// Modules that serve several clouds at once (ADR 0012).
const BINDABLE: [&str; 1] = ["pms-site"];
/// Times the attach merge is read and written again when the code or the config moved meanwhile.
const ATTEMPTS: u32 = 3;

fn failx(status: u16, code: &str, extra: Json) -> Stop {
    let mut o = String::new();
    put(&extra, &mut o);
    Step::Fail(format!("http:{status}:{code}:{o}"))
}

fn jstr(x: &str) -> Json {
    Json::Str(x.to_string())
}

fn jnum(x: &str) -> Json {
    Json::Num(x.parse().unwrap_or(0.0))
}

fn strs(xs: &[&str]) -> Json {
    Json::Arr(xs.iter().map(|x| jstr(x)).collect())
}

fn obj(kv: Vec<(&str, Json)>) -> Json {
    Json::Obj(kv.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn dump(j: &Json) -> String {
    let mut o = String::new();
    put(j, &mut o);
    o
}

fn text_of<'a>(j: &'a Json, k: &str) -> &'a str {
    match j.get(k) {
        Some(Json::Str(t)) => t,
        _ => "",
    }
}

fn items<'a>(j: &'a Json, k: &str) -> &'a [Json] {
    match j.get(k) {
        Some(Json::Arr(xs)) => xs,
        _ => &[],
    }
}

fn keys(j: &Json, k: &str) -> Vec<String> {
    match j.get(k) {
        Some(Json::Obj(kv)) => kv.iter().map(|(n, _)| n.clone()).collect(),
        _ => Vec::new(),
    }
}

fn set(kv: &mut Vec<(String, Json)>, k: &str, v: Json) {
    match kv.iter().position(|(n, _)| n == k) {
        Some(i) => kv[i].1 = v,
        None => kv.push((k.to_string(), v)),
    }
}

/// services/attach.ts 'deepMerge': objects merge key by key, anything else in 'patch' replaces.
fn deep_merge(base: Option<&Json>, patch: &[(String, Json)]) -> Json {
    let mut out = match base {
        Some(Json::Obj(kv)) => kv.clone(),
        _ => Vec::new(),
    };
    for (k, v) in patch {
        if k == "__proto__" {
            continue;
        }
        let next = match v {
            Json::Obj(p) => deep_merge(out.iter().find(|(n, _)| n == k).map(|(_, x)| x), p),
            other => other.clone(),
        };
        set(&mut out, k, next);
    }
    Json::Obj(out)
}

/// services/attach.ts 'mergeModules'.
fn merge_modules(body: &Json, modules: &[(String, Json)]) -> Json {
    let mut out = match body {
        Json::Obj(kv) => kv.clone(),
        _ => Vec::new(),
    };
    let merged = deep_merge(
        out.iter().find(|(n, _)| n == "modules").map(|(_, x)| x),
        modules,
    );
    set(&mut out, "modules", merged);
    Json::Obj(out)
}

/// JS 'String.prototype.trim' whitespace.
fn js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

/// The row of table 'demo_modules.json' for 'module', else 400 'unknown_module'.
fn recipe(module: &str) -> Result<Json, Stop> {
    let Some(Json::Arr(rows)) = crate::json::parse(crate::demo_bench::TABLE) else {
        return Err(bad("remoteAttach", "demo table unreadable"));
    };
    match rows.iter().find(|r| text_of(r, "module") == module) {
        Some(r) => Ok(r.clone()),
        None => {
            let names: Vec<&str> = rows.iter().map(|r| text_of(r, "module")).collect();
            Err(failx(
                400,
                "unknown_module",
                obj(vec![("modules", strs(&names))]),
            ))
        }
    }
}

fn not_bindable() -> Stop {
    failx(
        400,
        "module_has_no_bindings",
        obj(vec![("modules", strs(&BINDABLE))]),
    )
}

fn has(j: &Json, k: &str) -> bool {
    matches!(j.get(k), Some(v) if *v != Json::Null)
}

fn setup_of(m: &Json) -> Option<&str> {
    match m.get("setup") {
        Some(Json::Str(t)) => Some(t),
        _ => None,
    }
}

/// Strings of an array field (anything else of it reads as '').
fn str_items<'a>(j: &'a Json, k: &str) -> Vec<&'a str> {
    items(j, k)
        .iter()
        .map(|x| if let Json::Str(t) = x { t.as_str() } else { "" })
        .collect()
}

/// The tool's argv from the options and flags, checked against the module's table row.
fn attach_argv(m: &Json, body: &Json) -> Result<Vec<String>, Stop> {
    let known: Vec<&str> = items(m, "options")
        .iter()
        .map(|o| text_of(o, "flag"))
        .collect();
    let given = keys(body, "options");
    let extra: Vec<&str> = given
        .iter()
        .map(String::as_str)
        .filter(|f| !known.contains(f))
        .collect();
    if !extra.is_empty() {
        return Err(failx(
            400,
            "unknown_option",
            obj(vec![("options", strs(&extra)), ("allowed", strs(&known))]),
        ));
    }
    let value = |f: &str| match body.get("options").and_then(|o| o.get(f)) {
        Some(Json::Str(t)) if !t.is_empty() => Some(t.clone()),
        _ => None,
    };
    let missing: Vec<&str> = items(m, "options")
        .iter()
        .filter(|o| {
            o.get("required") == Some(&Json::Bool(true)) && value(text_of(o, "flag")).is_none()
        })
        .map(|o| text_of(o, "flag"))
        .collect();
    if !missing.is_empty() {
        return Err(failx(
            400,
            "missing_option",
            obj(vec![("options", strs(&missing))]),
        ));
    }
    let allowed: Vec<&str> = items(m, "flags")
        .iter()
        .map(|f| text_of(f, "flag"))
        .collect();
    let flags = str_items(body, "flags");
    let unknown: Vec<&str> = flags
        .iter()
        .copied()
        .filter(|f| !allowed.contains(f))
        .collect();
    if !unknown.is_empty() {
        return Err(failx(
            400,
            "unknown_flag",
            obj(vec![("flags", strs(&unknown)), ("allowed", strs(&allowed))]),
        ));
    }
    let reenroll = body.get("reenroll") == Some(&Json::Bool(true));
    let re_flag = match m.get("reenroll") {
        Some(Json::Str(t)) => Some(t.as_str()),
        _ => None,
    };
    if reenroll && re_flag.is_none() {
        return Err(failx(
            400,
            "reenroll_not_supported",
            obj(vec![("module", jstr(text_of(m, "module")))]),
        ));
    }
    let mut out = Vec::new();
    for o in items(m, "options") {
        let f = text_of(o, "flag");
        if let Some(v) = value(f) {
            out.extend([f.to_string(), v]);
        }
    }
    for f in items(m, "flags") {
        let name = text_of(f, "flag");
        if flags.contains(&name) || (reenroll && re_flag == Some(name)) {
            out.push(name.to_string());
        }
    }
    Ok(out)
}

/// The module's configured files and directories as tool flags (a key that is not one plain line is skipped).
fn dir_argv(m: &Json, config: &Json) -> Vec<String> {
    let Some(module) = config
        .get("modules")
        .and_then(|x| x.get(text_of(m, "module")))
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for d in items(m, "dirs") {
        let Some(Json::Str(raw)) = module.get(text_of(d, "key")) else {
            continue;
        };
        let dir = raw.trim_matches(js_space);
        if dir.is_empty() || dir.encode_utf16().count() > 2048 || dir.contains(['\r', '\n', '\0']) {
            continue;
        }
        out.extend([text_of(d, "flag").to_string(), dir.to_string()]);
    }
    out
}

/// The secret variables, checked against the module's table row.
fn attach_secret(m: &Json, body: &Json) -> Result<(), Stop> {
    let known: Vec<&str> = items(m, "secrets")
        .iter()
        .map(|x| text_of(x, "to"))
        .collect();
    let given = keys(body, "secret");
    let extra: Vec<&str> = given
        .iter()
        .map(String::as_str)
        .filter(|k| !known.contains(k))
        .collect();
    if !extra.is_empty() {
        return Err(failx(
            400,
            "unknown_secret",
            obj(vec![("variables", strs(&extra)), ("allowed", strs(&known))]),
        ));
    }
    let filled = |k: &str| matches!(body.get("secret").and_then(|o| o.get(k)), Some(Json::Str(t)) if !t.is_empty());
    let missing: Vec<&str> = items(m, "secrets")
        .iter()
        .filter(|x| x.get("required") == Some(&Json::Bool(true)) && !filled(text_of(x, "to")))
        .map(|x| text_of(x, "to"))
        .collect();
    if missing.is_empty() {
        Ok(())
    } else {
        Err(failx(
            400,
            "missing_secret",
            obj(vec![("variables", strs(&missing))]),
        ))
    }
}

/// The agent row, 404 when unknown and 409 when revoked.
fn live_agent(c: &mut Ctx<'_>, id: &str) -> Result<Json, Stop> {
    match parsed("remoteAttach", &c.op("getAgent", &[s(id)])?)? {
        Json::Null => Err(http(404, "agent_not_found")),
        row if row.get("revoked_at") != Some(&Json::Null) => Err(http(409, "agent_revoked")),
        row => Ok(row),
    }
}

/// The 'product_links' product of a binding: the default binding keeps the module name.
fn link_product(module: &str, binding: Option<&str>) -> String {
    binding.map_or_else(|| module.to_string(), |b| format!("{module}:{b}"))
}

fn site_of(agent: &Json) -> Option<&str> {
    match agent.get("site_id") {
        Some(Json::Str(t)) => Some(t),
        _ => None,
    }
}

fn opt(x: Option<&str>) -> Arg<'_> {
    x.map_or(Arg::Null, Arg::S)
}

fn argv_json(v: &[String]) -> Json {
    Json::Arr(v.iter().map(|x| jstr(x)).collect())
}

/// The stored config of an agent: (body, version, stored); the default body at version 0 when none.
fn read_config(c: &mut Ctx<'_>, agent: &str, what: &str) -> Result<(Json, f64, bool), Stop> {
    let row = parsed(what, &c.op("getConfig", &[s(agent)])?)?;
    match (row.get("body"), row.get("version")) {
        (Some(Json::Str(t)), Some(Json::Num(v))) => Ok((parsed(what, t)?, *v, true)),
        _ if row == Json::Null => Ok((parsed(what, DEFAULT_CONFIG_BODY)?, 0.0, false)),
        _ => Err(bad(what, "stored config without body or version")),
    }
}

/// Queues the 'attach' command (a[2] is its id, a[3] now) and answers 'command'.
fn queue(
    c: &mut Ctx<'_>,
    a: &[Arg<'_>],
    agent: &str,
    args: &Json,
    secret: &str,
    ttl: &Json,
    tool: &str,
) -> Result<Json, Stop> {
    let ttl = if let Json::Num(n) = ttl { *n } else { 3600.0 };
    let expires = js_num_str(text(a[3]).parse::<f64>().unwrap_or(0.0) + ttl);
    c.op(
        "insertCommand",
        &[
            a[2],
            s(agent),
            s(ATTACH_KIND),
            Arg::Null,
            s(&dump(args)),
            a[3],
            s(&expires),
            s(secret),
        ],
    )?;
    Ok(obj(vec![
        ("id", jstr(text(a[2]))),
        ("tool", jstr(tool)),
        ("expires_at", jnum(&expires)),
    ]))
}

/// 'remoteAttach(agent, body, id, now)': enables the module, records the link, queues the enrol command.
pub(super) fn remote_attach(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    let body = parsed("remoteAttach", text(a[1]))?;
    let m = recipe(text_of(&body, "module"))?;
    let module = text_of(&m, "module");
    let binding = match body.get("binding") {
        Some(Json::Str(b)) => Some(b.as_str()),
        _ => None,
    };
    if (binding.is_some() || has(&body, "ops") || has(&body, "profile"))
        && !BINDABLE.contains(&module)
    {
        return Err(not_bindable());
    }
    if has(&body, "ops") && binding.is_none() {
        return Err(http(400, "ops_need_a_binding"));
    }
    let setup = setup_of(&m);
    let reenroll = body.get("reenroll") == Some(&Json::Bool(true));
    if setup.is_none()
        && (!keys(&body, "secret").is_empty()
            || !keys(&body, "options").is_empty()
            || !items(&body, "flags").is_empty()
            || reenroll)
    {
        return Err(http(400, "module_has_no_enrol_step"));
    }
    let mut argv = Vec::new();
    if setup.is_some() {
        argv = attach_argv(&m, &body)?;
        attach_secret(&m, &body)?;
    }
    let agent = live_agent(c, text(a[0]))?;
    let agent_id = text_of(&agent, "id");
    c.op("clearExpiredSecrets", &[a[3]])?;

    let (base, read, stored) = read_config(c, agent_id, "remoteAttach")?;
    let profile = match body.get("profile") {
        Some(Json::Str(p)) => vec!["--profile".to_string(), p.clone()],
        _ => Vec::new(),
    };
    if let Some(b) = binding {
        argv.extend(["--binding".to_string(), b.to_string()]);
        argv.extend(profile);
        if has(&body, "ops") {
            argv.extend(["--ops".to_string(), str_items(&body, "ops").join(",")]);
        }
    } else {
        argv.extend(dir_argv(&m, &base));
        argv.extend(profile);
    }
    let merged = merge_modules(
        &base,
        &[(module.to_string(), obj(vec![("enabled", Json::Bool(true))]))],
    );
    let version = if dump(&merged) != dump(&base) || !stored {
        c.op("putConfig", &[s(agent_id), s(&dump(&merged)), a[3]])?
    } else {
        js_num_str(read)
    };
    if let Some(Json::Str(ext)) = body.get("external_id") {
        let product = link_product(module, binding);
        let link = [
            s(&product),
            s(ext),
            s(text_of(&agent, "tenant_id")),
            s(agent_id),
            opt(site_of(&agent)),
            a[3],
            s(if reenroll { "1" } else { "0" }),
        ];
        c.op("upsertProductLink", &link)?;
    }
    let command = match setup {
        None => Json::Null,
        Some(tool) => {
            let args = obj(vec![
                ("module", jstr(module)),
                ("tool", jstr(tool)),
                ("argv", argv_json(&argv)),
            ]);
            let secret = dump(body.get("secret").unwrap_or(&Json::Obj(Vec::new())));
            queue(
                c,
                a,
                agent_id,
                &args,
                &secret,
                body.get("ttl_seconds").unwrap_or(&Json::Null),
                tool,
            )?
        }
    };
    Ok(dump(&obj(vec![
        ("agent_id", jstr(agent_id)),
        ("module", jstr(module)),
        ("config_version", jnum(&version)),
        ("command", command),
    ])))
}

/// 'remoteDetach(agent, body, id, now)': drops the binding's links and queues 'enrol --binding NAME --remove'.
pub(super) fn remote_detach(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    let body = parsed("remoteDetach", text(a[1]))?;
    let m = recipe(text_of(&body, "module"))?;
    let module = text_of(&m, "module");
    let binding = text_of(&body, "binding");
    let Some(tool) = setup_of(&m).filter(|_| BINDABLE.contains(&module)) else {
        return Err(not_bindable());
    };
    let agent = live_agent(c, text(a[0]))?;
    let agent_id = text_of(&agent, "id");
    c.op("clearExpiredSecrets", &[a[3]])?;
    c.op(
        "deleteProductLinks",
        &[s(agent_id), s(&link_product(module, Some(binding)))],
    )?;
    let argv = [
        "--binding".to_string(),
        binding.to_string(),
        "--remove".to_string(),
    ];
    let args = obj(vec![
        ("module", jstr(module)),
        ("tool", jstr(tool)),
        ("argv", argv_json(&argv)),
    ]);
    let command = queue(
        c,
        a,
        agent_id,
        &args,
        "{}",
        body.get("ttl_seconds").unwrap_or(&Json::Null),
        tool,
    )?;
    Ok(dump(&obj(vec![
        ("agent_id", jstr(agent_id)),
        ("module", jstr(module)),
        ("binding", jstr(binding)),
        ("command", command),
    ])))
}

/// 'afterAttach(agent, command, id, now)': after a successful 'attach' command, queues 'restart_module' (not for a binding).
pub(super) fn after_attach(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    let cmd = parsed("afterAttach", &c.op("agentCommand", &[a[1], a[0]])?)?;
    if text_of(&cmd, "kind") != ATTACH_KIND {
        return Ok(String::new());
    }
    let args = parsed("afterAttach", text_of(&cmd, "args"))?;
    let Some(Json::Str(module)) = args.get("module") else {
        return Ok(String::new());
    };
    if str_items(&args, "argv").contains(&"--binding") {
        return Ok(String::new());
    }
    let expires = js_num_str(text(a[3]).parse::<f64>().unwrap_or(0.0) + 3600.0);
    let body = dump(&obj(vec![("module", jstr(module))]));
    let row = [
        a[2],
        a[0],
        s("restart_module"),
        s(module),
        s(&body),
        a[3],
        s(&expires),
        Arg::Null,
    ];
    c.op("insertCommand", &row)?;
    Ok(String::new())
}

/// Whether the agent may use the code: 'false' when it already holds it, 'true' when it can claim it, else 403.
fn code_state(code: &Json, agent: &str, now: f64) -> Result<bool, Stop> {
    if code.get("used_by_agent") == Some(&Json::Str(agent.to_string())) {
        return Ok(false);
    }
    let expired = !matches!(code.get("expires_at"), Some(Json::Num(e)) if *e > now);
    if *code == Json::Null
        || code.get("used_at") != Some(&Json::Null)
        || code.get("revoked_at") != Some(&Json::Null)
        || expired
    {
        return Err(http(403, "enroll_code_invalid"));
    }
    Ok(true)
}

/// The 'modules' object of the code's config and whether that config was unreadable.
fn code_modules(code: &Json) -> (Vec<(String, Json)>, bool) {
    let Some(Json::Str(cfg)) = code.get("config") else {
        return (Vec::new(), false);
    };
    match crate::json::parse(cfg) {
        None => (Vec::new(), true),
        Some(j) => match j.get("modules") {
            Some(Json::Obj(kv)) => (kv.clone(), false),
            _ => (Vec::new(), false),
        },
    }
}

/// 'attachPrepare(agent, hash, now)': the code row, whether it is claimed now, and the modules it carries.
pub(super) fn prepare(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    let code = parsed("attachPrepare", &c.op("findCodeByHash", &[a[1]])?)?;
    let now = text(a[2]).parse::<f64>().unwrap_or(0.0);
    let claim = code_state(&code, text(a[0]), now)?;
    let (modules, unreadable) = code_modules(&code);
    let attached: Vec<&str> = modules.iter().map(|(k, _)| k.as_str()).collect();
    Ok(dump(&obj(vec![
        ("code", code.clone()),
        ("claim", Json::Bool(claim)),
        ("modules", Json::Obj(modules.clone())),
        ("attached", strs(&attached)),
        ("unreadable", Json::Bool(unreadable)),
    ])))
}

/// The product link a product-minted code (tenant '<product>-<external id>') asks for.
fn link_for(code: &Json) -> Option<(String, String)> {
    let Some(Json::Str(product)) = code.get("minted_by") else {
        return None;
    };
    let ext = text_of(code, "tenant_id").strip_prefix(&format!("{product}-"))?;
    (!ext.is_empty()).then(|| (product.clone(), ext.to_string()))
}

/// 'attachCommit(agent, tenant, site, code, claim, modules, now)': merges the modules into the config and writes
/// it with the claim and the link in one batch; a lost race re-reads, up to 3 attempts, then 409 'attach_conflict'.
pub(super) fn commit(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    let agent = text(a[0]);
    let mut code = parsed("attachCommit", text(a[3]))?;
    let mut claim = text(a[4]) == "1";
    let Json::Obj(modules) = parsed("attachCommit", text(a[5]))? else {
        return Err(bad("attachCommit", "modules is not an object"));
    };
    let now = text(a[6]).parse::<f64>().unwrap_or(0.0);
    for attempt in 1.. {
        let (base, version, _) = read_config(c, agent, "attachCommit")?;
        let merged = merge_modules(&base, &modules);
        let changed = dump(&merged) != dump(&base);
        let link = link_for(&code);
        let mut written = None;
        let ok = if !claim && !changed && link.is_none() {
            true
        } else {
            let (product, ext) = link
                .as_ref()
                .map_or((None, None), |l| (Some(l.0.as_str()), Some(l.1.as_str())));
            let body = dump(&merged);
            let ver = js_num_str(version);
            let args = [
                s(text_of(&code, "id")),
                s(agent),
                s(if claim { "1" } else { "0" }),
                s(&ver),
                if changed { s(&body) } else { Arg::Null },
                opt(product),
                opt(ext),
                if link.is_some() { a[1] } else { Arg::Null },
                if link.is_some() { a[2] } else { Arg::Null },
                a[6],
            ];
            let results = parsed("attachCommit", &c.op("writeAttach", &args)?)?;
            let at = if !changed {
                None
            } else if claim {
                Some(1)
            } else {
                Some(0)
            };
            if let Some(Json::Arr(rs)) = at.and_then(|i| {
                if let Json::Arr(r) = &results {
                    r.get(i)
                } else {
                    None
                }
            }) && let Some(Json::Num(v)) = rs.first().and_then(|r| r.get("version"))
            {
                written = Some(*v);
            }
            let claimed = matches!(&results, Json::Arr(r) if r.first() == Some(&Json::Num(1.0)));
            if claim {
                claimed
            } else {
                !changed || written.is_some()
            }
        };
        if ok {
            let config = match written {
                Some(v) if changed => obj(vec![("version", Json::Num(v)), ("body", merged)]),
                _ => obj(vec![("version", Json::Num(version)), ("body", base)]),
            };
            return Ok(dump(&config));
        }
        if attempt >= ATTEMPTS {
            return Err(http(409, "attach_conflict"));
        }
        code = parsed(
            "attachCommit",
            &c.op("findCodeById", &[s(text_of(&code, "id"))])?,
        )?;
        claim = code_state(&code, agent, now)?;
    }
    unreachable!("the loop returns or fails at the last attempt")
}

#[cfg(test)]
mod tests {
    use super::super::super::{Arg, Step, step_args};

    fn run(name: &str, args: &[Arg<'_>], results: &[&str]) -> String {
        match step_args(name, args, results).expect("op") {
            Step::Need(s) | Step::Batch(s) => {
                format!(
                    "N {}",
                    s[0].sql
                        .split_whitespace()
                        .take(4)
                        .collect::<Vec<_>>()
                        .join(" ")
                )
            }
            Step::Done(r) => format!("D {r}"),
            Step::Fail(m) => format!("E {m}"),
        }
    }

    const CODE: &str = r#"{"id":"c1","tenant_id":"p-x","minted_by":null,"used_by_agent":null,"used_at":null,"revoked_at":null,"expires_at":9999,"config":"{\"modules\":{\"speaker\":{\"enabled\":true}}}"}"#;

    #[test]
    fn prepare_refuses_unknown_used_and_expired_codes() {
        let a = [Arg::S("a1"), Arg::S("h"), Arg::S("100")];
        assert_eq!(
            run("attachPrepare", &a, &[]),
            "N SELECT * FROM enroll_codes"
        );
        assert_eq!(
            run("attachPrepare", &a, &["null"]),
            "E http:403:enroll_code_invalid"
        );
        let used = CODE.replace("\"used_at\":null", "\"used_at\":5");
        assert_eq!(
            run("attachPrepare", &a, &[&used]),
            "E http:403:enroll_code_invalid"
        );
        let late = [Arg::S("a1"), Arg::S("h"), Arg::S("10000")];
        assert_eq!(
            run("attachPrepare", &late, &[CODE]),
            "E http:403:enroll_code_invalid"
        );
    }

    #[test]
    fn prepare_answers_modules_and_flags_an_unreadable_config() {
        let a = [Arg::S("a1"), Arg::S("h"), Arg::S("100")];
        let r = run("attachPrepare", &a, &[CODE]);
        assert!(
            r.contains("\"claim\":true") && r.contains("\"attached\":[\"speaker\"]"),
            "{r}"
        );
        assert!(r.contains("\"unreadable\":false"), "{r}");
        let bad = CODE.replace(
            "{\\\"modules\\\":{\\\"speaker\\\":{\\\"enabled\\\":true}}}",
            "{nope",
        );
        let r = run("attachPrepare", &a, &[&bad]);
        assert!(
            r.contains("\"unreadable\":true") && r.contains("\"attached\":[]"),
            "{r}"
        );
        let held = CODE.replace("\"used_by_agent\":null", "\"used_by_agent\":\"a1\"");
        assert!(run("attachPrepare", &a, &[&held]).contains("\"claim\":false"));
    }

    #[test]
    fn commit_gives_up_with_attach_conflict_after_three_lost_races() {
        let a = [
            Arg::S("a1"),
            Arg::S("t1"),
            Arg::Null,
            Arg::S(CODE),
            Arg::S("1"),
            Arg::S("{\"speaker\":{\"enabled\":true}}"),
            Arg::S("100"),
        ];
        let cfg = "{\"version\":2,\"body\":\"{}\"}";
        let lost = "0";
        assert_eq!(run("attachCommit", &a, &[]), "N SELECT * FROM configs");
        let mut res: Vec<&str> = Vec::new();
        for _ in 0..2 {
            res.extend([cfg, lost, "[]", CODE]);
        }
        res.extend([cfg, lost, "[]"]);
        assert_eq!(run("attachCommit", &a, &res), "E http:409:attach_conflict");
    }

    #[test]
    fn remote_attach_rejects_unknown_modules_and_missing_agents() {
        let body = "{\"module\":\"nope\",\"secret\":{},\"options\":{},\"flags\":[],\"reenroll\":false,\"ttl_seconds\":3600}";
        let a = [Arg::S("a1"), Arg::S(body), Arg::S("id"), Arg::S("100")];
        assert!(run("remoteAttach", &a, &[]).starts_with("E http:400:unknown_module:"));
        let b = body.replace("nope", "speaker");
        let a2 = [Arg::S("a1"), Arg::S(&b), Arg::S("id"), Arg::S("100")];
        assert_eq!(run("remoteAttach", &a2, &[]), "N SELECT * FROM agents");
        assert_eq!(
            run("remoteAttach", &a2, &["null"]),
            "E http:404:agent_not_found"
        );
        let revoked = "{\"id\":\"a1\",\"revoked_at\":5}";
        assert_eq!(
            run("remoteAttach", &a2, &[revoked]),
            "E http:409:agent_revoked"
        );
    }
}
