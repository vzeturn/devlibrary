// Site readiness (PROTOCOL §9.5): a product's requirements checked against an agent's last survey.
import { z } from 'zod';
import { call } from '../wasm/hubCore';
import { unpack } from './gate';

/** Grants the survey reports per database; `sysadmin` and `db_owner` satisfy every one. */
export const grantName = z.enum([
  'sysadmin',
  'db_owner',
  'create_procedure',
  'create_function',
  'create_table',
  'alter_dbo',
  'execute',
  'view_definition',
  'backup_database',
]);

const databaseRequirement = z.object({
  /** Oldest SQL Server major version: 9 = 2005, 10 = 2008 / 2008 R2, 11 = 2012. */
  min_engine_major: z.number().int().min(8).max(40).optional(),
  min_compatibility: z.number().int().min(80).max(200).optional(),
  grants: z.array(grantName).max(20).default([]),
  /** Survey warnings that make the site not ready (`database_read_only`, `express_edition` …). */
  forbid_warnings: z.array(z.string().regex(/^[a-z0-9_]{1,64}$/)).max(20).default([]),
  /** The last schema probe (§9.6) must have found nothing missing. */
  probe_ok: z.boolean().default(false),
});

export const siteRequirement = z.object({
  host: z
    .object({
      /** Oldest Windows NT version, `"6.1"` = Windows 7 / Server 2008 R2. */
      min_nt_version: z.string().regex(/^\d{1,2}\.\d{1,2}$/).optional(),
      /** Allowed OS families (`windows`, `linux`). */
      families: z.array(z.string().regex(/^[a-z]{1,20}$/)).max(5).optional(),
    })
    .default({}),
  /** Declared database name (as in the agent's `sql.json`) → what it needs. */
  databases: z.record(z.string().regex(/^[A-Za-z0-9._-]{1,64}$/), databaseRequirement).default({}),
});
export type SiteRequirement = z.infer<typeof siteRequirement>;

/** A survey older than this no longer proves anything (agents re-send it at least daily). */
export const SURVEY_STALE_SECONDS = 3 * 86400;

export interface SiteReason {
  code: string;
  database?: string;
  detail: string;
}

export interface SiteCheck {
  eligible: boolean;
  reasons: SiteReason[];
}

/** Whether a site meets `req`, from the survey received at `surveyAt` (`null`: none yet). Runs in Rust (RT-3590 slice 7). */
export function checkSite(req: SiteRequirement, survey: unknown, surveyAt: number | null, now: number): SiteCheck {
  const none = survey === null || survey === undefined || surveyAt === null;
  const answer = call('site', JSON.stringify(req), none ? '' : JSON.stringify(survey), none ? '' : surveyAt, now, SURVEY_STALE_SECONDS);
  if (answer === '') throw new Error('hub-core: site check failed');
  const p = unpack(answer);
  const reasons: SiteReason[] = [];
  for (let i = 1; i < p.length; i += 4) {
    const detail = p[i + 3] as string;
    reasons.push(p[i + 1] === '1' ? { code: p[i] as string, database: p[i + 2] as string, detail } : { code: p[i] as string, detail });
  }
  return { eligible: reasons.length === 0, reasons };
}
