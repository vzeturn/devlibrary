//! The op manifest the agent executes from: the procedure allow-list, the call plan and the
//! SMILE database of every op, generated from the TypeScript OpRegistry
//! (packages/shared/src/ops) into `packages/shared/src/ops/ops-manifest.json` (manifest v2)
//! and embedded here as a byte copy of that file. An op or procedure the manifest does not
//! name never runs.

use std::collections::{HashMap, HashSet};

use dl_json::{Map, Value};

use crate::json;
use crate::minire::Regex;
use crate::pat;

mod select;
#[cfg(test)]
mod select_tests;

pub use select::{Aggregate, Filter, SELECT_AGGREGATES, SELECT_OPS, Select, Table};

/// The manifest this build carries.
pub const EMBEDDED: &str = include_str!("../../dl-agent-pms/assets/ops-manifest.json");

/// The manifest format this build reads.
pub const MANIFEST_VERSION: i64 = 2;

/// The SMILE databases an op may run on, in FO, POS, BO order (`AGENT_TARGET_DB`).
pub const TARGET_DBS: [&str; 3] = ["SMILE_FO", "SMILE_POS", "SMILE_BO"];

/// A read op.
pub const KIND_READ: &str = "read";
/// A write op.
pub const KIND_WRITE: &str = "write";

const SQL_TYPES: [&str; 12] = [
    "bit",
    "tinyint",
    "smallint",
    "int",
    "bigint",
    "decimal",
    "varchar",
    "nvarchar",
    "date",
    "datetime2",
    "datetimeoffset",
    "varbinary",
];

/// Excluded whatever the manifest says: dynamic SQL, OS access, wipes.
const AGENT_FLOOR: [&str; 5] = [
    "^SMLExecRsSql$",
    "^ClearDatabase$",
    "^sp_executesql$",
    "^sp_sqlexec$",
    r"^xp_\w+$",
];

/// One bound procedure parameter.
#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    /// Parameter name (without `@`).
    pub name: String,
    /// SQL type (one of the bindable types).
    pub typ: String,
    /// The op argument it takes ("" for none).
    pub arg: String,
    /// A constant value (raw JSON, `None` when absent).
    pub value: Option<Value>,
    /// Whether null is accepted.
    pub nullable: bool,
    /// The raw `size` (characters or bytes; absent or `"max"` means max).
    pub size: Option<Value>,
    /// An OUTPUT parameter.
    pub output: bool,
}

impl Param {
    /// The declared size, or -1 for (max). Like Go's `json.Unmarshal` into an int: a JSON
    /// `null` size leaves 0.
    pub fn max_size(&self) -> i64 {
        match &self.size {
            None => -1,
            Some(Value::Null) => 0,
            Some(v) => json::as_int(v).unwrap_or(-1),
        }
    }

    /// A constant bind.
    pub fn has_value(&self) -> bool {
        self.value.is_some()
    }
}

/// One call of an op's plan: a procedure call, or a direct read of a declared table.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    /// Procedure name ("" for a select call).
    pub proc_name: String,
    /// Parameters in order (empty for a select call).
    pub params: Vec<Param>,
    /// The table read of a select call (`None` for a procedure call).
    pub select: Option<Select>,
}

/// One manifest entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Op {
    /// `<domain>.<area>.<verb>`.
    pub name: String,
    /// Contract version.
    pub contract_ver: i64,
    /// read or write.
    pub kind: String,
    /// FO, POS, BO or PMS.
    pub target: String,
    /// The SMILE database the op runs on (`None` for an op the cloud runs in process).
    pub target_db: Option<String>,
    /// Statement timeout.
    pub timeout_ms: i64,
    /// Safe to retry.
    pub idempotent: bool,
    /// Empty for an in-process-only op.
    pub calls: Vec<Call>,
}

/// The decoded, validated manifest.
#[derive(Debug, Clone)]
pub struct Manifest {
    /// Format version (2).
    pub manifest_version: i64,
    /// Hash of the allow-list (logged at start).
    pub allowlist_hash: String,
    /// The allow-listed procedures.
    pub procs: Vec<String>,
    /// The tables select calls may read.
    pub tables: Vec<Table>,
    /// Ops in manifest order.
    pub ops: Vec<Op>,
    by_name: HashMap<String, usize>,
    allowed: HashSet<String>,
}

fn e(m: impl Into<String>) -> String {
    format!("ops manifest: {}", m.into())
}

/// Go struct decoding: case-insensitive keys, unknown keys refused.
fn fields<'a>(obj: &'a Map, known: &[&str], what: &str) -> Result<&'a Map, String> {
    for (k, _) in obj.iter() {
        if !known.iter().any(|f| k.eq_ignore_ascii_case(f)) {
            return Err(e(format!(
                "json: unknown field {} in {what}",
                json::quote(k)
            )));
        }
    }
    Ok(obj)
}

fn s(obj: &Map, k: &str) -> Result<String, String> {
    match json::field_ci(obj, k) {
        None | Some(Value::Null) => Ok(String::new()),
        Some(Value::String(v)) => Ok(v.clone()),
        Some(_) => Err(e(format!("{k}: not a string"))),
    }
}

fn i(obj: &Map, k: &str) -> Result<i64, String> {
    match json::field_ci(obj, k) {
        None | Some(Value::Null) => Ok(0),
        Some(v) => json::as_int(v).ok_or_else(|| e(format!("{k}: not an integer"))),
    }
}

fn b(obj: &Map, k: &str) -> Result<bool, String> {
    match json::field_ci(obj, k) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(v)) => Ok(*v),
        Some(_) => Err(e(format!("{k}: not a bool"))),
    }
}

fn arr<'a>(obj: &'a Map, k: &str) -> Result<&'a [Value], String> {
    match json::field_ci(obj, k) {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(v)) => Ok(v),
        Some(_) => Err(e(format!("{k}: not an array"))),
    }
}

fn obj_of<'a>(v: &'a Value, what: &str) -> Result<&'a Map, String> {
    match v {
        Value::Object(m) => Ok(m),
        _ => Err(e(format!("{what}: not an object"))),
    }
}

fn parse_param(v: &Value) -> Result<Param, String> {
    let o = fields(
        obj_of(v, "param")?,
        &["name", "type", "arg", "value", "nullable", "size", "output"],
        "param",
    )?;
    Ok(Param {
        name: s(o, "name")?,
        typ: s(o, "type")?,
        arg: s(o, "arg")?,
        value: json::field_ci(o, "value").cloned(),
        nullable: b(o, "nullable")?,
        size: json::field_ci(o, "size").cloned(),
        output: b(o, "output")?,
    })
}

fn parse_op(v: &Value) -> Result<Op, String> {
    let o = fields(
        obj_of(v, "op")?,
        &[
            "name",
            "contract_ver",
            "kind",
            "target",
            "target_db",
            "timeout_ms",
            "idempotent",
            "calls",
        ],
        "op",
    )?;
    let mut calls = Vec::new();
    for c in arr(o, "calls")? {
        let co = fields(obj_of(c, "call")?, &["proc", "params", "select"], "call")?;
        let select = match json::field_ci(co, "select") {
            None | Some(Value::Null) => None,
            Some(v) => Some(select::parse_select(v)?),
        };
        let proc_name = s(co, "proc")?;
        let params: Vec<Param> = arr(co, "params")?
            .iter()
            .map(parse_param)
            .collect::<Result<_, _>>()?;
        if select.is_some() && (!proc_name.is_empty() || !params.is_empty()) {
            return Err(e("call: exactly one of proc (with params) or select"));
        }
        calls.push(Call {
            proc_name,
            params,
            select,
        });
    }
    Ok(Op {
        name: s(o, "name")?,
        contract_ver: i(o, "contract_ver")?,
        kind: s(o, "kind")?,
        target: s(o, "target")?,
        target_db: Some(s(o, "target_db")?).filter(|t| !t.is_empty()),
        timeout_ms: i(o, "timeout_ms")?,
        idempotent: b(o, "idempotent")?,
        calls,
    })
}

/// The SMILE database of a manifest target (`None` for PMS, which has none on the site).
pub fn target_db_of(target: &str) -> Option<&'static str> {
    match target {
        "FO" => Some(TARGET_DBS[0]),
        "POS" => Some(TARGET_DBS[1]),
        "BO" => Some(TARGET_DBS[2]),
        _ => None,
    }
}

