import { Hono } from 'hono';
import { nowSeconds, type AppEnv } from '../env';
import { decideBench } from '../wasm/productsRoute';
import { fetchBenchScript } from '../services/bench';

/** Public: the token in the path is the capability. One answer for every miss, so nothing leaks about which. */
export const benchRoutes = new Hono<AppEnv>();

benchRoutes.get('/:token', async (c) => {
  const script = await fetchBenchScript(c.env, c.req.param('token'), new URL(c.req.url).origin, nowSeconds());
  const r = decideBench(script !== null);
  return c.body(script ?? r.body ?? '', r.status, r.headers);
});
