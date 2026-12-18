//! RT-3936 S4-S7: the hub-held launcher config. The verbs patch the agent's config (the `launcher` section, the
//! modules, the channel override) and queue `apply_config`; the fleet default and adopt give a 2.x agent without a
//! `launcher` section the default one; the view reads the launcher fields of a heartbeat and computes the drift.
//! Every op answers errors as `http:<status>:<code>` (see the parent module).

use super::super::{Arg, json_str};
use super::{Ctx, Json, Stop, http, json, parsed, patch_body, put, s, text};

const FLAGS: [&str; 3] = ["payload_updates", "launcher_updates", "content_updates"];
/// What a 2.x agent without a launcher section is given: payload updates only (ADR 0016 keeps the rest off).
const DEFAULT_LAUNCHER: &str = "{\"launcher\":{\"payload_updates\":true,\"launcher_updates\":false,\"content_updates\":false}}";
/// How long a queued `apply_config` stays deliverable, in seconds.
const APPLY_TTL: f64 = 3600.0;

fn invalid(code: &str) -> Stop {
    http(400, code)
}

fn obj(kv: Vec<(&str, Json)>) -> Json {
    Json::Obj(kv.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

fn render(j: &Json) -> String {
    let mut out = String::new();
    put(j, &mut out);
    out
}

/// The agent row; 404 when unknown, 409 when revoked.
fn live_agent(c: &mut Ctx<'_>, agent: &str) -> Result<Json, Stop> {
    let row = parsed("launcher", &c.op("getAgent", &[s(agent)])?)?;
    match row.get("revoked_at") {
        None => Err(http(404, "agent_not_found")),
        Some(Json::Null) => Ok(row),
        Some(_) => Err(http(409, "agent_revoked")),
    }
}

/// The flags of a verb body as a `launcher` merge patch. `launcher_updates:true` needs `confirm:true` (ADR 0016).
fn flag_patch(body: &[(String, Json)], extra: &[&str]) -> Result<Vec<(String, Json)>, Stop> {
    let mut flags = Vec::new();
    let mut confirm = false;
    for (k, v) in body {
        match (k.as_str(), v) {
            ("confirm", Json::Bool(b)) => confirm = *b,
            (name, Json::Bool(_)) if FLAGS.contains(&name) && (extra.is_empty() || extra.contains(&name)) => flags.push((k.clone(), v.clone())),
            (name, _) if FLAGS.contains(&name) || name == "confirm" => return Err(invalid("invalid_flag")),
            _ => return Err(invalid("unknown_key")),
        }
    }
    if flags.iter().any(|(k, v)| k == "launcher_updates" && *v == Json::Bool(true)) && !confirm {
        return Err(invalid("confirm_required"));
    }
    Ok(flags)
}

fn module_name(body: &[(String, Json)]) -> Result<&str, Stop> {
    let Some((_, Json::Str(m))) = body.iter().find(|(k, _)| k == "module") else {
        return Err(invalid("invalid_module"));
    };
    let mut chars = m.chars();
    let head = chars.next().is_some_and(|ch| ch.is_ascii_alphanumeric());
    if !head || m.len() > 64 || !chars.all(|ch| ch.is_ascii_alphanumeric() || "_.-".contains(ch)) {
        return Err(invalid("invalid_module"));
    }
    Ok(m)
}

/// What a verb changes: a config merge patch, or the channel override (`Some`, the new value or `null`).
enum Change {
    Patch(Vec<(String, Json)>),
    Channel(Option<String>),
}

fn change_of(verb: &str, body: &[(String, Json)]) -> Result<Change, Stop> {
    let section = |flags: Vec<(String, Json)>| Change::Patch(vec![("launcher".to_string(), Json::Obj(flags))]);
    match verb {
        "enable_updates" => {
            let mut flags = flag_patch(body, &["payload_updates", "content_updates"])?;
            if flags.is_empty() {
                flags.push(("payload_updates".into(), Json::Bool(true)));
            }
            Ok(section(flags))
        }
        "set_launcher_config" => {
            let flags = flag_patch(body, &[])?;
            if flags.is_empty() {
                return Err(invalid("empty_patch"));
            }
            Ok(section(flags))
        }
        "set_channel" => match body {
            [(k, Json::Null)] if k == "channel" => Ok(Change::Channel(None)),
            [(k, Json::Str(v))] if k == "channel" && (v == "canary" || v == "stable") => Ok(Change::Channel(Some(v.clone()))),
            _ => Err(invalid("invalid_channel")),
        },
        "install_module" | "remove_module" => {
            let m = module_name(body)?;
            let mut cfg = Vec::new();
            for (k, v) in body {
                match (k.as_str(), v) {
                    ("module", _) => {}
                    ("config", Json::Obj(kv)) if verb == "install_module" => cfg = kv.clone(),
                    _ => return Err(invalid("unknown_key")),
                }
            }
            cfg.retain(|(k, _)| k != "enabled");
            cfg.push(("enabled".into(), Json::Bool(verb == "install_module")));
            Ok(Change::Patch(vec![("modules".to_string(), obj(vec![(m, Json::Obj(cfg))]))]))
        }
        _ => Err(http(404, "unknown_verb")),
    }
}

/// `launcherVerb(agent, verb, body, command_id, now)`: validates, patches, queues `apply_config`; answers
/// {config_version, command_id} (+ channel_override for `set_channel`).
pub(super) fn verb(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    let (agent, name) = (text(a[0]), text(a[1]));
    let Some(Json::Obj(body)) = json::parse(text(a[2])) else {
        return Err(invalid("invalid_body"));
    };
    let change = change_of(name, &body)?;
    live_agent(c, agent)?;
    let mut extra = String::new();
    let version = match change {
        Change::Patch(p) => patch_body(c, agent, p, a[4])?,
        Change::Channel(ch) => {
            let v = ch.as_deref().map_or(Arg::Null, Arg::S);
            c.op("setChannelOverride", &[s(agent), v])?;
            extra.push_str(",\"channel_override\":");
            put(&ch.map_or(Json::Null, Json::Str), &mut extra);
            config_version(c, agent)?
        }
    };
    let id = enqueue(c, agent, text(a[3]), &version, a[4])?;
    Ok(format!("{{\"config_version\":{version},\"command_id\":{id}{extra}}}"))
}

fn config_version(c: &mut Ctx<'_>, agent: &str) -> Result<String, Stop> {
    let row = parsed("launcher", &c.op("getConfig", &[s(agent)])?)?;
    Ok(match row.get("version") {
        Some(Json::Num(n)) => crate::js::js_num_str(*n),
        _ => "0".into(),
    })
}

/// Queues `apply_config` for `config_version`; answers the command id as JSON text.
fn enqueue(c: &mut Ctx<'_>, agent: &str, id: &str, version: &str, now: Arg<'_>) -> Result<String, Stop> {
    let at = crate::js::js_to_number(text(now));
    let args = format!("{{\"config_version\":{version}}}");
    let (created, expires) = (crate::js::js_num_str(at), crate::js::js_num_str(at + APPLY_TTL));
    c.op("insertCommand", &[s(id), s(agent), s("apply_config"), Arg::Null, s(&args), s(&created), s(&expires), Arg::Null])?;
    let mut out = String::new();
    json_str(id, &mut out);
    Ok(out)
}

/// The `launcher` section of a stored config row, if any.
fn stored_launcher(row: &Json) -> Result<Option<Json>, Stop> {
    let Some(Json::Str(t)) = row.get("body") else { return Ok(None) };
    Ok(parsed("launcher", t)?.get("launcher").filter(|l| matches!(l, Json::Obj(_))).cloned())
}

/// Whether a hold covers the tenant or site of an agent row for `product`.
fn held(c: &mut Ctx<'_>, row: &Json, product: Arg<'_>) -> Result<bool, Stop> {
    let key = |k: &str| match row.get(k) {
        Some(Json::Str(t)) => t.clone(),
        _ => String::new(),
    };
    Ok(c.op("isHeld", &[s(&key("tenant_id")), s(&key("site_id")), product])? != "0")
}

/// `launcherDefault(agent, product, now)`: the fleet default for a 2.x agent whose config has no `launcher`
/// section. A held tenant or site is left alone. Answers `1` when it wrote the section, `0` otherwise.
pub(super) fn fleet_default(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    let agent = text(a[0]);
    let row = live_agent(c, agent)?;
    let cfg = parsed("launcher", &c.op("getConfig", &[s(agent)])?)?;
    if stored_launcher(&cfg)?.is_some() {
        return Ok("0".into());
    }
    if held(c, &row, a[1])? {
        return Ok("0".into());
    }
    let Json::Obj(patch) = parsed("launcher", DEFAULT_LAUNCHER)? else { return Ok("0".into()) };
    patch_body(c, agent, patch, a[2])?;
    Ok("1".into())
}

/// `launcherAdopt(agent_ids, command_ids, now)`: the default section for each listed agent that has none, with an
/// `apply_config` queued. Answers a list of {agent_id, status, config_version?, command_id?}; status is `adopted`,
/// `already_set`, `held` (a hold covers its tenant or site, as for the fleet default), `agent_not_found` or
/// `agent_revoked`. A repeated id is answered once.
pub(super) fn adopt(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    let (Json::Arr(ids), Json::Arr(cmds)) = (parsed("launcherAdopt", text(a[0]))?, parsed("launcherAdopt", text(a[1]))?) else {
        return Err(invalid("invalid_body"));
    };
    let mut seen: Vec<&str> = Vec::new();
    let mut out = Vec::new();
    for (i, id) in ids.iter().enumerate() {
        let (Json::Str(id), Some(Json::Str(cmd))) = (id, cmds.get(i)) else { return Err(invalid("invalid_body")) };
        if seen.contains(&id.as_str()) {
            continue;
        }
        seen.push(id);
        let status = |st: &str| vec![("agent_id", Json::Str(id.clone())), ("status", Json::Str(st.into()))];
        let row = parsed("launcherAdopt", &c.op("getAgent", &[s(id)])?)?;
        let entry = match row.get("revoked_at") {
            None => status("agent_not_found"),
            Some(Json::Null) => {
                let cfg = parsed("launcherAdopt", &c.op("getConfig", &[s(id)])?)?;
                if stored_launcher(&cfg)?.is_some() {
                    let mut e = status("already_set");
                    e.push(("config_version", Json::Num(crate::js::js_to_number(&config_version(c, id)?))));
                    e
                } else if held(c, &row, s("dl-agent"))? {
                    status("held")
                } else {
                    let Json::Obj(patch) = parsed("launcherAdopt", DEFAULT_LAUNCHER)? else { continue };
                    let version = patch_body(c, id, patch, a[2])?;
                    enqueue(c, id, cmd, &version, a[2])?;
                    let mut e = status("adopted");
                    e.push(("config_version", Json::Num(crate::js::js_to_number(&version))));
                    e.push(("command_id", Json::Str(cmd.clone())));
                    e
                }
            }
            Some(_) => status("agent_revoked"),
        };
        out.push(obj(entry));
    }
    Ok(render(&Json::Arr(out)))
}

fn flag(section: Option<&Json>, name: &str) -> bool {
    section.and_then(|l| l.get(name)) == Some(&Json::Bool(true))
}

/// `launcherView(agent, heartbeat_body)`: {launcher_version, payload_version, launcher_cfg, launcher_drift} of the
/// agent's last heartbeat (all null for an agent that sent none). Drift is `true` when the launcher's applied config
/// version or a flag differs from the hub-held one (a flag the hub does not hold reads `false`) or when it reports an
/// error, `null` when it reports no `launcher_cfg`.
pub(super) fn view(c: &mut Ctx<'_>, a: &[Arg<'_>]) -> Result<String, Stop> {
    let hb = match a[1] {
        Arg::S(t) => json::parse(t).unwrap_or(Json::Null),
        Arg::Null => Json::Null,
    };
    let string = |k: &str| match hb.get(k) {
        Some(Json::Str(v)) => Json::Str(v.clone()),
        _ => Json::Null,
    };
    let cfg = hb.get("launcher_cfg").filter(|v| matches!(v, Json::Obj(_)));
    let drift = match cfg {
        None => Json::Null,
        Some(cfg) => {
            let row = parsed("launcherView", &c.op("getConfig", &[s(text(a[0]))])?)?;
            let held = stored_launcher(&row)?;
            let version = match row.get("version") {
                Some(Json::Num(n)) => *n,
                _ => 0.0,
            };
            let behind = cfg.get("applied_version") != Some(&Json::Num(version));
            let flags = FLAGS.iter().any(|f| flag(Some(cfg), f) != flag(held.as_ref(), f));
            let failed = !matches!(cfg.get("error"), None | Some(Json::Null));
            Json::Bool(behind || flags || failed)
        }
    };
    Ok(render(&obj(vec![
        ("launcher_version", string("launcher_version")),
        ("payload_version", string("payload_version")),
        ("launcher_cfg", cfg.cloned().unwrap_or(Json::Null)),
        ("launcher_drift", drift),
    ])))
}

#[cfg(test)]
mod tests {
    use super::super::super::{Param, Step, step};
    use super::json_str;
    use std::collections::HashMap;

    /// A fake D1 for the statements the launcher ops run: agents, configs (version + body), holds and commands.
    #[derive(Default)]
    struct Db {
        agents: HashMap<String, String>,
        cfg: HashMap<String, (u32, String)>,
        held: bool,
        /// Concurrent config writes still to land before the next compare-and-set.
        races: u32,
        commands: Vec<Vec<Param>>,
        channels: Vec<Vec<Param>>,
    }

    fn txt(p: &Param) -> String {
        match p {
            Param::Text(t) | Param::Num(t) => t.clone(),
            Param::Null => String::new(),
        }
    }

    impl Db {
        fn agent(mut self, id: &str, revoked: bool) -> Self {
            let at = if revoked { "5" } else { "null" };
            self.agents.insert(id.into(), format!("{{\"id\":\"{id}\",\"tenant_id\":\"t\",\"site_id\":\"s\",\"revoked_at\":{at}}}"));
            self
        }
        fn config(mut self, id: &str, version: u32, body: &str) -> Self {
            self.cfg.insert(id.into(), (version, body.into()));
            self
        }
        fn answer(&mut self, sql: &str, p: &[Param]) -> String {
            let id = p.first().map(txt).unwrap_or_default();
            if sql.starts_with("SELECT * FROM agents") {
                self.agents.get(&id).cloned().unwrap_or_else(|| "null".into())
            } else if sql.starts_with("SELECT * FROM configs") {
                self.cfg.get(&id).map_or("null".into(), |(v, b)| {
                    let mut body = String::new();
                    json_str(b, &mut body);
                    format!("{{\"agent_id\":\"{id}\",\"version\":{v},\"body\":{body}}}")
                })
            } else if sql.starts_with("INSERT INTO configs") {
                let cur = |db: &Self| db.cfg.get(&id).map_or(0, |c| c.0);
                if self.races > 0 {
                    self.races -= 1;
                    self.cfg.insert(id.clone(), (cur(self) + 1, "{\"other\":true}".into()));
                }
                if txt(&p[3]) != cur(self).to_string() {
                    return "null".into();
                }
                let v = cur(self) + 1;
                self.cfg.insert(id, (v, txt(&p[1])));
                format!("{{\"version\":{v}}}")
            } else if sql.starts_with("INSERT INTO commands") {
                self.commands.push(p.to_vec());
                "1".into()
            } else if sql.starts_with("UPDATE agents SET channel_override") {
                self.channels.push(p.to_vec());
                "1".into()
            } else if sql.contains("FROM tenant_holds") {
                if self.held { "{\"ok\":1}" } else { "null" }.into()
            } else {
                panic!("unexpected statement {sql}")
            }
        }
        fn run(&mut self, name: &str, args: &[&str]) -> String {
            let mut results: Vec<String> = Vec::new();
            loop {
                let seen: Vec<&str> = results.iter().map(String::as_str).collect();
                match step(name, args, &seen).expect("op") {
                    Step::Need(s) | Step::Batch(s) => {
                        for st in s {
                            let r = self.answer(&st.sql, &st.params);
                            results.push(r);
                        }
                    }
                    Step::Done(r) => return r,
                    Step::Fail(m) => return format!("E {m}"),
                }
            }
        }
        fn body(&self, id: &str) -> String {
            self.cfg[id].1.clone()
        }
    }

    const BASE: &str = "{\"modules\":{},\"log_level\":\"info\"}";

    fn verb(db: &mut Db, name: &str, body: &str) -> String {
        db.run("launcherVerb", &["a", name, body, "cmd1", "100"])
    }

    #[test]
    fn enable_updates_patches_the_launcher_section_bumps_the_version_and_queues_apply_config() {
        let mut db = Db::default().agent("a", false).config("a", 3, BASE);
        assert_eq!(verb(&mut db, "enable_updates", "{}"), "{\"config_version\":4,\"command_id\":\"cmd1\"}");
        assert_eq!(db.body("a"), "{\"modules\":{},\"log_level\":\"info\",\"launcher\":{\"payload_updates\":true}}");
        let want = ["cmd1", "a", "apply_config", "", "{\"config_version\":4}", "100", "3700", ""];
        assert_eq!(db.commands.len(), 1);
        assert_eq!(db.commands[0].iter().map(txt).collect::<Vec<_>>(), want);
        // a flag is taken as sent; launcher_updates is not an enable_updates flag.
        verb(&mut db, "enable_updates", "{\"content_updates\":true,\"payload_updates\":false}");
        assert!(db.body("a").contains("\"launcher\":{\"payload_updates\":false,\"content_updates\":true}"));
        assert_eq!(verb(&mut db, "enable_updates", "{\"launcher_updates\":true,\"confirm\":true}"), "E http:400:invalid_flag");
    }

    #[test]
    fn set_launcher_config_refuses_launcher_updates_without_confirm() {
        let mut db = Db::default().agent("a", false).config("a", 3, BASE);
        for (body, code) in [
            ("{\"launcher_updates\":true}", "confirm_required"),
            ("{\"launcher_updates\":true,\"confirm\":false}", "confirm_required"),
            ("{}", "empty_patch"),
            ("{\"confirm\":true}", "empty_patch"),
            ("{\"payload_updates\":\"yes\"}", "invalid_flag"),
            ("{\"bogus\":1}", "unknown_key"),
            ("[1]", "invalid_body"),
            ("not json", "invalid_body"),
        ] {
            assert_eq!(verb(&mut db, "set_launcher_config", body), format!("E http:400:{code}"), "{body}");
        }
        assert_eq!((db.body("a"), db.commands.len()), (BASE.to_string(), 0));
        let ok = verb(&mut db, "set_launcher_config", "{\"launcher_updates\":true,\"confirm\":true,\"content_updates\":false}");
        assert_eq!(ok, "{\"config_version\":4,\"command_id\":\"cmd1\"}");
        assert!(db.body("a").ends_with("\"launcher\":{\"launcher_updates\":true,\"content_updates\":false}}"));
        // launcher_updates:false needs no confirm.
        assert!(verb(&mut db, "set_launcher_config", "{\"launcher_updates\":false}").starts_with("{\"config_version\":5"));
    }

    #[test]
    fn set_channel_sets_the_override_and_answers_it_with_the_current_version() {
        let mut db = Db::default().agent("a", false).config("a", 3, BASE);
        assert_eq!(
            verb(&mut db, "set_channel", "{\"channel\":\"canary\"}"),
            "{\"config_version\":3,\"command_id\":\"cmd1\",\"channel_override\":\"canary\"}"
        );
        assert_eq!(db.channels[0], [Param::Text("a".into()), Param::Text("canary".into())]);
        assert!(verb(&mut db, "set_channel", "{\"channel\":null}").ends_with("\"channel_override\":null}"));
        assert_eq!(db.channels[1][1], Param::Null);
        for body in ["{}", "{\"channel\":\"nightly\"}", "{\"channel\":1}", "{\"channel\":null,\"x\":1}"] {
            assert_eq!(verb(&mut db, "set_channel", body), "E http:400:invalid_channel", "{body}");
        }
        assert_eq!((db.channels.len(), db.commands.len(), db.cfg["a"].0), (2, 2, 3));
    }

    #[test]
    fn modules_are_enabled_with_their_config_and_disabled_by_remove() {
        let mut db = Db::default().agent("a", false).config("a", 1, "{\"modules\":{\"pda-sync\":{\"enabled\":false,\"keep\":1}}}");
        verb(&mut db, "install_module", "{\"module\":\"pda-sync\",\"config\":{\"x\":2,\"enabled\":false}}");
        assert_eq!(db.body("a"), "{\"modules\":{\"pda-sync\":{\"enabled\":true,\"keep\":1,\"x\":2}}}");
        verb(&mut db, "install_module", "{\"module\":\"checkin\"}");
        assert!(db.body("a").contains("\"checkin\":{\"enabled\":true}"));
        verb(&mut db, "remove_module", "{\"module\":\"pda-sync\"}");
        assert!(db.body("a").contains("\"pda-sync\":{\"enabled\":false,\"keep\":1,\"x\":2}"));
        assert_eq!(db.cfg["a"].0, 4);
        for (name, body) in [
            ("install_module", "{}"),
            ("install_module", "{\"module\":\"../x\"}"),
            ("install_module", "{\"module\":\"\"}"),
            ("install_module", "{\"module\":7}"),
            ("remove_module", "{\"module\":\"a b\"}"),
            ("remove_module", "{\"module\":\"m\",\"config\":{}}"),
        ] {
            assert!(verb(&mut db, name, body).starts_with("E http:400:"), "{name} {body}");
        }
        assert_eq!((db.cfg["a"].0, db.commands.len()), (4, 3));
    }

    #[test]
    fn verbs_need_a_live_agent_and_leave_everything_alone_otherwise() {
        let mut db = Db::default().agent("rev", true).config("rev", 2, BASE);
        let ghost = db.run("launcherVerb", &["ghost", "enable_updates", "{}", "c", "1"]);
        assert_eq!(ghost, "E http:404:agent_not_found");
        let rev = db.run("launcherVerb", &["rev", "enable_updates", "{}", "c", "1"]);
        assert_eq!(rev, "E http:409:agent_revoked");
        assert_eq!(db.run("launcherVerb", &["rev", "nope", "{}", "c", "1"]), "E http:404:unknown_verb");
        assert_eq!((db.body("rev"), db.cfg["rev"].0, db.commands.len()), (BASE.to_string(), 2, 0));
    }

    #[test]
    fn fleet_default_writes_once_and_skips_held_agents() {
        let mut db = Db::default().agent("a", false);
        let default = "\"launcher\":{\"payload_updates\":true,\"launcher_updates\":false,\"content_updates\":false}";
        assert_eq!(db.run("launcherDefault", &["a", "dl-agent", "100"]), "1");
        assert_eq!(db.body("a"), format!("{{\"modules\":{{}},\"log_level\":\"info\",{default}}}"));
        assert_eq!(db.cfg["a"].0, 1);
        // second beat: the section exists, nothing is written.
        assert_eq!(db.run("launcherDefault", &["a", "dl-agent", "101"]), "0");
        assert_eq!(db.cfg["a"].0, 1);
        // an operator's section (even all false) is kept.
        let mut db = Db::default().agent("a", false).config("a", 7, "{\"launcher\":{\"payload_updates\":false}}");
        assert_eq!(db.run("launcherDefault", &["a", "dl-agent", "100"]), "0");
        assert_eq!(db.cfg["a"].0, 7);
        // held tenant: untouched, and no config is created.
        let mut db = Db { held: true, ..Db::default().agent("a", false) };
        assert_eq!(db.run("launcherDefault", &["a", "dl-agent", "100"]), "0");
        assert!(db.cfg.is_empty());
    }

    #[test]
    fn adopt_reports_each_agent_and_is_idempotent() {
        let mut db = Db::default()
            .agent("a", false)
            .agent("b", false)
            .config("b", 6, "{\"launcher\":{\"payload_updates\":true}}")
            .agent("rev", true);
        let ids = "[\"a\",\"b\",\"ghost\",\"rev\",\"a\"]";
        let cmds = "[\"c1\",\"c2\",\"c3\",\"c4\",\"c5\"]";
        let want = "[{\"agent_id\":\"a\",\"status\":\"adopted\",\"config_version\":1,\"command_id\":\"c1\"},\
{\"agent_id\":\"b\",\"status\":\"already_set\",\"config_version\":6},\
{\"agent_id\":\"ghost\",\"status\":\"agent_not_found\"},\
{\"agent_id\":\"rev\",\"status\":\"agent_revoked\"}]";
        assert_eq!(db.run("launcherAdopt", &[ids, cmds, "100"]), want);
        assert_eq!(db.commands.len(), 1);
        assert!(db.body("a").contains("\"payload_updates\":true"));
        let again = db.run("launcherAdopt", &[ids, cmds, "101"]);
        assert!(again.starts_with("[{\"agent_id\":\"a\",\"status\":\"already_set\",\"config_version\":1}"), "{again}");
        assert_eq!((db.commands.len(), db.cfg["a"].0), (1, 1));
        assert_eq!(db.run("launcherAdopt", &["{}", cmds, "1"]), "E http:400:invalid_body");
        assert_eq!(db.run("launcherAdopt", &["[\"a\"]", "[]", "1"]), "E http:400:invalid_body");
    }

    #[test]
    fn adopt_skips_a_held_tenant_unless_it_already_has_the_section() {
        let mut db = Db::default().agent("h", false).agent("s", false).config("s", 2, "{\"launcher\":{}}");
        db.held = true;
        let want = "[{\"agent_id\":\"h\",\"status\":\"held\"},{\"agent_id\":\"s\",\"status\":\"already_set\",\"config_version\":2}]";
        assert_eq!(db.run("launcherAdopt", &["[\"h\",\"s\"]", "[\"c1\",\"c2\"]", "100"]), want);
        assert_eq!((db.commands.len(), db.cfg.contains_key("h")), (0, false));
    }

    #[test]
    fn a_lost_update_is_merged_again_and_a_lasting_race_answers_409() {
        let mut db = Db::default().agent("a", false).config("a", 1, BASE);
        db.races = 1;
        assert_eq!(verb(&mut db, "enable_updates", "{}"), "{\"config_version\":3,\"command_id\":\"cmd1\"}");
        // the concurrent write survives, ours is merged onto it.
        assert_eq!(db.body("a"), "{\"other\":true,\"launcher\":{\"payload_updates\":true}}");
        db.races = 3;
        assert_eq!(verb(&mut db, "enable_updates", "{}"), "E http:409:config_conflict");
        assert_eq!((db.cfg["a"].0, db.commands.len()), (6, 1));
    }

    #[test]
    fn view_computes_the_drift_against_the_hub_held_config() {
        let held = "{\"launcher\":{\"payload_updates\":true,\"launcher_updates\":false,\"content_updates\":false}}";
        let mut db = Db::default().agent("a", false).config("a", 5, held);
        let cfg = |applied: u32, p: bool, extra: &str| {
            format!("{{\"launcher_version\":\"2.0.3\",\"payload_version\":\"1.4.0\",\"launcher_cfg\":{{\"applied_version\":{applied},\"payload_updates\":{p},\"launcher_updates\":false,\"content_updates\":false{extra}}}}}")
        };
        let tail = |drift: &str| format!("\"launcher_drift\":{drift}}}");
        let view = |db: &mut Db, hb: &str| db.run("launcherView", &["a", hb]);
        assert!(view(&mut db, &cfg(5, true, "")).ends_with(&tail("false")));
        assert!(view(&mut db, &cfg(4, true, "")).ends_with(&tail("true")), "older applied version");
        assert!(view(&mut db, &cfg(5, false, "")).ends_with(&tail("true")), "a flag differs");
        assert!(view(&mut db, &cfg(5, true, ",\"error\":\"bad json\"")).ends_with(&tail("true")), "launcher error");
        assert!(view(&mut db, &cfg(5, true, ",\"error\":null")).ends_with(&tail("false")));
        let first = view(&mut db, &cfg(5, true, ""));
        assert!(first.starts_with("{\"launcher_version\":\"2.0.3\",\"payload_version\":\"1.4.0\",\"launcher_cfg\":{\"applied_version\":5,"), "{first}");
        // no launcher_cfg (1.x agent, no heartbeat): everything null.
        let none = "{\"launcher_version\":null,\"payload_version\":null,\"launcher_cfg\":null,\"launcher_drift\":null}";
        assert_eq!(view(&mut db, "{\"version\":\"1.9.0\"}"), none);
        assert_eq!(view(&mut db, ""), none);
        // the hub holds no launcher section: a launcher with every flag off and the same version is in line.
        let mut db = Db::default().agent("a", false);
        assert!(view(&mut db, &cfg(0, false, "")).ends_with(&tail("false")));
    }
}