fn validate_op(op: &Op, allowed: &HashSet<String>, tables: &select::Tables) -> Result<(), String> {
    if !pat::is_op_name(&op.name) {
        return Err("name is not <domain>.<area>.<verb>".into());
    }
    if op.contract_ver < 1 || op.timeout_ms < 1 {
        return Err("contract_ver and timeout_ms must be positive".into());
    }
    if op.kind != KIND_READ && op.kind != KIND_WRITE {
        return Err(format!("kind {} is not read|write", json::quote(&op.kind)));
    }
    if !["FO", "POS", "BO", "PMS"].contains(&op.target.as_str()) {
        return Err(format!(
            "target {} is not FO|POS|BO|PMS",
            json::quote(&op.target)
        ));
    }
    match (&op.target_db, op.calls.is_empty()) {
        (Some(db), _) if target_db_of(&op.target) != Some(db.as_str()) => {
            return Err(format!(
                "target_db {} does not match target {}",
                json::quote(db),
                op.target
            ));
        }
        (None, false) => return Err("an op with agent calls needs a target_db".into()),
        _ => {}
    }
    let mut outputs = HashSet::new();
    for c in &op.calls {
        if let Some(sel) = &c.select {
            if op.kind != KIND_READ {
                return Err("a select call is allowed only in a read op".into());
            }
            select::validate_select(sel, tables)?;
            continue;
        }
        if c.proc_name.is_empty() {
            return Err("a call needs exactly one of proc or select".into());
        }
        if !allowed.contains(&c.proc_name.to_lowercase()) {
            return Err(format!("proc {} is not allow-listed", c.proc_name));
        }
        let mut seen = HashSet::new();
        for p in &c.params {
            let key = p.name.to_lowercase();
            if !pat::is_bare_name(&p.name) || !seen.insert(key.clone()) {
                return Err(format!(
                    "{}: parameter {} is not a unique bare name",
                    c.proc_name,
                    json::quote(&p.name)
                ));
            }
            if !SQL_TYPES.contains(&p.typ.as_str()) {
                return Err(format!(
                    "{}.{}: type {} is not bindable",
                    c.proc_name,
                    p.name,
                    json::quote(&p.typ)
                ));
            }
            let sources = [!p.arg.is_empty(), p.has_value(), p.output]
                .iter()
                .filter(|x| **x)
                .count();
            if sources != 1 {
                return Err(format!(
                    "{}.{}: exactly one of arg, value or output",
                    c.proc_name, p.name
                ));
            }
            if p.output && (key == "returnvalue" || !outputs.insert(key)) {
                return Err(format!(
                    "{}.{}: output name is not unique in the op",
                    c.proc_name, p.name
                ));
            }
        }
    }
    Ok(())
}

impl Manifest {
    /// Decodes and validates the embedded manifest.
    pub fn load() -> Result<Manifest, String> {
        Manifest::parse(EMBEDDED.as_bytes())
    }

    /// Decodes and validates a manifest: any proc outside the allow-list, any allow-listed
    /// proc matching an excluded pattern (or the agent's floor), a select call on a table
    /// or column the `tables` list does not declare, unknown bind types and duplicate names
    /// are refused, so a bad generator output fails at boot.
    pub fn parse(raw: &[u8]) -> Result<Manifest, String> {
        let v = json::parse(raw).map_err(|x| e(x.to_string()))?;
        let o = fields(
            obj_of(&v, "manifest")?,
            &[
                "manifest_version",
                "allowlist_hash",
                "procs",
                "tables",
                "excluded_proc_patterns",
                "ops",
            ],
            "manifest",
        )?;
        let version = i(o, "manifest_version")?;
        if version != MANIFEST_VERSION {
            return Err(e(format!(
                "manifest_version {version} is not {MANIFEST_VERSION}"
            )));
        }
        let strings = |k: &str| -> Result<Vec<String>, String> {
            arr(o, k)?
                .iter()
                .map(|v| match v {
                    Value::String(s) => Ok(s.clone()),
                    Value::Null => Ok(String::new()),
                    _ => Err(e(format!("{k}: not a string"))),
                })
                .collect()
        };
        let procs = strings("procs")?;
        let mut excluded = Vec::new();
        for p in AGENT_FLOOR
            .iter()
            .map(|s| (*s).to_owned())
            .chain(strings("excluded_proc_patterns")?)
        {
            let re = Regex::new(&format!("(?i){p}"))
                .map_err(|x| e(format!("excluded pattern {}: {x}", json::quote(&p))))?;
            excluded.push(re);
        }
        let mut allowed = HashSet::new();
        for p in &procs {
            if !pat::is_bare_name(p) {
                return Err(e(format!("proc {} is not a bare name", json::quote(p))));
            }
            if excluded.iter().any(|re| re.is_match(p)) {
                return Err(e(format!("proc {} is excluded", json::quote(p))));
            }
            allowed.insert(p.to_lowercase());
        }
        let (tables, table_set) = select::parse_tables(o)?;
        let ops = arr(o, "ops")?
            .iter()
            .map(parse_op)
            .collect::<Result<Vec<_>, _>>()?;
        let mut by_name = HashMap::new();
        for (idx, op) in ops.iter().enumerate() {
            validate_op(op, &allowed, &table_set).map_err(|x| e(format!("op {}: {x}", op.name)))?;
            if by_name.insert(op.name.clone(), idx).is_some() {
                return Err(e(format!("op {} is listed twice", op.name)));
            }
        }
        Ok(Manifest {
            manifest_version: version,
            allowlist_hash: s(o, "allowlist_hash")?,
            procs,
            tables,
            ops,
            by_name,
            allowed,
        })
    }

    /// The op named exactly `name`.
    pub fn lookup(&self, name: &str) -> Option<&Op> {
        self.by_name.get(name).map(|&i| &self.ops[i])
    }

    /// Whether `proc_name` is allow-listed (case-insensitive, as SQL Server).
    pub fn allowed(&self, proc_name: &str) -> bool {
        self.allowed.contains(&proc_name.to_lowercase())
    }

    /// The highest contract_ver of any op the agent can execute (at least 1).
    pub fn contract_max(&self) -> i64 {
        self.ops
            .iter()
            .filter(|op| !op.calls.is_empty())
            .map(|op| op.contract_ver)
            .fold(1, i64::max)
    }

