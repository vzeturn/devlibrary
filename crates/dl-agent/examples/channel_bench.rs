//! Local bench for the agent channel's parallel-screen latency (RT-1162).
//!
//! Runs the real core [`Pool`] with a connector whose op "SQL" is a sleep, behind the agent's
//! in-flight cap (`INFLIGHT_CAP` = 8 ops at once), and reports p50/p95 per screen for
//! `clients` parallel screens of `ops` sequential ops each (/reservations = 3 ops), with
//! the pool at the default `sql.json` max (4, before) and raised to the in-flight cap + 1
//! (9, after). A fixed `rtt` (the /health p50 of the 2026-11-27 run, plan §8) is added so the
//! numbers compare with the probe's end-to-end p95.
//!
//! `cargo run -p dl-agent --release --example channel_bench -- [sql_ms] [clients] [rounds] [ops] [rtt_ms]`
//! (defaults 150 10 20 3 163).

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use dl_agent::Error;
use dl_agent::sql::pool::{Connection, Connector, Pool, PoolOptions};

/// Agent ops in flight at once (`dl_agent_ops::wire::INFLIGHT_CAP`).
const INFLIGHT_CAP: usize = 8;

struct Conn;
impl Connection for Conn {
    fn ping(&mut self) -> Result<(), Error> {
        Ok(())
    }
    fn is_broken(&self) -> bool {
        false
    }
    fn in_transaction(&self) -> bool {
        false
    }
    fn set_query_timeout(&mut self, _: Option<Duration>) -> Result<(), Error> {
        Ok(())
    }
}

struct Fake;
impl Connector for Fake {
    type Conn = Conn;
    fn connect(&self) -> Result<Conn, Error> {
        Ok(Conn)
    }
}

/// The in-flight cap as the cloud sees it: the agent answers `agent_busy` past 8 ops, so
/// ops beyond the cap wait in a first-come queue (free slots, next ticket, ticket served).
struct Gate(Mutex<(usize, u64, u64)>, Condvar);
impl Gate {
    fn new(cap: usize) -> Gate {
        Gate(Mutex::new((cap, 0, 0)), Condvar::new())
    }
    fn run<T>(&self, f: impl FnOnce() -> T) -> T {
        let mut g = self.0.lock().unwrap();
        let ticket = g.1;
        g.1 += 1;
        while g.0 == 0 || g.2 != ticket {
            g = self.1.wait(g).unwrap();
        }
        g.0 -= 1;
        g.2 += 1;
        drop(g);
        self.1.notify_all();
        let out = f();
        self.0.lock().unwrap().0 += 1;
        self.1.notify_all();
        out
    }
}

fn pct(sorted: &[f64], p: f64) -> f64 {
    let i = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[i]
}

/// Deterministic +-20 % jitter so op times are not in lockstep.
fn jitter(seed: u64, base: f64) -> Duration {
    let x = seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    let f = 0.8 + 0.4 * ((x >> 33) as f64 / (1u64 << 31) as f64);
    Duration::from_secs_f64(base * f / 1000.0)
}

fn run(
    floor: usize,
    sql_ms: f64,
    clients: usize,
    rounds: usize,
    ops: usize,
    rtt: f64,
) -> (f64, f64, u64) {
    let pool = Arc::new(Pool::new(
        "SMILE_FO",
        Fake,
        PoolOptions {
            max_connections: 4,
            ..PoolOptions::default()
        },
    ));
    pool.raise_floor(floor);
    let gate = Arc::new(Gate::new(INFLIGHT_CAP));
    let mut lat = Vec::new();
    for round in 0..rounds {
        let hs: Vec<_> = (0..clients)
            .map(|c| {
                let (pool, gate) = (Arc::clone(&pool), Arc::clone(&gate));
                std::thread::spawn(move || {
                    let t = Instant::now();
                    for op in 0..ops {
                        let seed = (round * 1000 + c * 10 + op) as u64;
                        gate.run(|| {
                            let _s = pool.get().expect("session");
                            std::thread::sleep(jitter(seed, sql_ms));
                        });
                    }
                    t.elapsed().as_secs_f64() * 1000.0 + rtt
                })
            })
            .collect();
        lat.extend(hs.into_iter().map(|h| h.join().unwrap()));
    }
    lat.sort_by(f64::total_cmp);
    let waits = pool
        .stats()
        .get("waits")
        .and_then(dl_json::Value::as_u64)
        .unwrap_or(0);
    (pct(&lat, 0.5), pct(&lat, 0.95), waits)
}

fn main() {
    let a: Vec<f64> = std::env::args()
        .skip(1)
        .filter_map(|s| s.parse().ok())
        .collect();
    let arg = |i: usize, d: f64| a.get(i).copied().unwrap_or(d);
    let (sql_ms, clients, rounds, ops, rtt) = (
        arg(0, 150.0),
        arg(1, 10.0) as usize,
        arg(2, 20.0) as usize,
        arg(3, 3.0) as usize,
        arg(4, 163.0),
    );
    println!(
        "sql_ms={sql_ms} clients={clients} rounds={rounds} ops={ops} rtt_ms={rtt} inflight_cap={INFLIGHT_CAP}"
    );
    for (label, floor, n) in [
        ("before", 0, 1),
        ("after", INFLIGHT_CAP + 1, 1),
        ("before", 0, clients),
        ("after", INFLIGHT_CAP + 1, clients),
    ] {
        let (p50, p95, waits) = run(floor, sql_ms, n, rounds, ops, rtt);
        println!(
            "{label:6} parallel={n:2} pool_max={:2} p50={p50:7.1}ms p95={p95:7.1}ms pool_waits={waits}",
            4.max(floor)
        );
    }
}
