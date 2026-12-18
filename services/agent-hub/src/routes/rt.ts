import { Hono } from 'hono';
import { z } from 'zod';
import { nowSeconds, type AgentRow, type Env, type AppEnv } from '../env';
import { DEMO_MODULE_NAMES, DEMO_MODULES } from '../domain/demo';
import { HttpError, logError, parseJson, validate } from '../lib/http';
import { installCommand } from '../install/script';
import { deployUrl } from '../install/deployPage';
import { auditRt, CONNECTION_STRING_NAME, requireRtAccess, requireRtToken, rtActor } from '../middleware/rtAuth';
import { isSecretName, REDACTED, scrubText } from '../middleware/adminAudit';
import { getAgent } from '../repo/agents';
import { adoptAgent, isAdopted } from '../repo/rtAdopted';
import { getCommand, listCommands } from '../repo/commands';
import { findCodeById, listCodes, revokeCode } from '../repo/enrollCodes';
import { getTenant, upsertTenant } from '../repo/tenants';
import { agentsView, agentView, createEnrollCode, enqueueCommand } from '../services/admin';
import { remoteAttach, remoteAttachBody } from '../services/remoteAttach';
import { PDA_ENROLL_KIND, pdaEnrollCommand, sanitizePdaEnrollResult } from '../services/pdaEnroll';
import { RT_VERB_KINDS, rtVerbCommand, verbResult } from '../services/rtVerbs';
import { commandError } from '../services/commandError';
import { call } from '../wasm/hubCore';

/** Tenants the RT hub mints for: `rt-<customer>`. RT reads and drives only agents of these tenants. */
export const RT_TENANT_PREFIX = 'rt-';
/** The only command kinds RT may queue. */
export const RT_COMMANDS = ['iis.survey', 'migrate.run', 'migrate.status', 'pda.enroll', 'update_now', ...RT_VERB_KINDS] as const;
export const IIS_SURVEY_KIND = 'iis.survey';

const DAY = 86400;
const ID = /^[A-Za-z0-9._-]{1,64}$/;
const site = z.string().regex(ID, 'letters, digits, . _ - only');
/** The tenant id `rt-<customer>` must stay a valid id (64 characters). */
const customer = z.string().regex(/^[A-Za-z0-9._-]{1,61}$/, 'letters, digits, . _ - only, at most 61');

const bundleBody = z
  .object({
    customer,
    site,
    modules: z
      .array(z.enum(DEMO_MODULE_NAMES as [string, ...string[]]))
      .min(1)
      .max(DEMO_MODULE_NAMES.length)
      .refine((m) => new Set(m).size === m.length, 'listed twice'),
    ttl_seconds: z.number().int().min(60).max(7 * DAY).default(DAY),
  })
  .strict();

const attachBody = remoteAttachBody.pick({ module: true, external_id: true, secret: true, options: true, flags: true, reenroll: true, binding: true, ops: true, profile: true }).strict();

/** Kinds that may carry a secret (ADR 0014: the product's one-time migration token; RT-2172: the PDA enrol code). */
export const RT_SECRET_COMMANDS = ['migrate.run', 'pda.enroll'] as const;
/** A secret is `DL_AGENT_*` process variables for the agent, one line each (ADR 0014, PROTOCOL §4.2). */
const commandSecret = z
  .record(z.string().regex(/^DL_AGENT_[A-Z0-9_]{1,60}$/, 'DL_AGENT_ followed by A-Z, 0-9, _'), z.string().min(1).max(4096).regex(/^[^\r\n\0]+$/, 'one line'))
  .refine((s) => Object.keys(s).length >= 1 && Object.keys(s).length <= 8, '1 to 8 variables');

const commandBody = z
  .object({
    kind: z.string().max(64),
    module: z.string().min(1).max(100).optional(),
    args: z.record(z.string(), z.unknown()).default({}),
    secret: commandSecret.optional(),
  })
  .strict();

async function jsonBody(req: { text(): Promise<string> }): Promise<unknown> {
  return parseJson(await req.text());
}

