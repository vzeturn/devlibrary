import { runIoJson } from '../wasm/hubCore';

/** Which agent serves a product's tenant (migration 0008, RT-0298). */
export interface ProductLinkRow {
  product: string;
  external_id: string;
  tenant_id: string;
  agent_id: string;
  site_id: string | null;
  created_at: number;
}

export interface ProductLinkFilter {
  tenantId?: string | undefined;
  agentId?: string | undefined;
}

// The SQL lives in crates/dl-hub-core/src/host_io/product_links.rs (RT-3590 slice 17).
export const listProductLinks = (db: D1Database, f: ProductLinkFilter = {}) => runIoJson<ProductLinkRow[]>(db, 'listProductLinks', f.tenantId, f.agentId);
