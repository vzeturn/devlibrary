//! RT-3590: the PowerShell installer templates of `services/agent-hub/src/install/*` and their marker
//! substitution. The Worker passes the pieces it still owns (prereq, service, demo, root-cert and
//! arrival blocks, the bench data block) as marker/value pairs; the order is the caller's, and each
//! marker is replaced everywhere before the next, exactly like the `split(m).join(v)` chain it replaces.

mod arrival;
mod bench;
mod bench_legacy;
mod demo;
mod einvoice;
mod install;
mod legacy;
mod prereq;
mod root_certs;
mod service;
mod uninstall;

/// The template called `name`, or `None`.
fn template(name: &str) -> Option<&'static str> {
    Some(match name {
        "install" => install::TEXT,
        "legacy" => legacy::TEXT,
        "bench" => bench::TEXT,
        "bench_legacy" => bench_legacy::TEXT,
        "prereq" => prereq::TEXT,
        "service" => service::TEXT,
        "demo" => demo::TEXT,
        "arrival" => arrival::TEXT,
        "root_certs" => root_certs::TEXT,
        "uninstall" => uninstall::TEXT,
        _ => return None,
    })
}

/// One substitution: the marker and its value.
type Entry<'a> = (&'a str, &'a str);

/// Writes `text` to `out` with each marker of `table` replaced, in one pass (the texts are ~100 KB and a
/// `str::replace` per marker copied them once per marker). The first matching entry wins and its value
/// is expanded with the entries after it only, which is exactly what a chain of replaces does.
fn expand(text: &str, table: &[Entry<'_>], out: &mut String) {
    let mut last = 0;
    let mut from = 0;
    while let Some(off) = text[from..].find("__") {
        let at = from + off;
        match table
            .iter()
            .position(|e| !e.0.is_empty() && text[at..].starts_with(e.0))
        {
            Some(i) => {
                let (marker, value) = table[i];
                out.push_str(&text[last..at]);
                expand(value, &table[i + 1..], out);
                last = at + marker.len();
                from = last;
            }
            None => from = at + 1,
        }
    }
    out.push_str(&text[last..]);
}

/// Renders `name` with `pairs` (marker, value, marker, value, ...); an unknown name yields `""`.
/// `install_full` also splices the prereq, root-cert, service, demo and arrival blocks (the arrival one
/// only when `pairs` does not carry `__ARRIVAL_SQL__`), like the TS `installScript` chain it replaces.
pub fn render(name: &str, pairs: &[String]) -> String {
    match name {
        "einvoice_pilot" => return einvoice::pilot(pairs),
        "einvoice_args" => return einvoice::args(pairs),
        _ => {}
    }
    let (tpl, blocks): (&str, Vec<Entry<'_>>) = if name == "install_full" {
        let own = pairs
            .chunks(2)
            .any(|p| p.len() == 2 && p[0] == "__ARRIVAL_SQL__");
        let mut b: Vec<Entry<'_>> = vec![
            ("__PREREQ_BLOCK__", prereq::TEXT),
            ("__ROOT_CERTS_BLOCK__", root_certs::TEXT),
            ("__SERVICE_BLOCK__", service::TEXT),
            ("__DEMO_BLOCK__", demo::TEXT),
        ];
        if !own {
            b.push(("__ARRIVAL_SQL__", arrival::TEXT));
        }
        (install::TEXT, b)
    } else if let Some(tpl) = template(name) {
        (tpl, Vec::new())
    } else {
        return String::new();
    };
    let mut table = blocks;
    table.extend(
        pairs
            .chunks(2)
            .filter(|p| p.len() == 2)
            .map(|p| (p[0].as_str(), p[1].as_str())),
    );
    let mut out = String::with_capacity(tpl.len() + 262144);
    expand(tpl, &table, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_full_splices_blocks_and_honours_an_arrival_override() {
        let pairs = |extra: &[&str]| -> Vec<String> {
            let mut v: Vec<String> = ["__HUB__", "https://h.test"]
                .iter()
                .map(|s| s.to_string())
                .collect();
            v.extend(extra.iter().map(|s| s.to_string()));
            v
        };
        let t = render("install_full", &pairs(&[]));
        assert!(
            !t.contains("__PREREQ_BLOCK__")
                && !t.contains("__SERVICE_BLOCK__")
                && !t.contains("__ARRIVAL_SQL__")
        );
        assert!(t.contains("Get-ArrivalLegacySql"));
        let o = render("install_full", &pairs(&["__ARRIVAL_SQL__", "ARR-OVERRIDE"]));
        assert!(o.contains("ARR-OVERRIDE") && !o.contains("__ARRIVAL_SQL__"));
    }

    #[test]
    fn einvoice_pilot_validates_and_fills_with_crlf() {
        let v = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let ok = [
            "https://h.test/",
            "AB-1",
            "t__HUB__",
            "https://e.test",
            "1",
            "1",
        ];
        let t = render("einvoice_pilot", &v(&ok));
        assert!(t.contains("-Replace '*MM-EInvoice*','MMEI-Agent' -Channel canary\r\n"));
        assert!(t.contains("TOKEN = 't__HUB__'") && t.contains("--switch --sql-prompt'"));
        for (i, bad) in [
            (0, "http://h.test"),
            (1, "a b"),
            (2, "t'"),
            (3, "https://e.test/a b"),
        ] {
            let mut a = ok;
            a[i] = bad;
            assert!(render("einvoice_pilot", &v(&a)).starts_with('!'), "{bad}");
        }
        let mut a = ok;
        a[0] = "https://h.test/__CODE__";
        a[3] = "https://e.test/__TOKEN__";
        let t = render("einvoice_pilot", &v(&a));
        assert!(t.contains("'https://h.test/__CODE__/install.ps1'"));
        assert!(t.contains("--platform-url https://e.test/__TOKEN__ "));
        assert_eq!(
            render("einvoice_args", &v(&["https://e.test/", ""])),
            "--platform-url https://e.test --switch"
        );
    }

    #[test]
    fn markers_are_replaced_in_order_everywhere() {
        let t = render("legacy", &["__HUB__".into(), "https://h.test".into()]);
        assert!(!t.contains("__HUB__"));
        assert!(t.contains("https://h.test"));
        assert_eq!(render("nope", &[]), "");
    }
}
