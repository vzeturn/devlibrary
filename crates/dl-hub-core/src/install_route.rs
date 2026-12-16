//! RT-3590 slice 9: the decisions of `routes/install.ts` (info, download, manifest, prereq, script origin).
//!
//! One packed op per request: the host reads D1/R2 and builds the Response, this answers what to send.
//! Answer: first line `TAG\tfield...` (the body follows the first newline), tags:
//! `B status type cache` body, `H status type cache` headers only, `R url` redirect, `O key filename type cache` R2 object,
//! `P url size filename type cache` upstream stream, `E status code extraJson` HttpError, `X` host fault (500),
//! `D` undecided: the host validates the manifest with its schema (which throws the exact 400) and asks again trusted.

use crate::call::fmt;
use crate::json::{self, Json};

const CACHE: &str = "no-cache, no-store";
const ARTIFACT_PATH: &str = "/v1/artifacts/";
const MAX_SAFE: f64 = 9_007_199_254_740_991.0;

/// The Microsoft files streamed for Windows 7 (RT-2454); `src/install/prereq.ts` pins the same values (tested).
const DOTNET48: (&str, u64, &str) = (
    "https://download.microsoft.com/download/f/3/a/f3a6af84-da23-40a5-8d1c-49cc10c8e76f/NDP48-x86-x64-AllOS-ENU.exe",
    121_346_568,
    "NDP48-x86-x64-AllOS-ENU.exe",
);
const SP1_X64: (&str, u64, &str) = (
    "http://download.windowsupdate.com/msdownload/update/software/svpk/2011/02/windows6.1-kb976932-x64_74865ef2562006e51d7f9333b4a8d45b7a749dab.exe",
    947_070_088,
    "windows6.1-KB976932-X64.exe",
);

/// Answers one request; `a[0]` is the route kind.
pub fn run(a: &[&str]) -> String {
    let g = |i: usize| a.get(i).copied().unwrap_or("");
    match g(0) {
        "info" => info(a),
        "download" => download(a),
        "manifest" => {
            if g(1) == "1" {
                format!("H\t200\tapplication/json; charset=utf-8\t{CACHE}")
            } else {
                err(404, "release_not_found")
            }
        }
        "prereq" => {
            let (url, size, file) = if g(1) == "dotnet48" {
                DOTNET48
            } else {
                SP1_X64
            };
            format!("P\t{url}\t{size}\t{file}\tapplication/octet-stream\t{CACHE}")
        }
        "origin" => {
            if g(1).starts_with("http") {
                format!("H\t200\ttext/plain; charset=utf-8\t{CACHE}")
            } else {
                err(400, "bad_origin")
            }
        }
        _ => "D".into(),
    }
}

fn err(status: u16, code: &str) -> String {
    format!("E\t{status}\t{code}\t{{}}")
}

struct Art {
    target: String,
    url: String,
    sha256: String,
    size: f64,
}

struct Man {
    version: String,
    arts: Vec<Art>,
}

