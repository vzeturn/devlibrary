export async function isAdopted(db: D1Database, agentId: string): Promise<boolean> {
  return (await db.prepare('SELECT 1 AS x FROM rt_adopted_agents WHERE agent_id = ?1').bind(agentId).first()) !== null;
}

export async function adoptAgent(db: D1Database, agentId: string, by: string, now: number): Promise<void> {
  await db
    .prepare('INSERT INTO rt_adopted_agents (agent_id, adopted_by, adopted_at) VALUES (?1, ?2, ?3) ON CONFLICT (agent_id) DO NOTHING')
    .bind(agentId, by, now)
    .run();
}
