/**
 * install.ps1 run reports (RT-3072). The script redacts what it sends; this module redacts again
 * (defense in depth: a stale or hostile script must not store secrets), normalizes the error and
 * derives the fingerprint (step + normalized error) that dedupes failures.
 */
import { z } from 'zod';
import { sha256Hex } from '../lib/crypto';

export const MAX_LOG_LINES = 60;
export const MAX_LOG_CHARS = 8000;
export const MAX_BODY_BYTES = 24_000;

const short = (n: number) => z.string().max(n);
const version = short(40).regex(/^[0-9A-Za-z.+-]*$/);

export const installReportBody = z
  .object({
    install_id: z.string().regex(/^[A-Za-z0-9-]{8,64}$/),
    outcome: z.enum(['success', 'failure']),
    step: z.string().regex(/^[a-z0-9-]{1,32}$/),
    exit_code: z.number().int().min(-2147483648).max(2147483647),
    error: short(1000).default(''),
    old_version: version.default(''),
    new_version: version.default(''),
    channel: z.string().regex(/^[a-z]{0,16}$/).default(''),
    target: short(40).regex(/^[0-9A-Za-z._+-]*$/).default(''),
    os: z.string().regex(/^[0-9A-Za-z._-]{0,40}$/).default(''),
    ps_version: z.string().regex(/^[0-9.]{0,20}$/).default(''),
    /** hex(sha256(enrolment code)): lets the hub name the customer without ever receiving the code. */
    code_hash: z.string().regex(/^[0-9a-f]{64}$/).optional(),
    log: z.array(short(500)).max(MAX_LOG_LINES).default([]),
  })
  .strict();
export type InstallReportBody = z.infer<typeof installReportBody>;

const R = '<redacted>';

/** Secrets, connection strings and user names out of free text. Order matters: key=value forms first. */
export function redact(text: string): string {
  return text
    .replace(/(-(?:Code|SqlConnection|SqlPassword|Password|Token|Secret|ApiKey|DemoEnv)\s+)('[^']*'|"[^"]*"|@\{[^}]*\}|\S+)/gi, '$1' + R)
    .replace(/\b(Server|Data Source|Initial Catalog|Database|User ID|Uid|Password|Pwd|Integrated Security|Trusted_Connection)\s*=\s*[^;\r\n]*/gi, '$1=' + R)
    .replace(/\b([A-Za-z0-9_.-]*(?:password|passwd|pwd|secret|token|api[-_]?key|private[-_]?key|authorization|enroll[-_ ]?code|credential)[A-Za-z0-9_.-]*)\s*([=:])\s*(?:(?:Bearer|Basic)\s+)?('[^']*'|"[^"]*"|\S+)/gi, '$1$2' + R)
    .replace(/\bcode\s*([=:])\s*('[^']*'|"[^"]*"|\S+)/gi, 'code$1' + R)
    .replace(/\b(Bearer|Basic)\s+[A-Za-z0-9._~+/=-]{8,}/gi, '$1 ' + R)
    .replace(/\b[A-Z0-9]{4}-[A-Z0-9]{4}(?:-[A-Z0-9]{4})*\b/g, '<code>')
    .replace(/\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]*/g, R)
    .replace(/([A-Za-z]:\\Users\\)[^\\/\s'"]+/gi, '$1<user>')
    .replace(/(\/(?:Users|home)\/)[^/\s'"]+/g, '$1<user>')
    .replace(/[\w.+-]+@[\w-]+(?:\.[\w-]+)+/g, '<email>')
    .replace(/\b(?![0-9a-fA-F]{32,}\b)[A-Za-z0-9+/_-]{40,}={0,2}/g, R);
}

/** The error with what varies per machine and run taken out, for the fingerprint. */
export function normalizeError(error: string): string {
  return redact(error)
    .toLowerCase()
    .replace(/[a-z]:\\[^\s'"]*/g, '<path>')
    .replace(/\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b/g, '<guid>')
    .replace(/\b[0-9a-f]{12,}\b/g, '<hex>')
    .replace(/\bv?\d+\.\d+\.\d+(?:[-+][0-9a-z.-]+)?\b/g, '<ver>')
    .replace(/\d+/g, 'n')
    .replace(/\s+/g, ' ')
    .trim()
    .slice(0, 200);
}

export async function fingerprintOf(step: string, error: string): Promise<{ fingerprint: string; normalized: string }> {
  const normalized = normalizeError(error);
  const fingerprint = (await sha256Hex(step + '|' + normalized)).slice(0, 16);
  return { fingerprint, normalized };
}

/** The log lines redacted, capped by lines and characters (the end is kept). */
export function cleanLog(lines: readonly string[]): string {
  const text = lines
    .slice(-MAX_LOG_LINES)
    .map((l) => redact(l.replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f]/g, '')))
    .join('\n');
  return text.length > MAX_LOG_CHARS ? text.slice(text.length - MAX_LOG_CHARS) : text;
}
