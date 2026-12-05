import { Hono } from 'hono';
import { z } from 'zod';
import { nowSeconds, type AgentRow, type Env, type AppEnv } from '../env';
import { DEMO_MODULE_NAMES } from '../domain/demo';
import { HttpError, logError, parseJson, validate } from '../lib/http';
import { installCommand } from '../install/script';
import { deployUrl } from '../install/deployPage';
import { auditRt, CONNECTION_STRING_NAME, requireRtAccess, requireRtToken, rtActor } from '../middleware/rtAuth';
import { isSecretName, REDACTED, scrubText } from '../middleware/adminAudit';
import { getAgent } from '../repo/agents';
import { listCommands } from '../repo/commands';
import { findCodeById, listCodes, revokeCode } from '../repo/enrollCodes';
import { getTenant, upsertTenant } from '../repo/tenants';
import { agentsView, agentView, createEnrollCode, enqueueCommand } from '../services/admin';
import { remoteAttach, remoteAttachBody } from '../services/remoteAttach';

/** Tenants the RT hub mints for: `rt-<customer>`. RT reads and drives only agents of these tenants. */
export const RT_TENANT_PREFIX = 'rt-';
/** The only command kinds RT may queue. */
export const RT_COMMANDS = ['iis.survey', 'migrate.run', 'migrate.status', 'update_now'] as const;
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

const attachBody = remoteAttachBody.pick({ module: true, external_id: true, secret: true, options: true, binding: true, ops: true, profile: true }).strict();

/** Kinds that may carry a secret (ADR 0014: the product's one-time migration token). */
export const RT_SECRET_COMMANDS = ['migrate.run'] as const;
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

/** The agent when it lives in an `rt-` tenant; 404 otherwise, as for an unknown one. */
async function rtAgent(env: Env, agentId: string): Promise<AgentRow> {
  const agent = ID.test(agentId) ? await getAgent(env.DB, agentId) : null;
  if (!agent || !agent.tenant_id.startsWith(RT_TENANT_PREFIX)) throw new HttpError(404, 'agent_not_found');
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

function requestedModules(codeId: string, config: string | null): string[] {
  if (!config) return [];
  let mods: unknown;
  try {
    mods = (JSON.parse(config) as { modules?: unknown } | null)?.modules;
  } catch (err) {
    logError('rt_bundle_config_unreadable', err, { bundle_id: codeId });
    return [];
  }
  return mods && typeof mods === 'object' && !Array.isArray(mods) ? Object.keys(mods) : [];
}

/** `{name, state}` of each module the agent's last heartbeat listed. */
function reportedModules(heartbeat: unknown): Map<string, string> {
  const out = new Map<string, string>();
  const list = heartbeat && typeof heartbeat === 'object' ? (heartbeat as { modules?: unknown }).modules : undefined;
  if (!Array.isArray(list)) return out;
  for (const m of list as unknown[]) {
    if (!m || typeof m !== 'object') continue;
    const { name, state } = m as { name?: unknown; state?: unknown };
    if (typeof name === 'string' && typeof state === 'string') out.set(name, state);
  }
  return out;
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
  const requested = requestedModules(code.id, code.config);
  const agent = code.used_by_agent ? await agentView(c.env, code.used_by_agent, nowSeconds()).catch((err: unknown) => {
    if (err instanceof HttpError && err.status === 404) return null;
    throw err;
  }) : null;
  const reported = reportedModules(agent?.heartbeat);
  const names = [...requested, ...[...reported.keys()].filter((n) => !requested.includes(n))];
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
    modules: names.map((module) => ({ module, health: reported.get(module) ?? (agent ? 'not_reported' : 'not_enrolled') })),
  });
});

/** Remote attach (ADR 0003): the product's one-time code rides only in the command's secret. */
rtRoutes.post('/agents/:id/attach', async (c) => {
  const agent = await rtAgent(c.env, c.req.param('id'));
  const body = validate(attachBody, await jsonBody(c.req));
  return c.json(await remoteAttach(c.env, agent.id, validate(remoteAttachBody, body), nowSeconds()), 202);
});

rtRoutes.post('/agents/:id/commands', async (c) => {
  const agent = await rtAgent(c.env, c.req.param('id'));
  const body = validate(commandBody, await jsonBody(c.req));
  if (!(RT_COMMANDS as readonly string[]).includes(body.kind)) {
    throw new HttpError(400, 'command_not_allowed', { allowed: [...RT_COMMANDS] });
  }
  if (body.secret && !(RT_SECRET_COMMANDS as readonly string[]).includes(body.kind)) {
    throw new HttpError(400, 'secret_not_allowed', { allowed: [...RT_SECRET_COMMANDS] });
  }
  // The secret rides only in commands.secret: delivered once as args.env, cleared on delivery or expiry, never shown.
  const queued = await enqueueCommand(
    c.env,
    {
      agent_id: agent.id,
      kind: body.kind,
      ...(body.module ? { module: body.module } : {}),
      args: body.args,
      ...(body.secret ? { secret: body.secret } : {}),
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

/** A plain release version (major.minor.patch, optional pre-release/build), as `dl-agent install x.y.z` pins it. */
const PIN = /^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]{1,40})?$/;

/**
 * What a reinstall on this agent would follow (RT-2099): the channel the agent reported in its last heartbeat
 * (its local `update-channel` choice, else the hub's assignment; install.ps1 reads the same value from
 * heartbeat.json), 'stable' when it reported none; and its local version pin (`update_pin`), null when none.
 */
export function rtUpdateLane(heartbeat: unknown): { channel: 'stable' | 'canary'; pinned_version: string | null } {
  const hb = (heartbeat ?? {}) as { channel?: unknown; update_pin?: unknown };
  const channel = hb.channel === 'canary' ? 'canary' : 'stable';
  const pin = typeof hb.update_pin === 'string' && PIN.test(hb.update_pin) ? hb.update_pin : null;
  return { channel, pinned_version: pin };
}

/** Read-only list of live agents (RT adoption reconcile): ids, version, channel, pinned version, presence, products, module states. No hostname, os or secrets. */
rtRoutes.get('/agents', async (c) => {
  const tenant = c.req.query('tenant_id');
  if (tenant !== undefined && !ID.test(tenant)) throw new HttpError(400, 'invalid_tenant_id');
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
