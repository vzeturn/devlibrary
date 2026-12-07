import { isSecretName, REDACTED, scrubText } from '../middleware/adminAudit';
import { CONNECTION_STRING_NAME, ONE_TIME_CODE_NAME } from '../middleware/rtAuth';

/**
 * RT-2327: what RT reads of a failed command that has no verb answer (attach, pda.enroll, migrate, update): the end of the
 * agent's output, where a tool prints its error, with secrets taken out. The command's own secret is cleared on delivery,
 * so it cannot be matched by value: names, shapes and connection strings are redacted instead.
 */
export const MAX_COMMAND_ERROR = 2048;

/** Codes that name a failure, not a one-time code (`error_code`, `exit_code`). */
const HARMLESS_CODE_NAME = /(error|exit|status|http|reason|return|result)[_-]?code$/i;
const isSecretField = (name: string): boolean =>
  isSecretName(name) || CONNECTION_STRING_NAME.test(name) || (ONE_TIME_CODE_NAME.test(name) && !HARMLESS_CODE_NAME.test(name));

/** `code=X`, `code: X`, `--code X`, `--enroll-code=X`, `the code X`. */
const CODE_IN_TEXT = /(\b[A-Za-z0-9_-]*code\b(?:\s*[=:]\s*|\s+))("[^"]*"|'[^']*'|[^\s;,&"'}\]]+)/gi;
/** A long token of letters and digits (a one-time code, an API key, a hash) is never shown, wherever it stands. */
const LONG_TOKEN = /(?<![A-Za-z0-9_-])(?=[A-Za-z0-9_-]*\d)(?=[A-Za-z0-9_-]*[A-Za-z])[A-Za-z0-9][A-Za-z0-9_-]{15,}(?![A-Za-z0-9_-])/g;
/** `Server=…;`, `User Id=…` and the other connection string keys (the value up to `;` or the line end). */
const CONNECTION_PAIR =
  /\b(server|data\s+source|initial\s+catalog|databasename|database|user\s+id|uid|host|username|address|addr|network\s+address|provider)(\s*=\s*)([^;\r\n]*)/gi;
/** The login of a URL with credentials (`postgres://u:p@h`). */
const URL_LOGIN = /\b([a-z][a-z0-9+.-]*:\/\/)[^\s/@]*:[^\s@]*@/gi;

function scrubLine(text: string): string {
  return scrubText(text)
    .replace(URL_LOGIN, `$1${REDACTED}@`)
    .replace(CONNECTION_PAIR, (_m, name: string, sep: string) => `${name}${sep}${REDACTED}`)
    .replace(CODE_IN_TEXT, (m, lead: string, value: string) => {
      const name = /[A-Za-z0-9_-]*code/i.exec(lead)?.[0] ?? '';
      if (HARMLESS_CODE_NAME.test(name) || value === REDACTED) return m;
      // Prose such as "code was refused" keeps its words; only a value with a digit or a separator is taken out.
      return /^["']|[\d_-]/.test(value) ? `${lead}${REDACTED}` : m;
    })
    .replace(LONG_TOKEN, REDACTED);
}

function redact(value: unknown, depth = 0): unknown {
  if (depth > 32) return REDACTED;
  if (typeof value === 'string') return scrubLine(value);
  if (Array.isArray(value)) return value.map((v) => redact(v, depth + 1));
  if (value && typeof value === 'object') {
    return Object.fromEntries(Object.entries(value as Record<string, unknown>).map(([k, v]) => [k, v !== null && isSecretField(k) ? REDACTED : redact(v, depth + 1)]));
  }
  return value;
}

/** The last `max` UTF-16 units of `text`, never starting inside a surrogate pair. */
function safeTail(text: string, max: number): string {
  if (text.length <= max) return text;
  let start = text.length - max;
  const first = text.charCodeAt(start);
  if (first >= 0xdc00 && first <= 0xdfff) start += 1;
  return text.slice(start);
}

/** The scrubbed tail (at most {@link MAX_COMMAND_ERROR} characters) of a failed command's output; null when it is empty. */
export function commandError(output: string): string | null {
  let text: string;
  try {
    const parsed: unknown = JSON.parse(output);
    text = typeof parsed === 'string' ? scrubLine(parsed) : JSON.stringify(redact(parsed));
  } catch {
    text = scrubLine(output);
  }
  const tail = safeTail(text.trim(), MAX_COMMAND_ERROR);
  return tail === '' ? null : tail;
}
