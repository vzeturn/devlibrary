import { Hono } from 'hono';
import { z } from 'zod';
import { nowSeconds, type AppEnv, type Channel } from '../env';
import { installScript, legacyScript } from '../install/script';
import { uninstallScript } from '../install/uninstallScript';
import { hubUrls } from '../domain/hubUrls';
import { HttpError, validate } from '../lib/http';
import { decide, type Answer } from '../wasm/installRoute';
import { download, installInfo, releaseManifest } from '../services/install';

/** Public: a machine being installed has no identity yet. Nothing here is cached (a stale copy broke PDAOrder installs): the op sets Cache-Control. */
const name = z.string().regex(/^[A-Za-z0-9._-]{1,64}$/);
const params = z.object({
  product: name,
  channel: z.enum(['canary', 'stable']),
  target: z.string().regex(/^[a-z0-9]+-[a-z0-9_]+$/),
});

export const installRoutes = new Hono<AppEnv>();

const version = z.string().regex(/^\d+\.\d+\.\d+([-+][0-9A-Za-z.-]+)?$/);

installRoutes.get('/info/:product/:channel/:target', async (c) => {
  const p = validate(params, c.req.param());
  const pinned = c.req.query('version');
  const v = pinned === undefined ? undefined : validate(version, pinned);
  return send(await installInfo(c.env, p.product, p.channel as Channel, p.target, nowSeconds(), v));
});

installRoutes.get('/download/:product/:channel/:version/:target', async (c) => {
  const p = validate(params, c.req.param());
  const version = validate(name, c.req.param('version'));
  const d = await download(c.env, new URL(c.req.url).origin, p.product, p.channel as Channel, version, p.target);
  if (d.tag === 'R') return c.redirect(d.f[0] ?? '', 302);
  const [key = '', file = '', type = '', cache = ''] = d.f;
  const object = await c.env.ARTIFACTS.get(key);
  if (!object) throw new HttpError(404, 'artifact_not_found');
  return new Response(object.body, {
    status: 200,
    headers: { 'Content-Type': type, 'Content-Length': String(object.size), 'Content-Disposition': `attachment; filename="${file}"`, 'Cache-Control': cache },
  });
});

/** The signed manifest of one release, for the installer's `verify-self` check. */
installRoutes.get('/manifest/:product/:channel/:version', async (c) => {
  const p = validate(params.omit({ target: true }), c.req.param());
  const v = validate(version, c.req.param('version'));
  const m = await releaseManifest(c.env, p.product, p.channel as Channel, v);
  return send(m.answer, m.text);
});

/**
 * Microsoft's .NET 4.8 offline installer, streamed for Windows 7 (RT-2454): a box with .NET 3.5 cannot speak TLS 1.2 to
 * Microsoft but reaches this hub. The installer checks size and SHA-256. The op names the file; this fetches it.
 */
installRoutes.get('/prereq/dotnet48.exe', (c) => prereq('dotnet48'));

/** Service Pack 1 (x64) for Windows 7 / Server 2008 R2 (RT-2454): streamed for a box whose own route to Microsoft fails. */
installRoutes.get('/prereq/sp1-x64.exe', (c) => prereq('sp1-x64'));

async function prereq(which: string): Promise<Response> {
  const d = decide(['prereq', which]);
  const [url = '', size = '', file = '', type = '', cache = ''] = d.f;
  const up = await fetch(url);
  if (!up.ok || !up.body) throw new HttpError(502, 'prereq_unavailable');
  return new Response(up.body, {
    status: 200,
    headers: { 'Content-Type': type, 'Content-Length': up.headers.get('Content-Length') ?? size, 'Content-Disposition': `attachment; filename="${file}"`, 'Cache-Control': cache },
  });
}

/** Builds the Response of a `B` (body in the answer) or `H` (body given) answer. */
function send(d: Answer, body?: string): Response {
  const [status = '200', type = '', cache = ''] = d.f;
  return new Response(body ?? d.body, { status: Number(status), headers: { 'Content-Type': type, 'Cache-Control': cache } });
}

/** The previous installer: `/install.ps1` runs it for a build without `dl-agent install`. */
installRoutes.get('/legacy.ps1', (c) => scriptResponse(c.req.url, (origin) => legacyScript(origin, hubUrls(c.env.HUB_URLS))));

function scriptResponse(url: string, render: (origin: string) => string): Response {
  const origin = new URL(url).origin;
  return send(decide(['origin', origin]), render(origin));
}

/** Served at the root as `/uninstall.ps1`. */
export function uninstallScriptResponse(url: string): Response {
  return scriptResponse(url, uninstallScript);
}

/** Served at the root as `/install.ps1`. */
export function installScriptResponse(url: string, hubs: readonly string[] = []): Response {
  return scriptResponse(url, (origin) => installScript(origin, hubs));
}
