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

// Multi-step io op in crates/dl-hub-core/src/host_io/svc.rs (RT-3590 slice 18).
export const setConfig = async (db: D1Database, agentId: string, body: Record<string, unknown>, now: number): Promise<ConfigView> => ({
  version: Number(await runIo(db, 'setConfig', agentId, JSON.stringify(body), now)),
  body,
});
