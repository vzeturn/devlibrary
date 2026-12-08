-- Slug-safe product tenants: a product's external_id (e.g. a checkin slug) may change, the hub
-- tenant id never does. product_aliases maps every external_id a product has used (old and new)
-- to the immutable hub tenant, so an agent enrolled under the old slug keeps its tenant after a
-- rename and codes minted with either slug land on the same tenant.
CREATE TABLE product_aliases (
  product     TEXT NOT NULL,
  external_id TEXT NOT NULL,
  tenant_id   TEXT NOT NULL REFERENCES tenants(id),
  created_at  INTEGER NOT NULL,
  PRIMARY KEY (product, external_id)
);
CREATE INDEX product_aliases_tenant ON product_aliases(tenant_id);

-- The external_id a product code was minted for (null on codes minted before 0015: derived from tenant_id).
ALTER TABLE enroll_codes ADD COLUMN external_id TEXT;
