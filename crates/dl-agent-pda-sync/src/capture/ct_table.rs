//! One table's turn of the Change Tracking reader (RT-1318 S9/S10): the version checks, the
//! fallback to the full resync and the paged read of the changes.

use super::{
    CtChange, CtCycle, CtFallbackReason, CtOp, CtQuery, CtReader, Keys, Outcome, parse_version,
    version_cursor,
};
use crate::capture::codecs::key_codec;
use crate::capture::context::CaptureContext;
use crate::capture::engine::OPEN_STREAM;
use crate::capture::error::{CaptureError, ErrorKind, Result};
use crate::capture::governor::CycleDeadline;
use crate::capture::pipeline::{CapturedRow, ChangeSet, TombChange, rule_of};
use crate::capture::plan::{CaptureStrategy, PlanTable};
use crate::capture::report::{CaptureReport, RejectedRow};
use crate::capture::source::{VendorRow, value_or_null};
use crate::capture::state::StateCommit;
use crate::capture::util::invariant_string;
use crate::capture::writer::Cursors;
use crate::contracts::mapping::MappingError;
use crate::contracts::wire::SyncTombstone;
use crate::util::ctx::Ctx;

/// The most changes one page holds: the capture's `page_rows`, at least one.
pub(super) fn page_limit(cx: &CaptureContext) -> usize {
    usize::try_from(cx.options.page_rows.max(1)).unwrap_or(1)
}

