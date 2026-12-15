/**
 * The previous Windows installer (RT-0164 C8), served at `/install/legacy.ps1`. `/install.ps1`
 * hands off to it when the build it downloaded predates `dl-agent install` / `verify-self`, so
 * machines keep installing until a release with the new verbs ships. It runs on PowerShell 2.0
 * (Windows 7 / Server 2008 R2): no JSON cmdlets, no Get-FileHash, no Invoke-RestMethod.
 * Kept free of backticks and dollar-brace so it can live in a raw template literal; the hub
 * origin replaces `__HUB__`.
 *
 * Steps: admin + TLS 1.2 → OS gate (NT < 10 → windows7 build, x86/x64) → clock check against
 * the hub → Defender exclusion → download + size + SHA-256 → stop and remove older copies
 * (the old exe uninstalls itself, other services are deleted) → SQL login (PROTOCOL.md §9.8:
 * Windows or SQL login, defaulting to what this machine saved, tested on every SMILE database as
 * the service account before anything is saved, and before the code is spent; with nothing saved, the
 * old Check-In agent's connection from `Get-ArrivalLegacySql`) → enroll unless already enrolled (re-run
 * keeps the identity) → optional product setup sub-command (`-Setup`; `arrival-enroll` also gets the SQL
 * login through env) → remove the product's previous agent
 * (`-Replace`) only now, so a failure before this point leaves the old agent running → install
 * the service + watchdog → wait until the agent's heartbeat file shows a hub contact.
 */
import { call } from '../wasm/hubCore';
import { rootCertsBlock } from './rootCerts';

/**
 * The previous installer with this hub's origin as its default hub, `hubs` (HUB_URLS) as the
 * enrolment fallbacks and `arrivalSql` as the `Get-ArrivalLegacySql` body (the same body as
 * `/install.ps1`, so the arrival slice's import reaches both).
 */
export function legacyInstallScript(origin: string, hubs: readonly string[], arrivalSql: string): string {
  return call('script', 'legacy', '__ROOT_CERTS_BLOCK__', rootCertsBlock(), '__ARRIVAL_SQL__', arrivalSql, '__HUBS__', hubs.join(','), '__HUB__', origin);
}
