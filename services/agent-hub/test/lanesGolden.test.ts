// RT-3590 slice 8: lanes.ts decisions (stableOffered, releaseLane, watchCanary, heartbeatSeconds) must answer as they did in
// the original TypeScript. The cases are generated here; test/golden/lanes.json holds the answers captured from the OLD TS
// (run with CAPTURE_LANES=1 only against that code). The repos are mocked: the D1 reads are not under test.
import { readFileSync, writeFileSync } from 'node:fs';
import { beforeEach, expect, it, vi } from 'vitest';

const st = vi.hoisted(() => ({
  promotion: null as { bump: string | null; promoted_at: number } | null,
  allowed: false,
  gate: 'open' as string,
  current: null as string | null,
  stable: null as { product: string; version: string; channel: string; manifest: string } | null,
  pause: null as { reason: string | null } | null,
  pauses: [] as string[],
  logs: [] as string[],
  rows: [] as Record<string, unknown>[],
}));
vi.mock('../src/repo/lanes', () => ({
  ALL_SITES: '*',
  latestPromotion: async () => st.promotion,
  currentStable: async () => st.current,
  isAllowed: async () => st.allowed,
  listAllows: async () => [],
  addAllow: async () => undefined,
  removeAllow: async () => true,
}));
vi.mock('../src/repo/holds', () => ({
  getPause: async () => st.pause,
  addPause: async (_db: unknown, _p: string, _v: string, reason: string) => void st.pauses.push(reason),
}));
vi.mock('../src/repo/releases', () => ({ getRelease: async () => st.stable }));
vi.mock('../src/repo/tenants', () => ({ getTenant: async () => ({}) }));
vi.mock('../src/services/watch', () => ({ siteCanaryGate: async () => st.gate }));
vi.mock('../src/lib/http', async (orig) => ({ ...(await orig<object>()), logError: (event: string) => void st.logs.push(event) }));

import { heartbeatSeconds, releaseLane, stableOffered, watchCanary } from '../src/services/lanes';

const GOLDEN = decodeURIComponent(new URL('./golden/lanes.json', import.meta.url).pathname);
let seed = 20261216;
const rnd = (n: number): number => {
  seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
  return seed % n;
};
const pick = <T>(a: readonly T[]): T => a[rnd(a.length)] as T;

const MANIFESTS = [
  '{"rollout_percent":0}', '{"rollout_percent":10}', '{"rollout_percent":50}', '{"rollout_percent":100}', '{"rollout_percent":99.5}',
  '{"rollout_percent":100.5}', '{"rollout_percent":-1}', '{"rollout_percent":"50"}', '{"rollout_percent":null}', '{}', 'not json', '', '[]', 'null',
  '{"rollout_percent":1e1}', '{"a":1,"rollout_percent":30,"b":{"rollout_percent":5}}',
];
const RAMPS: (string | undefined)[] = [undefined, '', 'junk', '0:10,12:100', '0:5,6:50,24:100', '1:100', '0:10,24:50', '0:10,24:50,48:100'];
const IDS = ['a', 'agent-7', 'ü-ß', 'x\x1fy', '\x1f', ''];
const BUMPS = ['patch', 'minor', 'major', 'initial', null] as const;
const H = 3600;

function release(manifest: string) {
  return { product: 'dl-agent', version: '2.1.0', channel: 'stable', manifest };
}