impl CtReader {
    /// One table's turn: its changes up to `current`, page by page until it is caught up or
    /// the cycle's deadline passed (at least one page per cycle).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn table(
        &self,
        cx: &CaptureContext,
        p: &PlanTable,
        current: i64,
        deadline: &CycleDeadline,
        out: &mut CtCycle,
        report: &mut CaptureReport,
        ctx: &Ctx,
    ) -> Result<Outcome> {
        if !cx.exists(p.name(), ctx)? {
            report.table_missing(p.name(), p.table.optional_on_site);
            return Ok(Outcome::Missing);
        }
        let Keys::Eligible(key_columns) = self.keys_of(p, ctx)? else {
            return Ok(Outcome::Ineligible);
        };
        let cursor = version_cursor(p.name());
        let stored = parse_version(cx.state.get_cursor(&cursor, ctx)?.as_deref(), &cursor)?;
        if stored.is_some_and(|s| s >= current) {
            return Ok(Outcome::Current);
        }
        let Some(min_valid) = self.port.min_valid_version(p.name(), ctx)? else {
            return Ok(Outcome::NotTracked);
        };
        let mut after = match stored {
            None if already_sent(cx, p, ctx)? => {
                // The first enable on a table the cloud already has: only the baseline.
                commit_version(cx, p, current, ctx)?;
                return Ok(Outcome::Baselined);
            }
            None => {
                self.fall_back(cx, p, current, CtFallbackReason::NoVersion, ctx)?;
                return Ok(Outcome::Resynced);
            }
            Some(stored) if min_valid > stored => {
                let reason = CtFallbackReason::VersionTooOld { stored, min_valid };
                self.fall_back(cx, p, current, reason, ctx)?;
                return Ok(Outcome::Resynced);
            }
            Some(stored) => stored,
        };
        let limit = page_limit(cx);
        let stream = (p.strategy == CaptureStrategy::OpenSnapshotDiff).then_some(OPEN_STREAM);
        let target = CaptureContext::target_of(p, stream);
        let mut q = CtQuery {
            table: p.name().to_owned(),
            key_columns,
            exclude_columns: p.exclude.clone(),
            bytes_columns: p.bytes.clone(),
            after,
            upto: current,
            limit: Some(limit),
        };
        loop {
            q.after = after;
            q.upto = current;
            q.limit = Some(limit);
            let (upto, changes) = self.page(p, &mut q, out, report, ctx)?;
            let set = self.change_set(cx, p, upto, changes, report, ctx)?;
            let mut cursors = Cursors::new();
            cursors.insert(cursor.clone(), Some(upto.to_string()));
            // The batch first, then the version: a crash in between re-reads this page.
            cx.flush(&target, &set, None, Some(&cursors), report, ctx)?;
            if upto >= current {
                return Ok(Outcome::Read);
            }
            after = upto;
            if deadline.expired() {
                return Ok(Outcome::Behind);
            }
            if ctx.is_done() {
                return Err(CaptureError::cancelled());
            }
        }
    }

    /// Reads one page of `q`; returns the version the page is complete up to and its
    /// changes. A full page is complete only below its last version (more changes of that
    /// version may follow), unless the whole page is that one version: then the version is
    /// read whole.
    fn page(
        &self,
        p: &PlanTable,
        q: &mut CtQuery,
        out: &mut CtCycle,
        report: &mut CaptureReport,
        ctx: &Ctx,
    ) -> Result<(i64, Vec<CtChange>)> {
        let limit = q.limit.unwrap_or(usize::MAX);
        let mut changes = self.port.changes(q, ctx)?;
        out.pages += 1;
        if changes.windows(2).any(|w| w[0].version > w[1].version) {
            return Err(CaptureError::invalid_operation(format!(
                "{}: change tracking returned changes out of version order",
                p.name()
            )));
        }
        let (Some(first), Some(last)) = (changes.first(), changes.last()) else {
            return Ok((q.upto, changes));
        };
        if changes.len() < limit {
            return Ok((q.upto, changes));
        }
        let (first, last) = (first.version, last.version);
        if first < last {
            changes.retain(|c| c.version < last);
            return Ok((last - 1, changes));
        }
        report.notes.push(format!(
            "{}: version {last} changed more than {limit} rows, it is read in one page",
            p.name()
        ));
        q.upto = last;
        q.limit = None;
        let changes = self.port.changes(q, ctx)?;
        out.pages += 1;
        Ok((last, changes))
    }

    /// Asks for the full resync, then commits `current` (read before the request) as the
    /// table's version: the resync sends everything up to it.
    fn fall_back(
        &self,
        cx: &CaptureContext,
        p: &PlanTable,
        current: i64,
        reason: CtFallbackReason,
        ctx: &Ctx,
    ) -> Result<()> {
        self.fallback.resync(p.name(), reason, ctx)?;
        commit_version(cx, p, current, ctx)
    }

    /// Upserts for the inserted and updated rows (diffed against the shadow, echoes kept
    /// back, as the polling capture does) and tombstones for the deleted keys.
    fn change_set(
        &self,
        cx: &CaptureContext,
        p: &PlanTable,
        upto: i64,
        changes: Vec<CtChange>,
        report: &mut CaptureReport,
        ctx: &Ctx,
    ) -> Result<ChangeSet> {
        let mut rows = Vec::new();
        let mut deletes = Vec::new();
        let mut gone = 0usize;
        for c in changes {
            if c.version > upto {
                return Err(CaptureError::invalid_operation(format!(
                    "{}: change tracking returned version {} past {upto}",
                    p.name(),
                    c.version
                )));
            }
            match (c.op, c.row) {
                (CtOp::Delete, _) => deletes.push(c.key),
                (_, Some(row)) => rows.push(row),
                (_, None) => gone += 1,
            }
        }
        if gone > 0 {
            report.notes.push(format!(
                "{}: {gone} changed rows were deleted since, their deletes come next cycle",
                p.name()
            ));
        }
        let bucket = |r: &CapturedRow| bucket_of(p, &r.raw);
        let (_, mut set) = cx.diff_page(p, rows, &bucket, report, ctx)?;
        let src_ver = cx.src_ver.next();
        for key in deletes {
            match cx.mapper.map(p.name(), &key) {
                Ok(m) => set.tombstones.push(TombChange {
                    state_key: key_codec::encode(&m.key),
                    tombstone: SyncTombstone {
                        key: m.key,
                        src_ver,
                        reason: Some("deleted".to_owned()),
                    },
                }),
                Err(e @ (MappingError::MissingKey { .. } | MappingError::ValueFormat { .. })) => {
                    report.rejected.push(RejectedRow {
                        table: p.name().to_owned(),
                        reason: e.to_string(),
                        rule: rule_of(&e),
                    });
                }
                Err(e) => return Err(CaptureError::new(ErrorKind::Other, e.to_string())),
            }
        }
        Ok(set)
    }
}

/// Whether polling already sent rows of `p`: its shadow, written only once a batch is in
/// the outbox, has entries. An empty table reads as never sent; its resync sends nothing.
fn already_sent(cx: &CaptureContext, p: &PlanTable, ctx: &Ctx) -> Result<bool> {
    Ok(!cx.state.get_buckets(p.name(), ctx)?.is_empty())
}

/// Commits `version` as the Change Tracking version of `p`.
fn commit_version(cx: &CaptureContext, p: &PlanTable, version: i64, ctx: &Ctx) -> Result<()> {
    let mut commit = StateCommit::default();
    commit
        .cursors
        .insert(version_cursor(p.name()), Some(version.to_string()));
    cx.state.commit(&commit, ctx)
}

/// The shadow bucket a row lands in: its check (open checks), its day (ledger), else `-`.
fn bucket_of(p: &PlanTable, raw: &VendorRow) -> String {
    if let Some(col) = p.check_column.as_deref()
        && let Some(check) = invariant_string(&value_or_null(raw, col))
    {
        return check;
    }
    CaptureContext::day_of(p, raw).unwrap_or_else(|| "-".to_owned())
}
