import type { MiddlewareHandler } from 'hono';
import { nowSeconds, type AppEnv } from '../env';
import { accessConfig, verifyAccessJwt } from '../lib/accessJwt';
import { constantTimeEqual } from '../lib/crypto';
import { HttpError, logError } from '../lib/http';
import { finishAudit, insertAudit } from '../repo/audit';
import { auditBody, REDACTED } from './adminAudit';

/**
 * `/rt/v1/*` (RT-1931): the Request Tracking hub's deploy API. A call needs BOTH
 *   1. a valid Cloudflare Access token (`Cf-Access-Jwt-Assertion`, the hub's service token) for
 *      the application whose audience is `RT_ACCESS_AUD` (team `ACCESS_TEAM_DOMAIN`), else 403
 *      `access_required`; a missing config fails closed (403), and
 *   2. `Authorization: Bearer RT_API_TOKEN` (constant-time), else 401 `unauthorized`; a missing
 *      token, or one equal to the admin or MCP token (misconfiguration), locks the route.
 * The admin token never opens `/rt/v1`, and `RT_API_TOKEN` opens nothing else.
 */
/** One structured line per refused call: status, reason and path only (never a header value). */
function refused(path: string, status: 401 | 403, reason: string): void {
  console.warn(JSON.stringify({ level: 'warn', event: 'rt_auth_refused', status, reason, path }));
}

export const requireRtAccess: MiddlewareHandler<AppEnv> = async (c, next) => {
  const path = new URL(c.req.url).pathname;
  const cfg = accessConfig({ ACCESS_TEAM_DOMAIN: c.env.ACCESS_TEAM_DOMAIN, ACCESS_AUD: c.env.RT_ACCESS_AUD });
  if (!cfg) {
    logError('rt_access_not_configured', new Error('/rt/v1 needs ACCESS_TEAM_DOMAIN and RT_ACCESS_AUD'));
    refused(path, 403, 'access_not_configured');
    return c.json({ error: 'access_required' }, 403);
  }
  let actor: string | null = null;
  try {
    actor = (await verifyAccessJwt(c.req.header('Cf-Access-Jwt-Assertion'), cfg, nowSeconds()))?.actor ?? null;
  } catch (err) {
    logError('rt_access_verify_failed', err);
  }
  if (!actor) {
    refused(path, 403, c.req.header('Cf-Access-Jwt-Assertion') ? 'access_invalid' : 'access_missing');
    return c.json({ error: 'access_required' }, 403);
  }
  c.set('rtAccess', actor);
  return next();
};

export const requireRtToken: MiddlewareHandler<AppEnv> = async (c, next) => {
  const expected = c.env.RT_API_TOKEN?.trim() ?? '';
  const header = c.req.header('Authorization') ?? '';
  const token = header.startsWith('Bearer ') ? header.slice(7).trim() : '';
  let reason: string | null = null;
  if (expected === '') reason = 'token_not_configured';
  else if (expected === c.env.ADMIN_TOKEN?.trim() || expected === c.env.MCP_TOKEN?.trim()) {
    logError('rt_token_shared', new Error('RT_API_TOKEN equals another hub token; /rt/v1 stays locked'));
    reason = 'token_shared';
  } else if (!token) reason = 'bearer_missing';
  else if (!(await constantTimeEqual(token, expected))) reason = 'bearer_invalid';
  if (reason) {
    refused(new URL(c.req.url).pathname, 401, reason);
    c.header('WWW-Authenticate', 'Bearer');
    return c.json({ error: 'unauthorized' }, 401);
  }
  return next();
};

const RT_USER = /^[A-Za-z0-9._@-]{1,64}$/;

/** `rt:<X-RT-User>`, or `rt:unknown` when the header is missing or not a plain user name. */
export function rtActor(header: string | undefined): string {
  const user = header?.trim() ?? '';
  return `rt:${RT_USER.test(user) ? user : 'unknown'}`;
}

/** Field names that hold a connection string, anywhere in the name (`connectionString`, `conn_str`, `connectionStringPos`). */
export const CONNECTION_STRING_NAME = /conn(ection)?[_-]?str(ing)?/i;
/** Field names that may hold a one-time code (`code`, `enroll_code`, `pda-code`): never stored, wherever they are sent (RT-2172). */
export const ONE_TIME_CODE_NAME = /(^|[_-])code$/i;
/** A value that looks like an ADO/ODBC/Npgsql connection string (names a server, database or login). */
const CONNECTION_STRING_KEYWORDS =
  /\b(server|data\s+source|initial\s+catalog|databasename|database|user\s+id|uid|host|username|address|addr|network\s+address|provider|trusted_connection)\s*=|\bjdbc:/i;
/** A URL with credentials (`postgres://u:p@h/db`, `mssql://`, `mongodb+srv://`, `redis://`); the password may hold `/`. */
const CONNECTION_URL_WITH_LOGIN = /\b[a-z][a-z0-9+.-]*:\/\/[^\s/@]*:[^\s@]*@/i;

/** Whether a text holds (or is) a connection string in either form. */
export function looksLikeConnectionString(text: string): boolean {
  return CONNECTION_STRING_KEYWORDS.test(text) || CONNECTION_URL_WITH_LOGIN.test(text);
}

const HEX_ESCAPES = /(%[0-9A-Fa-f]{2})+/g;

/**
 * Whether the URL-decoded form of `text` holds a connection string. Only `+` and runs of `%XX`
 * escapes are decoded (a lone `%`, as in `50% off`, stays text); a run that is not valid UTF-8
 * counts as a connection string (redact rather than guess).
 */