function offerCases() {
  const out: Record<string, unknown>[] = [];
  const make = (id: string, promo: { bump: string | null; promoted_at: number } | null, allowed: boolean, gate: string, ramp: string | undefined, manifest: string, now: number) =>
    out.push({ id, promo, allowed, gate, ramp, manifest, now });
  // every bump x gate x allowed against each manifest, around the ramp boundaries
  for (const m of MANIFESTS) for (const bump of BUMPS) for (const gate of ['hold', 'offer', 'open']) make('a', { bump, promoted_at: 1000 }, gate === 'open', gate, undefined, m, 1000 + 25 * H);
  make('a', null, false, 'open', undefined, '{"rollout_percent":100}', 5000);
  for (let i = 0; i < 250; i++)
    make(pick(IDS) + (rnd(3) ? '' : String(rnd(50))), rnd(6) === 0 ? null : { bump: pick(BUMPS), promoted_at: 1_000_000 + rnd(1000) }, rnd(2) === 1, pick(['hold', 'offer', 'open', 'open']), pick(RAMPS), pick(MANIFESTS), 1_000_000 + pick([0, 1, 3599, 3600, 12 * H - 1, 12 * H, 24 * H, 48 * H, 72 * H, 500 * H, rnd(600 * H), -5]));
  return out;
}
function laneCases() {
  const out: Record<string, unknown>[] = [];
  for (let i = 0; i < 90; i++)
    out.push({
      promo: rnd(4) === 0 ? null : { bump: pick(BUMPS), promoted_at: 1000 + rnd(100) },
      current: pick([null, '2.0.0', '1.9.9', '2.1.0', '3.0.0', 'x']),
      stable: rnd(4) === 0 ? null : release(pick(MANIFESTS)),
      ramp: pick(RAMPS),
      now: 1000 + pick([0, 3600 * 12, 3600 * 24, 3600 * 72, rnd(400000)]),
    });
  return out;
}
const SUMMARIES = [null, '{"fail":0}', '{"fail":1}', '{"fail":3,"pass":9}', '{"pass":1}', '{"fail":"2"}', '{"fail":null}', 'not json', '{"fail":1e2}', '{"fail":-1}', '[]', 'null', '{"fail":0.5}', '{"fail":0,"fail2":9}'];
function watchCases() {
  const out: Record<string, unknown>[] = [];
  const row = () => {
    const installed = 10_000 + rnd(5000);
    return {
      agent_id: pick(IDS) + rnd(5),
      installed_at: installed,
      rolled_back: rnd(8) === 0 ? 1 : 0,
      heartbeat_seconds: pick([0, 1, 30, 60, 'x']),
      last_heartbeat: pick([installed, installed + 100, installed + 4 * H, installed + 10 * H, 'x', 0]),
      selftest_summary: pick(SUMMARIES),
      error_count: pick([0, 1, 3, 30, 400, 'q']),
    };
  };
  for (let i = 0; i < 70; i++)
    out.push({
      pause: pick([null, null, { reason: null }, { reason: 'operator hold' }, { reason: 'auto-rollback: 1: agent rolled the release back' }, { reason: 'auto-rollback: ' }]),
      previous: pick([null, '2.0.0', '']),
      now: 10_000 + pick([0, 1000, 5 * H, 20 * H, 200 * H]),
      cfg: pick([{}, {}, { CANARY_HEALTH_WINDOW_HOURS: '1', CANARY_MAX_MISSED_BEATS: '2', CANARY_MAX_ERRORS_PER_HOUR: '1' }, { CANARY_HEALTH_WINDOW_HOURS: 'x', CANARY_MAX_ERRORS_PER_HOUR: '0' }]),
      rows: Array.from({ length: pick([0, 1, 1, 2, 3, 6]) }, row),
    });
  return out;
}
function beatCases() {
  const out: Record<string, unknown>[] = [];
  for (const channel of ['canary', 'stable']) for (const state of [undefined, 'probation', 'committed']) for (const secs of [1, 5, 15, 60, 300]) for (const ev of [undefined, '', '3', '20', 'x', '0', '-2'])
    out.push({ channel, state, secs, ev });
  return out;
}

const run = async <T>(f: () => Promise<T> | T): Promise<unknown> => {
  try {
    return { v: await f() };
  } catch (e) {
    // engine wording of a JSON.parse / null access failure is not part of the contract: only its class
    return { err: e instanceof SyntaxError || e instanceof TypeError ? e.name : e instanceof Error ? e.message : String(e) };
  }
};
const reset = (): void => {
  st.promotion = null; st.allowed = false; st.gate = 'open'; st.current = null; st.stable = null; st.pause = null; st.pauses = []; st.logs = []; st.rows = [];
};
beforeEach(reset);

async function answers(): Promise<Record<string, unknown[]>> {
  const dbOf = () => ({ prepare: () => ({ bind: () => ({ all: async () => ({ results: st.rows }) }) }) });
  const env = (extra: Record<string, unknown>) => ({ DB: dbOf(), ...extra }) as never;
  const res: Record<string, unknown[]> = { offer: [], lane: [], watch: [], beat: [] };
  for (const c of offerCases() as any[]) {
    reset();
    st.promotion = c.promo; st.allowed = c.allowed; st.gate = c.gate;
    const r = await run(() => stableOffered(env({ MINOR_RAMP: c.ramp }), { id: c.id, tenant_id: 't', site_id: 's' } as never, release(c.manifest) as never, c.now));
    res.offer!.push({ ...(r as object), logs: [...new Set(st.logs)].sort() });
  }
  for (const c of laneCases() as any[]) {
    reset();
    st.promotion = c.promo; st.current = c.current; st.stable = c.stable;
    const r = await run(() => releaseLane(env({ MINOR_RAMP: c.ramp }), 'dl-agent', '2.1.0', c.now));
    res.lane!.push({ ...(r as object), logs: [...new Set(st.logs)].sort() });
  }
  for (const c of watchCases() as any[]) {
    reset();
    st.pause = c.pause; st.rows = c.rows;
    const r = await run(() => watchCanary(env(c.cfg), 'dl-agent', '2.1.0', c.previous, c.now));
    res.watch!.push({ ...(r as object), pauses: st.pauses });
  }
  for (const c of beatCases() as any[])
    res.beat!.push(heartbeatSeconds({ CANARY_HEARTBEAT_SECONDS: c.ev } as never, { heartbeat_seconds: c.secs } as never, c.channel, { update: c.state ? { state: c.state } : undefined } as never));
  return JSON.parse(JSON.stringify(res));
}

it('lanes decisions match the answers captured from the TypeScript', async () => {
  vi.spyOn(console, 'warn').mockImplementation(() => undefined);
  const got = await answers();
  if (process.env.CAPTURE_LANES === '1') {
    writeFileSync(GOLDEN, JSON.stringify(got));
    return;
  }
  const want = JSON.parse(readFileSync(GOLDEN, 'utf8')) as Record<string, unknown[]>;
  for (const k of Object.keys(want)) {
    expect(got[k]?.length, k).toBe(want[k]?.length);
    for (const [i, w] of want[k]!.entries()) expect(got[k]![i], k + ' #' + i).toEqual(w);
  }
});
