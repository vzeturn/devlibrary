//! Operation dispatch behind `dl_call`: text in, text out, so the Worker keeps no marshalling code.
//!
//! Request frame: `len,len,...\n` (UTF-8 byte lengths) then the arguments back to back, so any
//! character, NUL included, survives. Numbers travel as JS `String(n)`, answers as text.

use crate::lanes::{self, Bump, RampStep};
use crate::version;

/// Operation numbers; the host's list in `src/wasm/hubCore.ts` must keep this order.
const COMPARE: u32 = 0;
const BUMP: u32 = 1;
const RAMP: u32 = 2;
const OFFERED: u32 = 3;
const BUCKET: u32 = 4;
const IN_ROLLOUT: u32 = 5;
/// RT-3590: edge preamble (fallback-host gate, `/healthz`); answers `status\nbody`, or `""` to defer to TS.
const EDGE: u32 = 6;
const HUB_URLS: u32 = 7;
/// RT-3590: installer script templates; args are the template name then marker/value pairs.
const SCRIPT: u32 = 8;
/// RT-3590: the bench script's generated data block (see `benchdata`).
const BENCH_DATA: u32 = 9;
/// RT-3590: canary gate and canary lane health (see `health`).
const GATE: u32 = 10;
const CANARY: u32 = 11;
/// RT-3590 slice 7: site readiness (see `site`), CSR gate and certificate leaf (see `der`).
const SITE: u32 = 12;
const CSR: u32 = 13;
const CERT: u32 = 14;
/// RT-3590 slice 8: lane offer / rollout and canary watch decisions (see `lanes`).
const OFFER: u32 = 15;
const ROLLOUT: u32 = 16;
const WATCH: u32 = 17;
/// RT-3590 slice 9: install route decisions (see `install_route`).
const INSTALL: u32 = 18;
/// RT-3590 slice 10: products, bench and deploy route decisions (see `products_route`).
const PRODUCTS: u32 = 19;
/// RT-3590 slice 11: demo module table and bench bundle helpers (see `demo_bench`).
const DEMO: u32 = 20;
/// RT-3590 slice 12: RT verb answers, output cap and exit code (see `rt_verbs`).
const RTVERB: u32 = 21;
/// RT-3590 slice 13: RT auth and MCP tool decisions (see `rt_mcp`).
const RTMCP: u32 = 22;
/// RT-3590 slice 14: RT and admin route decisions (see `rt_route`).
const RTROUTE: u32 = 23;
/// RT-3590 slice 15: host-IO step protocol for D1 (see `host_io`).
const IO: u32 = 24;

/// Splits a frame into its arguments; a malformed frame yields none.
fn args(frame: &[u8]) -> Vec<String> {
    let Some(nl) = frame.iter().position(|&b| b == b'\n') else {
        return Vec::new();
    };
    let mut rest = &frame[nl + 1..];
    let mut out = Vec::new();
    for n in String::from_utf8_lossy(&frame[..nl]).split(',') {
        let Ok(n) = n.parse::<usize>() else {
            return Vec::new();
        };
        if n > rest.len() {
            return Vec::new();
        }
        let (a, b) = rest.split_at(n);
        out.push(String::from_utf8_lossy(a).into_owned());
        rest = b;
    }
    out
}

/// The gate ops take one `\x1f`-joined argument (the host builds it with a single `join`, far cheaper
/// than one frame entry per field): the field count, then the fields. A count that disagrees with the
/// split (a field held \x1f) answers `None`, and the host resends the escaped framed form, which
/// passes as it is.
fn packed(a: &[String]) -> Option<Vec<&str>> {
    match a {
        [one] => {
            let mut f = one.split('\x1f');
            let n: usize = f.next()?.parse().ok()?;
            let rest: Vec<&str> = f.collect();
            (rest.len() == n).then_some(rest)
        }
        _ => Some(a.iter().map(String::as_str).collect()),
    }
}

/// A JS number back from `String(n)`; unparsable text is NaN like `Number()`.
pub(crate) fn num(s: &str) -> f64 {
    s.trim().parse().unwrap_or(f64::NAN)
}

/// An f64 as text `Number()` reads back exactly.
pub(crate) fn fmt(v: f64) -> String {
    if v.is_nan() {
        "NaN".into()
    } else if v.is_infinite() {
        (if v > 0.0 { "Infinity" } else { "-Infinity" }).into()
    } else {
        v.to_string()
    }
}

fn bump_name(b: Bump) -> &'static str {
    match b {
        Bump::Major => "major",
        Bump::Minor => "minor",
        Bump::Patch => "patch",
        Bump::Initial => "initial",
    }
}

pub(crate) fn bump_from(s: &str) -> Bump {
    match s {
        "major" => Bump::Major,
        "minor" => Bump::Minor,
        "patch" => Bump::Patch,
        _ => Bump::Initial,
    }
}

/// `hours:percent,...` as sent by the host (numbers from `String(n)`).
fn ramp_from(s: &str) -> Vec<RampStep> {
    s.split(',')
        .filter_map(|p| p.split_once(':'))
        .map(|(h, p)| RampStep {
            after_hours: num(h),
            percent: num(p),
        })
        .collect()
}

