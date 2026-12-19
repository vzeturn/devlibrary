import { getConfig } from '../repo/configs';
import { runIo } from '../wasm/hubCore';

export interface ConfigView {
  version: number;
  body: unknown;
}

/** Version 0 is the built-in default an agent starts with before any config was set. */
export const DEFAULT_CONFIG: ConfigView = { version: 0, body: { modules: {}, log_level: 'info' } };

export async function configView(db: D1Database, agentId: string): Promise<ConfigView> {
  const row = await getConfig(db, agentId);
  return row ? { version: row.version, body: JSON.parse(row.body) as unknown } : DEFAULT_CONFIG;
}

export type AutoUpdateMode = 'on' | 'off';

/**
 * RT-3058: the hub's switch for automatic updates on an agent. Merges `update.autoupdate` into the agent's
 * current config body (the rest of the body, its `update.auto`/`window` included, is kept); the agent pulls it
 * on its next heartbeat and applies it (crates/dl-agent optout::apply_hub_control). `null` removes the key,
 * which leaves the machine's local controls as they are.
 */
export async function setAutoUpdate(db: D1Database, agentId: string, mode: AutoUpdateMode | null, now: number): Promise<ConfigView> {
  const cur = await configView(db, agentId);
  const body = { ...(cur.body as Record<string, unknown>) };
  const update = { ...((body.update as Record<string, unknown> | undefined) ?? {}) };
  if (mode === null) delete update.autoupdate;
  else update.autoupdate = mode;
  body.update = update;
  return setConfig(db, agentId, body, now);
}

// Multi-step io op in crates/dl-hub-core/src/host_io/svc.rs (RT-3590 slice 18).
export const setConfig = async (db: D1Database, agentId: string, body: Record<string, unknown>, now: number): Promise<ConfigView> => ({
  version: Number(await runIo(db, 'setConfig', agentId, JSON.stringify(body), now)),
  body,
});