/** `/^[A-Za-z0-9._-]{1,64}$/` decided in dl-hub-core; an answer it does not give denies. */
function isId(s: string): boolean {
  const d = call('rtroute', 'id', s);
  if (d !== '1' && d !== '0') throw new HttpError(400, 'bad_decision');
  return d === '1';
}

/** The decision of dl-hub-core, which must be one of `words`; anything else denies (400), never falls through. */
function decided(out: string, words: readonly string[]): string {
  if (!words.includes(out)) throw new HttpError(400, 'bad_decision');
  return out;
}

/** RT may drive an agent of an `rt-` tenant, or one RT adopted (RT-2172: installed by hand, other tenant). */
async function isRtAgent(env: Env, agent: AgentRow): Promise<boolean> {
  return agent.tenant_id.startsWith(RT_TENANT_PREFIX) || (await isAdopted(env.DB, agent.id));
}

/** The agent when RT may drive it; 404 otherwise, as for an unknown one. */
async function rtAgent(env: Env, agentId: string): Promise<AgentRow> {
  const agent = isId(agentId) ? await getAgent(env.DB, agentId) : null;
  if (!agent || !(await isRtAgent(env, agent))) throw new HttpError(404, 'agent_not_found');
  return agent;
}

/**
 * Revokes every other unused code of the tenant + site, so only the newest mint stays live. When that fails the new code is revoked too, so a failed
 * mint never leaves two live codes or a code nobody received.
 */
async function supersede(env: Env, tenantId: string, siteId: string, newId: string, now: number): Promise<void> {
  try {
    const older = (await listCodes(env.DB, tenantId)).filter(
      (c) => c.site_id === siteId && c.id !== newId && c.used_at === null && c.revoked_at === null,
    );
    for (const c of older) await revokeCode(env.DB, c.id, now);
  } catch (err) {
    logError('rt_bundle_supersede_failed', err, { tenant_id: tenantId, site_id: siteId, bundle_id: newId });
    await revokeCode(env.DB, newId, now).catch((e: unknown) => logError('rt_bundle_revoke_new_failed', e, { bundle_id: newId }));
    throw err;
  }
}

/** A survey as RT sees it: secret-named fields and connection strings replaced, secrets in text cut (`scrubText`). */
export function sanitizeSurvey(value: unknown, depth = 0): unknown {
  if (depth > 32) return REDACTED;
  if (typeof value === 'string') return scrubText(value);
  if (Array.isArray(value)) return value.map((v) => sanitizeSurvey(v, depth + 1));
  if (value && typeof value === 'object') {
    return Object.fromEntries(
      Object.entries(value as Record<string, unknown>).map(([k, v]) => [
        k,
        v !== null && (isSecretName(k) || CONNECTION_STRING_NAME.test(k)) ? REDACTED : sanitizeSurvey(v, depth + 1),
      ]),
    );
  }
  return value;
}

function parseOutput(output: string): unknown {
  try {
    return JSON.parse(output) as unknown;
  } catch {
    return output; // a plain-text survey is still returned, sanitized as text
  }
}

export const rtRoutes = new Hono<AppEnv>();
rtRoutes.use('*', requireRtAccess);
rtRoutes.use('*', requireRtToken);
rtRoutes.use('*', auditRt);

/** One one-time dl-agent enrolment code for `rt-<customer>` / site; the code is answered here only. */
rtRoutes.post('/bundles', async (c) => {
  const body = validate(bundleBody, await jsonBody(c.req));
  const now = nowSeconds();
  const tenantId = `${RT_TENANT_PREFIX}${body.customer}`;
  if (!(await getTenant(c.env.DB, tenantId))) await upsertTenant(c.env.DB, { id: tenantId, name: body.customer, demo: false }, now);
  const config = { modules: Object.fromEntries(body.modules.map((m) => [m, { enabled: true }])) };
  const created = await createEnrollCode(c.env, { tenant_id: tenantId, site_id: body.site, ttl_seconds: body.ttl_seconds, config, minted_by: rtActor(c.req.header('X-RT-User')) }, now);
  await supersede(c.env, tenantId, body.site, created.id, now);
  const origin = new URL(c.req.url).origin;
  return c.json(
    {
      bundle_id: created.id,
      tenant_id: tenantId,
      site_id: body.site,
      modules: body.modules,
      install_command: installCommand(origin, created.code),
      deploy_url: deployUrl(origin, created.code),
      expires_at: created.expires_at,
    },
    201,
    { 'Cache-Control': 'no-store' },
  );
});

