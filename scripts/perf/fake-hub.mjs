// Local stand-in for the DevLibrary hub, for scripts/perf only (no network, no customer data).
// Answers enrol, heartbeat and everything else with 200; records when each request arrived.
import http from 'node:http';

export function startFakeHub({ heartbeatSeconds = 5 } = {}) {
  const events = []; // {t: ms (performance.now), path, body}
  const queue = []; // commands handed out by the next heartbeat
  const server = http.createServer((req, res) => {
    const chunks = [];
    req.on('data', (c) => chunks.push(c));
    req.on('end', () => {
      const t = performance.now();
      let body = null;
      try {
        body = JSON.parse(Buffer.concat(chunks).toString('utf8') || 'null');
      } catch {
        body = null;
      }
      events.push({ t, path: req.url, body });
      let out = {};
      if (req.url === '/v1/enroll') {
        out = { agent_id: 'agt_perf', tenant: 'perf', site: 'perf', channel: 'stable' };
      } else if (req.url === '/v1/heartbeat') {
        out = {
          server_time: Math.floor(Date.now() / 1000),
          channel: 'stable',
          heartbeat_seconds: heartbeatSeconds,
          commands: queue.splice(0),
          update_check: false,
        };
      }
      const text = JSON.stringify(out);
      res.writeHead(200, { 'content-type': 'application/json', 'content-length': Buffer.byteLength(text) });
      res.end(text);
    });
  });
  return new Promise((resolve) => {
    server.listen(0, '127.0.0.1', () => {
      resolve({
        url: `http://127.0.0.1:${server.address().port}`,
        events,
        queue,
        close: () => server.close(),
      });
    });
  });
}
