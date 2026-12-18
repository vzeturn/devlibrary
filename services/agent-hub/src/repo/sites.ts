import { runIo, runIoJson } from '../wasm/hubCore';

// The SQL lives in crates/dl-hub-core/src/host_io/sites.rs (RT-3590 slice 17).
export interface SurveyRow {
  agent_id: string;
  received_at: number;
  body: string;
}

export const getSurvey = (db: D1Database, agentId: string) => runIoJson<SurveyRow | null>(db, 'getSurvey', agentId);

export interface SiteAgentRow {
  agent_id: string;
  tenant_id: string;
  site_id: string;
  hostname: string;
  survey_at: number | null;
  survey: string | null;
}

/** Live agents with their last survey, optionally of one tenant or a set of agents. */
export async function siteAgents(db: D1Database, filter: { tenantId?: string; agentIds?: readonly string[] }): Promise<SiteAgentRow[]> {
  return runIoJson<SiteAgentRow[]>(db, 'siteAgents', filter.tenantId, filter.agentIds ? '1' : '0', ...(filter.agentIds ?? []));
}

export interface RequirementRow {
  product: string;
  body: string;
  updated_at: number;
}

export const getRequirement = (db: D1Database, product: string) => runIoJson<RequirementRow | null>(db, 'getRequirement', product);

export const listRequirements = (db: D1Database) => runIoJson<RequirementRow[]>(db, 'listRequirements');

export const putRequirement = (db: D1Database, product: string, body: string, now: number) => runIo(db, 'putRequirement', product, body, now).then(() => undefined);

export const deleteRequirement = async (db: D1Database, product: string) => (await runIo(db, 'deleteRequirement', product)) === '1';
