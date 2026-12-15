//! RT-3590: the PowerShell installer templates of `services/agent-hub/src/install/*` and their marker
//! substitution. The Worker passes the pieces it still owns (prereq, service, demo, root-cert and
//! arrival blocks, the bench data block) as marker/value pairs; the order is the caller's, and each
//! marker is replaced everywhere before the next, exactly like the `split(m).join(v)` chain it replaces.

mod bench;
mod bench_legacy;
mod install;
mod legacy;

/// The template called `name`, or `None`.
fn template(name: &str) -> Option<&'static str> {
    Some(match name {
        "install" => install::TEXT,
        "legacy" => legacy::TEXT,
        "bench" => bench::TEXT,
        "bench_legacy" => bench_legacy::TEXT,
        _ => return None,
    })
}

/// Renders `name` with `pairs` (marker, value, marker, value, ...); an unknown name yields `""`.
pub fn render(name: &str, pairs: &[String]) -> String {
    let Some(tpl) = template(name) else {
        return String::new();
    };
    pairs
        .chunks(2)
        .filter(|p| p.len() == 2)
        .fold(tpl.to_string(), |text, p| text.replace(p[0].as_str(), &p[1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markers_are_replaced_in_order_everywhere() {
        let t = render("legacy", &["__HUB__".into(), "https://h.test".into()]);
        assert!(!t.contains("__HUB__"));
        assert!(t.contains("https://h.test"));
        assert_eq!(render("nope", &[]), "");
    }
}
