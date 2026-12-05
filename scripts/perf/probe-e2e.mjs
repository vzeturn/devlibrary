// Cold start, heartbeat cadence, command acknowledgement, RSS and idle CPU of the real binary
// against the local fake hub. Usage: node scripts/perf/probe-e2e.mjs <dl-agent binary> [idle seconds]
// Prints one `PERF name=value unit` line per metric (read by scripts/perf/check.mjs).
import { spawn, execFileSync, execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { startFakeHub } from './fake-hub.mjs';

const bin = process.argv[2];
const idleSeconds = Number(process.argv[3] ?? 60);
if (!bin) throw new Error('usage: probe-e2e.mjs <dl-agent binary> [idle seconds]');

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const hub = await startFakeHub({ heartbeatSeconds: 5 });
const data = mkdtempSync(join(tmpdir(), 'dl-perf-'));
const env = { ...process.env, DL_AGENT_DATA: data };
// Async: the fake hub lives in this process and must keep answering.
await promisify(execFile)(bin, ['enroll', '--hub', hub.url, '--code', 'PERF-CODE', '--data', data], { env });
hub.events.length = 0;

const t0 = performance.now();
const child = spawn(bin, ['run', '--data', data], { env, stdio: 'ignore' });
const out = (name, value, unit) => console.log(`PERF ${name}=${value.toFixed(3)} ${unit}`);
const waitFor = async (pred, ms) => {
  const end = performance.now() + ms;
  while (performance.now() < end) {
    const hit = pred();
    if (hit) return hit;
    await sleep(2);
  }
  throw new Error('timeout');
};

try {
  const first = await waitFor(() => hub.events.find((e) => e.path === '/v1/heartbeat'), 20000);
  out('cold_start_process_to_first_heartbeat', first.t - t0, 'ms');

  // Command acknowledgement: queue a sys.ping at a random point of the heartbeat cycle; the time
  // from queueing to its result reaching the hub. Several rounds, median and worst.
  const acks = [];
  for (let i = 0; i < 6; i++) {
    await sleep(Math.floor(Math.random() * 4000));
    const id = `ping-${i}`;
    const from = performance.now();
    hub.queue.push({ id, kind: 'sys.ping', module: 'sys', args: {}, expires_at: 4102444800 });
    const res = await waitFor(() => hub.events.find((e) => e.path.includes(`/v1/commands/${id}/result`)), 30000);
    acks.push(res.t - from);
  }
  acks.sort((a, b) => a - b);
  out('command_ack_median', acks[Math.floor(acks.length / 2)], 'ms');
  out('command_ack_worst', acks[acks.length - 1], 'ms');

  // Idle: RSS and CPU seconds over a quiet window.
  const sample = () => {
    const [rss, cpu] = execFileSync('ps', ['-o', 'rss=,time=', '-p', String(child.pid)]).toString().trim().split(/\s+/);
    const [m, s] = cpu.split(':');
    return { rssKb: Number(rss), cpuS: Number(m) * 60 + Number(s) };
  };
  await sleep(2000);
  const a = sample();
  await sleep(idleSeconds * 1000);
  const b = sample();
  out('peak_rss_idle', b.rssKb / 1024, 'MiB');
  out('idle_cpu_per_minute', ((b.cpuS - a.cpuS) / idleSeconds) * 60 * 1000, 'ms');
  const beats = hub.events.filter((e) => e.path === '/v1/heartbeat').length;
  out('heartbeats_seen', beats, 'count');
} finally {
  child.kill('SIGTERM');
  hub.close();
  await sleep(300);
  rmSync(data, { recursive: true, force: true });
}
