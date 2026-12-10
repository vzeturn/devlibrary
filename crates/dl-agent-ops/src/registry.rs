//! The op registry the agent resolves names with (RT-2055 phase 4, ADR 0013 sections 2 to 5).
//!
//! `ops-registry.json` (embedded byte for byte) is the one definition of op names, aliases and profiles. The call
//! plans stay in the embedded manifest, keyed by the old (manifest) name; this module maps every name an op can
//! arrive under to the new name, and the new name back to the manifest entry that runs it.
//!
//! * An **alias** is an old name that resolves to a new op until its `until` date (the registry rows, plus the
//!   manifest name of every renamed or merged op: the field runs on those names, so none may be dropped).
//! * A **profile** is the set of ops one cloud may call; a binding config may narrow it, never widen it.
//! * The hello lists the new names and, inside the alias window, the old names of the same ops.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use dl_json::Value;

use crate::json;

/// The registry this build carries.
pub const EMBEDDED: &str = include_str!("../../dl-agent-pms/assets/ops-registry.json");

/// One active op.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegOp {
    /// The new name.
    pub name: String,
    /// The name of its call plan in the embedded manifest.
    pub manifest_name: String,
    /// Contract version.
    pub contract_ver: i64,
}

/// An op a module runs through the executor (RT-2055 R2): it is registered, pinned and
/// profiled, but it is not a wire op: it never enters the hello, the alias table or
/// [`Registry::hash`], and no frame can name it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleOp {
    /// The name, `<family>.<area>.<verb>.<sub>` like every op.
    pub name: String,
    /// The module that runs it (`einvoice`).
    pub module: String,
    /// The database it runs on (`SMILE_FO`, `SMILE_POS`, `SMILE_BO`).
    pub target_db: String,
    /// `read`, `write` or `provision`.
    pub kind: String,
    /// Contract version.
    pub contract_ver: i64,
}

/// An old name and where it leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alias {
    /// The new op name.
    pub to: String,
    /// Last day (YYYY-MM-DD, inclusive) the old name works.
    pub until: String,
}

/// How a name resolves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolved {
    /// A current op name.
    Op(String),
    /// An old name inside its window: the op it leads to.
    Alias {
        /// The new name.
        to: String,
    },
    /// An op the cloud runs itself (answered `in_process_only`).
    InProcess,
}

/// The decoded registry.
#[derive(Debug, Clone)]
pub struct Registry {
    /// `registry_version`.
    pub version: i64,
    /// sha256 (hex) of the sorted active op names joined by newlines: what a cloud recomputes from its vendored
    /// name list.
    pub hash: String,
    /// `limits.hello_max_ops`.
    pub hello_max_ops: usize,
    ops: Vec<RegOp>,
    by_name: HashMap<String, usize>,
    by_manifest: HashMap<String, usize>,
    aliases: BTreeMap<String, Alias>,
    in_process: HashSet<String>,
    profiles: BTreeMap<String, Vec<String>>,
    module_ops: Vec<ModuleOp>,
    module_profiles: BTreeMap<String, Vec<String>>,
    today: String,
}

fn parse_module_ops(
    v: &Value,
    by_name: &HashMap<String, usize>,
    aliases: &BTreeMap<String, Alias>,
    in_process: &HashSet<String>,
) -> Result<Vec<ModuleOp>, String> {
    let Some(list) = v.as_array() else {
        return if v.is_null() {
            Ok(Vec::new())
        } else {
            Err(e("module_ops: not an array"))
        };
    };
    let mut out: Vec<ModuleOp> = Vec::new();
    for o in list {
        let op = ModuleOp {
            name: text(&o["name"], "module op name")?,
            module: text(&o["module"], "module op module")?,
            target_db: text(&o["target_db"], "module op target_db")?,
            kind: text(&o["kind"], "module op kind")?,
            contract_ver: o["contract_ver"]
                .as_i64()
                .ok_or_else(|| e("module op contract_ver"))?,
        };
        if !matches!(op.kind.as_str(), "read" | "write" | "provision") {
            return Err(e(format!("module op {}: kind {}", op.name, op.kind)));
        }
        if !crate::ops::TARGET_DBS.contains(&op.target_db.as_str()) {
            return Err(e(format!(
                "module op {}: database {}",
                op.name, op.target_db
            )));
        }
        let family = op.name.split('.').next().unwrap_or_default();
        let want = match op.target_db.as_str() {
            "SMILE_FO" => "fo",
            "SMILE_POS" => "pos",
            _ => "bo",
        };
        if family != want {
            return Err(e(format!(
                "module op {}: family {family} is not the database {}",
                op.name, op.target_db
            )));
        }
        if by_name.contains_key(&op.name)
            || aliases.contains_key(&op.name)
            || in_process.contains(&op.name)
            || out.iter().any(|x| x.name == op.name)
        {
            return Err(e(format!(
                "module op {} clashes with another name",
                op.name
            )));
        }
        out.push(op);
    }
    Ok(out)
}

