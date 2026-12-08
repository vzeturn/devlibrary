/** The immutable hub tenant behind a product's external_id after a rename (migration 0015). */
export async function findAliasTenant(db: D1Database, product: string, externalId: string): Promise<string | null> {
  const row = await db
    .prepare('SELECT tenant_id FROM product_aliases WHERE product = ?1 AND external_id = ?2')
    .bind(product, externalId)
    .first<{ tenant_id: string }>();
  return row?.tenant_id ?? null;
}

export interface RenameWrite {
  product: string;
  from: string;
  to: string;
  tenantId: string;
  now: number;
}

/**
 * Records both external_ids as aliases of the tenant, moves the product links and the unused codes
 * of the tenant to the new external_id, all in one batch. Returns how many links moved.
 */
export async function writeRename(db: D1Database, w: RenameWrite): Promise<number> {
  const alias = (externalId: string) =>
    db
      .prepare(
        `INSERT INTO product_aliases (product, external_id, tenant_id, created_at) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (product, external_id) DO UPDATE SET tenant_id = excluded.tenant_id`,
      )
      .bind(w.product, externalId, w.tenantId, w.now);
  const results = await db.batch([
    alias(w.from),
    alias(w.to),
    db
      .prepare(
        `UPDATE product_links SET external_id = ?3 WHERE product = ?1 AND external_id = ?2
           AND NOT EXISTS (SELECT 1 FROM product_links WHERE product = ?1 AND external_id = ?3)`,
      )
      .bind(w.product, w.from, w.to),
    db.prepare('DELETE FROM product_links WHERE product = ?1 AND external_id = ?2').bind(w.product, w.from),
    db
      .prepare('UPDATE enroll_codes SET external_id = ?3 WHERE minted_by = ?1 AND tenant_id = ?2 AND used_at IS NULL AND revoked_at IS NULL')
      .bind(w.product, w.tenantId, w.to),
  ]);
  return results[2]?.meta.changes ?? 0;
}
