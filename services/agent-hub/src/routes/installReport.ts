import { Hono } from 'hono';
import { nowSeconds, type AppEnv } from '../env';
import { MAX_BODY_BYTES, cleanLog, fingerprintOf, installReportBody, redact } from '../domain/installReport';
import { sha256Hex } from '../lib/crypto';
import { HttpError, parseJson, validate } from '../lib/http';
import { findCodeByHash } from '../repo/enrollCodes';
import { fileInstallFailure, shouldFile } from '../services/rtFiler';
import { bumpRate, markRtNotified, storeInstallReport } from '../repo/installReports';

/** At most this many reports per IP per window; an install sends one or two. */
export const RATE_LIMIT = 20;
export const RATE_WINDOW_SECONDS = 600;

/**
 * POST /install/report (RT-3072): what install.ps1 says about its own run. Public (the machine has
 * no identity yet) so it is bounded: per-IP rate limit, body size cap, strict schema, server-side
 * redaction. The customer comes from the hash of the enrolment code, never from the client's claim.
 */
export const installReportRoutes = new Hono<AppEnv>();

installReportRoutes.post('/report', async (c) => {
  const now = nowSeconds();
  const ip = c.req.header('CF-Connecting-IP') ?? c.req.header('X-Forwarded-For')?.split(',')[0]?.trim() ?? 'unknown';
  const ipHash = (await sha256Hex('install-report|' + ip)).slice(0, 24);
  const n = await bumpRate(c.env.DB, ipHash, Math.floor(now / RATE_WINDOW_SECONDS));
  if (n > RATE_LIMIT) throw new HttpError(429, 'rate_limited');
  const declared = Number(c.req.header('Content-Length') ?? 0);
  if (declared > MAX_BODY_BYTES) throw new HttpError(413, 'too_large');
  const text = await c.req.text();
  if (new TextEncoder().encode(text).length > MAX_BODY_BYTES) throw new HttpError(413, 'too_large');
  const b = validate(installReportBody, parseJson(text));

  const error = redact(b.error);
  const { fingerprint, normalized } = b.outcome === 'failure' ? await fingerprintOf(b.step, b.error) : { fingerprint: '', normalized: '' };
  const code = b.code_hash ? await findCodeByHash(c.env.DB, b.code_hash) : null;
  const res = await storeInstallReport(c.env.DB, b, {
    id: crypto.randomUUID(),
    now,
    ipHash,
    fingerprint,
    normalized,
    error,
    logTail: cleanLog(b.log),
    tenantId: code?.tenant_id ?? null,
    siteId: code?.site_id ?? null,
  });
  if (b.outcome === 'failure' && shouldFile(res.count, res.isNew)) {
    const filing = fileInstallFailure(c.env, {
      fingerprint,
      step: b.step,
      exitCode: b.exit_code,
      error,
      count: res.count,
      version: b.new_version || b.old_version,
      tenant: code?.tenant_id ?? null,
      logTail: cleanLog(b.log),
    }).then((ok) => (ok ? markRtNotified(c.env.DB, fingerprint, res.count) : undefined)).catch((e: unknown) => {
      console.warn(JSON.stringify({ event: 'rt_filing_mark_failed', error: e instanceof Error ? e.message : String(e) }));
    });
    try {
      c.executionCtx.waitUntil(filing);
    } catch {
      await filing; // no execution context (tests): the work still finishes before the answer
    }
  }
  return c.json({ ok: true, fingerprint, new: res.isNew }, 202);
});
