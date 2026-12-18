import { type AgentRow, type Channel, type Env } from '../env';
import { resolveChannel } from '../domain/channel';
import type { HeartbeatBody, ProblemReport } from '../domain/schemas';
import { compareVersions } from '../domain/version';
import { HttpError, logError } from '../lib/http';
import { getTenantDemo } from '../repo/agents';
import { saveResult, takePending } from '../repo/commands';
import { getConfig } from '../repo/configs';
import { saveHeartbeat } from '../repo/heartbeats';
import { runIo } from '../wasm/hubCore';
import { latestRelease } from '../repo/releases';
import { upsertReports } from '../repo/reports';
import type { ConfigView } from './config';
import { observeEdge } from './edgeCert';
import { withHubUrls } from './enroll';
import { agentHeld } from './holds';
import { heartbeatSeconds, stableOffered } from './lanes';
import { afterPdaEnroll } from './pdaEnroll';
import { afterAttach } from './remoteAttach';

export interface WireCommand {
  id: string;
  kind: string;
  module?: string;
  args: unknown;
  expires_at: number;
}

export interface HeartbeatAnswer {
  server_time: number;
  channel: Channel;
  heartbeat_seconds: number;
  config?: ConfigView;
  commands: WireCommand[];
  update_check: boolean;
  hub_urls?: string[];
}

export async function agentChannel(db: D1Database, agent: AgentRow): Promise<Channel> {
  return resolveChannel(agent.channel_override, await getTenantDemo(db, agent.tenant_id));
}

export async function heartbeat(env: Env, agent: AgentRow, hb: HeartbeatBody, rawBody: string, now: number): Promise<HeartbeatAnswer> {
  if (hb.agent_id !== agent.id) throw new HttpError(400, 'agent_id_mismatch');
  const channel = await agentChannel(env.DB, agent);
  await saveHeartbeat(env.DB, agent.id, hb, channel, rawBody, now);
  // Before takePending, so a certificate push goes out on this beat. A failure never fails the heartbeat.
  await observeEdge(env, agent, hb, now).catch((err: unknown) => logError('edge_observe_failed', err, { agent_id: agent.id }));

  const commands = (await takePending(env.DB, agent.id, now)).map((c) => ({
    id: c.id,
    kind: c.kind,
    ...(c.module ? { module: c.module } : {}),
    args: c.secret === null ? (JSON.parse(c.args) as unknown) : withSecret(c.args, c.secret),
    expires_at: c.expires_at,
  }));
  // RT-3936 S7: a 2.x launcher agent (it sends launcher_version) with no launcher section gets the fleet default once.
  if (hb.launcher_version !== undefined) await runIo(env.DB, 'launcherDefault', agent.id, hb.product, now);
  const config = await getConfig(env.DB, agent.id);
  const release = await latestRelease(env.DB, hb.product, channel);
  // Canary is offered every newer release at once; stable by the release's lane (§5.2).
  // A held tenant or site is offered nothing (kill switch, PROTOCOL §5.3); update_now still works.
  const newer = release !== null && compareVersions(release.version, hb.version) > 0 && !(await agentHeld(env, agent, hb.product));
  const updateCheck = newer && (channel === 'canary' || (await stableOffered(env, agent, release, now)));

  return {
    server_time: now,
    channel,
    heartbeat_seconds: heartbeatSeconds(env, agent, channel, hb),
    ...(config && config.version > hb.config_version
      ? { config: { version: config.version, body: JSON.parse(config.body) as unknown } }
      : {}),
    commands,
    update_check: updateCheck,
    ...withHubUrls(env),
  };
}

/** The command's args with its secret variables under `env` (remote attach, PROTOCOL §4.2). */
function withSecret(args: string, secret: string): unknown {
  return { ...(JSON.parse(args) as Record<string, unknown>), env: JSON.parse(secret) as unknown };
}

export async function reports(env: Env, agent: AgentRow, items: ProblemReport[], now: number): Promise<{ accepted: number }> {
  await upsertReports(env.DB, agent.id, agent.tenant_id, items, now);
  return { accepted: items.length };
}

export async function commandResult(
  env: Env,
  agent: AgentRow,
  id: string,
  r: { ok: boolean; output: string; finished_at: number },
  now: number,
): Promise<Record<string, never>> {
  const outcome = await saveResult(env.DB, agent.id, id, r, now);
  if (outcome === 'not_found') throw new HttpError(404, 'command_not_found');
  if (outcome === 'duplicate') throw new HttpError(409, 'result_already_recorded');
  if (r.ok) {
    await afterAttach(env, agent, id, now);
    await afterPdaEnroll(env, agent, id, now);
  }
  return {};
}
