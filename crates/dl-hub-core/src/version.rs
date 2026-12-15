//! Port of `compareVersions` (`src/domain/version.ts`).

use crate::js::parse_int_or_zero;
use std::cmp::Ordering;

/// Numeric core and pre-release of `version.split('-', 2)`: the second piece only, as in JS.
fn split(v: &str) -> (Vec<f64>, Option<&str>) {
    let mut it = v.split('-');
    let core = it.next().unwrap_or("");
    (core.split('.').map(parse_int_or_zero).collect(), it.next())
}

/// Compares dotted numeric versions; a pre-release suffix sorts before its release. Returns -1, 0 or 1.
pub fn compare_versions(a: &str, b: &str) -> i32 {
    let ((pa, pre_a), (pb, pre_b)) = (split(a), split(b));
    for i in 0..pa.len().max(pb.len()) {
        let d = pa.get(i).copied().unwrap_or(0.0) - pb.get(i).copied().unwrap_or(0.0);
        // NaN (inf - inf) is "not 0" and not "< 0" in JS: it compares as 1. Same here.
        if d != 0.0 {
            return if d < 0.0 { -1 } else { 1 };
        }
    }
    match (pre_a, pre_b) {
        (None, None) => 0,
        (None, Some(_)) => 1,
        (Some(_), None) => -1,
        (Some(x), Some(y)) => match x.encode_utf16().cmp(y.encode_utf16()) {
            Ordering::Equal => 0,
            Ordering::Less => -1,
            Ordering::Greater => 1,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_like_the_ts() {
        assert_eq!(compare_versions("1.4.0", "1.10.2"), -1);
        assert_eq!(compare_versions("1.4", "1.4.0"), 0);
        assert_eq!(compare_versions("1.4.0-rc.1", "1.4.0"), -1);
        assert_eq!(compare_versions("1.4.0", "1.4.0-rc.1"), 1);
        assert_eq!(compare_versions("1.4.0-a", "1.4.0-b"), -1);
        assert_eq!(
            compare_versions("1.4.0-rc-1", "1.4.0-rc-2"),
            0,
            "only the first two pieces count"
        );
        assert_eq!(compare_versions("2.0.0", "1.9.9"), 1);
    }

    #[test]
    fn utf16_order_not_utf8() {
        // U+FF5E (BMP) vs U+1F600 (astral): UTF-16 puts the surrogate pair first, UTF-8 puts it last.
        assert_eq!(compare_versions("1-\u{1F600}", "1-\u{FF5E}"), -1);
    }
}
