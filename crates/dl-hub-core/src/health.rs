//! Canary gate (PROTOCOL §5) and canary lane health (RT-1054), byte-identical ports of
//! `services/agent-hub/src/domain/{gate,canary-health}.ts`.
//!
//! Numbers arrive as JS `String(n)` and are echoed raw where the TS interpolates them into text, so
//! `${undefined}` and exponent forms match. Answers are packed as `len,len,...\n` (UTF-16 lengths) then
//! the parts back to back; the host slices the decoded string.

use crate::js::{js_cmp, js_max, js_num_str, to_fixed1};

/// Sequential reader over the frame arguments; a short frame reads as empty text.
struct Cur<'a> {
    a: &'a [String],
    i: usize,
}

impl<'a> Cur<'a> {
    fn s(&mut self) -> &'a str {
        let v = self.a.get(self.i).map_or("", String::as_str);
        self.i += 1;
        v
    }
    fn n(&mut self) -> f64 {
        crate::call::num(self.s())
    }
    fn flag(&mut self) -> bool {
        self.s() == "1"
    }
    fn count(&mut self) -> usize {
        self.s().parse().unwrap_or(0).min(self.a.len())
    }
    fn list(&mut self) -> Vec<&'a str> {
        let k = self.count();
        (0..k).map(|_| self.s()).collect()
    }
}

/// Packs parts as `utf16len,...\n` then the parts.
fn pack(parts: &[String]) -> String {
    let lens: Vec<String> = parts
        .iter()
        .map(|p| p.encode_utf16().count().to_string())
        .collect();
    format!("{}\n{}", lens.join(","), parts.concat())
}

fn flag(b: bool) -> String {
    u8::from(b).to_string()
}

/// `evaluateGate`: answers `pass, (name, ok, detail)*` packed.
pub fn gate(a: &[String]) -> String {
    let mut c = Cur { a, i: 0 };
    let min_raw = c.s();
    let soak_raw = c.s();
    let (min_agents, soak_hours) = (crate::call::num(min_raw), crate::call::num(soak_raw));
    let prev = if c.flag() {
        c.s()
    } else {
        c.i += 1;
        "(none)"
    };
    let mut live = 0usize;
    let mut soaked = 0usize;
    let mut unhealthy: Vec<String> = Vec::new();
    let mut rolled: Vec<&str> = Vec::new();
    let soak_seconds = soak_hours * 3600.0;
    for _ in 0..c.count() {
        let (id, first, last) = (c.s(), c.n(), c.n());
        let (rolled_back, on_version) = (c.flag(), c.flag());
        if rolled_back {
            rolled.push(id);
        } else {
            live += 1;
            if last - first >= soak_seconds {
                soaked += 1;
            }
        }
        for _ in 0..c.count() {
            let (name, state) = (c.s(), c.s());
            if on_version && state != "running" && state != "disabled" {
                unhealthy.push(format!("{id}/{name}={state}"));
            }
        }
    }
    let errors = c.list();
    let known = c.list();
    let mut fresh: Vec<&str> = errors.into_iter().filter(|f| !known.contains(f)).collect();
    fresh.sort_by(|x, y| js_cmp(x, y));
    fresh.dedup();
    let unready_list = c.flag();
    let unready: Vec<String> = (0..c.count())
        .map(|_| {
            let id = c.s();
            format!("{id} ({})", c.list().join("; "))
        })
        .collect();
    let health = c.flag().then(|| (c.flag(), c.s(), c.list()));

    let mut out = vec![String::new()];
    let mut all = true;
    let mut check = |name: &str, ok: bool, detail: String| {
        all &= ok;
        out.extend([name.to_string(), flag(ok), detail]);
    };
    check(
        "min_agents",
        live as f64 >= min_agents,
        format!("{live}/{min_raw} canary agents on this version"),
    );
    check(
        "soak",
        soaked as f64 >= min_agents,
        format!("{soaked}/{min_raw} agents soaked {soak_raw}h"),
    );
    check(
        "modules_running",
        unhealthy.is_empty(),
        if unhealthy.is_empty() {
            "all modules running".into()
        } else {
            format!("not running: {}", unhealthy.join(", "))
        },
    );
    check(
        "no_new_errors",
        fresh.is_empty(),
        if fresh.is_empty() {
            format!("no new error/critical fingerprints vs {prev}")
        } else {
            format!("new vs {prev}: {}", fresh.join(", "))
        },
    );
    check(
        "no_rollback",
        rolled.is_empty(),
        if rolled.is_empty() {
            "no rollbacks".into()
        } else {
            format!("rolled back on: {}", rolled.join(", "))
        },
    );
    check(
        "site_eligible",
        unready.is_empty(),
        if !unready_list {
            "no site requirements for this product".into()
        } else if unready.is_empty() {
            "every canary site meets the site requirements".into()
        } else {
            format!("not ready: {}", unready.join(", "))
        },
    );
    if let Some((promotable, verdict, reasons)) = health {
        check(
            "canary_health",
            promotable,
            if promotable {
                "canary signals healthy for the whole window".into()
            } else {
                format!("{verdict}: {}", reasons.join("; "))
            },
        );
    }
    out[0] = flag(all);
    pack(&out)
}

