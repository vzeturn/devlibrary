/**
 * The Windows installer served at `/install.ps1` (RT-0164): a thin bootstrap modelled on Claude
 * Code's install.ps1. It downloads the build, checks its size and SHA-256 against the hub, has
 * the release signature checked (`verify-self`), then hands off to the signed binary
 * (`dl-agent install`), which does the machine setup: old copies, service + watchdog, SQL login
 * (hidden password prompt), enrolment, `-Setup`, `-Replace`, link wait. The script itself checks
 * the antivirus (RT-0361): with a third-party one Defender is left alone and the operator is told
 * what to trust; with Defender in charge the exclusion is added here, never by a hidden child
 * PowerShell of the binary. The build is downloaded into the install folder, not %TEMP%.
 *
 * One script for every Windows: it parses and runs on PowerShell 2.0 (Windows 7 / Server 2008
 * R2: WebClient, no JSON cmdlets, no Get-FileHash, no Invoke-RestMethod) and is short enough for
 * `irm <hub>/install.ps1 | iex` on 5.1. A build that predates `dl-agent install` is installed by
 * the previous script (`/install/legacy.ps1`, `./legacyScript.ts`) with the same options.
 * The template lives in Rust (`crates/dl-hub-core/src/scripts`, RT-3590); the hub
 * origin replaces `__HUB__`, the hub list `__HUBS__`. The hand-off itself (`./service`, RT-3073)
 * recreates a service key Windows lost, fixes known failures and retries once, and runs detached
 * as a one-shot SYSTEM task so a closed window or a dropped session does not stop it.
 */
import { demoModulesPs } from '../domain/demo';
import { call } from '../wasm/hubCore';
import { ARRIVAL_LEGACY_SQL_BODY } from './arrival';
import { DEMO_BLOCK } from './demo';
import { legacyInstallScript } from './legacyScript';
import { prereqBlock } from './prereq';
import { rootCertsBlock } from './rootCerts';
import { SERVICE_BLOCK } from './service';

const ARRIVAL_START = '#<arrival-sql>\n';
const ARRIVAL_END = '#</arrival-sql>\n';

/**
 * The installer with this hub's origin as its default hub, `hubs` (HUB_URLS) as the enrolment
 * fallbacks and `arrivalSql` as the `Get-ArrivalLegacySql` body (by default the old Check-In
 * agent's connection reader from `./arrival`).
 */
export function installScript(origin: string, hubs: readonly string[] = [], arrivalSql: string = ARRIVAL_LEGACY_SQL_BODY): string {
  return call(
    'script', 'install',
    '__PREREQ_BLOCK__', prereqBlock(),
    '__ROOT_CERTS_BLOCK__', rootCertsBlock(),
    '__SERVICE_BLOCK__', SERVICE_BLOCK,
    '__DEMO_BLOCK__', DEMO_BLOCK.split('__DEMO_MODULES__').join(demoModulesPs()),
    '__ARRIVAL_SQL__', arrivalSql,
    '__HUBS__', hubs.join(','),
    '__HUB__', origin,
  );
}

/** The `Get-ArrivalLegacySql` body `installScript` splices in (whatever its default is). */
export function arrivalSqlOf(script: string): string {
  const start = script.indexOf(ARRIVAL_START);
  const end = script.indexOf(ARRIVAL_END, start);
  if (start < 0 || end < 0) throw new Error('install script without the arrival block');
  const block = script.slice(start + ARRIVAL_START.length, end).split('\n');
  // The block is $St, Add-Secret, then the body.
  return block.slice(2).join('\n').replace(/\n$/, '');
}

/** The previous installer (`/install/legacy.ps1`) with the same arrival body as `/install.ps1`. */
export function legacyScript(origin: string, hubs: readonly string[] = []): string {
  return legacyInstallScript(origin, hubs, arrivalSqlOf(installScript(origin, hubs)));
}

/** The one-liner an admin pastes (PowerShell 2.0 safe, also on .NET 3.5 where 3072 is refused; the code stays out of the URL). */
export function installCommand(origin: string, code: string): string {
  return (
    'try { [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor 3072 } catch { }; ' +
    `& ([scriptblock]::Create((New-Object Net.WebClient).DownloadString('${origin}/install.ps1'))) -Code '${code}'`
  );
}

/** The demo bench one-liner (`POST /admin/demo-bench`): canary, `-Demo`, the one-time code; module codes stay in env. */
export function demoCommand(origin: string, code: string, modules?: readonly string[]): string {
  const pick = modules && modules.length > 0 ? ` -DemoModules ${modules.map((m) => `'${m}'`).join(',')}` : '';
  return `${installCommand(origin, code)} -Demo${pick}`;
}
