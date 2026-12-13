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

/** One bucket per IP and window; returns the count including this call. */
export async function bumpRate(db: D1Database, ipHash: string, bucket: number): Promise<number> {
  const row = await db
    .prepare(
      `INSERT INTO install_report_rate (ip_hash, bucket, n) VALUES (?1, ?2, 1)
       ON CONFLICT (ip_hash, bucket) DO UPDATE SET n = n + 1 RETURNING n`,
    )
    .bind(ipHash, bucket)
    .first<{ n: number }>();
  return row?.n ?? 1;
}

export async function pruneRate(db: D1Database, beforeBucket: number): Promise<void> {
  await db.prepare('DELETE FROM install_report_rate WHERE bucket < ?1').bind(beforeBucket).run();
}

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
  const insert = db
    .prepare(
      `INSERT INTO install_reports (id, received_at, install_id, outcome, step, exit_code, error, fingerprint, old_version, new_version,
                                    channel, target, os, ps_version, tenant_id, site_id, log_tail, ip_hash)
       VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)`,
    )
    .bind(s.id, s.now, b.install_id, b.outcome, b.step, b.exit_code, s.error, s.fingerprint, b.old_version, b.new_version, b.channel, b.target, b.os, b.ps_version, s.tenantId, s.siteId, s.logTail, s.ipHash);
  if (b.outcome !== 'failure') {
    await insert.run();
    return { isNew: false, count: 0 };
  }
  const upsert = db
    .prepare(
      `INSERT INTO install_failures (fingerprint, step, error, first_seen, last_seen, count, last_tenant, last_version)
       VALUES (?1, ?2, ?3, ?4, ?4, 1, ?5, ?6)
       ON CONFLICT (fingerprint) DO UPDATE SET count = count + 1, last_seen = excluded.last_seen,
         last_tenant = COALESCE(excluded.last_tenant, install_failures.last_tenant), last_version = excluded.last_version
       RETURNING count`,
    )
    .bind(s.fingerprint, b.step, s.normalized, s.now, s.tenantId, b.new_version || b.old_version);
  await insert.run();
  const row = await upsert.first<{ count: number }>();
  const count = row?.count ?? 1;
  return { isNew: count === 1, count };
}

/** Records how many failures the RT request has been told about. */
export async function markRtNotified(db: D1Database, fingerprint: string, count: number): Promise<void> {
  await db.prepare('UPDATE install_failures SET rt_notified_count = ?1 WHERE fingerprint = ?2').bind(count, fingerprint).run();
}

export async function listInstallReports(db: D1Database, f: InstallReportFilter): Promise<InstallReportRow[]> {
  const res = await db
    .prepare(
      `SELECT id, received_at, install_id, outcome, step, exit_code, error, fingerprint, old_version, new_version, channel, target, os,
              ps_version, tenant_id, site_id, log_tail
       FROM install_reports
       WHERE (?1 IS NULL OR tenant_id = ?1) AND (?2 IS NULL OR received_at >= ?2) AND (?3 IS NULL OR outcome = ?3)
         AND (?4 IS NULL OR fingerprint = ?4)
       ORDER BY received_at DESC LIMIT ?5`,
    )
    .bind(f.tenant_id ?? null, f.since ?? null, f.outcome ?? null, f.fingerprint ?? null, f.limit)
    .all<InstallReportRow>();
  return res.results;
}

export async function listInstallFailures(db: D1Database, since: number | undefined, limit: number): Promise<InstallFailureRow[]> {
  const res = await db
    .prepare('SELECT * FROM install_failures WHERE (?1 IS NULL OR last_seen >= ?1) ORDER BY last_seen DESC LIMIT ?2')
    .bind(since ?? null, limit)
    .all<InstallFailureRow>();
  return res.results;
}
