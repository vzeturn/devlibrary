import { z } from 'zod';
import { HttpError, validate } from '../lib/http';
import { isSecretName, REDACTED, scrubText } from '../middleware/adminAudit';
import { CONNECTION_STRING_NAME } from '../middleware/rtAuth';

/**
 * The cutover verbs RT may queue (RT-2172, contract `rt-verbs/1`, fixture `docs/contracts/rt-verbs.json`): the hub can
 * finish an IIS to site_sync cutover with nobody at the site. Each kind has strict args; none takes a secret. The answer
 * of a command is read back with `GET /rt/v1/commands/:id` as `exit_code` and a redacted `result_output`.
 */
export const SITE_SURVEY_KIND = 'site.survey';
export const SQL_BACKUP_KIND = 'sql.backup';
export const SQL_RESTORE_TEST_KIND = 'sql.restore_test';
export const IIS_MAINTENANCE_KIND = 'iis.maintenance';
export const LOGS_TAIL_KIND = 'module.logs_tail';
export const COLLECT_DIAGNOSTICS_KIND = 'collect_diagnostics';
export const SELFTEST_KIND = 'selftest';
export const RESTART_MODULE_KIND = 'restart_module';

/** The kinds this file checks. */
export const RT_VERB_KINDS = [
  SITE_SURVEY_KIND,
  SQL_BACKUP_KIND,
  SQL_RESTORE_TEST_KIND,
  IIS_MAINTENANCE_KIND,
  COLLECT_DIAGNOSTICS_KIND,
  SELFTEST_KIND,
  RESTART_MODULE_KIND,
  LOGS_TAIL_KIND,
] as const;

