import { Hono } from 'hono';
import { nowSeconds, type AppEnv } from '../env';
import { decideStatus } from '../wasm/productsRoute';
import { deployReply } from '../install/deployPage';
import { deployStatus } from '../services/deployStatus';

/**
 * Public guided install (RT-0292): `GET /deploy#code=…` is one page with three steps and a live
 * status; `POST /deploy/status {code}` answers that code's progress. The code is the capability:
 * it never sits in a URL the hub sees (fragment, then a POST body), and the status only describes
 * the machine that used it.
 */
export const deployRoutes = new Hono<AppEnv>();

deployRoutes.get('/', (c) => {
  const nonce = crypto.randomUUID().replace(/-/g, '');
  const r = deployReply(new URL(c.req.url).origin, nonce);
  return c.html(r.body ?? '', r.status, r.headers);
});

deployRoutes.post('/status', async (c) => {
  const code = decideStatus(await c.req.text());
  return c.json(await deployStatus(c.env, code, nowSeconds()), 200, { 'Cache-Control': 'no-store' });
});
