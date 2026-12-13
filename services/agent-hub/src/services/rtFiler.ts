import type { Env } from '../env';

/** Default RT host (ingest endpoint of request-tracking, RT-3072). */
export const RT_DEFAULT_URL = 'https://rt.hubvn.dev';
/** A repeat of a known failure is reported to RT again only at these counts, so a bad release does not flood it. */
export const REPEAT_MILESTONES = [5, 25, 100, 500, 2000];

export interface FailureToFile {
  fingerprint: string;
  step: string;
  exitCode: number | null;
  error: string;
  count: number;
  version: string;
  tenant: string | null;
  logTail: string;
}

export const shouldFile = (count: number, isNew: boolean): boolean => isNew || REPEAT_MILESTONES.includes(count);

/**
 * Files (new fingerprint) or updates (repeat) the dev-library RT of an install failure through RT's
 * POST /api/ingest/install-failure (bearer RT_INGEST_TOKEN, a wrangler secret). Without the token it does
 * nothing. Never throws: the install report must be accepted whatever RT does. Returns true when RT took it.
 */
export async function fileInstallFailure(env: Env, f: FailureToFile): Promise<boolean> {
  if (!env.RT_INGEST_TOKEN) return false;
  const url = (env.RT_INGEST_URL || RT_DEFAULT_URL).replace(/\/+$/, '') + '/api/ingest/install-failure';
  try {
    const res = await fetch(url, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json', Authorization: 'Bearer ' + env.RT_INGEST_TOKEN },
      body: JSON.stringify({
        project_id: env.RT_INSTALL_PROJECT || 'dev-library',
        fingerprint: f.fingerprint,
        step: f.step,
        exit_code: f.exitCode,
        error: f.error,
        count: f.count,
        version: f.version,
        tenant: f.tenant ?? '',
        log_tail: f.logTail,
      }),
      signal: AbortSignal.timeout(4000),
    });
    if (!res.ok) console.warn(JSON.stringify({ event: 'rt_filing_refused', status: res.status }));
    return res.ok;
  } catch (e) {
    console.warn(JSON.stringify({ event: 'rt_filing_failed', error: e instanceof Error ? e.message : String(e) }));
    return false;
  }
}