function formHidesConnectionString(text: string): boolean {
  if (!text.includes('+') && !/%[0-9A-Fa-f]{2}/.test(text)) return false;
  let undecodable = false;
  const decoded = text.replace(/\+/g, ' ').replace(HEX_ESCAPES, (run) => {
    try {
      return decodeURIComponent(run);
    } catch {
      undecodable = true; // invalid UTF-8 escape: treated as hiding a connection string
      return run;
    }
  });
  return undecodable || looksLikeConnectionString(decoded);
}

/** A text that is, holds or URL-encodes a connection string. */
function hidesConnectionString(text: string): boolean {
  return looksLikeConnectionString(text) || formHidesConnectionString(text);
}

function redactConnections(value: unknown, depth = 0): unknown {
  if (depth > 32) return REDACTED;
  if (typeof value === 'string') return hidesConnectionString(value) ? REDACTED : value;
  if (Array.isArray(value)) return value.map((v) => redactConnections(v, depth + 1));
  if (value && typeof value === 'object') {
    return Object.fromEntries(
      Object.entries(value as Record<string, unknown>).map(([k, v], i) =>
        // A key that is itself a connection string is replaced, and its value with it.
        hidesConnectionString(k)
          ? [`${REDACTED}#${i}`, REDACTED]
          : [k, v !== null && (CONNECTION_STRING_NAME.test(k) || ONE_TIME_CODE_NAME.test(k)) ? REDACTED : redactConnections(v, depth + 1)],
      ),
    );
  }
  return value;
}

/**
 * The request body as an RT audit row keeps it: connection strings (by field name or by content,
 * anywhere in the JSON) and fields named like a one-time code ({@link ONE_TIME_CODE_NAME}) replaced by {@link REDACTED}, then the admin scrub (secret names, passwords,
 * Bearer) and its length cap; a key that is a connection string is replaced too. A body that is not
 * JSON is stored as {@link REDACTED} when it, or its URL-decoded form, holds a connection string (or
 * does not decode), else with the admin scrub.
 */
export function rtAuditBody(text: string): string | null {
  if (!text.trim()) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(text) as unknown;
  } catch {
    // Not JSON (a form body, plain text): kept scrubbed as text unless it, or its URL-decoded form,
    // carries a connection string; text that does not decode is not kept either.
    return hidesConnectionString(text) ? REDACTED : auditBody(text);
  }
  return auditBody(JSON.stringify(redactConnections(parsed)));
}

const RT_ROUTES: readonly RegExp[] = [
  /^\/rt\/v1\/agents$/,
  /^\/rt\/v1\/bundles$/,
  /^\/rt\/v1\/bundles\/[A-Za-z0-9._-]{1,64}$/,
  /^\/rt\/v1\/agents\/[A-Za-z0-9._-]{1,64}\/attach$/,
  /^\/rt\/v1\/agents\/[A-Za-z0-9._-]{1,64}\/commands$/,
  /^\/rt\/v1\/agents\/[A-Za-z0-9._-]{1,64}\/survey\/iis$/,
  /^\/rt\/v1\/commands\/[A-Za-z0-9._-]{1,64}$/,
  /^\/rt\/v1\/modules$/,
  /^\/rt\/v1\/agents\/[A-Za-z0-9._-]{1,64}\/adopt$/,
];
const RT_TEMPLATES = ['/rt/v1/agents', '/rt/v1/bundles', '/rt/v1/bundles/:id', '/rt/v1/agents/:id/attach', '/rt/v1/agents/:id/commands', '/rt/v1/agents/:id/survey/iis', '/rt/v1/commands/:id', '/rt/v1/modules', '/rt/v1/agents/:id/adopt'];

/**
 * The path an audit row stores: the route template (`/rt/v1/bundles/:id`) of a known route with a
 * plain id, else `/rt/v1/*`; never the raw path or query, which could carry anything the caller sent.
 */
export function rtRouteTemplate(pathname: string): string {
  const i = RT_ROUTES.findIndex((re) => re.test(pathname));
  return i >= 0 ? (RT_TEMPLATES[i] ?? '/rt/v1/*') : '/rt/v1/*';
}

/**
 * The audit `body` of an RT call: the verified Access identity (service token id, no secret) beside
 * the scrubbed request body (a string, as `auditBody` stores it; null for a read).
 */
export function rtAuditDetail(access: string, body: string | null): string {
  return JSON.stringify({ access, body });
}

/**
 * Records every `/rt/v1` call that passed auth, reads included, in `admin_audit` (scrubbed body,
 * outcome; actor `rt:<X-RT-User>`, the verified Access identity in the body). The row is written first; when it cannot be written the call is refused with 503
 * `audit_unavailable` (no kill switch lives here). Responses are never stored, so the enrol code
 * a bundle answers with stays out of the trail.
 */
export const auditRt: MiddlewareHandler<AppEnv> = async (c, next) => {
  const url = new URL(c.req.url);
  const row = {
    at: nowSeconds(),
    actor: rtActor(c.req.header('X-RT-User')),
    method: c.req.method,
    path: rtRouteTemplate(url.pathname),
    body: rtAuditDetail(c.get('rtAccess'), c.req.method === 'GET' || c.req.method === 'HEAD' ? null : rtAuditBody(await c.req.text())),
  };
  let id: number;
  try {
    id = await insertAudit(c.env.DB, row);
  } catch (err) {
    logError('rt_audit_write_failed', err, { method: row.method, path: row.path });
    throw new HttpError(503, 'audit_unavailable');
  }
  let status = 500;
  let error: string | null = null;
  try {
    await next();
    status = c.res.status;
    if (c.error) error = c.error.message;
  } catch (err) {
    status = err instanceof HttpError ? err.status : 500;
    error = err instanceof Error ? err.message : String(err);
    throw err;
  } finally {
    await finishAudit(c.env.DB, id, status, error).catch((e: unknown) => logError('rt_audit_finish_failed', e, { id, status }));
  }
};
