import { runIo, runIoJson } from '../wasm/hubCore';

export interface SelftestRow {
  id: string;
  agent_id: string;
  run_id: string;
  trigger: string;
  started_at: number;
  finished_at: number;
  agent_version: string;
  summary_json: string;
  checks_json: string;
  received_at: number;
}

export type SelftestSummaryRow = Omit<SelftestRow, 'checks_json'>;

/** The latest run of every agent, with where the agent sits (status page). */
export interface LatestSelftestRow extends SelftestRow {
  tenant_id: string;
  site_id: string;
  hostname: string;
}

/** Runs kept per agent. */
export const KEEP_RUNS = 20;

// The SQL lives in crates/dl-hub-core/src/host_io/repo17.rs (RT-3590 slice 17).

/**
 * Stores a run (a retried upload with the same run_id replaces it) and drops the agent's runs
 * beyond the newest {@link KEEP_RUNS}, in one transaction.
 */
export const saveSelftest = (db: D1Database, row: SelftestRow) =>
  runIo(db, 'saveSelftest', row.id, row.agent_id, row.run_id, row.trigger, row.started_at, row.finished_at, row.agent_version, row.summary_json, row.checks_json, row.received_at).then(() => undefined);

export const latestSelftest = (db: D1Database, agentId: string) => runIoJson<SelftestRow | null>(db, 'latestSelftest', agentId);

export const selftestHistory = (db: D1Database, agentId: string) => runIoJson<SelftestSummaryRow[]>(db, 'selftestHistory', agentId);

export const latestSelftestPerAgent = (db: D1Database) => runIoJson<LatestSelftestRow[]>(db, 'latestSelftestPerAgent');
