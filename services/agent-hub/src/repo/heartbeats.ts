import type { Channel } from '../env';
import type { HeartbeatBody } from '../domain/schemas';
import { MAX_SURVEY_BYTES } from '../domain/schemas';
import { runIo } from '../wasm/hubCore';

type SurveyText = { ok: true; text: string } | { ok: false; reason: string | null };

/** The survey to store: an object with `host` and `databases` objects, at most MAX_SURVEY_BYTES. */
export function surveyText(survey: unknown): SurveyText {
  if (survey === undefined) return { ok: false, reason: null };
  const isObj = (v: unknown): boolean => v !== null && typeof v === 'object' && !Array.isArray(v);
  if (!isObj(survey)) return { ok: false, reason: 'not an object' };
  const s = survey as Record<string, unknown>;
  if (!isObj(s.host) || !isObj(s.databases)) return { ok: false, reason: 'host and databases must be objects' };
  const text = JSON.stringify(survey);
  if (text.length > MAX_SURVEY_BYTES) return { ok: false, reason: `too large (${text.length} bytes)` };
  return { ok: true, text };
}

// The SQL lives in crates/dl-hub-core/src/host_io/sites.rs (RT-3590 slice 17).
/** Stores the latest heartbeat, module states and version history in one transaction. */
export async function saveHeartbeat(
  db: D1Database,
  agentId: string,
  hb: HeartbeatBody,
  channel: Channel,
  rawBody: string,
  now: number,
): Promise<void> {
  const survey = surveyText(hb.survey);
  if (!survey.ok && survey.reason) console.warn(JSON.stringify({ event: 'survey_dropped', agent_id: agentId, reason: survey.reason }));
  const rolledBack = hb.update?.state === 'rolled_back' && hb.update.version && hb.update.version !== hb.version ? hb.update.version : null;
  await runIo(
    db,
    'saveHeartbeat',
    agentId,
    hb.product,
    hb.version,
    channel,
    rawBody,
    now,
    hb.hostname ?? null,
    survey.ok ? survey.text : null,
    rolledBack,
    hb.launcher_version || null,
    ...hb.modules.flatMap((m) => [m.name, m.state, m.detail ?? null, m.restarts, m.last_error ?? null]),
  );
}