/// `evaluateCanaryHealth`: answers `verdict, hasRollbackTo, rollbackTo, reason*` packed.
pub fn canary(a: &[String]) -> String {
    let mut c = Cur { a, i: 0 };
    let now = c.n();
    let (window_raw, missed_raw, rate_raw) = (c.s(), c.s(), c.s());
    let (window_hours, max_missed, max_rate) = (
        crate::call::num(window_raw),
        crate::call::num(missed_raw),
        crate::call::num(rate_raw),
    );
    let has_prev = c.flag();
    let prev = c.s();
    struct Ag<'a> {
        id: &'a str,
        installed: f64,
    }
    let mut faults: Vec<String> = Vec::new();
    let mut agents: Vec<Ag<'_>> = Vec::new();
    for _ in 0..c.count() {
        let id = c.s();
        let (installed, last, beat) = (c.n(), c.n(), c.n());
        let rolled_back = c.flag();
        let selftest = c.flag();
        let (fail_raw, errors) = (c.s(), c.n());
        let interval = js_max(beat, 1.0);
        let missed = (js_max(now - last, 0.0) / interval).floor();
        if missed >= max_missed {
            faults.push(format!("{id}: {} heartbeats missed", js_num_str(missed)));
        }
        if selftest && crate::call::num(fail_raw) > 0.0 {
            faults.push(format!("{id}: selftest failed ({fail_raw} checks)"));
        }
        let rate = errors / js_max((now - installed) / 3600.0, 1.0);
        if rate > max_rate {
            faults.push(format!(
                "{id}: error rate {}/h over {rate_raw}/h",
                to_fixed1(rate)
            ));
        }
        if rolled_back {
            faults.push(format!("{id}: agent rolled the release back"));
        }
        agents.push(Ag { id, installed });
    }
    if !faults.is_empty() {
        let mut out = vec![
            "rollback".to_string(),
            flag(has_prev),
            if has_prev { prev.into() } else { String::new() },
        ];
        out.extend(faults);
        return pack(&out);
    }
    let pending = |reasons: Vec<String>| {
        let mut out = vec!["pending".to_string(), "0".into(), String::new()];
        out.extend(reasons);
        pack(&out)
    };
    if agents.is_empty() {
        return pending(vec!["no canary agent has the release yet".into()]);
    }
    let window_seconds = window_hours * 3600.0;
    let waiting: Vec<String> = agents
        .iter()
        .filter(|g| now - g.installed < window_seconds)
        .map(|g| {
            format!(
                "{}: {}h of {window_raw}h observed",
                g.id,
                to_fixed1((now - g.installed) / 3600.0)
            )
        })
        .collect();
    if !waiting.is_empty() {
        return pending(waiting);
    }
    pack(&["healthy".to_string(), "0".into(), String::new()])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(p: &[&str]) -> Vec<String> {
        p.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn empty_canary_is_pending_and_gate_empty_passes_zero() {
        assert!(
            canary(&v(&["0", "4", "5", "5", "0", "", "0"]))
                .ends_with("no canary agent has the release yet")
        );
        let g = gate(&v(&["0", "0", "0", "", "0", "0", "0", "0", "0", "0"]));
        assert!(g.starts_with("1,"), "{g}");
    }
}
