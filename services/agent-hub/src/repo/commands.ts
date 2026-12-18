import { runIo, runIoJson } from '../wasm/hubCore';

export interface CommandRow {
  id: string;
  agent_id: string;
  kind: string;
  module: string | null;
  args: string;
  created_at: number;
  expires_at: number;
  delivered_at: number | null;
  result_ok: number | null;
  result_output: string | null;
  finished_at: number | null;
  result_at: number | null;
  /** JSON object of variables for the agent (remote attach); null once delivered. Never shown. */
  secret: string | null;
}

// The SQL lives in crates/dl-hub-core/src/host_io/repo17.rs (RT-3590 slice 17).
export const insertCommand = (
  db: D1Database,
  c: Pick<CommandRow, 'id' | 'agent_id' | 'kind' | 'module' | 'args' | 'created_at' | 'expires_at'> & { secret?: string | null },
) => runIo(db, 'insertCommand', c.id, c.agent_id, c.kind, c.module, c.args, c.created_at, c.expires_at, c.secret ?? null).then(() => undefined);

/**
 * Marks every pending, unexpired command delivered and returns them (atomic: each is handed out
 * once). A command's secret is returned with it and cleared from the row by the same call, so
 * it lives on the hub only until the agent's next heartbeat. Expired commands lose theirs too.
 */
export async function takePending(db: D1Database, agentId: string, now: number): Promise<CommandRow[]> {
  const taken = await runIoJson<CommandRow[]>(db, 'takePending', agentId, now);
  return [...taken].sort((a, b) => a.created_at - b.created_at || a.id.localeCompare(b.id));
}

/** Records the single result of a command; false when unknown, not this agent's, or already answered. */
export async function saveResult(
  db: D1Database,
  agentId: string,
  id: string,
  r: { ok: boolean; output: string; finished_at: number },
  now: number,
): Promise<'saved' | 'not_found' | 'duplicate'> {
  const changes = await runIo(db, 'saveCommandResult', id, agentId, r.ok ? 1 : 0, r.output, r.finished_at, now);
  if (changes === '1') return 'saved';
  const exists = await runIoJson<unknown>(db, 'commandExists', id, agentId);
  return exists ? 'duplicate' : 'not_found';
}

/** One command of one agent, or null. */
export const agentCommand = (db: D1Database, agentId: string, id: string) => runIoJson<CommandRow | null>(db, 'agentCommand', id, agentId);

/** One command by id (RT status read), or null. */
export const getCommand = (db: D1Database, id: string) => runIoJson<CommandRow | null>(db, 'getCommand', id);

/** Clears the secret of every expired command (a command never delivered keeps none past its life). */
export const clearExpiredSecrets = (db: D1Database, now: number) => runIo(db, 'clearExpiredSecrets', now).then(() => undefined);

export const listCommands = (db: D1Database, agentId: string | undefined) => runIoJson<CommandRow[]>(db, 'listCommands', agentId);