    /// `name@contract_ver` of every op this build executes (the ones with agent calls), in
    /// manifest order: the `ops` list of the hello frame.
    pub fn implemented_ops(&self) -> Vec<String> {
        self.ops
            .iter()
            .filter(|op| !op.calls.is_empty())
            .map(|op| format!("{}@{}", op.name, op.contract_ver))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SMILE-PMS manifest v2 gives these ops no `calls`, so the agent answers `in_process_only`:
    /// `pos.checkVersion.get` uses `MM_` procedures (SMILE-PMS decision RT-0220,
    /// `docs/decisions/2026-11-19-site-agent-smile-only-contract.md`); the three
    /// `fo.folioLogDef.*` ops have `procs: []` (inline SQL in the SaaS) and fall under the same rule.
    /// Every other op must have a call plan, so a new op cannot be added without a handler.
    #[test]
    fn ops_without_calls_are_exactly_the_in_process_only_set() {
        let m = Manifest::load().unwrap();
        let mut empty: Vec<&str> = m
            .ops
            .iter()
            .filter(|op| op.calls.is_empty())
            .map(|op| op.name.as_str())
            .collect();
        empty.sort_unstable();
        assert_eq!(
            empty,
            [
                "fo.coCheckList.get",
                "fo.coCheckList.save",
                "fo.folioLogDef.list",
                "fo.folioLogDef.sync",
                "fo.folioLogDef.update",
                "pos.checkVersion.get",
            ]
        );
        assert_eq!(m.implemented_ops().len(), m.ops.len() - empty.len());
        let advertised = m.implemented_ops();
        for name in empty {
            assert!(
                !advertised.contains(&format!("{name}@1")),
                "{name} must not be advertised in hello"
            );
        }
    }

    #[test]
    fn embedded_manifest_loads() {
        let m = Manifest::load().unwrap();
        assert_eq!(m.manifest_version, 2);
        let op = m.lookup("fo.hotelDate.get").unwrap();
        assert_eq!(op.calls.len(), 1);
        assert_eq!(op.calls[0].proc_name, "GetHotelDate1");
        assert_eq!(op.target_db.as_deref(), Some("SMILE_FO"));
        assert_eq!(m.lookup("pos.checkVersion.get").unwrap().target_db, None);
        assert!(m.allowed("gethoteldate1"));
        assert!(!m.allowed("MM_Op_CreateLog"));
        assert_eq!(m.contract_max(), 2);
        assert_eq!(
            m.implemented_ops(),
            [
                "bo.arap.apAccount@1",
                "bo.arap.apAccounts@1",
                "bo.arap.apAgeing@1",
                "bo.arap.apDocument@1",
                "bo.arap.apDocumentLines@1",
                "bo.arap.apDocuments@2",
                "bo.arap.apStatement@1",
                "bo.arap.arAccount@1",
                "bo.arap.arAccounts@1",
                "bo.arap.arAgeing@1",
                "bo.arap.arDocument@1",
                "bo.arap.arDocumentLines@1",
                "bo.arap.arDocuments@2",
                "bo.arap.arStatement@1",
                "bo.arap.glPost@2",
                "bo.arap.glUnpost@2",
                "bo.arap.masterLists@1",
                "bo.arap.memberList@1",
                "bo.arap.memberRelation@1",
                "bo.arap.memberStatus@1",
                "bo.arap.memberTitle@1",
                "bo.arap.rebalance@2",
                "bo.auth.clerk@1",
                "bo.auth.functions@1",
                "bo.auth.permissions@1",
                "bo.cb.accounts@1",
                "bo.cb.bankAccountForm@1",
                "bo.cb.bankAccountSave@1",
                "bo.cb.bankCreate@1",
                "bo.cb.bankEdit@1",
                "bo.cb.bankUpdate@1",
                "bo.cb.banks@1",
                "bo.cb.ledger@1",
                "bo.cb.loan@1",
                "bo.cb.loanContractSave@1",
                "bo.cb.loanDrawdownSave@1",
                "bo.cb.loanEdit@1",
                "bo.cb.loanTypeSave@1",
                "bo.cb.loans@1",
                "bo.fa.adjust@1",
                "bo.fa.assets@1",
                "bo.fa.batch@1",
                "bo.fa.departments@1",
                "bo.fa.dispose@1",
                "bo.fa.import@1",
                "bo.fa.locations@1",
                "bo.fa.post@1",
                "bo.faDetail.asset@1",
                "bo.faDetail.items@1",
                "bo.foTrn.codes@1",
                "bo.foTrn.lines@1",
                "bo.gl.analysis@1",
                "bo.gl.budget@1",
                "bo.gl.budgetDelete@1",
                "bo.gl.budgetSave@1",
                "bo.gl.coa@1",
                "bo.gl.journal@1",
                "bo.gl.labelSave@1",
                "bo.gl.ledger@1",
                "bo.gl.ledgerAccounts@1",
                "bo.gl.linkSave@1",
                "bo.gl.periods@1",
                "bo.gl.stsCodeDelete@1",
                "bo.gl.stsCodeSave@1",
                "bo.gl.stsOrder@1",
                "bo.gl.tbByDept@1",
                "bo.gl.trnCodes@1",
                "bo.gl.voucher@1",
                "bo.gl.voucherAccount@1",
                "bo.gl.vouchers@1",
                "bo.inv.balance@1",
                "bo.inv.catalog@1",
                "bo.inv.catalogDelete@1",
                "bo.inv.catalogSave@1",
                "bo.inv.consDelete@1",
                "bo.inv.consItemCost@1",
                "bo.inv.consSave@1",
                "bo.inv.consVoucher@1",
                "bo.inv.consVouchers@1",
                "bo.inv.countApplies@1",
                "bo.inv.countApply@1",
                "bo.inv.countApplyPreview@1",
                "bo.inv.countCreate@1",
                "bo.inv.countDelete@1",
                "bo.inv.countReopen@1",
                "bo.inv.countSave@1",
                "bo.inv.countSession@1",
                "bo.inv.countSessions@1",
                "bo.inv.document@1",
                "bo.inv.documents@1",
                "bo.inv.importApply@1",
                "bo.inv.importPreview@1",
                "bo.inv.issue@1",
                "bo.inv.issueDelete@1",
                "bo.inv.issueItems@1",
                "bo.inv.issueSave@1",
                "bo.inv.issues@1",
                "bo.inv.item@1",
                "bo.inv.itemActive@1",
                "bo.inv.itemForm@1",
                "bo.inv.itemSave@1",
                "bo.inv.itemSettings@1",
                "bo.inv.items@1",
                "bo.inv.minMax@1",
                "bo.inv.minMaxSave@1",
                "bo.inv.postCheck@1",
                "bo.inv.postLogs@1",
                "bo.inv.postPending@1",
                "bo.inv.postReopen@1",
                "bo.inv.postVoucher@1",
                "bo.inv.priceApply@1",
                "bo.inv.priceDefs@1",
                "bo.inv.pricePreview@1",
                "bo.inv.priceSeed@1",
                "bo.inv.priceSet@1",
                "bo.inv.rcvAllocApply@1",
                "bo.inv.rcvAllocCheck@1",
                "bo.inv.rcvAllocLogs@1",
                "bo.inv.rcvAllocNo@1",
                "bo.inv.rcvAllocOptions@1",
                "bo.inv.rcvAssetRegApply@1",
                "bo.inv.rcvAssetRegCheck@1",
                "bo.inv.rcvAssetRegLines@1",
                "bo.inv.rcvAssetRegLogs@1",
                "bo.inv.rcvAssetRegOptions@1",
                "bo.inv.rcvEntries@1",
                "bo.inv.rcvEntry@1",
                "bo.inv.rcvEntryDelete@1",
                "bo.inv.rcvEntryHeader@1",
                "bo.inv.rcvEntryItems@1",
                "bo.inv.rcvEntrySave@1",
                "bo.inv.rcvPostCheck@1",
                "bo.inv.rcvPostList@1",
                "bo.inv.rcvPostLoadBack@1",
                "bo.inv.rcvPostLogs@1",
                "bo.inv.rcvPostRun@1",
                "bo.inv.stockCard@1",
                "bo.inv.stockInterface@1",
                "bo.inv.transfer@1",
                "bo.inv.transferDelete@1",
                "bo.inv.transferItems@1",
                "bo.inv.transferSave@1",
                "bo.inv.transfers@1",
                "bo.inv.warehouses@1",
                "bo.isInvoice.lineCounts@1",
                "bo.isInvoice.list@1",
                "bo.isInvoice.scope@1",
                "bo.isVoucher.client@1",
                "bo.isVoucher.form@1",
                "bo.pur.clerknames@1",
                "bo.pur.departments@1",
                "bo.pur.departmentsec@1",
                "bo.pur.itemclasses@1",
                "bo.pur.itemgroups@1",
                "bo.pur.items@1",
                "bo.pur.itemsubgroups@1",
                "bo.pur.locations@1",
                "bo.pur.number.create@1",
                "bo.pur.po@1",
                "bo.pur.pofinlog@1",
                "bo.pur.polines@1",
                "bo.pur.porcv@1",
                "bo.pur.pr@1",
                "bo.pur.pr.approve@1",
                "bo.pur.pr.assignLine@1",
                "bo.pur.pr.assignSend@1",
                "bo.pur.pr.back@1",
                "bo.pur.pr.cancel@1",
                "bo.pur.pr.changeText@1",
                "bo.pur.pr.create@1",
                "bo.pur.pr.deleteHeld@1",
                "bo.pur.pr.deleteLine@1",
                "bo.pur.pr.hold@1",
                "bo.pur.pr.notAllow@1",
                "bo.pur.pr.recreate@1",
                "bo.pur.pr.reissue@1",
                "bo.pur.pr.reissueHeld@1",
                "bo.pur.pr.send@1",
                "bo.pur.pr.splitLine@1",
                "bo.pur.pr.splitPr@1",
                "bo.pur.pr.update@1",
                "bo.pur.prhidden@1",
                "bo.pur.prholds@1",
                "bo.pur.prlines@1",
                "bo.pur.rcvheaders@1",
                "bo.pur.rvc@1",
                "bo.pur.stockinterface@1",
                "bo.pur.taxes@1",
                "bo.pur.units@1",
                "bo.pur.vendorcontracts@1",
                "bo.pur.vendorprices@1",
                "bo.pur.vendors@1",
                "bo.purCfg.budgetDelete@1",
                "bo.purCfg.budgetSave@1",
                "bo.purCfg.budgets@1",
                "bo.purCfg.classLevelSet@1",
                "bo.purCfg.itemLevelSet@1",
                "bo.purCfg.itemLevels@1",
                "bo.purCfg.paramSet@1",
                "bo.purCfg.params@1",
                "bo.purCfg.priceLevelDelete@1",
                "bo.purCfg.priceLevelSave@1",
                "bo.purCfg.priceLevels@1",
                "bo.purCfg.staff@1",
                "bo.purCfg.staffDelete@1",
                "bo.purCfg.staffSave@1",
                "bo.purEml.approvalDue@1",
                "bo.purEml.approvalSent@1",
                "bo.purEml.log@1",
                "bo.purEml.poQueue@1",
                "bo.purEml.poSent@1",
                "bo.purEml.status@1",
                "bo.purInt.cost@1",
                "bo.purInt.minibarFacts@1",
                "bo.purMl.applyPrices@1",
                "bo.purMl.approve@1",
                "bo.purMl.create@1",
                "bo.purMl.facts@1",
                "bo.purMl.itemPick@1",
                "bo.purMl.itemQuotes@1",
                "bo.purMl.lineCreate@1",
                "bo.purMl.lineDelete@1",
                "bo.purMl.lineUpdate@1",
                "bo.purMl.linesAddAll@1",
                "bo.purMl.log@1",
                "bo.purMl.search@1",
                "bo.purMl.toPr@1",
                "bo.purMl.update@1",
                "bo.purMl.vendors@1",
                "bo.purMst.lastPrice@1",
                "bo.purMst.minMax@1",
                "bo.purMst.onHand@1",
                "bo.purPo.cancel@1",
                "bo.purPo.candidates@1",
                "bo.purPo.changeDueDate@1",
                "bo.purPo.create@1",
                "bo.purPo.createManual@1",
                "bo.purPo.facts@1",
                "bo.purPo.finish@1",
                "bo.purPo.linesAdd@1",
                "bo.purPo.linesDelete@1",
                "bo.purPo.markPrinted@1",
                "bo.purPo.reassign@1",
                "bo.purPo.recreate@1",
                "bo.purPo.settings@1",
                "bo.purPrPic.add@1",
                "bo.purPrPic.get@1",
                "bo.purPrPic.list@1",
                "bo.purPrPic.remove@1",
                "bo.purPrRd.deleteLog@1",
                "bo.purPrRd.formOptions@1",
                "bo.purPrRd.held@1",
                "bo.purPrRd.itemPick@1",
                "bo.purPrRd.log@1",
                "bo.purPrRd.logs@1",
                "bo.purPrRd.pending@1",
                "bo.purRcp.facts@1",
                "bo.purRcp.stock@1",
                "bo.purRcv.allocApply@1",
                "bo.purRcv.allocAudit@1",
                "bo.purRcv.allocFacts@1",
                "bo.purRcv.allocLogs@1",
                "bo.purRcv.allocOptions@1",
                "bo.purRcv.apDraft@1",
                "bo.purRcv.assetRegApply@1",
                "bo.purRcv.assetRegAudit@1",
                "bo.purRcv.assetRegFacts@1",
                "bo.purRcv.assetRegLines@1",
                "bo.purRcv.assetRegLogs@1",
                "bo.purRcv.assetRegOptions@1",
                "bo.purRcv.audit@1",
                "bo.purRcv.draftSource@1",
                "bo.purRcv.entryAudit@1",
                "bo.purRcv.entryDelete@1",
                "bo.purRcv.entryDetail@1",
                "bo.purRcv.entryHeader@1",
                "bo.purRcv.entryItems@1",
                "bo.purRcv.entryList@1",
                "bo.purRcv.entrySave@1",
                "bo.purRcv.handoff@1",
                "bo.purRcv.handoffs@1",
                "bo.purRcv.po@1",
                "bo.purRcv.post@1",
                "bo.purRcv.postAudit@1",
                "bo.purRcv.postFacts@1",
                "bo.purRcv.postLoadBack@1",
                "bo.purRcv.postLogs@1",
                "bo.purRcv.postReceipts@1",
                "bo.purRcv.queue@1",
                "bo.purSec.boUsers@1",
                "bo.purSec.clerkHotelsApply@1",
                "bo.purSec.clerkLevelDelete@1",
                "bo.purSec.clerkLevelSave@1",
                "bo.purSec.clerkLevels@1",
                "bo.purSec.deptScopeApply@1",
                "bo.purSec.hotelDelete@1",
                "bo.purSec.hotelSave@1",
                "bo.purSec.hotels@1",
                "bo.purSec.locationScopeApply@1",
                "bo.purSec.options@1",
                "bo.purSec.prGroupDelete@1",
                "bo.purSec.prGroupMembersApply@1",
                "bo.purSec.prGroupSave@1",
                "bo.purSec.prGroups@1",
                "bo.purSec.scopes@1",
                "bo.purSec.signatureClear@1",
                "bo.purSec.signatureImage@1",
                "bo.purSec.signatureSave@1",
                "bo.purSec.signatures@1",
                "bo.purStr.approve@1",
                "bo.purStr.create@1",
                "bo.purStr.facts@1",
                "bo.purStr.get@1",
                "bo.purStr.lineDelete@1",
                "bo.purStr.lineSave@1",
                "bo.purStr.linesAdd@1",
                "bo.purStr.options@1",
                "bo.purStr.postedGet@1",
                "bo.purStr.postedSearch@1",
                "bo.purStr.reject@1",
                "bo.purStr.search@1",
                "bo.purStr.submit@1",
                "bo.purStr.update@1",
                "bo.purVnd.assign@1",
                "bo.purVnd.assignLog@1",
                "bo.purVnd.clientSave@1",
                "bo.purVnd.clients@1",
                "bo.purVnd.mlSyncCount@1",
                "bo.purVnd.priceDelete@1",
                "bo.purVnd.priceFacts@1",
                "bo.purVnd.prices@1",
                "bo.purVndContract.alerts@1",
                "bo.purVndContract.create@1",
                "bo.purVndContract.delete@1",
                "bo.purVndContract.list@1",
                "bo.purVndContract.paymentCreate@1",
                "bo.purVndContract.paymentDelete@1",
                "bo.purVndContract.paymentPaid@1",
                "bo.purVndContract.paymentUpdate@1",
                "bo.purVndContract.update@1",
                "bo.purVndPortal.accountChange@1",
                "bo.purVndPortal.accounts@1",
                "bo.purVndPortal.ack@1",
                "bo.purVndPortal.acks@1",
                "bo.purVndPortal.decide@1",
                "bo.purVndPortal.invite@1",
                "bo.purVndPortal.po@1",
                "bo.purVndPortal.pos@1",
                "bo.purVndPortal.priceList@1",
                "bo.purVndPortal.session@1",
                "bo.purVndPortal.signInRequest@1",
                "bo.purVndPortal.signInVerify@1",
                "bo.purVndPortal.signOut@1",
                "bo.purVndQuote.attachment@1",
                "bo.purVndQuote.attachmentAdd@1",
                "bo.purVndQuote.attachmentDelete@1",
                "bo.purVndQuote.create@1",
                "bo.purVndQuote.delete@1",
                "bo.purVndQuote.search@1",
                "bo.purVndQuote.update@1",
                "fo.arrivals.expected@1",
                "fo.availability.chart@1",
                "fo.availability.contractStatus@1",
                "fo.availability.source@1",
                "fo.availability.sourceV2@1",
                "fo.availability.summary@1",
                "fo.clerk.login@1",
                "fo.clerk.rights.get@1",
                "fo.client.picks@1",
                "fo.dashboard.currentStatus@1",
                "fo.dashboard.forecast@1",
                "fo.dashboard.houseMix@1",
                "fo.dashboard.revenue@1",
                "fo.dashboard.rooms@1",
                "fo.dashboard.segments@1",
                "fo.dashboard.today@1",
                "fo.departures.expected@1",
                "fo.departures.onDate@1",
                "fo.deposit.byFolio@1",
                "fo.deposit.codes@1",
                "fo.deposit.folios@1",
                "fo.deposit.transactions@1",
                "fo.discrepancy.blockFolios@1",
                "fo.discrepancy.occupiedFolios@1",
                "fo.discrepancy.rooms@1",
                "fo.folio.detail@1",
                "fo.folio.windowLines@1",
                "fo.group.search@1",
                "fo.groups.online@1",
                "fo.hkInOut.arrivals@1",
                "fo.hkInOut.checkLog@1",
                "fo.hkInOut.departures@1",
                "fo.hkmsg.received@1",
                "fo.hkmsg.sent@1",
                "fo.hotelDate.get@1",
                "fo.houseFrame.discrepancy@1",
                "fo.houseFrame.forecast@1",
                "fo.houseFrame.housekeeping@1",
                "fo.houseFrame.movement@1",
                "fo.houseFrame.projection@1",
                "fo.housekeeping.blocks@1",
                "fo.housekeeping.duty@1",
                "fo.housekeeping.oos@1",
                "fo.housekeeping.rooms@1",
                "fo.housekeeping.staff@1",
                "fo.inhouse.folioRows@1",
                "fo.inhouse.foliosArriving@1",
                "fo.inhouse.foliosInHouse@1",
                "fo.inhouse.guestsArriving@1",
                "fo.inhouse.guestsInHouse@1",
                "fo.inhouse.list@1",
                "fo.itemPosted.byDay@1",
                "fo.itemPosted.byFolio@1",
                "fo.itemPosted.byRef@1",
                "fo.lookup.allotmentDays@1",
                "fo.lookup.allotments@1",
                "fo.lookup.arBalances@1",
                "fo.lookup.arClients@1",
                "fo.lookup.balanceCodes@1",
                "fo.lookup.billConfig@1",
                "fo.lookup.billConfigInfo@1",
                "fo.lookup.cgCategories@1",
                "fo.lookup.clerkPermissions@1",
                "fo.lookup.clerkPermissionsByClerk@1",
                "fo.lookup.clients@1",
                "fo.lookup.cnfList@1",
                "fo.lookup.crReports@1",
                "fo.lookup.crRptGroups@1",
                "fo.lookup.currencies@1",
                "fo.lookup.deniedReasons@1",
                "fo.lookup.extraBedInv@1",
                "fo.lookup.folioLogDef@1",
                "fo.lookup.foliosOfOtherHotels@1",
                "fo.lookup.forexRates@1",
                "fo.lookup.functions@1",
                "fo.lookup.globalParamRows@1",
                "fo.lookup.hkStaff@1",
                "fo.lookup.hotel@1",
                "fo.lookup.hotelDailyNotes@1",
                "fo.lookup.hotelParameterDates@1",
                "fo.lookup.houseFolios@1",
                "fo.lookup.houseRooms@1",
                "fo.lookup.jobDefs@1",
                "fo.lookup.lostFound@1",
                "fo.lookup.nightAuditStatus@1",
                "fo.lookup.nightPackJobs@1",
                "fo.lookup.ownerExpCodes@1",
                "fo.lookup.ownerFocArrivals@1",
                "fo.lookup.ownerFocDepartures@1",
                "fo.lookup.ownerRooms@1",
                "fo.lookup.packages@1",
                "fo.lookup.posRvcs@1",
                "fo.lookup.posTables@1",
                "fo.lookup.printerParams@1",
                "fo.lookup.publicAreas@1",
                "fo.lookup.reportSecurity@1",
                "fo.lookup.residenceFolios@1",
                "fo.lookup.residenceGuests@1",
                "fo.lookup.roomBudget@1",
                "fo.lookup.roomList@1",
                "fo.lookup.roomOos@1",
                "fo.lookup.roomOwners@1",
                "fo.lookup.roomSurcharges@1",
                "fo.lookup.salesAccounts@1",
                "fo.lookup.serviceBookings@1",
                "fo.lookup.serviceDefs@1",
                "fo.lookup.serviceUnits@1",
                "fo.lookup.taClasses@1",
                "fo.lookup.wakeupDatabase@1",
                "fo.lookup.wakeups@1",
                "fo.lookup.wakeupsByDay@1",
                "fo.lookup.wakeupsByFolio@1",
                "fo.lookup.wsParameters@1",
                "fo.masterdata.balancecode@1",
                "fo.masterdata.balanceorder@1",
                "fo.masterdata.benefit@1",
                "fo.masterdata.bookby@1",
                "fo.masterdata.bookstatus@1",
                "fo.masterdata.breakfastcode@1",
                "fo.masterdata.buildings@1",
                "fo.masterdata.cancelreason@1",
                "fo.masterdata.clerk@1",
                "fo.masterdata.clerkgroup@1",
                "fo.masterdata.commentcode@1",
                "fo.masterdata.company@1",
                "fo.masterdata.country@1",
                "fo.masterdata.creditcardtype@1",
                "fo.masterdata.cruises@1",
                "fo.masterdata.currency@1",
                "fo.masterdata.depositcode@1",
                "fo.masterdata.floor@1",
                "fo.masterdata.functionroom@1",
                "fo.masterdata.functionroomtype@1",
                "fo.masterdata.geographic1@1",
                "fo.masterdata.geographic2@1",
                "fo.masterdata.groupstatus@1",
                "fo.masterdata.grouptype@1",
                "fo.masterdata.interest@1",
                "fo.masterdata.itemgroup@1",
                "fo.masterdata.items@1",
                "fo.masterdata.itemunit@1",
                "fo.masterdata.language@1",
                "fo.masterdata.mailing@1",
                "fo.masterdata.marketbusiness@1",
                "fo.masterdata.marketchannel@1",
                "fo.masterdata.marketsegment@1",
                "fo.masterdata.mbrinterest@1",
                "fo.masterdata.meal@1",
                "fo.masterdata.membercategory@1",
                "fo.masterdata.membertype@1",
                "fo.masterdata.origin@1",
                "fo.masterdata.packagecode@1",
                "fo.masterdata.party@1",
                "fo.masterdata.payment@1",
                "fo.masterdata.paymentmode@1",
                "fo.masterdata.paymenttype@1",
                "fo.masterdata.profiletype@1",
                "fo.masterdata.purpose@1",
                "fo.masterdata.ratereason@1",
                "fo.masterdata.reportinfo@1",
                "fo.masterdata.roomattributes@1",
                "fo.masterdata.roomexposures@1",
                "fo.masterdata.rooms@1",
                "fo.masterdata.roomtypes@1",
                "fo.masterdata.salesaction@1",
                "fo.masterdata.salesresult@1",
                "fo.masterdata.servicecharge@1",
                "fo.masterdata.specialservice@1",
                "fo.masterdata.specialtax@1",
                "fo.masterdata.state@1",
                "fo.masterdata.tax@1",
                "fo.masterdata.title@1",
                "fo.masterdata.transactioncodes@1",
                "fo.masterdata.transactiontype@1",
                "fo.masterdata.transfertype@1",
                "fo.masterdata.trnautopost@1",
                "fo.masterdata.vip@1",
                "fo.masterdata.wings@1",
                "fo.pos.post@1",
                "fo.procReport.birthdays@2",
                "fo.procReport.checkoutToday@1",
                "fo.procReport.inHouseGuests@1",
                "fo.procReport.regForeigners@1",
                "fo.procReport.roomDiscrepancy@1",
                "fo.purInt.minibar@1",
                "fo.purInt.stockLinks@1",
                "fo.ratecodes.list@1",
                "fo.report.guestStatsBySegment@1",
                "fo.report.production@1",
                "fo.report.productionRevenue@1",
                "fo.report.roomTypeOccupancy@1",
                "fo.reservation.list@1",
                "fo.reservation.listFigures@1",
                "fo.revenue.facts@2",
                "fo.roomplan.bars@1",
                "fo.roomplan.rooms@1",
                "fo.search.folioByConfirm@1",
                "fo.search.folioByNum@1",
                "fo.search.foliosByArrival@1",
                "fo.search.foliosByDeparture@1",
                "fo.search.foliosByGroup@1",
                "fo.search.foliosByStatus@1",
                "fo.search.foliosByStatusArrival@1",
                "fo.search.profileNation@1",
                "fo.settings.globalParam@1",
                "fo.walkin.folios@1",
                "fo.walkin.rooms@1",
                "pos.cashier.byInitial@1",
                "pos.cashier.login@1",
                "pos.check.close@1",
                "pos.check.detail@1",
                "pos.check.list@1",
                "pos.check.open@1",
                "pos.check.pay@1",
                "pos.check.postItem@1",
                "pos.check.send@1",
                "pos.clerk.permissions@1",
                "pos.dashboard.revenue@1",
                "pos.meal.periods@1",
                "pos.menu.items@1",
                "pos.menu.tree@1",
                "pos.outbox.claim@1",
                "pos.outbox.complete@1",
                "pos.outbox.source@1",
                "pos.outlets.list@1",
                "pos.purRcp.recipe@1",
                "pos.purRcp.recipes@1",
                "pos.shift.payments@1",
                "pos.tender.modes@1",
                "fo.lookup.floorObjects@1",
                "fo.lookup.hotelMapRooms@1",
                "fo.lookup.ownerExpLines@1",
                "fo.lookup.ownerMonthExp@1",
                "fo.lookup.ownerMonthIncome@1",
                "fo.lookup.ownerRoomRevenue@1",
                "fo.lookup.ownerRoomShares@1",
                "fo.lookup.rateCodeFlags@1",
                "fo.lookup.roomMapInfor@1",
                "fo.lookup.salesActivities@1",
                "fo.lookup.userDefine1@1",
                "fo.lookup.userDefine2@1",
                "fo.lookup.userDefine3@1",
                "fo.lookup.userDefine4@1",
                "fo.lookup.userDefine5@1",
                "fo.lookup.userDefine6@1",
                "fo.lookup.userDefine7@1",
                "fo.lookup.userDefine8@1",
                "bo.gl.adjustLog@1",
                "bo.gl.allocCreate@1",
                "bo.gl.allocPreview@1",
                "bo.gl.allocRules@1",
                "bo.gl.allocRuleSave@1",
                "bo.gl.monthEnd@1",
                "bo.gl.monthEndSave@1",
                "bo.gl.adjustBalances@1",
                "bo.gl.adjustConfig@1",
                "bo.gl.adjustConfigSave@1",
                "bo.gl.adjustRuns@1",
                "bo.gl.adjustPost@1",
                "bo.gl.adjustReverse@1",
                "bo.gl.periodCheck@1",
                "bo.gl.periodSet@1",
                "bo.gl.budgetActual@1",
                "bo.purSec.clerkRights@1",
                "bo.purSec.clerkRightsSet@1",
                "bo.purSec.reportGrants@1",
                "bo.purSec.reportGrantsSet@1",
                "fo.lookup.maintainJobs@1",
                "fo.lookup.maintainJob@1",
                "fo.lookup.roomMaintainants@1",
                "fo.lookup.roomMaintainantsOfJob@1",
                "fo.lookup.roomPlaces@1",
                "fo.lookup.voucherFolios@1",
                "fo.lookup.coJobConfig@1",
                "fo.lookup.coCheckList@1",
                "bo.pur.itemsAfter@1",
                "bo.pur.poAfter@1",
                "bo.purStr.handoff@1",
                "bo.purStr.reopen@1",
                "fo.reservation.listPage@1",
                "fo.reservation.listNames@1",
                "fo.reservation.listBalances@1",
                "bo.purRpt.receivingLines@1",
                "fo.telephone.pending@1",
                "fo.telephone.guestsByStatus@1",
                "fo.telephone.guestsByFolio@1",
                "fo.telephone.stays@1",
                "fo.telephone.departures@1",
                "fo.telephone.rooms@1",
                "fo.report.breakfastStays@1",
                "fo.report.breakfastChecks@1",
                "bo.arap.memberCountry@1",
                "bo.arap.memberBusinessType@1",
                "bo.arap.memberCardType@1",
                "bo.arap.memberPaymentMode@1",
                "bo.arap.memberCategory@1",
                "bo.arap.memberType@1",
                "fo.procReport.revenueDaily@1",
                "fo.procReport.revenueDailyRoom@1",
                "fo.procReport.revenueDailyFb@1",
                "fo.procReport.revenueDailyMod@1",
                "fo.procReport.dailyRevenueDetail@1",
                "fo.procReport.roomNightRevenue@1",
                "fo.procReport.taRevenueStats@1",
                "fo.procReport.itemPostedByFolio@1",
                "fo.report.salespersonStays@1",
                "bo.security.list.clerkReportGrants@1",
                "bo.fixedAsset.list.deprPostLines@1",
                "bo.gl.list.posInvoiceJournals@1",
                "bo.gl.get.voucherHeader@1",
                "bo.gl.get.draftVoucherHeader@1",
                "bo.gl.list.draftVoucherLines@1",
                "bo.ap.list.voucherPayments@1",
                "bo.ar.list.voucherPayments@1",
                "bo.ap.list.voucherLines@1",
                "bo.ar.list.voucherLines@1",
                "bo.ap.list.accountGroups@1",
                "bo.ar.list.accountGroups@1",
                "bo.config.list.currencies@1",
                "bo.gl.list.accountCashFlags@1",
                "bo.inventory.get.draftVoucher@1",
                "bo.inventory.list.draftVoucherLines@1",
                "bo.inventory.list.vouchersByNo@1",
                "bo.inventory.list.issueLines@1",
                "bo.inventory.list.voucherAccounts@1",
                "bo.inventory.list.requisitionVouchers@1",
                "bo.receiving.list.headersByNo@1",
                "bo.receiving.list.printLines@1",
                "bo.receiving.get.draftHeader@1",
                "bo.receiving.list.draftLines@1",
                "fo.report.list.departedFolios@1",
                "fo.report.list.folioRevenue@1",
                "fo.report.list.codeRevenue@1",
                "fo.report.list.transactionCodes@1",
                "fo.report.list.folioBills@1",
                "pos.payment.list.reportInvoices@1",
                "pos.check.list.taxRowCounts@1",
                "pos.payment.list.allModes@1",
                "pos.menu.list.revenueLinks@1",
                "pos.menu.list.itemClasses@1",
                "pos.menu.list.allMealPeriods@1",
                "bo.is.foTrnEdits@1",
                "bo.is.foTrnEditSave@1",
                "bo.is.foTrnEditDelete@1",
                "bo.is.arPaymentMap@1",
                "bo.is.arPaymentSave@1",
                "bo.is.arPaymentCreate@1",
                "bo.is.arPaymentDelete@1",
                "bo.is.posDatabases@1",
                "bo.is.posDatabaseSave@1",
                "bo.is.posDatabaseDelete@1",
                "bo.is.taxDefs@1",
                "bo.is.taxCodeSave@1",
                "bo.is.taxTypeSave@1",
                "fo.report.get.dailyRevenueSummary@1",
                "fo.report.list.dailyRevenueReport@1",
                "bo.is.vatRates@1",
                "bo.is.vatRateOn@1",
                "bo.is.vatRateSave@1",
                "bo.is.citParams@1",
                "bo.is.citParamSave@1",
                "bo.is.interfaceSetting@1",
                "bo.is.interfaceSettingSave@1",
                "bo.is.accountMaps@1",
                "bo.is.accountMapSave@1",
                "bo.is.accountMapDelete@1",
                "bo.gl.trnAgg@1",
                "bo.gl.relAgg@1",
                "bo.gl.closingTypes@1",
                "bo.gl.trnRows@1",
                "bo.gl.jvHeaders@1",
                "bo.gl.relRows@1",
                "fo.report.list.drDetailTable@1",
                "fo.report.list.postedItemRevenue@1",
                "fo.report.list.clientSegments@1",
                "bo.gl.list.monthBalances@1",
                "bo.gl.list.personStsCodes@1",
                "bo.gl.list.loadedVouchers@1",
                "bo.gl.list.drDetail@1",
                "bo.gl.list.drBudget@1",
                "bo.gl.list.taxInvoices@1",
                "bo.gl.list.taxInvoicesByDate@1",
                "bo.config.list.taxDefinitions@1",
                "bo.ar.list.invoiceClients@1",
                "bo.gl.list.fcurrOpenings@1",
                "bo.receiving.list.headersByPeriod@1",
                "fo.report.list.printedBills@1",
                "bo.ar.list.applications@1",
                "bo.ar.list.documentStays@1",
                "bo.ar.list.invoiceDates@1",
                "fo.report.list.arTransfers@1",
                "pos.outlet.list.linkFolios@1",
                "bo.fixedAsset.list.deprPosts@1",
                "bo.fixedAsset.list.assetAccounts@1",
                "bo.inventory.list.trnRange@1",
                "bo.inventory.list.voucherHeaders@1",
                "bo.gl.list.voucherHeadersByDate@1",
                "bo.purRpt.poLineFacts@1",
                "bo.fa.masterDepartments@1",
                "bo.fa.masterLocations@1",
                "bo.fa.departmentSave@1",
                "bo.fa.departmentDelete@1",
                "bo.fa.locationSave@1",
                "bo.fa.locationDelete@1",
                "bo.arap.apMovement@1",
                "bo.ar.list.statementClient@1",
                "fo.report.list.statementFolios@1",
                "fo.report.list.statementLines@1",
                "fo.report.list.statementGroups@1",
                "fo.report.list.productionForecast@1",
                "fo.report.list.tenDayForecast@1",
                "fo.report.list.resForecast@1",
                "fo.report.list.dailyOccupancyPace@1",
                "bo.gl.trialBalance@1",
                "bo.gl.allocLog@1",
                "bo.gl.allocLogRows@1",
                "bo.gl.allocLogCreate@1",
                "bo.gl.allocLogDelete@1",
                "fo.report.list.revenueDayCounts@1",
                "bo.gl.list.trnOpening@1",
                "bo.gl.list.relOpening@1",
                "bo.inventory.list.receivingLines@1",
                "bo.ar.get.versions@1",
                "bo.gl.list.trnOrgRows@1",
                "bo.gl.list.jvHeadersPerson@1",
                "bo.fixedAsset.list.assetCards@1",
                "bo.ar.delete.application@1",
                "bo.ar.get.scriptVersion@1",
                "bo.ar.apply.documents@1",
                "bo.inventory.list.trnDetail@1",
                "bo.gl.list.jvDescByPeriod@1",
                "bo.ar.save.master@1",
                "bo.ar.list.periodDetail@1",
                "fo.reservation.create.booking@1",
                "fo.stay.update.checkIn@1",
                "fo.stay.update.checkOut@1",
                "bo.ar.save.ems@1",
                "bo.ar.list.glPullable@1",
                "bo.ap.list.paymentList@1",
                "fo.report.list.autoPostCodes@1",
                "bo.ar.save.document@1",
                "bo.inventory.list.stockHandoffQueue@1",
                "bo.inventory.list.stockHandoffs@1",
                "bo.inventory.handoff.stockVoucher@1",
                "bo.inventory.get.stockHandoffScriptVersion@1",
                "bo.ar.save.transfer@1",
                "bo.ar.save.split@1",
                "bo.ar.save.client@1",
                "bo.fixedAsset.get.assetInquiry@1",
                "bo.fixedAsset.list.depreciation@1",
                "bo.fixedAsset.list.assetCard@1",
                "bo.fixedAsset.list.deprGroups@1",
                "bo.fixedAsset.get.deprCheck@1",
                "bo.fixedAsset.list.deprRuns@1",
                "bo.fixedAsset.post.deprRun@1",
                "bo.ar.save.statement@1",
                "bo.ar.list.statementBatch@1",
                "bo.inventory.list.rcvHandoffQueue@1",
                "bo.inventory.get.rcvHandoffPo@1",
                "bo.inventory.list.rcvHandoffs@1",
                "bo.inventory.handoff.receipt@1",
                "bo.inventory.get.depletionSettings@1",
                "bo.inventory.list.depletions@1",
                "bo.inventory.get.depletionSource@1",
                "bo.inventory.get.depletionStock@1",
                "bo.inventory.post.depletion@1",
                "bo.inventory.reopen.depletion@1",
                "bo.inventory.get.foDepletionSource@1",
                "bo.inventory.post.foDepletion@1",
                "bo.inventory.reopen.foDepletion@1",
            ]
        );
        // RT-3026 slice 3 C: the POS depletion preview of an agent tenant is two reads (SMILE_Bo_InvDepletionSourceRun: the POS source per day;
        // SMILE_Bo_InvDepletionStockRun: the SMILE_BO stock side and the depletion state), the post and the reopen are keyed writes in one site
        // transaction (the depletion log row, keyed by the request key / the post row's ReopenKey, makes a replay write nothing).
        let src = m.lookup("bo.inventory.get.depletionSource").unwrap();
        assert_eq!((src.kind.as_str(), src.idempotent), ("read", true));
        let sargs: Vec<&str> = src.calls[0].params.iter().map(|p| p.arg.as_str()).collect();
        assert_eq!(sargs, ["posDatabase", "hotelId", "fromDate", "toDate"]);
        let stock = m.lookup("bo.inventory.get.depletionStock").unwrap();
        assert_eq!(stock.calls[0].proc_name, "SMILE_Bo_InvDepletionStockRun");
        assert_eq!(stock.calls[0].params.len(), 9);
        let post = m.lookup("bo.inventory.post.depletion").unwrap();
        assert_eq!((post.kind.as_str(), post.target_db.as_deref()), ("write", Some("SMILE_BO")));
        assert_eq!(post.calls[0].proc_name, "SMILE_Bo_InvDepletionPostRun");
        assert!(post.calls[0].params.iter().any(|p| p.arg == "requestKey"));
        let reopen = m.lookup("bo.inventory.reopen.depletion").unwrap();
        let rargs: Vec<&str> = reopen.calls[0].params.iter().map(|p| p.arg.as_str()).collect();
        assert_eq!(rargs, ["reopenKey", "depletionId", "expectedRowVer", "reason", "hotelId", "actor"]);
        for p in ["smile_bo_invdepletionsourcerun", "smile_bo_invdepletionstockrun", "smile_bo_invdepletionpostrun", "smile_bo_invdepletionreopenrun"] {
            assert!(m.allowed(p), "{p}");
        }
        // RT-3026 slice 3 D: the FO preview is ONE read (SMILE_Bo_InvDepletionFoSourceRun: 485's state, the FO postings of the range, the SMILE_BO
        // stock side), the FO post and reopen are keyed writes in one site transaction (script version 3).
        let fo = m.lookup("bo.inventory.get.foDepletionSource").unwrap();
        assert_eq!((fo.kind.as_str(), fo.idempotent), ("read", true));
        let fargs: Vec<&str> = fo.calls[0].params.iter().map(|p| p.arg.as_str()).collect();
        assert_eq!(fargs, ["fromDate", "toDate", "hotelId"]);
        let fpost = m.lookup("bo.inventory.post.foDepletion").unwrap();
        assert_eq!((fpost.kind.as_str(), fpost.target_db.as_deref()), ("write", Some("SMILE_BO")));
        assert_eq!(fpost.calls[0].proc_name, "SMILE_Bo_InvDepletionFoPostRun");
        assert!(fpost.calls[0].params.iter().any(|p| p.arg == "requestKey"));
        assert_eq!(fpost.calls[0].params.len(), 15);
        let freopen = m.lookup("bo.inventory.reopen.foDepletion").unwrap();
        assert_eq!(freopen.calls[0].proc_name, "SMILE_Bo_InvDepletionFoReopenRun");
        for p in ["smile_bo_invdepletionfosourcerun", "smile_bo_invdepletionfopostrun", "smile_bo_invdepletionforeopenrun"] {
            assert!(m.allowed(p), "{p}");
        }
        // RT-3026 slice 3: the stock depletion settings and log reads of an agent tenant are two reads of SMILE_Bo_InvDepletionSettingsRun and
        // SMILE_Bo_InvDepletionsRun (each answers the site script version first); both procs are on the allowlist.
        let ds = m.lookup("bo.inventory.get.depletionSettings").unwrap();
        assert_eq!((ds.kind.as_str(), ds.idempotent), ("read", true));
        assert_eq!(ds.target_db.as_deref(), Some("SMILE_BO"));
        assert_eq!(ds.calls[0].proc_name, "SMILE_Bo_InvDepletionSettingsRun");
        let dargs: Vec<&str> = ds.calls[0].params.iter().map(|p| p.arg.as_str()).collect();
        assert_eq!(dargs, ["hotelId", "posDatabase"]);
        let dl = m.lookup("bo.inventory.list.depletions").unwrap();
        assert_eq!(dl.calls[0].proc_name, "SMILE_Bo_InvDepletionsRun");
        let largs: Vec<&str> = dl.calls[0].params.iter().map(|p| p.arg.as_str()).collect();
        assert_eq!(largs, ["depletionId", "requestKey", "posRvc", "fromDate", "toDate", "top"]);
        for p in ["smile_bo_invdepletionsettingsrun", "smile_bo_invdepletionsrun"] {
            assert!(m.allowed(p), "{p}");
        }
        // RT-3026 slice 2: the receiving handoff of an agent tenant is one keyed write of SMILE_Pur_BoRcvHandoffRun (the request key
        // is the site log row's RequestId, so a replay writes nothing) and three reads, the PO read answering the script version first
        // (azolo-bo's version gate, folded into it to keep the unprofiled hello within 75 % of the cap); all on the allowlist.
        let rh = m.lookup("bo.inventory.handoff.receipt").unwrap();
        assert_eq!((rh.kind.as_str(), rh.idempotent), ("write", true));
        assert_eq!(rh.target_db.as_deref(), Some("SMILE_BO"));
        assert_eq!(rh.calls[0].proc_name, "SMILE_Pur_BoRcvHandoffRun");
        let rargs: Vec<&str> = rh.calls[0].params.iter().map(|p| p.arg.as_str()).collect();
        assert_eq!(
            rargs,
            [
                "requestKey",
                "poId",
                "fingerprint",
                "vDate",
                "desc",
                "linesJson",
                "allowOverQty",
                "boClerkId",
                "foClerkId",
                "hotelId"
            ]
        );
        for p in [
            "smile_pur_borcvhandoffrun",
            "smile_pur_borcvqueuerun",
            "smile_pur_borcvporun",
            "smile_pur_borcvlistrun",
        ] {
            assert!(m.allowed(p), "{p}");
        }
        // RT-3026: the stock handoff of an agent tenant is one keyed write of SMILE_Pur_BoHandoffRun (the request key is the
        // site log row's RequestId, so a replay writes nothing) and two reads; all three procs are on the allowlist.
        let sh = m.lookup("bo.inventory.handoff.stockVoucher").unwrap();
        assert_eq!((sh.kind.as_str(), sh.idempotent), ("write", true));
        assert_eq!(sh.target_db.as_deref(), Some("SMILE_BO"));
        assert_eq!(sh.calls[0].proc_name, "SMILE_Pur_BoHandoffRun");
        let sargs: Vec<&str> = sh.calls[0].params.iter().map(|p| p.arg.as_str()).collect();
        assert_eq!(
            sargs,
            [
                "requestKey",
                "vSeq",
                "fingerprint",
                "boClerkId",
                "foClerkId",
                "hotelId"
            ]
        );
        for p in [
            "smile_pur_bohandoffrun",
            "smile_pur_bohandoffqueuerun",
            "smile_pur_bohandofflistrun",
            "smile_pur_bohandoffscriptversion",
        ] {
            assert!(m.allowed(p), "{p}");
        }
        // RT-3026 review: the version gate is a parameterless idempotent read.
        let shv = m
            .lookup("bo.inventory.get.stockHandoffScriptVersion")
            .unwrap();
        assert_eq!((shv.kind.as_str(), shv.idempotent), ("read", true));
        assert_eq!(shv.calls[0].proc_name, "SMILE_Pur_BoHandoffScriptVersion");
        assert!(shv.calls[0].params.is_empty());
        // RT-3020: the 454 trial balance on a site is one idempotent read of SMILE_Bo_GlTrialBalance
        // (period range and zero-row switch, all optional) and the proc is on the allowlist.
        let tb = m.lookup("bo.gl.trialBalance").unwrap();
        assert_eq!((tb.kind.as_str(), tb.idempotent), ("read", true));
        assert_eq!(tb.target_db.as_deref(), Some("SMILE_BO"));
        assert_eq!(tb.calls.len(), 1);
        assert_eq!(tb.calls[0].proc_name, "SMILE_Bo_GlTrialBalance");
        let tbargs: Vec<&str> = tb.calls[0].params.iter().map(|p| p.arg.as_str()).collect();
        assert_eq!(tbargs, ["fromPeriod", "toPeriod", "omitZero"]);
        assert!(m.allowed("smile_bo_gltrialbalance"));
        // RT-3020: the GL allocation log is two reads and two writes of site procs of smile_bo_gl_alloc_log.sql.
        for (name, kind, proc_name) in [
            ("bo.gl.allocLog", "read", "SMILE_Bo_GlAllocLog"),
            ("bo.gl.allocLogRows", "read", "SMILE_Bo_GlAllocLogRows"),
            ("bo.gl.allocLogCreate", "write", "SMILE_Bo_GlAllocLogCreate"),
            ("bo.gl.allocLogDelete", "write", "SMILE_Bo_GlAllocLogDelete"),
        ] {
            let op = m.lookup(name).unwrap();
            assert_eq!(op.kind, kind, "{name}");
            assert_eq!(op.target_db.as_deref(), Some("SMILE_BO"), "{name}");
            assert_eq!(op.calls.len(), 1, "{name}");
            assert_eq!(op.calls[0].proc_name, proc_name, "{name}");
            assert!(m.allowed(&proc_name.to_lowercase()), "{name}");
        }
        // RT-0528: the clerk login is a keyless, non-idempotent write on vendor LogIn; its
        // ComputerName is a manifest constant, the rest are caller args.
        let login = m.lookup("fo.clerk.login").unwrap();
        assert_eq!((login.kind.as_str(), login.idempotent), ("write", false));
        assert_eq!(login.target_db.as_deref(), Some("SMILE_FO"));
        assert_eq!(login.calls[0].proc_name, "LogIn");
        let args: Vec<&str> = login.calls[0]
            .params
            .iter()
            .map(|p| p.arg.as_str())
            .collect();
        assert_eq!(args, ["clerkId", "passwordHash", "todayPassword", ""]);
        assert!(login.calls[0].params[3].has_value());
        let rights = m.lookup("fo.clerk.rights.get").unwrap();
        assert_eq!(rights.kind, "read");
        assert_eq!(rights.calls[0].proc_name, "UGetUserPermission");
        // RT-2994: the AP movement report is one idempotent read of the vendor proc APrptMovement,
        // whose only parameter is the report date, and the proc is on the allowlist.
        let movement = m.lookup("bo.arap.apMovement").unwrap();
        assert_eq!(
            (movement.kind.as_str(), movement.idempotent),
            ("read", true)
        );
        assert_eq!(movement.target_db.as_deref(), Some("SMILE_BO"));
        assert_eq!(movement.calls.len(), 1);
        assert_eq!(movement.calls[0].proc_name, "APrptMovement");
        let margs: Vec<&str> = movement.calls[0]
            .params
            .iter()
            .map(|p| p.arg.as_str())
            .collect();
        assert_eq!(margs, ["date"]);
        assert!(m.allowed("aprptmovement"));
        for p in [
            "login",
            "ugetuserpermission",
            "availabilitychartnew",
            "rptreservmasterlist",
        ] {
            assert!(m.allowed(p), "{p}");
        }
        let hash = crate::sha256_hex(m.procs.join("\n").as_bytes());
        assert_eq!(m.allowlist_hash, hash);
    }

    fn with(procs: &str, ops: &str) -> Result<Manifest, String> {
        Manifest::parse(
            format!(
                r#"{{"manifest_version":2,"allowlist_hash":"x","procs":{procs},"excluded_proc_patterns":["^MM_Danger"],"ops":{ops}}}"#
            )
            .as_bytes(),
        )
    }

    #[test]
    fn refuses_bad_manifests() {
        assert!(with(concat!(r#"["xp_"#, r#"cmdshell"]"#), "[]").is_err());
        assert!(with(r#"["mm_danger_x"]"#, "[]").is_err());
        assert!(with(r#"["dbo.X"]"#, "[]").is_err());
        let op = |params: &str| {
            format!(
                r#"[{{"name":"a.b.c","contract_ver":1,"kind":"read","target":"FO","target_db":"SMILE_FO","timeout_ms":1,"idempotent":true,"calls":[{{"proc":"P","params":{params}}}]}}]"#
            )
        };
        assert!(with(r#"["P"]"#, &op("[]")).is_ok());
        assert!(with(r#"["Q"]"#, &op("[]")).is_err());
        let routed = |target: &str, db: &str| {
            with(
                r#"["P"]"#,
                &format!(
                    r#"[{{"name":"a.b.c","contract_ver":1,"kind":"read","target":"{target}","target_db":{db},"timeout_ms":1,"idempotent":true,"calls":[{{"proc":"P","params":[]}}]}}]"#
                ),
            )
        };
        assert!(routed("POS", r#""SMILE_POS""#).is_ok());
        assert!(routed("BO", r#""SMILE_BO""#).is_ok());
        assert!(
            routed("FO", r#""SMILE_POS""#).is_err(),
            "target_db must match target"
        );
        assert!(
            routed("PMS", r#""MM_PMS""#).is_err(),
            "MM_PMS is never a target"
        );
        assert!(
            routed("FO", "null").is_err(),
            "an op with calls needs a target_db"
        );
        assert!(
            Manifest::parse(
                EMBEDDED
                    .replace("\"manifest_version\": 2", "\"manifest_version\": 1")
                    .as_bytes()
            )
            .is_err(),
            "a v1 manifest is refused"
        );
        assert!(
            with(
                r#"["P"]"#,
                &op(r#"[{"name":"A","type":"money","arg":"a"}]"#)
            )
            .is_err()
        );
        assert!(
            with(
                r#"["P"]"#,
                &op(r#"[{"name":"A","type":"int","arg":"a","value":1}]"#)
            )
            .is_err()
        );
        assert!(
            with(
                r#"["P"]"#,
                &op(r#"[{"name":"A","type":"int","arg":"a"},{"name":"a","type":"int","arg":"b"}]"#)
            )
            .is_err()
        );
        assert!(
            with(
                r#"["P"]"#,
                &op(r#"[{"name":"ReturnValue","type":"int","output":true}]"#)
            )
            .is_err()
        );
        assert!(
            with(
                r#"["P"]"#,
                &op(r#"[{"name":"A","type":"int","arg":"a","extra":1}]"#)
            )
            .is_err()
        );
    }
}