fn module_profile_names(
    name: &str,
    module: &str,
    pats: &Value,
    module_ops: &[ModuleOp],
) -> Result<Vec<String>, String> {
    let mut names: Vec<String> = Vec::new();
    for pat in pats
        .as_array()
        .ok_or_else(|| e(format!("profile {name}: ops not an array")))?
    {
        let pat = text(pat, "profile op")?;
        let hits: Vec<&ModuleOp> = module_ops
            .iter()
            .filter(|o| o.module == module)
            .filter(|o| match pat.strip_suffix('*') {
                Some(prefix) => o.name.starts_with(prefix),
                None => o.name == pat,
            })
            .collect();
        if hits.is_empty() {
            return Err(e(format!("profile {name}: {pat} names no {module} op")));
        }
        for h in hits {
            if !names.contains(&h.name) {
                names.push(h.name.clone());
            }
        }
    }
    Ok(names)
}

fn e(m: impl Into<String>) -> String {
    format!("ops registry: {}", m.into())
}

fn text(v: &Value, what: &str) -> Result<String, String> {
    v.as_str()
        .map(str::to_owned)
        .ok_or_else(|| e(format!("{what}: not a string")))
}

/// Today (UTC) as YYYY-MM-DD.
pub fn today_utc() -> String {
    ymd(dl_time::OffsetDateTime::now_utc().unix_seconds())
}

