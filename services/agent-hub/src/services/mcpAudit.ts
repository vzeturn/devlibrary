import { listAudit, type AuditRow } from '../repo/audit';
import { REDACTED } from '../middleware/adminAudit';

/** Rows answered when the caller names no limit, and the most one call can get. */
export const AUDIT_DEFAULT_LIMIT = 20;
export const AUDIT_MAX_LIMIT = 100;

/** Request-body fields shown to the console; every other field (free text, manifests, names) is left out. */
const BODY_FIELDS = ['force', 'product', 'version', 'channel', 'kind', 'tenant_id', 'site_id'];
const PLAIN_VALUE = /^[A-Za-z0-9._-]{1,64}$/;
const ERROR_CODE = /^[a-z][a-z0-9_]{0,63}$/;
const EMAIL = /([A-Za-z0-9._+-])[A-Za-z0-9._+-]*(@|%40)([A-Za-z0-9.-]+)/g;
const SERVICE_TOKEN = 'service-token:';

const maskEmails = (text: string): string => text.replace(EMAIL, '$1***$2$3');

function maskActor(actor: string): string {
  if (actor === 'admin-token') return actor;
  if (actor.startsWith(SERVICE_TOKEN)) return `${actor.slice(0, SERVICE_TOKEN.length + 8)}…`;
  return actor.includes('@') ? maskEmails(actor) : REDACTED;
}

/** `body_omitted`: something of the stored body is not shown (a field off the list, or a body that is not a whole JSON object). */
function safeBody(stored: string | null): { body: Record<string, unknown> | null; body_omitted: boolean } {
  if (stored === null) return { body: null, body_omitted: false };
  let parsed: unknown;
  try {
    parsed = JSON.parse(stored);
  } catch {
    // Cut at the audit size limit or not JSON: nothing in it can be checked field by field.
    return { body: null, body_omitted: true };
  }
  if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return { body: null, body_omitted: true };
  const all = Object.entries(parsed);
  const shown = all.filter(
    ([k, v]) => BODY_FIELDS.includes(k) && (typeof v === 'boolean' || typeof v === 'number' || (typeof v === 'string' && PLAIN_VALUE.test(v))),
  );
  return { body: shown.length ? Object.fromEntries(shown) : null, body_omitted: shown.length < all.length };
}

function view(row: AuditRow): Record<string, unknown> {
  return {
    id: row.id,
    at: row.at,
    at_utc: new Date(row.at * 1000).toISOString(),
    actor: maskActor(row.actor),
    method: row.method,
    path: maskEmails(row.path),
    status: row.status,
    error: row.error === null ? null : ERROR_CODE.test(row.error) ? row.error : '[omitted]',
    ...safeBody(row.body),
  };
}

export interface AuditQuery {
  path?: string | undefined;
  actor?: string | undefined;
  since?: number | undefined;
  limit: number;
}

export async function auditView(db: D1Database, q: AuditQuery): Promise<unknown> {
  const rows = await listAudit(db, { path_contains: q.path, actor: q.actor, since: q.since, limit: Math.min(q.limit, AUDIT_MAX_LIMIT) });
  return { audit: rows.map(view) };
}
