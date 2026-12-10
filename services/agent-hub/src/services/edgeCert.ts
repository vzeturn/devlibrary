// RT-2352 S5 (ADR 0015 D3): the on-site PDA Order's name and certificate. The agent reports its LAN
// address and a CSR in the `pda_cert` module metrics; the hub keeps the A record, gets the
// certificate over ACME DNS-01 and pushes it back as a command. The private key never leaves the host.
import type { AgentRow, Env } from '../env';
import { fromBase64, leafCert, toBase64 } from '../domain/der';
import { checkCsr, CsrRefused, EDGE_DOMAIN, type EdgeCsr } from '../domain/edgeCsr';
import type { HeartbeatBody } from '../domain/schemas';
import { uuidv7 } from '../lib/crypto';
import { logError } from '../lib/http';
import { agentCommand, insertCommand } from '../repo/commands';
import { getConfig } from '../repo/configs';
import { getEdgeCert, liveEdgeCerts, nameOwner, saveCert, saveReport, setCommand, setDnsIp, setError, type EdgeCertRow } from '../repo/edgeCerts';
import { acmeIssuer, LETSENCRYPT_STAGING, type AcmeIssuer } from './acme';
import { cloudflareDns, type DnsProvider } from './dnsProvider';

export const PDA_CERT_MODULE = 'pda_cert';
export const PDA_CERT_KIND = 'pda.cert';

const DAY = 86_400;
const RENEW_BEFORE = 30 * DAY;
const ALERT_BEFORE = 21 * DAY;
const RETRY_SECONDS = 3600;
const PUSH_TTL_SECONDS = 3600;
/** Orders per cron run: each one takes about half a minute and Let's Encrypt limits the rate. */
const ISSUES_PER_RUN = 3;

/** Null where the hub has no credential: state is still recorded, with the reason. */
export interface EdgeDeps {
  dns: DnsProvider | null;
  acme: AcmeIssuer | null;
}

export function edgeDepsFromEnv(env: Env): EdgeDeps {
  const dns = env.CF_DNS_TOKEN && env.CF_DNS_ZONE_ID ? cloudflareDns(env.CF_DNS_TOKEN, env.CF_DNS_ZONE_ID) : null;
  if (!dns || !env.ACME_ACCOUNT_KEY) return { dns, acme: null };
  let accountKey: JsonWebKey;
  try {
    accountKey = JSON.parse(env.ACME_ACCOUNT_KEY) as JsonWebKey;
  } catch {
    // The parse error would quote the secret, so only the fact is logged.
    logError('edge_acme_key_invalid', new Error('ACME_ACCOUNT_KEY is not JSON'));
    return { dns, acme: null };
  }
  return { dns, acme: acmeIssuer({ directory: env.ACME_DIRECTORY || LETSENCRYPT_STAGING, accountKey, dns }) };
}

/** RFC 1918 only: the public name must never point anywhere else. */
export function isPrivateIpv4(ip: string): boolean {
  const m = /^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/.exec(ip);
  if (!m) return false;
  const [a, b, c, d] = m.slice(1).map(Number) as [number, number, number, number];
  if ([a, b, c, d].some((x) => x > 255)) return false;
  return a === 10 || (a === 172 && b >= 16 && b <= 31) || (a === 192 && b === 168);
}

/** The name this agent may hold, from the config the hub itself gave it (never from its report). */
async function expectedName(db: D1Database, agentId: string): Promise<string | null> {
  const config = await getConfig(db, agentId);
  if (!config) return null;
  const body = JSON.parse(config.body) as { modules?: { pda_cert?: { site?: unknown } } };
  const site = body.modules?.pda_cert?.site;
  return typeof site === 'string' && /^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$/.test(site) ? `${site}.${EDGE_DOMAIN}` : null;
}

const message = (err: unknown) => (err instanceof Error ? err.message : String(err));

/** A failure sets `next_attempt_at`, which holds heartbeats back; the cron pass retries regardless. */
async function pointName(db: D1Database, row: EdgeCertRow, dns: DnsProvider | null, now: number): Promise<void> {
  if (row.dns_ip === row.lan_ip) return;
  if (!dns) {
    if (row.last_error !== 'dns_not_configured') await setError(db, row.agent_id, 'dns_not_configured', row.next_attempt_at);
    return;
  }
  try {
    await dns.upsertA(row.name, row.lan_ip);
    await setDnsIp(db, row.agent_id, row.lan_ip);
  } catch (err) {
    // A wait already running is not extended, or frequent cron passes would put the ACME order off for ever.
    const retryAt = row.next_attempt_at > now ? row.next_attempt_at : now + RETRY_SECONDS;
    logError('edge_dns_failed', err, { agent_id: row.agent_id, name: row.name });
    await setError(db, row.agent_id, `dns: ${message(err)}`, retryAt);
  }
}

