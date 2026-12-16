import { Hono } from 'hono';
import { nowSeconds, type AppEnv } from '../env';
import { decideEnroll } from '../wasm/productsRoute';
import { installCommand } from '../install/script';
import { deployUrl } from '../install/deployPage';
import { requireProductKey } from '../middleware/productAuth';
import { mintProductCode } from '../services/productKeys';

/** What a product platform (holding a product key) may do on the hub: mint codes for its tenants. */
export const productRoutes = new Hono<AppEnv>();

productRoutes.use('/:product/*', requireProductKey);

productRoutes.post('/:product/enroll-codes', async (c) => {
  const product = c.req.param('product');
  const body = decideEnroll(product, await c.req.text());
  const created = await mintProductCode(c.env, product, body, nowSeconds());
  const origin = new URL(c.req.url).origin;
  return c.json({ ...created, install_command: installCommand(origin, created.code), deploy_url: deployUrl(origin, created.code) }, 201);
});