fn version_ok(s: &str) -> bool {
    let (core, pre) = match s.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (s, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        && pre.is_none_or(|p| {
            !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        })
}

fn safe_int(v: &Json) -> Option<f64> {
    match v {
        Json::Num(n) if n.fract() == 0.0 && n.abs() <= MAX_SAFE => Some(*n),
        _ => None,
    }
}

/// A string with no lone-surrogate stand-in (the reader cannot tell it from a real U+FFFD).
fn text(v: &Json) -> Option<&str> {
    match v {
        Json::Str(s) if !s.contains('\u{FFFD}') => Some(s),
        _ => None,
    }
}

fn unique(kv: &[(String, Json)]) -> bool {
    kv.iter()
        .enumerate()
        .all(|(i, (k, _))| kv[..i].iter().all(|(o, _)| o != k))
}

/// The simple URL shapes only (`http(s)://host[:port][/?#...]`); anything else waits for the host's check.
fn simple_url(u: &str) -> bool {
    split_url(u).is_some_and(|(_, _, _, rest)| !rest.bytes().any(|b| b <= b' ' || b == 0x7f))
}

/// `(scheme, host, port, rest)` of an http(s) URL; the scheme and host lower-cased.
fn split_url(u: &str) -> Option<(String, String, Option<u32>, &str)> {
    let (scheme, after) = if u.len() >= 8 && u[..8].eq_ignore_ascii_case("https://") {
        ("https", &u[8..])
    } else if u.len() >= 7 && u[..7].eq_ignore_ascii_case("http://") {
        ("http", &u[7..])
    } else {
        return None;
    };
    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
    let (auth, rest) = after.split_at(end);
    let (host, port) = match auth.split_once(':') {
        Some((h, p)) => {
            if p.is_empty() || p.len() > 5 || !p.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let n: u32 = p.parse().ok()?;
            if n > 65535 {
                return None;
            }
            (h, Some(n))
        }
        None => (auth, None),
    };
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
    {
        return None;
    }
    Some((scheme.into(), host.to_ascii_lowercase(), port, rest))
}

/// The schema of `domain/schemas.ts` `manifest`; `None` when it fails (or cannot be told), the host then validates.
fn parse(manifest: &str, trust: bool) -> Option<Man> {
    let root = json::parse(manifest)?;
    let Json::Obj(kv) = &root else { return None };
    if !unique(kv) {
        return None;
    }
    let product = text(root.get("product")?)?;
    let n = product.encode_utf16().count();
    if !(1..=100).contains(&n) {
        return None;
    }
    if let Some(k) = root.get("kind") {
        if !matches!(text(k)?, "payload" | "content" | "launcher") {
            return None;
        }
    }
    if !matches!(text(root.get("channel")?)?, "canary" | "stable") {
        return None;
    }
    let version = text(root.get("version")?)?;
    if !version_ok(version) || safe_int(root.get("published_at")?)? <= 0.0 {
        return None;
    }
    if !(0.0..=100.0).contains(&safe_int(root.get("rollout_percent")?)?) {
        return None;
    }
    match root.get("min_version")? {
        Json::Null => {}
        v => {
            if !version_ok(text(v)?) {
                return None;
            }
        }
    }
    if !matches!(root.get("allow_downgrade")?, Json::Bool(_)) {
        return None;
    }
    for k in ["urgent", "required"] {
        if let Some(v) = root.get(k) {
            if !matches!(v, Json::Bool(_)) {
                return None;
            }
        }
    }
    if let Some(v) = root.get("notes") {
        text(v)?;
    }
    let Json::Arr(items) = root.get("artifacts")? else {
        return None;
    };
    if items.is_empty() {
        return None;
    }
    let mut arts = Vec::new();
    for it in items {
        let Json::Obj(akv) = it else { return None };
        if !unique(akv) {
            return None;
        }
        let target = text(it.get("target")?)?;
        let url = text(it.get("url")?)?;
        let sha = text(it.get("sha256")?)?;
        let sz = safe_int(it.get("size")?)?;
        if target.is_empty()
            || sz <= 0.0
            || sha.len() != 64
            || !sha
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return None;
        }
        if !trust && !simple_url(url) {
            return None;
        }
        arts.push(Art {
            target: target.into(),
            url: url.into(),
            sha256: sha.into(),
            size: sz,
        });
    }
    for k in ["key_id", "signature"] {
        if text(root.get(k)?)?.is_empty() {
            return None;
        }
    }
    Some(Man {
        version: version.into(),
        arts,
    })
}

