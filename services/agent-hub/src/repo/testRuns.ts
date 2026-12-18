import { runIoJson } from '../wasm/hubCore';

export interface TestRunRow {
  id: number;
  suite: string;
  commit_sha: string;
  ran_at: number;
  received_at: number;
  ok: number;
  body: string;
}

/** Runs kept per suite; older ones are dropped when a new one arrives (the SQL and the 20 live in host_io.rs, RT-3590 slice 15). */
export const KEEP_TEST_RUNS = 20;

