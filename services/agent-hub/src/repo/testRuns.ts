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