rtRoutes.get('/bundles/:id', async (c) => {
  const code = await findCodeById(c.env.DB, c.req.param('id'));
  if (!code || !code.tenant_id.startsWith(RT_TENANT_PREFIX)) throw new HttpError(404, 'bundle_not_found');
  const agent = code.used_by_agent ? await agentView(c.env, code.used_by_agent, nowSeconds()).catch((err: unknown) => {
    if (err instanceof HttpError && err.status === 404) return null;
    throw err;
  }) : null;
  const health = call('rtroute', 'bundle', code.config ?? '', JSON.stringify(agent?.heartbeat ?? null), agent ? '1' : '0');
  const nl = health.indexOf('\n');
  const unreadable = health.slice(0, nl);
  if (nl < 0 || (unreadable !== '0' && unreadable !== '1')) throw new HttpError(400, 'bad_decision');
  if (unreadable === '1') logError('rt_bundle_config_unreadable', new SyntaxError('bundle config is not JSON'), { bundle_id: code.id });
  return c.json({
    bundle_id: code.id,
    tenant_id: code.tenant_id,
    site_id: code.site_id,
    used: code.used_at !== null,
    used_at: code.used_at,
    expires_at: code.expires_at,
    revoked: code.revoked_at !== null,
    agent_id: code.used_by_agent,
    version: agent?.version ?? null,
    last_seen: agent?.last_seen_at ?? null,
    modules: JSON.parse(health.slice(nl + 1)) as { module: string; health: string }[],
  });
});

/** Remote attach (ADR 0003): the product's one-time code rides only in the command's secret. */
rtRoutes.post('/agents/:id/attach', async (c) => {
  const agent = await rtAgent(c.env, c.req.param('id'));
  const body = validate(attachBody, await jsonBody(c.req));
  return c.json(await remoteAttach(c.env, agent.id, validate(remoteAttachBody, body), nowSeconds()), 202);
});

/** RT-2172: RT marks a live agent it adopted so it may queue commands for it. Idempotent; a revoked or unknown agent is 404. */
rtRoutes.post('/agents/:id/adopt', async (c) => {
  const id = c.req.param('id');
  const agent = isId(id) ? await getAgent(c.env.DB, id) : null;
  if (!agent || agent.revoked_at !== null) throw new HttpError(404, 'agent_not_found');
  await adoptAgent(c.env.DB, agent.id, rtActor(c.req.header('X-RT-User')), nowSeconds());
  return c.json({ agent_id: agent.id, adopted: true });
});

rtRoutes.post('/agents/:id/commands', async (c) => {
  const agent = await rtAgent(c.env, c.req.param('id'));
  const body = validate(commandBody, await jsonBody(c.req));
  const klass = decided(
    call('rtroute', 'cmdkind', body.kind, body.secret ? '1' : '0', RT_COMMANDS.join(','), RT_SECRET_COMMANDS.join(','), RT_VERB_KINDS.join(','), PDA_ENROLL_KIND),
    ['command_not_allowed', 'secret_not_allowed', 'verb', 'pda', 'plain'],
  );
  if (klass === 'command_not_allowed') throw new HttpError(400, 'command_not_allowed', { allowed: [...RT_COMMANDS] });
  if (klass === 'secret_not_allowed') throw new HttpError(400, 'secret_not_allowed', { allowed: [...RT_SECRET_COMMANDS] });
  // pda.enroll (RT-2172): checked args; the code is kept only for a real run.
  // The cutover verbs (RT-2172) have their own strict args and no secret.
  const verb = klass === 'verb' ? rtVerbCommand(body) : null;
  const { args, secret } = verb ? { args: verb.args, secret: undefined } : klass === 'pda' ? pdaEnrollCommand(body) : { args: body.args, secret: body.secret };
  const module = verb ? verb.module : body.module;
  // The secret rides only in commands.secret: delivered once as args.env, cleared on delivery or expiry, never shown.
  const queued = await enqueueCommand(
    c.env,
    {
      agent_id: agent.id,
      kind: body.kind,
      ...(module ? { module } : {}),
      args,
      ...(secret ? { secret } : {}),
      ttl_seconds: 3600,
    },
    nowSeconds(),
  );
  return c.json({ ...queued, kind: body.kind }, 201);
});