fn ymd(secs: i64) -> String {
    let z = secs.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

impl Registry {
    /// The embedded registry, aliases judged by today's date.
    pub fn load() -> Result<Registry, String> {
        Registry::parse(EMBEDDED, &today_utc())
    }

    /// Decodes and checks `raw`; an alias whose `until` is before `today` (YYYY-MM-DD) no longer resolves.
    pub fn parse(raw: &str, today: &str) -> Result<Registry, String> {
        let v = json::parse(raw.as_bytes()).map_err(|x| e(x.to_string()))?;
        let version = v["registry_version"]
            .as_i64()
            .ok_or_else(|| e("registry_version missing"))?;
        let alias_until = text(&v["alias_until"], "alias_until")?;
        let hello_max_ops = v["limits"]["hello_max_ops"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| e("limits.hello_max_ops missing"))?;
        let mut ops = Vec::new();
        let mut by_name = HashMap::new();
        let mut by_manifest = HashMap::new();
        let mut rows: Vec<(String, String)> = Vec::new();
        for o in v["ops"].as_array().ok_or_else(|| e("ops: not an array"))? {
            let op = RegOp {
                name: text(&o["name"], "op name")?,
                manifest_name: text(&o["manifest_name"], "op manifest_name")?,
                contract_ver: o["contract_ver"]
                    .as_i64()
                    .ok_or_else(|| e("op contract_ver"))?,
            };
            if op.manifest_name != op.name {
                rows.push((op.manifest_name.clone(), op.name.clone()));
            }
            if by_name.insert(op.name.clone(), ops.len()).is_some() {
                return Err(e(format!("op {} is listed twice", op.name)));
            }
            by_manifest.insert(op.manifest_name.clone(), ops.len());
            ops.push(op);
        }
        let mut in_process = HashSet::new();
        for r in v["retired"]
            .as_array()
            .ok_or_else(|| e("retired: not an array"))?
        {
            let from = text(&r["manifest_name"], "retired manifest_name")?;
            match r["into"].as_str() {
                Some(into) => rows.push((from, into.to_owned())),
                None => {
                    in_process.insert(from);
                }
            }
        }
        for a in v["aliases"]
            .as_array()
            .ok_or_else(|| e("aliases: not an array"))?
        {
            rows.push((text(&a["from"], "alias from")?, text(&a["to"], "alias to")?));
        }
        let mut aliases = BTreeMap::new();
        for (from, to) in rows {
            if by_name.contains_key(&from) {
                return Err(e(format!("alias {from} is also an op name")));
            }
            if !by_name.contains_key(&to) {
                return Err(e(format!("alias {from} leads to unknown op {to}")));
            }
            if aliases.get(&from).is_some_and(|a: &Alias| a.to != to) {
                return Err(e(format!("alias {from} leads to two ops")));
            }
            if alias_until.as_str() >= today {
                aliases.insert(
                    from,
                    Alias {
                        to,
                        until: alias_until.clone(),
                    },
                );
            }
        }
        let module_ops = parse_module_ops(&v["module_ops"], &by_name, &aliases, &in_process)?;
        let mut profiles = BTreeMap::new();
        let mut module_profiles = BTreeMap::new();
        for (name, p) in v["profiles"]
            .as_object()
            .ok_or_else(|| e("profiles: not an object"))?
            .iter()
        {
            if let Some(module) = p["module"].as_str() {
                let names = module_profile_names(name, module, &p["ops"], &module_ops)?;
                module_profiles.insert(name.to_string(), names);
                continue;
            }
            let mut names = Vec::new();
            for pat in p["ops"]
                .as_array()
                .ok_or_else(|| e("profile ops: not an array"))?
            {
                let pat = text(pat, "profile op")?;
                let hits: Vec<&str> = match pat.strip_suffix('*') {
                    Some(prefix) => ops
                        .iter()
                        .map(|o| o.name.as_str())
                        .filter(|n| n.starts_with(prefix))
                        .collect(),
                    None => by_name
                        .get(&pat)
                        .map(|&i| ops[i].name.as_str())
                        .into_iter()
                        .collect(),
                };
                if hits.is_empty() {
                    return Err(e(format!("profile {name}: {pat} names no op")));
                }
                names.extend(hits.into_iter().map(str::to_owned));
            }
            let mut seen = HashSet::new();
            names.retain(|n| seen.insert(n.clone()));
            profiles.insert(name.to_string(), names);
        }
        let mut sorted: Vec<&str> = ops.iter().map(|o| o.name.as_str()).collect();
        sorted.sort_unstable();
        let hash = crate::sha256_hex(sorted.join("\n").as_bytes());
        Ok(Registry {
            version,
            hash,
            hello_max_ops,
            ops,
            by_name,
            by_manifest,
            aliases,
            in_process,
            profiles,
            module_ops,
            module_profiles,
            today: today.to_owned(),
        })
    }

    /// The ops modules run through the executor, in registry order.
    pub fn module_ops(&self) -> &[ModuleOp] {
        &self.module_ops
    }

    /// The module op named `name`.
    pub fn module_op(&self, name: &str) -> Option<&ModuleOp> {
        self.module_ops.iter().find(|o| o.name == name)
    }

    /// The ops of a module profile (`azolo-einvoice`): enforcement and inventory, never a hello.
    pub fn module_profile(&self, name: &str) -> Option<&[String]> {
        self.module_profiles.get(name).map(Vec::as_slice)
    }

    /// The module profile names.
    pub fn module_profile_names(&self) -> Vec<&str> {
        self.module_profiles.keys().map(String::as_str).collect()
    }

    /// The day aliases were judged by.
    pub fn today(&self) -> &str {
        &self.today
    }

    /// Every active op, in registry order.
    pub fn ops(&self) -> &[RegOp] {
        &self.ops
    }

    /// The old names that still resolve, with their targets.
    pub fn aliases(&self) -> &BTreeMap<String, Alias> {
        &self.aliases
    }

    /// The op named exactly `name` (new names only).
    pub fn op(&self, name: &str) -> Option<&RegOp> {
        self.by_name.get(name).map(|&i| &self.ops[i])
    }

    /// How `name` resolves (`None`: unknown, or an alias past its date).
    pub fn resolve(&self, name: &str) -> Option<Resolved> {
        if self.by_name.contains_key(name) {
            Some(Resolved::Op(name.to_owned()))
        } else if let Some(a) = self.aliases.get(name) {
            Some(Resolved::Alias { to: a.to.clone() })
        } else if self.in_process.contains(name) {
            Some(Resolved::InProcess)
        } else {
            None
        }
    }

    /// The new name `name` stands for (itself when unknown): how the journal compares a stored op with a request.
    pub fn canonical<'a>(&'a self, name: &'a str) -> &'a str {
        match self.aliases.get(name) {
            Some(a) if !self.by_name.contains_key(name) => &a.to,
            _ => name,
        }
    }

    /// The manifest entry that runs the op named `name` (a new name); `None` for anything else.
    pub fn manifest_name(&self, name: &str) -> Option<&str> {
        self.op(name).map(|o| o.manifest_name.as_str())
    }

    /// The names of profile `name`.
    pub fn profile(&self, name: &str) -> Option<&[String]> {
        self.profiles.get(name).map(Vec::as_slice)
    }

    /// The profile names.
    pub fn profile_names(&self) -> Vec<&str> {
        self.profiles.keys().map(String::as_str).collect()
    }

    /// The ops a binding may run: its profile (all ops without one), narrowed to `allowed` (new or old names).
    /// `Err` lists the unknown profile or the `allowed` names outside the profile.
    pub fn effective(
        &self,
        profile: Option<&str>,
        allowed: &[String],
    ) -> Result<Vec<String>, String> {
        let base: Vec<String> = match profile {
            None => self.ops.iter().map(|o| o.name.clone()).collect(),
            Some(p) => self.profiles.get(p).cloned().ok_or_else(|| {
                format!(
                    "profile {p:?} is not in the registry (known: {})",
                    self.profile_names().join(", ")
                )
            })?,
        };
        if allowed.is_empty() {
            return Ok(base);
        }
        let in_base: HashSet<&str> = base.iter().map(String::as_str).collect();
        let mut keep = BTreeSet::new();
        let mut bad = Vec::new();
        for a in allowed {
            let c = self.canonical(a);
            if in_base.contains(c) {
                keep.insert(c.to_owned());
            } else {
                bad.push(a.as_str());
            }
        }
        if !bad.is_empty() {
            return Err(match profile {
                Some(p) => format!(
                    "allowed_ops names ops outside profile {p}: {}",
                    bad.join(", ")
                ),
                None => format!(
                    "allowed_ops names ops this agent does not run: {}",
                    bad.join(", ")
                ),
            });
        }
        Ok(base.into_iter().filter(|n| keep.contains(n)).collect())
    }

    /// The hello `ops` of `set` (new names): `name@ver` for each, then, inside the alias window, `old@ver` of
    /// every old name that leads into the set.
    pub fn hello_ops(&self, set: &[String]) -> Vec<String> {
        let in_set: HashSet<&str> = set.iter().map(String::as_str).collect();
        let mut out: Vec<String> = set
            .iter()
            .filter_map(|n| self.op(n))
            .map(|o| format!("{}@{}", o.name, o.contract_ver))
            .collect();
        for (from, a) in &self.aliases {
            if in_set.contains(a.to.as_str())
                && let Some(op) = self.op(&a.to)
            {
                out.push(format!("{from}@{}", op.contract_ver));
            }
        }
        out
    }

    /// The new name of the manifest entry `manifest_name` (an op the cloud sent under its old name).
    pub fn name_of_manifest(&self, manifest_name: &str) -> Option<&str> {
        self.by_manifest
            .get(manifest_name)
            .map(|&i| self.ops[i].name.as_str())
    }
}

#[cfg(test)]
mod tests;
