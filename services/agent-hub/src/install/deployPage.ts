import { installCommand } from './script';
import { decideDeploy, type Reply } from '../wasm/productsRoute';

/** Placeholder the page swaps for the code it reads from the link's fragment. */
export const CODE_SLOT = '__CODE__';
/** Placeholder for a product's install script URL in the page's boot line. */
const BOOT_SLOT = '__BOOT__';

/** Display names of the products that mint codes (the module name is the product key). */
export const PRODUCT_LABELS: Record<string, string> = {
  einvoice: 'Azolo E-Invoice',
  arrival: 'Azolo Check-In',
  membership: 'Azolo Membership',
  'pms-site': 'SMILE PMS',
  'pms-device': 'SMILE PMS (thiết bị)',
  'pda-sync': 'PDAOrder',
  hotellink: 'Hotel Link',
  backup: 'SRBackup',
};

/**
 * Host suffixes a product console's own install script may come from (`#boot=` / `#alt=`): the Azolo
 * product domains. Anything else is refused so a crafted link cannot show a foreign script on the hub.
 */
export const BOOT_HOST_SUFFIXES = ['pms.id.vn', 'mmsolutions.vn'] as const;

/**
 * The product's own install script URL when it is safe to quote into PowerShell, else ''. A plain
 * query (letters, digits, `=&._-`, e.g. `?channel=canary`) is allowed; quotes, `%`, `$` and ports are not. Kept free
 * of closures and TypeScript-only syntax at runtime: the page embeds it verbatim (`toString`).
 */
export function safeBootUrl(raw: unknown, suffixes: readonly string[]): string {
  if (typeof raw !== 'string' || raw.length > 300) return '';
  var m = /^https:\/\/([a-z0-9.-]+)(\/[A-Za-z0-9._~\/-]*)(\?[A-Za-z0-9._=&-]*)?$/.exec(raw);
  var host = m ? m[1] || '' : '';
  if (!host || host.indexOf('..') >= 0) return '';
  for (var i = 0; i < suffixes.length; i++) {
    var s = suffixes[i] || '';
    if (!s) continue;
    if (host === s || host.slice(-(s.length + 1)) === '.' + s) return raw;
  }
  return '';
}

/** The line that runs a product's own install script (PowerShell 2.0 safe, TLS 1.2 on). */
export function bootCommand(url: string): string {
  return (
    'try { [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor 3072 } catch { }; ' +
    "& ([scriptblock]::Create((New-Object Net.WebClient).DownloadString('" + url + "')))"
  );
}

/**
 * The short line for a product that vouches its script runs under `iex` (`#irm=1`: it turns TLS 1.2 on
 * itself and has no `param()` block). Needs PowerShell 3.0+ with TLS 1.2 available; older machines use
 * {@link bootCommand}.
 */
export function irmCommand(url: string): string {
  return 'irm ' + url + ' | iex';
}

/**
 * The commands the page shows for a product script: the main line, and for `irm=1` the
 * {@link bootCommand} fallback for old machines (Windows Server 2012 R2/2016 without TLS 1.2, PowerShell 2.0).
 * The page's inline `commands()` mirrors it (tested on the rendered page).
 */
export function productCommands(url: string, irm: boolean): { main: string; legacy: string } {
  const legacy = bootCommand(url);
  return irm ? { main: irmCommand(url), legacy } : { main: legacy, legacy: '' };
}

/**
 * The page for a product whose console has its own install script (it carries that product's
 * one-time token and setup): `code` is the dl-agent code the script enrols with (for the live
 * status), `boot` the script, `alt` an optional variant for SQL Server on another machine.
 */
export function productDeployUrl(
  origin: string,
  p: { code?: string; boot: string; alt?: string; product?: string; irm?: boolean },
): string {
  const q = new URLSearchParams();
  if (p.code) q.set('code', p.code);
  q.set('boot', p.boot);
  if (p.alt) q.set('alt', p.alt);
  if (p.product) q.set('p', p.product);
  if (p.irm) q.set('irm', '1');
  return `${origin}/deploy#${q.toString()}`;
}

/** The guided page: the code travels in the URL fragment (`#code=…`), never in a request line or a log. */
export function deployUrl(origin: string, code: string): string {
  return `${origin}/deploy#code=${encodeURIComponent(code)}`;
}

/** The deploy page's reply (RT-3590 slice 10): Rust holds the markup and builds it; the host passes what only it owns. */
export function deployReply(origin: string, nonce: string): Reply {
  const boot = JSON.stringify(bootCommand(BOOT_SLOT));
  return decideDeploy(nonce, [JSON.stringify(installCommand(origin, CODE_SLOT)), JSON.stringify(PRODUCT_LABELS), JSON.stringify(BOOT_HOST_SUFFIXES), safeBootUrl.toString(), boot, JSON.stringify(irmCommand(BOOT_SLOT))]);
}

/** The whole page; `nonce` authorises its one inline script under the response's CSP. */
export const renderDeployPage = (origin: string, nonce: string): string => deployReply(origin, nonce).body ?? '';
