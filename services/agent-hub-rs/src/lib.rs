//! RT-3590 spike (ADR 0021): the agent-hub Worker in Rust (workers-rs), deciding through `dl-hub-core` natively.
//! Spiked: edge preamble (/healthz, fallback gate), /install.ps1, /uninstall.ps1, the D1-backed
//! /install/manifest route and the unauthenticated /rt/v1 -> 403 path. Everything else answers 404 like an unknown TS route.
use worker::*;

mod spike_data;

const INSTALL: u32 = 18;
const DEMO: u32 = 20;

/// The wasm ABI request frame (`len,len,...\n` then the arguments), built for the native `call_op`.
fn frame(args: &[&str]) -> Vec<u8> {
    let lens: Vec<String> = args.iter().map(|a| a.len().to_string()).collect();
    let mut out = format!("{}\n", lens.join(",")).into_bytes();
    for a in args {
        out.extend_from_slice(a.as_bytes());
    }
    out
}

fn demo(args: &[&str]) -> String {
    dl_hub_core::call_op(DEMO, &frame(args))
}

/// `decide` of the TS `wasm/installRoute.ts`: one install route decision, packed like `callPacked`.
fn install(parts: &[&str]) -> String {
    let mut all: Vec<&str> = parts.to_vec();
    all.push("0");
    dl_hub_core::call_op(INSTALL, &frame(&[&format!("{}\x1f{}", all.len(), all.join("\x1f"))]))
}

fn json(status: u16, body: &str) -> Result<Response> {
    let h = Headers::new();
    h.set("Content-Type", "application/json")?;
    Ok(Response::ok(body)?.with_headers(h).with_status(status))
}

/// A decision answer (`H status type cache` + body, or `E status code extra`) as a Response.
fn answer(out: &str, body: Option<&str>) -> Result<Response> {
    let (head, rest) = out.split_once('\n').unwrap_or((out, ""));
    let f: Vec<&str> = head.split('\t').collect();
    match f.first().copied() {
        Some("H") => {
            let h = Headers::new();
            h.set("Content-Type", f.get(2).copied().unwrap_or(""))?;
            h.set("Cache-Control", f.get(3).copied().unwrap_or(""))?;
            let status = f.get(1).and_then(|s| s.parse().ok()).unwrap_or(200);
            Ok(Response::ok(body.unwrap_or(rest))?.with_headers(h).with_status(status))
        }
        Some("E") => {
            let status = f.get(1).and_then(|s| s.parse().ok()).unwrap_or(500);
            let code = f.get(2).copied().unwrap_or("");
            let extra = f.get(3).copied().unwrap_or("{}");
            let tail = extra.strip_prefix('{').filter(|t| *t != "}").map(|t| format!(",{t}")).unwrap_or_else(|| "}".into());
            json(status, &format!("{{\"error\":\"{code}\"{tail}"))
        }
        _ => Response::error("install route undecided", 500),
    }
}

fn install_script(origin: &str, hubs: &[String]) -> String {
    let (names_text, _) = (demo(&["select", "0"]), ());
    let names: Vec<&str> = if names_text.is_empty() { Vec::new() } else { names_text.split('\n').collect() };
    let mut ps_args = vec!["ps"];
    ps_args.extend(names);
    let demo_ps = demo(&ps_args);
    let hubs = hubs.join(",");
    let mut pairs: Vec<String> = spike_data::PREREQ_PAIRS.iter().map(|s| (*s).to_string()).collect();
    for (k, v) in [("__ROOT_CERTS__", spike_data::ROOT_CERT_ROWS), ("__DEMO_MODULES__", demo_ps.as_str()), ("__HUBS__", hubs.as_str()), ("__HUB__", origin)] {
        pairs.push(k.into());
        pairs.push(v.into());
    }
    dl_hub_core::scripts::render("install_full", &pairs)
}

async fn manifest(env: &Env, product: &str, channel: &str, version: &str) -> Result<Response> {
    let row = env
        .d1("DB")?
        .prepare("SELECT * FROM releases WHERE product = ?1 AND version = ?2 AND channel = ?3")
        .bind(&[product.into(), version.into(), channel.into()])?
        .first::<serde_json::Value>(None)
        .await?;
    let text = row.as_ref().and_then(|r| r.get("manifest")).and_then(|m| m.as_str()).unwrap_or("");
    let found = if row.is_some() { "1" } else { "0" };
    answer(&install(&["manifest", found]), Some(text))
}

async fn route(req: Request, env: Env) -> Result<Response> {
    let url = req.url()?;
    let method = req.method().to_string();
    let hubs_var = env.var("HUB_URLS").map(|v| v.to_string()).unwrap_or_default();
    match dl_hub_core::edge::decide(&method, url.as_str(), &hubs_var) {
        dl_hub_core::edge::Edge::Json(status, body) => return json(status, body),
        dl_hub_core::edge::Edge::Pass => {}
    }
    let path = url.path();
    let origin = url.origin().ascii_serialization();
    let get = method == "GET";
    if get && (path == "/install.ps1" || path == "/uninstall.ps1") {
        let body = if path == "/install.ps1" {
            install_script(&origin, &dl_hub_core::edge::hub_urls(&hubs_var))
        } else {
            dl_hub_core::scripts::render("uninstall", &["__HUB__".to_string(), origin.clone()])
        };
        return answer(&install(&["origin", &origin]), Some(&body));
    }
    if get && let Some(rest) = path.strip_prefix("/install/manifest/") {
        let seg: Vec<&str> = rest.split('/').collect();
        if let [product, channel, version] = seg[..] {
            return manifest(&env, product, channel, version).await;
        }
    }
    if path == "/rt/v1" || path.starts_with("/rt/v1/") {
        // The spike stops at the first gate of the TS rtRoutes: no Access JWT -> 403 access_required (JWT verification is not ported).
        if req.headers().get("Cf-Access-Jwt-Assertion")?.is_none() {
            return json(403, "{\"error\":\"access_required\"}");
        }
        return json(501, "{\"error\":\"spike_not_ported\"}");
    }
    json(404, "{\"error\":\"not_found\"}")
}

#[event(fetch)]
async fn fetch(req: Request, env: Env, _ctx: Context) -> Result<Response> {
    route(req, env).await
}
