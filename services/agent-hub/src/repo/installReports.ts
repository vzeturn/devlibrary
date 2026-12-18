import { runIo, runIoJson } from '../wasm/hubCore';
import type { InstallReportBody } from '../domain/installReport';

export interface InstallReportRow {
  id: string;
  received_at: number;
  install_id: string;
  outcome: 'success' | 'failure';
  step: string;
  exit_code: number;
  error: string;
  fingerprint: string;
  old_version: string;
  new_version: string;
  channel: string;
  target: string;
  os: string;
  ps_version: string;
  tenant_id: string | null;
  site_id: string | null;
  log_tail: string;
}

export interface InstallFailureRow {
  fingerprint: string;
  step: string;
  error: string;
  first_seen: number;
  last_seen: number;
  count: number;
  last_tenant: string | null;
  last_version: string;
  rt_notified_count: number;
}

export interface InstallReportFilter {
  tenant_id?: string;
  since?: number;
  outcome?: 'success' | 'failure';
  fingerprint?: string;
  limit: number;
}

// The SQL lives in crates/dl-hub-core/src/host_io/install_reports.rs (RT-3590 slice 17).
/** One bucket per IP and window; returns the count including this call. */
export async function bumpRate(db: D1Database, ipHash: string, bucket: number): Promise<number> {
  return (await runIoJson<{ n: number } | null>(db, 'bumpRate', ipHash, bucket))?.n ?? 1;
}

export const pruneRate = (db: D1Database, beforeBucket: number) => runIo(db, 'pruneRate', beforeBucket).then(() => undefined);

export interface Stored {
  id: string;
  now: number;
  ipHash: string;
  fingerprint: string;
  normalized: string;
  error: string;
  logTail: string;
  tenantId: string | null;
  siteId: string | null;
}

/** Stores the run; a failure also upserts its fingerprint and the result says whether it is new. */
export async function storeInstallReport(db: D1Database, b: InstallReportBody, s: Stored): Promise<{ isNew: boolean; count: number }> {
  const failure = b.outcome === 'failure';
  const row = await runIoJson<{ count: number } | null>(
    db, 'storeInstallReport', failure ? '1' : '0', s.id, s.now, b.install_id, b.outcome, b.step, b.exit_code, s.error, s.fingerprint, b.old_version, b.new_version, b.channel, b.target, b.os, b.ps_version, s.tenantId, s.siteId, s.logTail, s.ipHash, s.normalized, b.new_version || b.old_version,
  );
  if (!failure) return { isNew: false, count: 0 };
  const count = row?.count ?? 1;
  return { isNew: count === 1, count };
}

/** Records how many failures the RT request has been told about. */
export const markRtNotified = (db: D1Database, fingerprint: string, count: number) => runIo(db, 'markRtNotified', count, fingerprint).then(() => undefined);

export const listInstallReports = (db: D1Database, f: InstallReportFilter) =>
  runIoJson<InstallReportRow[]>(db, 'listInstallReports', f.tenant_id ?? null, f.since ?? null, f.outcome ?? null, f.fingerprint ?? null, f.limit);

export const listInstallFailures = (db: D1Database, since: number | undefined, limit: number) => runIoJson<InstallFailureRow[]>(db, 'listInstallFailures', since ?? null, limit);