const moduleName = z.string().regex(/^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/, 'letters, digits, . _ - only');
const empty = z.object({}).strict();
// RT-2205: the same checks RT makes in src/onboarding/app/agentVerbs.ts (SCRATCH_NAME, TABLE_NAME, BAK, PROTECTED_DATABASES).
const PROTECTED_DATABASES = ['smile', 'smilepms'];
const isProtectedDb = (n: string): boolean => PROTECTED_DATABASES.includes(n.toLowerCase());
const hasDotDot = (p: string): boolean => p.split(/[\\/]/).includes('..');
const restoreTestArgs = z
  .object({
    backup_path: z
      .string()
      .max(260)
      .regex(/^[A-Za-z]:[\\/][^\u0000-\u001f"'<>|*?]*\.bak$/i, 'a local .bak file path')
      .refine((p) => !hasDotDot(p), 'no ..'),
    database: z
      .string()
      .regex(/^[A-Za-z0-9_]{1,64}$/, 'letters, digits, _ only')
      .refine((d) => !isProtectedDb(d), 'protected database'),
    scratch_db: z
      .string()
      .regex(/^rt_restore_[A-Za-z0-9_]{1,50}$/, 'rt_restore_<letters, digits, _>')
      .refine((s) => !isProtectedDb(s), 'protected database')
      .optional(),
    drop_scratch: z.literal(true).optional(),
    tables: z
      .string()
      .refine((t) => {
        const names = t.split(',').map((x) => x.trim());
        return names.length <= 10 && names.every((x) => /^[A-Za-z0-9_.]{1,64}$/.test(x));
      }, 'at most 10 plain table names, comma separated')
      .optional(),
  })
  .strict()
  .refine((a) => a.scratch_db === undefined || a.scratch_db.toLowerCase() !== a.database.toLowerCase(), {
    message: 'scratch_db cannot be the source database',
    path: ['scratch_db'],
  });

const ARGS: Record<string, z.ZodType<Record<string, unknown>>> = {
  [SITE_SURVEY_KIND]: empty,
  [COLLECT_DIAGNOSTICS_KIND]: empty,
  [RESTART_MODULE_KIND]: empty,
  [SELFTEST_KIND]: z.object({ module: moduleName.optional() }).strict(),
  [SQL_BACKUP_KIND]: z
    .object({
      database: z.string().regex(/^[A-Za-z0-9_]{1,64}$/, 'letters, digits, _ only'),
      dir: z
        .string()
        .max(240)
        .regex(/^[A-Za-z]:[\\/][^\u0000-\u001f"'<>|*?]*$/, 'a local folder such as D:\\Backups')
        .refine((d) => !d.split(/[\\/]/).includes('..'), 'no ..')
        .optional(),
    })
    .strict(),
  [SQL_RESTORE_TEST_KIND]: restoreTestArgs,
  [IIS_MAINTENANCE_KIND]: z
    .object({
      mode: z.enum(['on', 'off']),
      site: z
        .string()
        .min(1)
        .max(128)
        .regex(/^[^\u0000-\u001f"-][^\u0000-\u001f"]*$/, 'one plain line'),
    })
    .strict(),
  [LOGS_TAIL_KIND]: z.object({ module: moduleName, lines: z.number().int().min(1).max(500).default(100) }).strict(),
};

/** The checked args of a verb; `restart_module` needs the top-level `module`, every other verb refuses it. */
export function rtVerbCommand(body: { kind: string; module?: string; args: Record<string, unknown> }): { args: Record<string, unknown>; module?: string } {
  const schema = ARGS[body.kind];
  if (!schema) throw new HttpError(400, 'command_not_allowed');
  const args = validate(schema, body.args);
  if (body.kind === RESTART_MODULE_KIND) {
    if (body.module === undefined) throw new HttpError(400, 'module_required');
    return { args, module: validate(moduleName, body.module) };
  }
  if (body.module !== undefined) throw new HttpError(400, 'module_not_allowed');
  return { args };
}

export const MAX_RESULT_OUTPUT = 60_000;

/** The first `max` UTF-16 units of `text`, never ending inside a surrogate pair. */
function safePrefix(text: string, max: number): string {
  let end = max;
  const last = text.charCodeAt(end - 1);
  if (last >= 0xd800 && last <= 0xdbff) end -= 1;
  return text.slice(0, end);
}

/**
 * At most MAX_RESULT_OUTPUT characters. A JSON answer that is too long is not cut mid-token (RT would get invalid JSON):
 * it becomes a valid object `{truncated: true, original_length, head}` with the head cut on a character boundary.
 */
export function capOutput(text: string, json: boolean): string {
  if (text.length <= MAX_RESULT_OUTPUT) return text;
  if (!json) return safePrefix(text, MAX_RESULT_OUTPUT);
  const wrap = (head: string) => JSON.stringify({ truncated: true, original_length: text.length, head });
  let head = safePrefix(text, MAX_RESULT_OUTPUT - 1000);
  let out = wrap(head);
  while (out.length > MAX_RESULT_OUTPUT && head.length > 0) {
    head = safePrefix(head, Math.max(1, head.length - (out.length - MAX_RESULT_OUTPUT) - 16));
    out = wrap(head);
  }
  return out;
}

function redact(value: unknown, depth = 0): unknown {
  if (depth > 32) return REDACTED;
  if (typeof value === 'string') return scrubText(value);
  if (Array.isArray(value)) return value.map((v) => redact(v, depth + 1));
  if (value && typeof value === 'object') {
    return Object.fromEntries(
      Object.entries(value as Record<string, unknown>).map(([k, v]) => [k, v !== null && (isSecretName(k) || CONNECTION_STRING_NAME.test(k)) ? REDACTED : redact(v, depth + 1)]),
    );
  }
  return value;
}

/**
 * What RT reads of a verb's answer: the text with secret-named fields and secrets inside text replaced, and the exit code. The code is the
 * answer's own `exit_code` when it has one, else the `: exit N` of a tool's first line, else 0 for a success and 1 for a failure.
 */
export function verbResult(output: string, ok: boolean): { exit_code: number; result_output: string } {
  let parsed: unknown;
  let text: string;
  try {
    parsed = JSON.parse(output);
    text = JSON.stringify(redact(parsed));
  } catch {
    parsed = undefined;
    text = scrubText(output);
  }
  let code: number | null = null;
  const own = parsed && typeof parsed === 'object' ? (parsed as { exit_code?: unknown }).exit_code : undefined;
  if (typeof own === 'number' && Number.isInteger(own)) code = own;
  if (code === null) {
    const m = /^[^\n]*: exit (-?\d{1,5})\b/.exec(output);
    if (m?.[1]) code = Number(m[1]);
  }
  return { exit_code: code ?? (ok ? 0 : 1), result_output: capOutput(text, parsed !== undefined) };
}
