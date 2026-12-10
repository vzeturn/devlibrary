import { z } from 'zod';
import type { AgentRow, Env } from '../env';
import { HttpError, validate } from '../lib/http';
import { agentCommand } from '../repo/commands';
import { getConfig, putConfig } from '../repo/configs';
import { mergeModules } from './attach';
import { DEFAULT_CONFIG } from './config';

/**
 * `pda.enroll` (RT-2172, contract `pda-enroll/1`, fixture `docs/contracts/pda-enroll.json`): the hub enrols an
 * online agent's `pda-sync` module with the PDA cloud, nobody at the site. The agent runs its own `pda-enroll`
 * tool (preflight with `dry_run`) and answers a state word and error codes only.
 *
 * The one-time code travels only as `secret.DL_AGENT_PDA_CODE`: kept in `commands.secret` (never shown, cleared on
 * delivery or expiry), delivered once as `args.env`, and only for a real run (a dry run never redeems it, so its
 * code is not stored at all).
 */
export const PDA_ENROLL_KIND = 'pda.enroll';
export const PDA_MODULE = 'pda-sync';
/** The variable the agent's `pda-enroll` tool reads the one-time code from. */
export const PDA_CODE_VAR = 'DL_AGENT_PDA_CODE';
export const PDA_ENROLL_STATES = ['enrolled', 'preflight_ok', 'preflight_failed', 'failed'] as const;
const ERROR_CODE = /^[A-Z][A-Z0-9_]{2,63}$/;
const MAX_CODES = 16;

/** The command's args: the tenant's PDA cloud address, dry run unless asked otherwise, the saved SQL login on request. */
export const pdaEnrollArgs = z
  .object({
    url: z
      .string()
      .max(300)
      .regex(/^(https:\/\/|http:\/\/localhost|http:\/\/127\.0\.0\.1)[^\s\0]*$/, 'one https:// address'),
    dry_run: z.boolean().default(true),
    sql_admin_saved: z.boolean().default(false),
  })
  .strict();

/**
 * The checked command: args with defaults and, for a real run, the code as the only secret. The code is never in
 * args and never echoed in an error.
 */
export function pdaEnrollCommand(body: {
  module?: string;
  args: Record<string, unknown>;
  secret?: Record<string, string>;
}): { args: z.infer<typeof pdaEnrollArgs>; secret?: Record<string, string> } {
  if (body.module !== undefined) throw new HttpError(400, 'module_not_allowed');
  const args = validate(pdaEnrollArgs, body.args);
  const names = Object.keys(body.secret ?? {});
  if (names.some((n) => n !== PDA_CODE_VAR)) throw new HttpError(400, 'secret_not_allowed', { allowed: [PDA_CODE_VAR] });
  if (args.dry_run) return { args };
  const code = body.secret?.[PDA_CODE_VAR];
  if (!code) throw new HttpError(400, 'missing_secret', { variables: [PDA_CODE_VAR] });
  return { args, secret: { [PDA_CODE_VAR]: code } };
}

export interface PdaEnrollResult {
  module: typeof PDA_MODULE;
  state: (typeof PDA_ENROLL_STATES)[number];
  dry_run: boolean;
  codes: string[];
}

/** The agent's answer as RT sees it: the state word, `dry_run` and error codes only; null when it is not one. */
export function sanitizePdaEnrollResult(output: string): PdaEnrollResult | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(output);
  } catch {
    return null; // not an answer of the verb (a busy or refused command): no result
  }
  const r = (parsed as { result?: unknown } | null)?.result as { state?: unknown; dry_run?: unknown; codes?: unknown } | undefined;
  if (!r || typeof r !== 'object') return null;
  const state = PDA_ENROLL_STATES.find((s) => s === r.state);
  if (!state || typeof r.dry_run !== 'boolean') return null;
  const codes = Array.isArray(r.codes) ? [...new Set(r.codes.filter((c): c is string => typeof c === 'string' && ERROR_CODE.test(c)))].slice(0, MAX_CODES) : [];
  return { module: PDA_MODULE, state, dry_run: r.dry_run, codes };
}

/** After the agent answered a real `pda.enroll` with `enrolled`: switch `modules.pda-sync` on in its config. */
export async function afterPdaEnroll(env: Env, agent: AgentRow, commandId: string, now: number): Promise<void> {
  const cmd = await agentCommand(env.DB, agent.id, commandId);
  if (!cmd || cmd.kind !== PDA_ENROLL_KIND || cmd.result_output === null) return;
  if (sanitizePdaEnrollResult(cmd.result_output)?.state !== 'enrolled') return;
  const current = await getConfig(env.DB, agent.id);
  const base = current ? (JSON.parse(current.body) as unknown) : DEFAULT_CONFIG.body;
  const merged = mergeModules(base, { [PDA_MODULE]: { enabled: true } });
  if (!current || JSON.stringify(merged) !== JSON.stringify(base)) await putConfig(env.DB, agent.id, JSON.stringify(merged), now);
}
