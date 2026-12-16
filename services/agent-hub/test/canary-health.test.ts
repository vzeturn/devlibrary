import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { watchCanary } from '../src/services/lanes';
import { createTenant, enrollAgent, setNow, T0, testEnv, type TestEnv } from './helpers';

const H = 3600;

describe('watchCanary', () => {
  let env: TestEnv;
  beforeEach(async () => {
    vi.useFakeTimers();
    setNow(T0);
    env = testEnv();
    await createTenant(env, 'demo', true);
  });
  afterEach(() => vi.useRealTimers());

  it('pauses the bad release (lane back to previous) and keeps blocking after recovery', async () => {
    const a = await enrollAgent(env, 'demo', { demo: true, version: '1.1.0' });
    const rows = (sql: string, ...p: unknown[]) => env.DB.prepare(sql).bind(...p).run();
    await rows('INSERT INTO agent_versions (agent_id, product, version, first_seen, last_seen) VALUES (?1, ?2, ?3, ?4, ?5)', a.id, 'dl-agent', '1.1.0', T0, T0);
    await rows('UPDATE agents SET last_seen_at = ?2, heartbeat_seconds = 15 WHERE id = ?1', a.id, T0);
    await rows(
      `INSERT INTO selftest_runs (id, agent_id, run_id, trigger, started_at, finished_at, agent_version, summary_json, checks_json, received_at)
       VALUES ('s1', ?1, 'r1', 'manual', ?2, ?2, '1.1.0', '{"pass":3,"fail":1}', '[]', ?2)`,
      a.id,
      T0 + 5,
    );
    const bad = await watchCanary(env, 'dl-agent', '1.1.0', '1.0.0', T0 + 60);
    expect(bad).toMatchObject({ verdict: 'rollback', rollbackTo: '1.0.0' });
    const pause = await env.DB.prepare('SELECT reason FROM release_pauses WHERE product = ?1 AND version = ?2').bind('dl-agent', '1.1.0').first<{ reason: string }>();
    expect(pause?.reason).toContain('auto-rollback: ');

    await rows(`UPDATE selftest_runs SET summary_json = '{"pass":4,"fail":0}'`);
    const later = await watchCanary(env, 'dl-agent', '1.1.0', '1.0.0', T0 + 5 * H);
    expect(later).toMatchObject({ verdict: 'rollback', promotable: false });
  });

  it('allows promotion after a healthy window and touches nothing', async () => {
    const a = await enrollAgent(env, 'demo', { demo: true, version: '1.1.0' });
    await env.DB.prepare('INSERT INTO agent_versions (agent_id, product, version, first_seen, last_seen) VALUES (?1, ?2, ?3, ?4, ?4)').bind(a.id, 'dl-agent', '1.1.0', T0).run();
    await env.DB.prepare('UPDATE agents SET last_seen_at = ?2 WHERE id = ?1').bind(a.id, T0 + 5 * H - 10).run();
    const r = await watchCanary(env, 'dl-agent', '1.1.0', '1.0.0', T0 + 5 * H);
    expect(r).toMatchObject({ verdict: 'healthy', promotable: true });
    const n = await env.DB.prepare('SELECT COUNT(*) AS n FROM release_pauses').first<{ n: number }>();
    expect(n?.n).toBe(0);
  });
});
