import { z } from 'zod';
import type { Env } from '../env';
import { runIoJson } from '../wasm/hubCore';

export const MAX_TEST_RUN_BYTES = 128 * 1024;
export const suiteName = z.string().regex(/^[a-z][a-z0-9-]{1,40}$/, 'lowercase letters, digits and - only');

const counts = z.object({ passed: z.number().int().min(0), failed: z.number().int().min(0), skipped: z.number().int().min(0) });

/** What `scripts/publish-test-run.mjs` sends after `pnpm test` (counts and failures only). */
export const testRunBody = z.object({
  commit: z.string().regex(/^[0-9a-f]{7,40}$/),
  branch: z.string().max(200).optional(),
  ran_at: z.number().int().positive(),
  duration_ms: z.number().int().min(0).optional(),
  command: z.string().max(200),
  runner: z.string().max(100),
  typecheck: z.enum(['pass', 'fail', 'not_run']).default('not_run'),
  files: counts,
  tests: counts,
  failures: z
    .array(z.object({ file: z.string().max(300), name: z.string().max(500), message: z.string().max(2000) }))
    .max(50)
    .default([]),
});
export type TestRunBody = z.infer<typeof testRunBody>;

export interface TestRunView extends TestRunBody {
  id: number;
  suite: string;
  ok: boolean;
  received_at: number;
}

// Multi-step io ops in crates/dl-hub-core/src/host_io/svc.rs (RT-3590 slice 19); the zod parse stays here at the route edge.
export const storeTestRun = (env: Env, suite: string, body: TestRunBody, now: number) => runIoJson<{ id: number; ok: boolean }>(env.DB, 'storeTestRun', suite, JSON.stringify(body), now);

export const testRunsView = (env: Env, suite: string, limit: number) => runIoJson<TestRunView[]>(env.DB, 'testRunsView', suite, limit);
