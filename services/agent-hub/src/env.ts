export interface Env {
  DB: D1Database;
  ARTIFACTS: R2Bucket;
  /** Bearer token for /admin (secret). */
  ADMIN_TOKEN: string;
  /** Base64 AES-256 key (32 bytes, secret) sealing bench bundles at rest; bench is off without it. */
  BENCH_KEY?: string;
  HEARTBEAT_SECONDS?: string;
  /** Heartbeat cadence cap for canary agents, the fast lane (default 15). */
  CANARY_HEARTBEAT_SECONDS?: string;
  GATE_MIN_AGENTS?: string;
  /** Fallback for GATE_SOAK_HOURS_PATCH (deployments from before the update lanes). */
  GATE_SOAK_HOURS?: string;
  /** Canary soak before a patch / minor / major may be promoted (defaults 2 / 24 / 72). */
  GATE_SOAK_HOURS_PATCH?: string;
  GATE_SOAK_HOURS_MINOR?: string;
  GATE_SOAK_HOURS_MAJOR?: string;
  /** Minor rollout ramp after promotion, "hours:percent,…" (default "0:10,24:50,48:100"). */
  MINOR_RAMP?: string;
  /** Hours the site canary list is watched before a stable release opens (default 4). */
  SITE_CANARY_HOURS?: string;
  /** Seconds of silence from a site canary that taking the release counts as a fault (default 900). */
  SITE_CANARY_SILENT_SECONDS?: string;
  /** Hub base URLs handed to agents, primary first ("https://a,https://b"); also limits the fallback host to agent paths. */
  HUB_URLS?: string;
  /** Cloudflare Access team domain (`<team>.cloudflareaccess.com`); with ACCESS_AUD, names admins in the audit trail. */
  ACCESS_TEAM_DOMAIN?: string;
  /** Audience tag of the Access application in front of /admin. */
  ACCESS_AUD?: string;
  /** Bearer token of the read-only ops MCP console at /mcp (secret, RT-0300); /mcp is locked without it. */
  MCP_TOKEN?: string;
  /** Audience tag of the Access application in front of /mcp (its own app, service-token policy; RT-0781). */
  MCP_ACCESS_AUD?: string;
  /** "true" makes /mcp refuse any call without a valid Access token for MCP_ACCESS_AUD (fails closed when the config is missing). */
  MCP_ACCESS_REQUIRED?: string;
  /** Bearer token of the RT hub deploy API at /rt/v1 (secret, RT-1931); /rt/v1 is locked without it. */
  RT_API_TOKEN?: string;
  /** Bearer token of RT's POST /api/ingest/install-failure (secret, RT-3072); unset means install failures are not filed in RT. */
  RT_INGEST_TOKEN?: string;
  /** Base URL of request-tracking for that call; default https://rt.hubvn.dev. */
  RT_INGEST_URL?: string;
  /** RT project that receives install-failure requests; default dev-library. */
  RT_INSTALL_PROJECT?: string;
  /** Audience tag of the Access application in front of /rt/v1; /rt/v1 refuses every call (403) without it. */
  RT_ACCESS_AUD?: string;
  /** Cloudflare API token with Zone > DNS > Edit on azolo.vn only (secret, RT-2352 S5). */
  CF_DNS_TOKEN?: string;
  /** Zone id of azolo.vn. Without it and the token the on-site names are not published. */
  CF_DNS_ZONE_ID?: string;
  /** ACME account key, an ECDSA P-256 private JWK as JSON (secret). Without it no certificate is ordered. */
  ACME_ACCOUNT_KEY?: string;
  /** ACME directory URL; Let's Encrypt staging when unset. */
  ACME_DIRECTORY?: string;
}

export interface AgentRow {
  id: string;
  tenant_id: string;
  site_id: string;
  public_key: string;
  hostname: string;
  os: string;
  arch: string;
  version: string;
  channel_override: Channel | null;
  heartbeat_seconds: number;
  enrolled_at: number;
  revoked_at: number | null;
  last_seen_at: number | null;
}

export type Channel = 'canary' | 'stable';

export interface AppVars {
  agent: AgentRow;
  rawBody: string;
  /** The signed body as sent (binary uploads such as diagnostics bundles). */
  rawBytes: Uint8Array;
  /** `/rt/v1`: who the verified Access token names (`service-token:<client id>` or an e-mail). */
  rtAccess: string;
}

export type AppEnv = { Bindings: Env; Variables: AppVars };

export function intVar(value: string | undefined, fallback: number): number {
  const n = Number(value);
  return Number.isFinite(n) && n > 0 ? Math.floor(n) : fallback;
}

export function nowSeconds(): number {
  return Math.floor(Date.now() / 1000);
}
