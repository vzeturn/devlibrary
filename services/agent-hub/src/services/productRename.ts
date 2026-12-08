import type { Env } from '../env';
import { HttpError } from '../lib/http';
import { getTenant } from '../repo/tenants';
import { findAliasTenant, writeRename } from '../repo/productAliases';
import { productTenantId, resolveProductTenant } from './productKeys';

export interface RenameResult {
  product: string;
  from: string;
  to: string;
  tenant_id: string;
  links_moved: number;
}

/**
 * Renames a product tenant's external_id (a checkin slug change, say demo-x-1a2b -> x). The hub
 * tenant id stays as it is, so enrolled agents, their signatures, config and commands are
 * untouched; the old external_id keeps resolving to the same tenant. Re-running is a no-op.
 */
export async function renameProductTenant(env: Env, product: string, from: string, to: string, now: number): Promise<RenameResult> {
  if (from === to) throw new HttpError(400, 'same_external_id');
  const tenantId = await resolveProductTenant(env.DB, product, from);
  if (!(await getTenant(env.DB, tenantId))) throw new HttpError(404, 'tenant_not_found');
  const toAlias = await findAliasTenant(env.DB, product, to);
  const toTenant = toAlias ?? productTenantId(product, to);
  if (toTenant !== tenantId && (toAlias !== null || (await getTenant(env.DB, toTenant)) !== null)) {
    throw new HttpError(409, 'external_id_taken');
  }
  const linksMoved = await writeRename(env.DB, { product, from, to, tenantId, now });
  return { product, from, to, tenant_id: tenantId, links_moved: linksMoved };
}
