export interface EdgeCertRow {
  agent_id: string;
  name: string;
  lan_ip: string;
  csr: string;
  spki: string;
  dns_ip: string | null;
  cert_pem: string | null;
  cert_spki: string | null;
  not_after: number | null;
  agent_not_after: number | null;
  command_id: string | null;
  last_error: string | null;
  next_attempt_at: number;
  updated_at: number;
}

export async function getEdgeCert(db: D1Database, agentId: string): Promise<EdgeCertRow | null> {
  return db.prepare('SELECT * FROM edge_certs WHERE agent_id = ?1').bind(agentId).first<EdgeCertRow>();
}

/** The agent holding `name`, ignoring revoked agents (their rows are dropped: a replaced host takes the name over). */
export async function nameOwner(db: D1Database, name: string): Promise<string | null> {
  await db
    .prepare('DELETE FROM edge_certs WHERE name = ?1 AND agent_id IN (SELECT id FROM agents WHERE revoked_at IS NOT NULL)')
    .bind(name)
    .run();
  const row = await db.prepare('SELECT agent_id FROM edge_certs WHERE name = ?1').bind(name).first<{ agent_id: string }>();
  return row?.agent_id ?? null;
}

/** Stores what the agent reported; a changed key clears the retry delay. */
export async function saveReport(
  db: D1Database,
  r: Pick<EdgeCertRow, 'agent_id' | 'name' | 'lan_ip' | 'csr' | 'spki' | 'agent_not_after' | 'updated_at'>,
): Promise<void> {
  await db
    .prepare(
      `INSERT INTO edge_certs (agent_id, name, lan_ip, csr, spki, agent_not_after, updated_at)
       VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
       ON CONFLICT(agent_id) DO UPDATE SET
         next_attempt_at = CASE WHEN edge_certs.spki <> excluded.spki OR edge_certs.name <> excluded.name THEN 0 ELSE edge_certs.next_attempt_at END,
         dns_ip = CASE WHEN edge_certs.name <> excluded.name THEN NULL ELSE edge_certs.dns_ip END,
         cert_pem = CASE WHEN edge_certs.name <> excluded.name THEN NULL ELSE edge_certs.cert_pem END,
         name = excluded.name, lan_ip = excluded.lan_ip, csr = excluded.csr, spki = excluded.spki,
         agent_not_after = excluded.agent_not_after, updated_at = excluded.updated_at`,
    )
    .bind(r.agent_id, r.name, r.lan_ip, r.csr, r.spki, r.agent_not_after, r.updated_at)
    .run();
}

export async function setDnsIp(db: D1Database, agentId: string, ip: string): Promise<void> {
  await db.prepare('UPDATE edge_certs SET dns_ip = ?2 WHERE agent_id = ?1').bind(agentId, ip).run();
}

export async function saveCert(db: D1Database, agentId: string, pem: string, spki: string, notAfter: number): Promise<void> {
  await db
    .prepare('UPDATE edge_certs SET cert_pem = ?2, cert_spki = ?3, not_after = ?4, command_id = NULL, last_error = NULL, next_attempt_at = 0 WHERE agent_id = ?1')
    .bind(agentId, pem, spki, notAfter)
    .run();
}

export async function setCommand(db: D1Database, agentId: string, commandId: string): Promise<void> {
  await db.prepare('UPDATE edge_certs SET command_id = ?2 WHERE agent_id = ?1').bind(agentId, commandId).run();
}

export async function setError(db: D1Database, agentId: string, error: string, nextAttemptAt: number): Promise<void> {
  await db
    .prepare('UPDATE edge_certs SET last_error = ?2, next_attempt_at = ?3 WHERE agent_id = ?1')
    .bind(agentId, error.slice(0, 500), nextAttemptAt)
    .run();
}

/** Rows of agents still in service. */
export async function liveEdgeCerts(db: D1Database): Promise<EdgeCertRow[]> {
  const res = await db
    .prepare('SELECT e.* FROM edge_certs e JOIN agents a ON a.id = e.agent_id WHERE a.revoked_at IS NULL ORDER BY e.not_after IS NOT NULL, e.not_after')
    .all<EdgeCertRow>();
  return res.results;
}
