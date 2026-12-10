//! Strategy (a): open checks (`Strategies/OpenCheckCapture.cs`). Each cycle reads the
//! whole open set of the Tmp* tables, hashes every check as one unit and compares it with
//! the shadow. A changed check is re-read until two consecutive reads agree (NOLOCK can
//! see half-written checks). A check missing for several polls is tombstoned with the
//! reason found in Invoice (closed) or InvoiceCxl/VoidTrn (void).
//!
//! Two-phase detection (RT-0759, ADR 0153): between full reads, phase 1 reads one tiny
//! signature row per check and table, and phase 2 reads only the checks whose signature
//! moved (or that are new). A full read runs every `open_full_read_every` cycles, when the
//! source has no signatures, and after a reset. A check an order command just wrote
//! (`CaptureContext::open_forced`, RT-1309) is read in phase 2 whatever its signature, so
//! its rows never wait for the next full read.

use std::collections::{HashMap, HashSet};
use std::sync::{MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use dl_hash::{Digest, Sha256};

use super::codecs::value_codec;
use super::context::CaptureContext;
use super::error::{CaptureError, ErrorKind, Result};
use super::pipeline::{self, CapturedRow, ChangeSet, TombChange};
use super::plan::PlanTable;
use super::report::CaptureReport;
use super::source::{CheckSignature, SourceQuery, value_or_null};
use super::state::{Shadow, ShadowEntry, ShadowWrite, StateCommit};
use super::util::{DotNetDict, invariant_string};
use crate::contracts::hashing::ordinal_cmp;
use crate::contracts::mapping::RawValue;
use crate::contracts::wire::SyncTombstone;
use crate::util::ctx::Ctx;
use crate::util::stj::{self, Style, Writer, eq_ignore_case};

/// The stream every open-check table writes to.
pub const STREAM: &str = "open";
/// Shadow table of the per-check hashes.
pub const OPEN_TABLE: &str = "$open";
/// Cursor of the vanish counters (JSON object check key to misses).
pub const MISS_CURSOR: &str = "open:misses";

struct CheckState {
    key: String,
    value: RawValue,
    /// Table name (ignoring case) to its rows.
    rows: Vec<(String, Vec<CapturedRow>)>,
    hash: String,
}

impl CheckState {
    fn rows_of(&self, table: &str) -> &[CapturedRow] {
        self.rows
            .iter()
            .find(|(t, _)| eq_ignore_case(t, table))
            .map_or(&[], |(_, r)| r.as_slice())
    }

    fn seal(&mut self) {
        let mut lines: Vec<String> = self
            .rows
            .iter()
            .flat_map(|(t, rows)| {
                rows.iter()
                    .map(move |r| format!("{t}|{}|{}", r.state_key, r.hash()))
            })
            .collect();
        lines.sort_by(|a, b| ordinal_cmp(a, b));
        self.hash = dl_encoding::hex::encode(Sha256::digest(lines.join("\n").as_bytes()));
    }
}

/// Adds the time since `clock` to the pass's `phase` and restarts the clock.
fn lap(report: &mut CaptureReport, phase: &str, clock: &mut Instant) {
    let now = Instant::now();
    *report.open_phases.entry(phase.to_owned()).or_default() += now - *clock;
    *clock = now;
}

/// Appends one table's signatures to the per-check ones as `{table}={signature};`.
fn merge_signature(
    merged: &mut DotNetDict<CheckSignature>,
    table: &str,
    per: &DotNetDict<CheckSignature>,
) {
    for (key, sig) in per.iter() {
        let part = format!("{table}={};", sig.signature);
        match merged.get_mut(key) {
            Some(m) => m.signature.push_str(&part),
            None => merged.insert(
                key,
                CheckSignature {
                    value: sig.value.clone(),
                    signature: part,
                },
            ),
        }
    }
}

/// `JsonSerializer.Deserialize<Dictionary<string, int>>`.
fn load_misses(json: Option<&str>) -> Result<DotNetDict<i32>> {
    let mut d = DotNetDict::new();
    let Some(json) = json else { return Ok(d) };
    let bad = || {
        CaptureError::new(
            ErrorKind::Other,
            format!(
                "The JSON value could not be converted to System.Collections.Generic.Dictionary`2[System.String,System.Int32]. {json}"
            ),
        )
    };
    match stj::parse(json).map_err(|e| CaptureError::new(ErrorKind::Other, e.to_string()))? {
        dl_json::Value::Null => {}
        dl_json::Value::Object(map) => {
            for (k, v) in map.iter() {
                let n = stj::read_int::<i32>(v, stj::SNAKE, k).map_err(|_| bad())?;
                d.insert(k, n);
            }
        }
        _ => return Err(bad()),
    }
    Ok(d)
}

fn save_misses(misses: &DotNetDict<i32>) -> String {
    let mut w = Writer::new(Style::Compact);
    w.begin_object();
    for (k, n) in misses.iter() {
        w.key(k).int(i64::from(*n));
    }
    w.end_object();
    w.finish()
}

/// The per-check signatures of the last committed cycle and the cycles since the last
/// full read (`_lastSignatures`, `_cyclesSinceFull`). `last: None` makes the next cycle a
/// full read.
#[derive(Debug, Default)]
pub struct SignatureMemory {
    last: Option<DotNetDict<String>>,
    cycles_since_full: i32,
    last_full: Option<Instant>,
    /// Table name to the last signature read of a slow table.
    slow: HashMap<String, SlowSignature>,
    /// Check key to when it was first seen missing.
    first_miss: HashMap<String, Instant>,
}

/// The signature of a table too slow to sign every cycle.
#[derive(Debug)]
struct SlowSignature {
    taken: Instant,
    cost: Duration,
    per: DotNetDict<CheckSignature>,
}

impl SignatureMemory {
    /// `ForgetSignatures`: the next cycle reads everything (state was reset, ADR 0102).
    pub fn forget(&mut self) {
        self.last = None;
        self.slow.clear();
        self.first_miss.clear();
    }
}

/// The open-check strategy.
pub struct OpenCheckCapture<'a> {
    cx: &'a CaptureContext,
}

