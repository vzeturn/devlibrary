//! RT-3590: the E-Invoice pilot script (`services/agent-hub/src/install/einvoice.ts`, RT-0164). Every
//! value is quoted into PowerShell, so each is checked against a strict charset here first; a bad value
//! answers `!what` (the Worker throws `einvoice: invalid what`). Lines end in CRLF. Values are filled in one pass and never
//! rescanned.

use super::Entry;

/// `-Replace` patterns of the Go agent (`MM-EInvoice Agent`, `MMEI-Agent`).
const GO_SERVICES: [&str; 2] = ["*MM-EInvoice*", "MMEI-Agent"];

fn only(v: &str, max: usize, ok: impl Fn(char) -> bool) -> bool {
    (1..=max).contains(&v.len()) && v.chars().all(ok)
}

/// An https origin with an optional port and plain path, no quotes, spaces or shell metacharacters.
fn base_url(v: &str) -> bool {
    let Some(r) = v.strip_prefix("https://") else {
        return false;
    };
    let host = r
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '-'))
        .unwrap_or(r.len());
    if !(1..=255).contains(&host) {
        return false;
    }
    let mut r = &r[host..];
    if let Some(p) = r.strip_prefix(':') {
        let d = p.find(|c: char| !c.is_ascii_digit()).unwrap_or(p.len());
        if !(1..=5).contains(&d) {
            return false;
        }
        r = &p[d..];
    }
    match r.strip_prefix('/') {
        None => r.is_empty(),
        Some(p) => {
            p.len() <= 200
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._~/-".contains(c))
        }
    }
}

/// `--platform-url <url> --switch [--sql-prompt]`, or `!platform URL`.
fn setup_args(url: &str, sql_prompt: bool) -> String {
    let url = url.trim_end_matches('/');
    if !base_url(url) {
        return "!platform URL".into();
    }
    format!(
        "--platform-url {url} --switch{}",
        if sql_prompt { " --sql-prompt" } else { "" }
    )
}

/// Args: hub, code, token, platform URL, sql prompt ("1"), canary ("1").
pub fn pilot(a: &[String]) -> String {
    let [hub, code, token, platform, sql, canary] = a else {
        return "!arguments".into();
    };
    let hub = hub.trim_end_matches('/');
    if !base_url(hub) {
        return "!hub URL".into();
    }
    if !only(code, 64, |c| c.is_ascii_alphanumeric() || c == '-') {
        return "!enrol code".into();
    }
    if !only(token, 128, |c| {
        c.is_ascii_alphanumeric() || c == '-' || c == '_'
    }) {
        return "!token".into();
    }
    let args = setup_args(platform, sql == "1");
    if args.starts_with('!') {
        return args;
    }
    let replace = GO_SERVICES.map(|s| format!("'{s}'")).join(",");
    let channel = if canary == "1" {
        " -Channel canary"
    } else {
        ""
    };
    let table: [Entry<'_>; 6] = [
        ("__HUB__", hub),
        ("__CODE__", code),
        ("__SETUP_ARGS__", &args),
        ("__REPLACE__", &replace),
        ("__CHANNEL__", channel),
        ("__TOKEN__", token),
    ];
    fill(TEXT, &table)
}

/// One pass over `text`: a marker is replaced by its value and the value is never scanned again, like a
/// template literal (the values are caller text, so they must not be able to name a marker).
fn fill(text: &str, table: &[Entry<'_>]) -> String {
    let mut out = String::with_capacity(text.len() + 512);
    let mut rest = text;
    while let Some(at) = rest.find("__") {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        match table.iter().find(|e| rest.starts_with(e.0)) {
            Some((m, v)) => {
                out.push_str(v);
                rest = &rest[m.len()..];
            }
            None => {
                out.push('_');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Setup arguments for `einvoice-enroll`: args are the platform URL and "1" for a SQL prompt.
pub fn args(a: &[String]) -> String {
    match a {
        [url, sql] => setup_args(url, sql == "1"),
        _ => "!arguments".into(),
    }
}

const TEXT: &str = concat!(
    "# Azolo E-Invoice: switch this PC from the MM-EInvoice agent to dl-agent\r\n",
    "$ErrorActionPreference = \"Stop\"\r\n",
    "try { [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor 3072 } catch { }\r\n",
    "$env:DL_AGENT_EINVOICE_TOKEN = '__TOKEN__'\r\n",
    "$env:DL_AGENT_SETUP_ARGS = '__SETUP_ARGS__'\r\n",
    "try {\r\n",
    "    & ([scriptblock]::Create((New-Object Net.WebClient).DownloadString('__HUB__/install.ps1'))) -Code '__CODE__' -Setup einvoice-enroll -Replace __REPLACE____CHANNEL__\r\n",
    "} finally {\r\n",
    "    Remove-Item Env:\\DL_AGENT_EINVOICE_TOKEN -ErrorAction SilentlyContinue\r\n",
    "    Remove-Item Env:\\DL_AGENT_SETUP_ARGS -ErrorAction SilentlyContinue\r\n",
    "}\r\n",
);