/** One heartbeat module as RT sees it: name, state and a scrubbed detail line only (no metrics). */
function rtModules(heartbeat: unknown): { name: string; state: string; detail: string | null }[] {
  const list = (heartbeat as { modules?: unknown } | null)?.modules;
  if (!Array.isArray(list)) return [];
  return list.flatMap((m: unknown) => {
    const o = m as { name?: unknown; state?: unknown; detail?: unknown } | null;
    if (!o || typeof o.name !== 'string' || typeof o.state !== 'string') return [];
    return [{ name: o.name, state: o.state, detail: typeof o.detail === 'string' ? scrubText(o.detail).slice(0, 300) : null }];
  });
}

/**
 * What a reinstall on this agent would follow (RT-2099): the channel the agent reported in its last heartbeat
 * (its local `update-channel` choice, else the hub's assignment; install.ps1 reads the same value from
 * heartbeat.json), 'stable' when it reported none; and its local version pin (`update_pin`), null when none.
 */
export function rtUpdateLane(heartbeat: unknown): { channel: 'stable' | 'canary'; pinned_version: string | null } {
  const [channel, pin] = call('rtroute', 'lane', JSON.stringify(heartbeat ?? null)).split('\n');
  if ((channel !== 'stable' && channel !== 'canary') || pin === undefined) throw new HttpError(400, 'bad_decision');
  return { channel, pinned_version: pin === '' ? null : pin };
}

/** Read-only list of live agents (RT adoption reconcile): ids, version, channel, pinned version, presence, products, module states. No hostname, os or secrets. */
rtRoutes.get('/agents', async (c) => {
  const tenant = c.req.query('tenant_id');
  if (tenant !== undefined && !isId(tenant)) throw new HttpError(400, 'invalid_tenant_id');
  const agents = await agentsView(c.env, tenant, nowSeconds());
  return c.json({
    agents: agents.map((a) => ({
      id: a.id,
      tenant_id: a.tenant_id,
      site_id: a.site_id,
      version: a.version,
      ...rtUpdateLane(a.heartbeat),
      online: a.online,
      last_seen_at: a.last_seen_at,
      products: a.products.map((p) => ({ product: p.product, external_id: p.external_id })),
      heartbeat: { modules: rtModules(a.heartbeat) },
    })),
  });
});

/**
 * The answer of a migrate command as RT sees it (RT-2153): state words and numeric counts only (no message,
 * env, tool output or any other text). `migrate.run` stores `{module, result}`, `migrate.status` `{modules}`.
 */
export function sanitizeMigrateResult(kind: string, output: string): Record<string, unknown> | null {
  const out = call('rtroute', 'migrate', kind, output);
  return out === '' ? null : (JSON.parse(out) as Record<string, unknown>);
}

/**
 * RT-2191: what RT sees of a `collect_diagnostics` answer, beside the redacted `result_output`: whether the bundle
 * was stored and its id, size and sha256 (no object key, path, log or diagnostics text).
 */
export function sanitizeDiagnosticsResult(output: string, ok: boolean): { status: 'uploaded' | 'upload_failed'; bundle?: { id: string | null; size: number | null; sha256: string | null } } {
  const out = call('rtroute', 'diag', output, ok ? '1' : '0');
  if (out === '') throw new HttpError(400, 'bad_decision');
  return JSON.parse(out) as ReturnType<typeof sanitizeDiagnosticsResult>;
}