fn json_str(s: &str) -> String {
    let mut o = String::from('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 || c == '\u{7f}' => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// The manifest and its artifact for `target`, or the answer to send instead.
fn artifact(manifest: &str, target: &str, trust: bool) -> Result<(Man, usize), String> {
    let m = parse(manifest, trust).ok_or_else(|| "D".to_string())?;
    match m.arts.iter().position(|x| x.target == target) {
        Some(i) => Ok((m, i)),
        None => {
            let list: Vec<String> = m.arts.iter().map(|x| json_str(&x.target)).collect();
            Err(format!(
                "E\t404\tno_artifact\t{{\"target\":{},\"available\":[{}]}}",
                json_str(target),
                list.join(",")
            ))
        }
    }
}

/// `info`: product, target, now, pinned(1/0), found(1/0), row channel, manifest, trusted(1/0).
fn info(a: &[&str]) -> String {
    let g = |i: usize| a.get(i).copied().unwrap_or("");
    if g(5) != "1" {
        return err(
            404,
            if g(4) == "1" {
                "release_not_found"
            } else {
                "no_release"
            },
        );
    }
    let (m, i) = match artifact(g(7), g(2), g(8) == "1") {
        Ok(v) => v,
        Err(e) => return e,
    };
    let art = &m.arts[i];
    let (product, target, at) = (g(1), g(2), g(6));
    format!(
        "B\t200\ttext/plain; charset=utf-8\t{CACHE}\nproduct={product}\nchannel={at}\nversion={v}\ntarget={target}\nsha256={sha}\nsize={size}\nserver_time={now}\ndownload=/install/download/{product}/{at}/{v}/{target}\n",
        v = m.version,
        sha = art.sha256,
        size = fmt(art.size),
        now = g(3),
    )
}

/// `download`: origin, product, version, target, found(1/0), manifest, trusted(1/0).
fn download(a: &[&str]) -> String {
    let g = |i: usize| a.get(i).copied().unwrap_or("");
    if g(5) != "1" {
        return err(404, "release_not_found");
    }
    let (m, i) = match artifact(g(6), g(4), g(7) == "1") {
        Ok(v) => v,
        Err(e) => return e,
    };
    let url = &m.arts[i].url;
    let Some((scheme, host, port, rest)) = split_url(url) else {
        let low = url.to_ascii_lowercase();
        // A valid URL of another scheme never has this hub's origin; `https:/x` style forms are not decided here.
        return if low.starts_with("http:") || low.starts_with("https:") {
            "D".into()
        } else {
            format!("R\t{url}")
        };
    };
    let default = if scheme == "https" { 443 } else { 80 };
    let origin = match port {
        Some(p) if p != default => format!("{scheme}://{host}:{p}"),
        _ => format!("{scheme}://{host}"),
    };
    let path = &rest[..rest.find(['?', '#']).unwrap_or(rest.len())];
    let path = if path.is_empty() { "/" } else { path };
    if path.bytes().any(|b| b == b'\\' || b <= b' ' || b == 0x7f)
        || path.split('/').any(is_dot_segment)
    {
        return "D".into();
    }
    if origin != g(1) || !path.starts_with(ARTIFACT_PATH) {
        return format!("R\t{url}");
    }
    match decode(&path[ARTIFACT_PATH.len()..]) {
        Some(key) if !key.contains(['\t', '\n', '\r']) => format!("O\t{key}\t{}.exe\tapplication/octet-stream\t{CACHE}", g(2)),
        Some(_) => "E\t404\tartifact_not_found\t{}".into(),
        None => "X".into(),
    }
}

fn is_dot_segment(s: &str) -> bool {
    matches!(
        s.to_ascii_lowercase().as_str(),
        "." | ".." | "%2e" | ".%2e" | "%2e." | "%2e%2e"
    )
}

/// `decodeURIComponent`; `None` where it throws.
fn decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = s.get(i + 1..i + 3)?;
            if !h.bytes().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            out.push(u8::from_str_radix(h, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The TypeScript install script block pins the same Microsoft files (`src/install/prereq.ts`).
    #[test]
    fn the_prereq_files_match_the_script_block_pins() {
        let ts = include_str!("../../../services/agent-hub/src/install/prereq.ts");
        for (url, size, _) in [DOTNET48, SP1_X64] {
            assert!(ts.contains(url), "{url}");
            assert!(ts.contains(&format!("size: {size}")) || ts.contains(&fmt(size as f64)), "{size}");
        }
    }

    const SHA: &str = "abababababababababababababababababababababababababababababababab";

    fn man(url: &str) -> String {
        format!(
            "{{\"product\":\"dl-agent\",\"channel\":\"canary\",\"version\":\"1.2.3\",\"published_at\":5,\"rollout_percent\":100,\"min_version\":null,\"allow_downgrade\":false,\"artifacts\":[{{\"target\":\"windows-x86_64\",\"url\":\"{url}\",\"sha256\":\"{SHA}\",\"size\":123}}],\"key_id\":\"k\",\"signature\":\"s\"}}"
        )
    }

    #[test]
    fn info_lists_the_build_or_says_what_is_missing() {
        let m = man("https://dl.test/a.exe");
        let out = run(&[
            "info",
            "dl-agent",
            "windows-x86_64",
            "99",
            "0",
            "1",
            "canary",
            &m,
            "0",
        ]);
        assert!(out.starts_with("B\t200\ttext/plain; charset=utf-8\tno-cache, no-store\nproduct=dl-agent\nchannel=canary\nversion=1.2.3\n"));
        assert!(out.ends_with("size=123\nserver_time=99\ndownload=/install/download/dl-agent/canary/1.2.3/windows-x86_64\n"));
        assert_eq!(
            run(&["info", "p", "t", "1", "0", "0", "canary", "", "0"]),
            "E\t404\tno_release\t{}"
        );
        assert_eq!(
            run(&["info", "p", "t", "1", "1", "0", "canary", "", "0"]),
            "E\t404\trelease_not_found\t{}"
        );
        assert_eq!(
            run(&["info", "p", "linux-arm", "1", "0", "1", "canary", &m, "0"]),
            "E\t404\tno_artifact\t{\"target\":\"linux-arm\",\"available\":[\"windows-x86_64\"]}"
        );
    }

    #[test]
    fn an_unreadable_manifest_is_left_to_the_schema() {
        assert_eq!(
            run(&["info", "p", "t", "1", "0", "1", "canary", "{nope", "0"]),
            "D"
        );
        assert_eq!(
            run(&[
                "info",
                "p",
                "t",
                "1",
                "0",
                "1",
                "canary",
                &man("not a url"),
                "0"
            ]),
            "D"
        );
        assert_eq!(
            run(&[
                "info",
                "p",
                "t",
                "1",
                "0",
                "1",
                "canary",
                &man("https://x:99999/"),
                "1"
            ])[..1],
            *"E"
        );
    }

    #[test]
    fn download_streams_this_hub_and_redirects_the_rest() {
        let hub = "https://hub.test";
        let own = man("https://hub.test/v1/artifacts/dl-agent/1.2.3/a%20b/x.exe");
        assert_eq!(
            run(&[
                "download",
                hub,
                "dl-agent",
                "1.2.3",
                "windows-x86_64",
                "1",
                &own,
                "0"
            ]),
            "O\tdl-agent/1.2.3/a b/x.exe\tdl-agent.exe\tapplication/octet-stream\tno-cache, no-store"
        );
        for bad in ["k%09x", "k%0Ax", "k%0Dx"] {
            let m = man(&format!("https://hub.test/v1/artifacts/{bad}"));
            let args = ["download", hub, "p", "1.2.3", "windows-x86_64", "1", &m, "0"];
            assert_eq!(run(&args), "E\t404\tartifact_not_found\t{}", "{bad}");
        }
        let far = man("https://dl.test/a.exe?x=1#f");
        assert_eq!(
            run(&[
                "download",
                hub,
                "p",
                "1.2.3",
                "windows-x86_64",
                "1",
                &far,
                "0"
            ]),
            "R\thttps://dl.test/a.exe?x=1#f"
        );
        let other = man("https://HUB.test:443/other/x");
        assert_eq!(
            run(&[
                "download",
                hub,
                "p",
                "1.2.3",
                "windows-x86_64",
                "1",
                &other,
                "0"
            ]),
            "R\thttps://HUB.test:443/other/x"
        );
        let dots = man("https://hub.test/v1/artifacts/../x");
        assert_eq!(
            run(&[
                "download",
                hub,
                "p",
                "1.2.3",
                "windows-x86_64",
                "1",
                &dots,
                "0"
            ]),
            "D"
        );
        let bad = man("https://hub.test/v1/artifacts/%E0%A4%A");
        assert_eq!(
            run(&[
                "download",
                hub,
                "p",
                "1.2.3",
                "windows-x86_64",
                "1",
                &bad,
                "0"
            ]),
            "X"
        );
        assert_eq!(
            run(&[
                "download",
                hub,
                "p",
                "1.2.3",
                "windows-x86_64",
                "0",
                "",
                "0"
            ]),
            "E\t404\trelease_not_found\t{}"
        );
    }

    #[test]
    fn manifest_prereq_and_origin_answers() {
        assert!(run(&["manifest", "1"]).starts_with("H\t200\tapplication/json"));
        assert_eq!(run(&["manifest", "0"]), "E\t404\trelease_not_found\t{}");
        assert!(run(&["prereq", "dotnet48"]).contains("NDP48-x86-x64-AllOS-ENU.exe"));
        assert!(run(&["prereq", "sp1"]).contains("windows6.1-KB976932-X64.exe"));
        assert!(run(&["origin", "http://x"]).starts_with("H\t200"));
        assert_eq!(run(&["origin", "null"]), "E\t400\tbad_origin\t{}");
    }
}