/// Answers operation `op` for the request `frame`; an unknown op or short frame answers `""`.
pub fn run(op: u32, frame: &[u8]) -> String {
    let a = args(frame);
    let g = |i: usize| a.get(i).map_or("", String::as_str);
    match op {
        COMPARE => version::compare_versions(g(0), g(1)).to_string(),
        BUMP => bump_name(lanes::bump_of((g(0) == "1").then_some(g(1)), g(2))).into(),
        RAMP => {
            let steps = lanes::parse_ramp(g(0));
            if steps == lanes::DEFAULT_RAMP {
                return String::new(); // the host keeps its shared DEFAULT_RAMP object
            }
            let text: Vec<String> = steps
                .iter()
                .map(|s| format!("{}:{}", fmt(s.after_hours), fmt(s.percent)))
                .collect();
            text.join(",")
        }
        // "" for a major (the host answers null).
        OFFERED => lanes::offered_percent(bump_from(g(0)), &ramp_from(g(1)), num(g(2)), num(g(3)))
            .map_or(String::new(), fmt),
        BUCKET => lanes::rollout_bucket(g(0), g(1), g(2)).to_string(),
        IN_ROLLOUT => u8::from(lanes::in_rollout(g(0), g(1), g(2), num(g(3)))).to_string(),
        EDGE => match crate::edge::decide(g(0), g(1), g(2)) {
            crate::edge::Edge::Json(status, body) => format!("{status}\n{body}"),
            crate::edge::Edge::Pass => String::new(),
        },
        HUB_URLS => crate::edge::hub_urls(g(0)).join("\n"),
        SCRIPT => crate::scripts::render(g(0), a.get(1..).unwrap_or_default()),
        BENCH_DATA => crate::benchdata::data(&a),
        GATE => packed(&a).map_or_else(String::new, |p| crate::health::gate(&p)),
        CANARY => packed(&a).map_or_else(String::new, |p| crate::health::canary(&p)),
        SITE => crate::site::check(&a),
        CSR => crate::der::csr(g(0), g(1)),
        CERT => crate::der::leaf_cert(g(0)),
        OFFER => packed(&a).map_or_else(String::new, |p| lanes::offer(&p)),
        ROLLOUT => packed(&a).map_or_else(String::new, |p| lanes::rollout(&p)),
        WATCH => packed(&a).map_or_else(String::new, |p| lanes::watch(&p)),
        INSTALL => packed(&a).map_or_else(String::new, |p| crate::install_route::run(&p)),
        PRODUCTS => packed(&a).map_or_else(String::new, |p| crate::products_route::run(&p)),
        DEMO => crate::demo_bench::run(&a.iter().map(String::as_str).collect::<Vec<_>>()),
        RTVERB => crate::rt_verbs::run(&a.iter().map(String::as_str).collect::<Vec<_>>()),
        RTMCP => crate::rt_mcp::run(&a.iter().map(String::as_str).collect::<Vec<_>>()),
        IO => crate::host_io::run(&a.iter().map(String::as_str).collect::<Vec<_>>()),
        RTROUTE => crate::rt_route::run(&a.iter().map(String::as_str).collect::<Vec<_>>()),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(parts: &[&str]) -> Vec<u8> {
        let head: Vec<String> = parts.iter().map(|p| p.len().to_string()).collect();
        let mut f = format!("{}\n", head.join(",")).into_bytes();
        for p in parts {
            f.extend_from_slice(p.as_bytes());
        }
        f
    }

    #[test]
    fn frames_survive_separators_and_nul() {
        assert_eq!(args(&frame(&["a,b\n", "\0|", ""])), ["a,b\n", "\0|", ""]);
        assert!(args(b"9\nab").is_empty());
        assert!(args(b"nonsense").is_empty());
    }

    #[test]
    fn compare_bump_and_bucket() {
        assert_eq!(run(COMPARE, &frame(&["1.4.0", "1.10.2"])), "-1");
        assert_eq!(run(BUMP, &frame(&["0", "", "1.0.0"])), "initial");
        assert_eq!(run(BUMP, &frame(&["1", "1.3.6", "2.0.0"])), "major");
        assert_eq!(run(BUCKET, &frame(&["agent-1", "dl-agent", "1.4.0"])), "14");
        assert_eq!(
            run(IN_ROLLOUT, &frame(&["agent-1", "dl-agent", "1.4.0", "15"])),
            "1"
        );
        assert_eq!(run(99, &frame(&[])), "");
    }

    #[test]
    fn edge_op_answers_status_and_body_or_defers() {
        assert_eq!(
            run(EDGE, &frame(&["GET", "https://a.test/healthz", ""])),
            "200\n{\"ok\":true}"
        );
        assert_eq!(
            run(
                EDGE,
                &frame(&["GET", "https://a.test/admin", "https://b.test"])
            ),
            "404\n{\"error\":\"not_found\"}"
        );
        assert_eq!(run(EDGE, &frame(&["GET", "https://a.test/admin", ""])), "");
    }

    #[test]
    fn ramp_round_trip_and_default() {
        assert_eq!(run(RAMP, &frame(&["0:10,24:50,48:100"])), "");
        assert_eq!(run(RAMP, &frame(&["0:10,12:100"])), "0:10,12:100");
        assert_eq!(run(RAMP, &frame(&["0:101"])), "");
        let h = 3600.0;
        let ramp = "0:10,24:50,48:100";
        let at = |bump: &str, secs: f64, ceil: &str| {
            run(OFFERED, &frame(&[bump, ramp, &secs.to_string(), ceil]))
        };
        assert_eq!(at("minor", 30.0 * h, "100"), "50");
        assert_eq!(at("minor", 72.0 * h, "30"), "30");
        assert_eq!(at("major", 0.0, "100"), "");
        assert_eq!(at("patch", 72.0 * h, "NaN"), "NaN");
    }
}