export type RtCommandStatus = 'queued' | 'leased' | 'running' | 'succeeded' | 'failed' | 'expired';

/** `GET /commands/:id`: queued (not yet taken), leased (handed to the agent, no answer yet), succeeded/failed (answered), expired (never taken in time). */
rtRoutes.get('/commands/:id', async (c) => {
  const id = c.req.param('id');
  const cmd = isId(id) ? await getCommand(c.env.DB, id) : null;
  const agent = cmd ? await getAgent(c.env.DB, cmd.agent_id) : null;
  if (!cmd || !agent || !(await isRtAgent(c.env, agent))) throw new HttpError(404, 'command_not_found');
  const status = decided(
    call('rtroute', 'status', 'rt', cmd.result_at ?? '', cmd.result_ok === 1 ? '1' : '0', cmd.delivered_at ?? '', cmd.expires_at, nowSeconds()),
    ['queued', 'leased', 'succeeded', 'failed', 'expired'],
  ) as RtCommandStatus;
  const output = cmd.result_at !== null ? cmd.result_output : null;
  const verb = output !== null && (RT_VERB_KINDS as readonly string[]).includes(cmd.kind) ? verbResult(output, cmd.result_ok === 1) : null;
  const result = output === null || verb ? null : cmd.kind === PDA_ENROLL_KIND ? sanitizePdaEnrollResult(output) : sanitizeMigrateResult(cmd.kind, output);
  // RT-2327: a failed attach or pda.enroll says why (scrubbed tail of the output) when no checked result does; a verb already
  // returns its redacted output, and a pda.enroll answer with state and codes stays codes only (RT-2172 contract).
  const error = status === 'failed' && output !== null && !verb && !result ? commandError(output) : null;
  return c.json({
    id: cmd.id,
    agent_id: cmd.agent_id,
    kind: cmd.kind,
    status,
    created_at: cmd.created_at,
    expires_at: cmd.expires_at,
    delivered_at: cmd.delivered_at,
    finished_at: cmd.result_at,
    ...(result ? { result } : {}),
    ...(error !== null ? { error } : {}),
    ...(verb ?? {}),
    ...(verb && output !== null && cmd.kind === 'collect_diagnostics' ? { diagnostics: sanitizeDiagnosticsResult(output, cmd.result_ok === 1) } : {}),
  });
});

/**
 * `GET /modules` (RT-2176): the module catalog RT can bundle or attach, read from DEMO_MODULES (the single source). Names of the
 * variables the operator supplies only (`from`), never a value, and not the variable the tool reads (`to`).
 */
rtRoutes.get('/modules', (c) =>
  c.json({
    modules: DEMO_MODULES.map((m) => ({
      module: m.module,
      product: m.product,
      setup: m.setup,
      secrets: m.secrets.map(({ from, required, what }) => ({ from, required, what })),
      options: m.options.map(({ from, flag, required, what }) => ({ from, flag, required, what })),
      flags: m.flags,
      reenroll: m.reenroll,
      dirs: m.dirs,
      note: m.note,
    })),
  }),
);

/** The newest successful `iis.survey` answer of the agent, sanitized; `{survey: null}` when none. */
rtRoutes.get('/agents/:id/survey/iis', async (c) => {
  const agent = await rtAgent(c.env, c.req.param('id'));
  const latest = (await listCommands(c.env.DB, agent.id)).find(
    (cmd) => cmd.kind === IIS_SURVEY_KIND && cmd.result_ok === 1 && cmd.result_output !== null,
  );
  if (!latest || latest.result_output === null) return c.json({ agent_id: agent.id, survey: null });
  return c.json({
    agent_id: agent.id,
    command_id: latest.id,
    received_at: latest.result_at,
    survey: sanitizeSurvey(parseOutput(latest.result_output)),
  });
});