impl<'a> OpenCheckCapture<'a> {
    /// The strategy over `cx`.
    pub fn new(cx: &'a CaptureContext) -> OpenCheckCapture<'a> {
        OpenCheckCapture { cx }
    }

    /// One open-check cycle over `plans`.
    pub fn run(&self, plans: &[PlanTable], ctx: &Ctx) -> Result<CaptureReport> {
        let mut report = CaptureReport::new();
        let mut tables: Vec<&PlanTable> = Vec::new();
        for p in plans {
            if self.cx.exists(p.name(), ctx)? {
                tables.push(p);
            } else {
                report.table_missing(p.name(), p.table.optional_on_site);
            }
        }
        if tables.is_empty() {
            return Ok(report);
        }

        // Taken before phase 1: a nudge that lands after this read is kept for the next cycle.
        let forced: Vec<String> = std::mem::take(
            &mut *self
                .cx
                .open_forced
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        let signatures = self.signatures(&tables, &mut report, ctx)?;
        let mut memory = self.memory();
        let full = signatures.is_none() || memory.last.is_none() || {
            memory.cycles_since_full += 1;
            memory.cycles_since_full >= self.cx.options.open_full_read_every
                && memory
                    .last_full
                    .is_none_or(|t| t.elapsed() >= self.cx.options.open_full_read_min_interval)
        };
        report.open_full_read = full;
        let mut clock = Instant::now();
        let shadow = self.cx.state.get_shadow(OPEN_TABLE, None, ctx)?;
        lap(&mut report, "shadow", &mut clock);

        let changed = |c: &CheckState| shadow.get(&c.key) != Some(c.hash.as_str());
        let mut candidates: Vec<CheckState> = Vec::new();
        let present: Vec<String>;
        if let (false, Some(sigs), Some(last)) = (full, &signatures, &memory.last) {
            // Phase 2 reads only the checks whose phase-1 signature moved (or that are new).
            present = sigs.keys().map(str::to_owned).collect();
            for (key, sig) in sigs.iter() {
                if last.get(key) == Some(&sig.signature) && !forced.iter().any(|f| f == key) {
                    continue;
                }
                let mut one = self.read(&tables, Some(&sig.value), &mut report, ctx)?;
                if let Some(check) = one.take(key)
                    && changed(&check)
                {
                    candidates.push(check);
                }
            }
        } else {
            let mut current = self.read(&tables, None, &mut report, ctx)?;
            present = current.keys().map(str::to_owned).collect();
            for key in &present {
                if let Some(check) = current.take(key)
                    && changed(&check)
                {
                    candidates.push(check);
                }
            }
            memory.cycles_since_full = 0;
            memory.last_full = Some(Instant::now());
        }

        lap(&mut report, "read", &mut clock);

        let mut accepted: Vec<CheckState> = Vec::new();
        let mut deferred: HashSet<String> = HashSet::new();
        for check in &candidates {
            match self.stabilize(&tables, check, &mut report, ctx)? {
                Some(stable) => accepted.push(stable),
                None => {
                    report.unstable_checks_deferred += 1;
                    deferred.insert(check.key.clone());
                }
            }
        }

        lap(&mut report, "stabilize", &mut clock);

        let present_set: HashSet<&str> = present.iter().map(String::as_str).collect();
        let missing: Vec<String> = shadow
            .keys()
            .filter(|k| !present_set.contains(k))
            .map(str::to_owned)
            .collect();
        let present: Vec<&str> = present.iter().map(String::as_str).collect();
        let vanished = self.vanished(&missing, &present, &mut memory.first_miss, ctx)?;
        lap(&mut report, "vanished", &mut clock);
        self.emit(&tables, &accepted, &vanished, &mut report, ctx)?;
        lap(&mut report, "emit", &mut clock);

        // Remembered only after the cycle committed; a deferred check keeps no signature so
        // it is read again next cycle.
        memory.last = signatures.map(|sigs| {
            let mut kept = DotNetDict::new();
            for (key, sig) in sigs.iter() {
                if !deferred.contains(key) {
                    kept.insert(key, sig.signature.clone());
                }
            }
            kept
        });
        Ok(report)
    }

    /// A pass over just `checks` (their `CheckNo` values), which Change Tracking saw change
    /// (RT-1318 S28): phase 2 only, without signatures and without vanish counting, so the
    /// regular pass stays the source of truth for what disappeared. A check read empty
    /// (closed, or written in part) is left to the regular pass. The remembered signatures
    /// are kept: the next regular pass re-reads a woken check, finds its hash in the shadow
    /// and sends nothing again.
    pub fn run_woken(
        &self,
        plans: &[PlanTable],
        checks: &[RawValue],
        ctx: &Ctx,
    ) -> Result<CaptureReport> {
        let mut report = CaptureReport::new();
        let mut tables: Vec<&PlanTable> = Vec::new();
        for p in plans {
            if self.cx.exists(p.name(), ctx)? {
                tables.push(p);
            } else {
                report.table_missing(p.name(), p.table.optional_on_site);
            }
        }
        if tables.is_empty() || checks.is_empty() {
            return Ok(report);
        }
        let mut clock = Instant::now();
        let mut candidates: Vec<CheckState> = Vec::new();
        let mut done: HashSet<String> = HashSet::new();
        for value in checks {
            let Some(key) = invariant_string(value) else {
                continue;
            };
            if !done.insert(key.clone()) {
                continue;
            }
            let mut one = self.read(&tables, Some(value), &mut report, ctx)?;
            let Some(check) = one.take(&key) else {
                continue;
            };
            let known = self.cx.state.get_shadow(OPEN_TABLE, Some(&key), ctx)?;
            if known.get(&key) != Some(check.hash.as_str()) {
                candidates.push(check);
            }
        }
        lap(&mut report, "read", &mut clock);
        let mut accepted: Vec<CheckState> = Vec::new();
        for check in &candidates {
            match self.stabilize(&tables, check, &mut report, ctx)? {
                Some(stable) => accepted.push(stable),
                None => report.unstable_checks_deferred += 1,
            }
        }
        lap(&mut report, "stabilize", &mut clock);
        if !accepted.is_empty() {
            self.emit(&tables, &accepted, &[], &mut report, ctx)?;
            lap(&mut report, "emit", &mut clock);
        }
        Ok(report)
    }

    /// Phase 1: one aggregate row per check and table, merged per check as
    /// `{table}={signature};` in plan order. `None` (so a full read) when two-phase
    /// detection is disabled or any table's source cannot produce signatures.
    fn signatures(
        &self,
        tables: &[&PlanTable],
        report: &mut CaptureReport,
        ctx: &Ctx,
    ) -> Result<Option<DotNetDict<CheckSignature>>> {
        if self.cx.options.open_full_read_every <= 1 {
            return Ok(None);
        }
        let mut merged: DotNetDict<CheckSignature> = DotNetDict::new();
        self.cx
            .source
            .set_cheap_signature(self.cx.options.open_cheap_signature);
        for p in tables {
            let col = p.check_column.as_deref().unwrap_or("CheckNo");
            // A slow table is taken out of the cache while its result is merged.
            let cached = self.memory().slow.remove(p.name());
            let entry = match cached {
                Some(c)
                    if c.taken.elapsed()
                        < (c.cost * self.cx.options.open_slow_reuse)
                            .max(self.cx.options.open_slow_min_reuse) =>
                {
                    c
                }
                _ => {
                    let taken = Instant::now();
                    let per = self.cx.source.check_signatures(p.name(), col, ctx)?;
                    let cost = taken.elapsed();
                    *report
                        .open_phases
                        .entry(format!("sig:{}", p.name()))
                        .or_default() += cost;
                    let Some(per) = per else {
                        return Ok(None);
                    };
                    SlowSignature { taken, cost, per }
                }
            };
            merge_signature(&mut merged, p.name(), &entry.per);
            if self
                .cx
                .options
                .open_slow_signature
                .is_some_and(|limit| entry.cost > limit)
            {
                self.memory().slow.insert(p.name().to_owned(), entry);
            }
        }
        Ok(Some(merged))
    }

    fn memory(&self) -> MutexGuard<'a, SignatureMemory> {
        self.cx
            .open_signatures
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn read(
        &self,
        tables: &[&PlanTable],
        only_check: Option<&RawValue>,
        report: &mut CaptureReport,
        ctx: &Ctx,
    ) -> Result<DotNetDict<CheckState>> {
        let mut checks: DotNetDict<CheckState> = DotNetDict::new();
        for p in tables {
            let col = p.check_column.as_deref().unwrap_or("CheckNo");
            let mut q = CaptureContext::query(p);
            if let Some(v) = only_check {
                q.where_ = Some(vec![(col.to_owned(), v.clone())]);
            }
            let raw = self.cx.source.query(&q, ctx)?;
            report.open_rows_read += i32::try_from(raw.len()).unwrap_or(i32::MAX);
            for mut row in pipeline::capture(&self.cx.mapper, p, raw, report)? {
                let value = value_or_null(&row.raw, col);
                let Some(key) = invariant_string(&value) else {
                    continue;
                };
                row.ref_ = Some(value_codec::encode(&value)?);
                if !checks.contains_key(&key) {
                    checks.insert(
                        &key,
                        CheckState {
                            key: key.clone(),
                            value: value.clone(),
                            rows: Vec::new(),
                            hash: String::new(),
                        },
                    );
                }
                if let Some(state) = checks.get_mut(&key) {
                    match state
                        .rows
                        .iter_mut()
                        .find(|(t, _)| eq_ignore_case(t, p.name()))
                    {
                        Some((_, list)) => list.push(row),
                        None => state.rows.push((p.name().to_owned(), vec![row])),
                    }
                }
            }
        }
        let keys: Vec<String> = checks.keys().map(str::to_owned).collect();
        for k in keys {
            if let Some(c) = checks.get_mut(&k) {
                c.seal();
            }
        }
        Ok(checks)
    }

    /// Re-reads a changed check until two consecutive reads agree; `None` when it never
    /// settles within the retry budget.
    fn stabilize(
        &self,
        tables: &[&PlanTable],
        first: &CheckState,
        report: &mut CaptureReport,
        ctx: &Ctx,
    ) -> Result<Option<CheckState>> {
        let mut prev_key = first.key.clone();
        let mut prev_value = first.value.clone();
        let mut prev_hash = first.hash.clone();
        for _ in 0..self.cx.options.stable_read_retries.max(0) {
            let mut again = self.read(tables, Some(&prev_value), &mut CaptureReport::new(), ctx)?;
            let Some(next) = again.take(&prev_key) else {
                return Ok(None);
            };
            if next.hash == prev_hash {
                return Ok(Some(next));
            }
            prev_key = next.key.clone();
            prev_value = next.value.clone();
            prev_hash = next.hash.clone();
        }
        report
            .notes
            .push(format!("open check {} kept changing; deferred", first.key));
        Ok(None)
    }

    fn vanished(
        &self,
        missing: &[String],
        present: &[&str],
        first_miss: &mut HashMap<String, Instant>,
        ctx: &Ctx,
    ) -> Result<Vec<(String, String, Option<String>)>> {
        let mut misses = load_misses(self.cx.state.get_cursor(MISS_CURSOR, ctx)?.as_deref())?;
        for k in present {
            misses.remove(k);
            first_miss.remove(*k);
        }
        let mut confirmed = Vec::new();
        for key in missing {
            let n = misses.get(key).copied().unwrap_or(0) + 1;
            let since = *first_miss.entry(key.clone()).or_insert_with(Instant::now);
            if n < self.cx.options.vanish_confirm_polls
                || since.elapsed() < self.cx.options.open_vanish_min_window
            {
                misses.insert(key, n);
                continue;
            }
            misses.remove(key);
            first_miss.remove(key);
            let entries = self.cx.state.get_shadow_entries(OPEN_TABLE, key, ctx)?;
            let ref_ = entries.into_iter().next().and_then(|e| e.ref_);
            let reason = self.reason(ref_.as_deref(), key, ctx)?;
            confirmed.push((key.clone(), reason, ref_));
        }
        let mut commit = StateCommit::default();
        commit.cursors.insert(
            MISS_CURSOR,
            (!misses.is_empty()).then(|| save_misses(&misses)),
        );
        self.cx.state.commit(&commit, ctx)?;
        Ok(confirmed)
    }

    fn reason(&self, encoded_ref: Option<&str>, key: &str, ctx: &Ctx) -> Result<String> {
        let value = match encoded_ref {
            None => RawValue::from(key),
            Some(r) => match value_codec::decode(r)? {
                RawValue::Null => RawValue::from(key),
                v => v,
            },
        };
        if self.any("Invoice", &value, ctx)? {
            return Ok("closed".to_owned());
        }
        if self.any("InvoiceCxl", &value, ctx)? || self.any("VoidTrn", &value, ctx)? {
            return Ok("void".to_owned());
        }
        Ok("vanished".to_owned())
    }

    fn any(&self, table: &str, value: &RawValue, ctx: &Ctx) -> Result<bool> {
        if !self.cx.exists(table, ctx)? {
            return Ok(false);
        }
        let q = SourceQuery {
            columns: Some(vec!["CheckNo".to_owned()]),
            limit: Some(1),
            where_: Some(vec![("CheckNo".to_owned(), value.clone())]),
            ..SourceQuery::new(table)
        };
        Ok(!self.cx.source.query(&q, ctx)?.is_empty())
    }

    fn emit(
        &self,
        tables: &[&PlanTable],
        accepted: &[CheckState],
        vanished: &[(String, String, Option<String>)],
        report: &mut CaptureReport,
        ctx: &Ctx,
    ) -> Result<()> {
        let mut per_table: Vec<ChangeSet> = tables.iter().map(|_| ChangeSet::default()).collect();
        let src_ver = self.cx.src_ver.next();
        for check in accepted {
            self.diff_check(tables, check, &mut per_table, src_ver, report, ctx)?;
        }
        for (key, reason, _) in vanished {
            self.tombstone_check(tables, key, reason, &mut per_table, src_ver, ctx)?;
        }

        let active: Vec<usize> = (0..tables.len())
            .filter(|&i| !per_table[i].is_empty())
            .collect();
        let cycle = src_ver.to_string();
        for (n, &i) in active.iter().enumerate() {
            self.cx.flush(
                &CaptureContext::target_of(tables[i], Some(STREAM)),
                &per_table[i],
                Some(&format!("{cycle}:{}/{}", n + 1, active.len())),
                None,
                report,
                ctx,
            )?;
        }

        let mut commit = StateCommit::default();
        let mut upserts = Vec::with_capacity(accepted.len());
        for c in accepted {
            upserts.push(ShadowEntry {
                key: c.key.clone(),
                hash: c.hash.clone(),
                bucket: c.key.clone(),
                ref_: Some(value_codec::encode(&c.value)?),
            });
        }
        commit.shadow.push(ShadowWrite {
            table: OPEN_TABLE.to_owned(),
            upserts,
            delete_keys: vanished.iter().map(|v| v.0.clone()).collect(),
        });
        self.cx.state.commit(&commit, ctx)
    }

    /// Index of the first table named `name` ignoring case (`perTable[name]`).
    fn slot(tables: &[&PlanTable], name: &str) -> usize {
        tables
            .iter()
            .position(|t| eq_ignore_case(t.name(), name))
            .unwrap_or(0)
    }

    fn diff_check(
        &self,
        tables: &[&PlanTable],
        check: &CheckState,
        per_table: &mut [ChangeSet],
        src_ver: i64,
        report: &mut CaptureReport,
        ctx: &Ctx,
    ) -> Result<()> {
        let echo = self.cx.echo.is_echo(&check.key, &check.hash);
        for p in tables {
            let name = p.name();
            let rows = check.rows_of(name);
            let known: Shadow = self
                .cx
                .state
                .get_shadow_entries(name, &check.key, ctx)?
                .into_iter()
                .map(|e| (e.key, e.hash))
                .collect();
            let mut changes = ChangeSet::default();
            let bucket = |_: &CapturedRow| check.key.clone();
            pipeline::diff_rows(rows, &known, &bucket, src_ver, &mut changes);
            let blob_shadow =
                self.cx
                    .state
                    .get_shadow(&pipeline::blob_table(name), Some(&check.key), ctx)?;
            pipeline::diff_blobs(p, rows, &blob_shadow, &bucket, &mut changes);

            let target = &mut per_table[Self::slot(tables, name)];
            if echo {
                report.echoes_suppressed += changes.upserts.len() as i32;
                target.shadow_only.append(&mut changes.upserts);
            } else {
                target.upserts.append(&mut changes.upserts);
            }
            target.blobs.append(&mut changes.blobs);

            let now: HashSet<&str> = rows.iter().map(|r| r.state_key.as_str()).collect();
            for gone in known.keys().filter(|k| !now.contains(k)) {
                target.tombstones.push(TombChange {
                    state_key: gone.to_owned(),
                    tombstone: SyncTombstone {
                        key: CaptureContext::wire_key(gone)?,
                        src_ver,
                        reason: Some("removed".to_owned()),
                    },
                });
            }
        }
        Ok(())
    }

    fn tombstone_check(
        &self,
        tables: &[&PlanTable],
        check_key: &str,
        reason: &str,
        per_table: &mut [ChangeSet],
        src_ver: i64,
        ctx: &Ctx,
    ) -> Result<()> {
        for p in tables {
            let name = p.name();
            for e in self.cx.state.get_shadow_entries(name, check_key, ctx)? {
                per_table[Self::slot(tables, name)]
                    .tombstones
                    .push(TombChange {
                        tombstone: SyncTombstone {
                            key: CaptureContext::wire_key(&e.key)?,
                            src_ver,
                            reason: Some(reason.to_owned()),
                        },
                        state_key: e.key,
                    });
            }
        }
        Ok(())
    }
}