/** Queues the certificate when the host does not hold it: at most one push per certificate and hour. */
async function push(db: D1Database, row: EdgeCertRow, now: number): Promise<void> {
  if (!row.cert_pem || row.cert_spki !== row.spki || row.agent_not_after === row.not_after) return;
  if (row.command_id) {
    const last = await agentCommand(db, row.agent_id, row.command_id);
    if (last && last.expires_at > now) return;
  }
  const id = uuidv7(now * 1000);
  await insertCommand(db, {
    id,
    agent_id: row.agent_id,
    kind: PDA_CERT_KIND,
    module: PDA_CERT_MODULE,
    args: JSON.stringify({ name: row.name, chain_pem: row.cert_pem }),
    created_at: now,
    expires_at: now + PUSH_TTL_SECONDS,
  });
  await setCommand(db, row.agent_id, id);
}

/** Records what a heartbeat reports, keeps the A record current and queues a certificate the host lacks. */
export async function observeEdge(env: Env, agent: AgentRow, hb: HeartbeatBody, now: number, deps: EdgeDeps = edgeDepsFromEnv(env)): Promise<void> {
  const metrics = hb.modules.find((m) => m.name === PDA_CERT_MODULE)?.metrics;
  const { edge_name: edgeName, lan_ip: ip, csr, cert_not_after: held } = metrics ?? {};
  if (typeof ip !== 'string' || typeof csr !== 'string') return;
  const refuse = (reason: string) => logError('edge_report_refused', new Error(reason), { agent_id: agent.id });
  const name = await expectedName(env.DB, agent.id);
  if (!name) return refuse('no pda_cert site in the config of this agent');
  if (edgeName !== name) return refuse(`agent reports another name than ${name}`);
  if (!isPrivateIpv4(ip)) return refuse('lan_ip is not an RFC 1918 address');
  let request: EdgeCsr;
  try {
    request = await checkCsr(csr, name);
  } catch (err) {
    if (err instanceof CsrRefused) return refuse(`csr: ${err.message}`);
    throw err;
  }
  const owner = await nameOwner(env.DB, name);
  if (owner && owner !== agent.id) return refuse(`${name} belongs to another agent`);
  await saveReport(env.DB, {
    agent_id: agent.id,
    name,
    lan_ip: ip,
    csr: toBase64(request.der),
    spki: request.spki,
    agent_not_after: typeof held === 'number' && Number.isInteger(held) ? held : null,
    updated_at: now,
  });
  const row = await getEdgeCert(env.DB, agent.id);
  if (!row) throw new Error('edge_certs row missing after save');
  if (row.next_attempt_at <= now) await pointName(env.DB, row, deps.dns, now);
  await push(env.DB, row, now);
}

const due = (row: EdgeCertRow, now: number) => !row.cert_pem || row.cert_spki !== row.spki || (row.not_after ?? 0) - now < RENEW_BEFORE;

/** The cron pass: retries failed A records, then issues or renews. The next heartbeat pushes the result. */
export async function reconcileEdgeCerts(env: Env, now: number, deps: EdgeDeps = edgeDepsFromEnv(env)): Promise<void> {
  let orders = 0;
  for (const row of await liveEdgeCerts(env.DB)) {
    if (row.cert_pem && (row.not_after ?? 0) - now < ALERT_BEFORE) {
      logError('edge_cert_expiring', new Error(row.last_error ?? 'not renewed'), { agent_id: row.agent_id, name: row.name, not_after: row.not_after });
    }
    await pointName(env.DB, row, deps.dns, now);
    if (!due(row, now) || row.next_attempt_at > now || orders >= ISSUES_PER_RUN) continue;
    if (!deps.acme) {
      logError('edge_acme_not_configured', new Error('certificate due'), { agent_id: row.agent_id, name: row.name });
      await setError(env.DB, row.agent_id, 'acme_not_configured', now + RETRY_SECONDS);
      continue;
    }
    orders++;
    try {
      const chain = await deps.acme.issue(row.name, fromBase64(row.csr));
      const leaf = leafCert(chain);
      if (leaf.spki !== row.spki) throw new Error('issued certificate is for another key');
      await saveCert(env.DB, row.agent_id, chain, leaf.spki, leaf.notAfter);
    } catch (err) {
      logError('edge_issue_failed', err, { agent_id: row.agent_id, name: row.name });
      await setError(env.DB, row.agent_id, `acme: ${message(err)}`, now + RETRY_SECONDS);
    }
  }
}
