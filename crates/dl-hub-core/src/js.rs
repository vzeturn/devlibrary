//! The few JavaScript built-ins the ports must mimic exactly.

/// JS `WhiteSpace | LineTerminator` (what `String.prototype.trim`, `\s` and `parseInt` skip).
pub fn is_js_ws(c: char) -> bool {
    matches!(
        c,
        '\u{9}'..='\u{d}'
            | ' '
            | '\u{a0}'
            | '\u{1680}'
            | '\u{2000}'..='\u{200a}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{202f}'
            | '\u{205f}'
            | '\u{3000}'
            | '\u{feff}'
    )
}

/// `Number.parseInt(s, 10) || 0`: NaN and zero (also -0) become 0.
pub fn parse_int_or_zero(s: &str) -> f64 {
    let t = s.trim_start_matches(is_js_ws);
    let (neg, rest) = match t.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    let n = rest.bytes().take_while(u8::is_ascii_digit).count();
    if n == 0 {
        return 0.0;
    }
    let v: f64 = rest[..n].parse().unwrap_or(0.0);
    if v == 0.0 {
        0.0
    } else if neg {
        -v
    } else {
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_int_matches_js() {
        assert_eq!(parse_int_or_zero("12abc"), 12.0);
        assert_eq!(parse_int_or_zero("  -7"), -7.0);
        assert_eq!(parse_int_or_zero("+3"), 3.0);
        assert_eq!(parse_int_or_zero("abc"), 0.0);
        assert_eq!(parse_int_or_zero("-0"), 0.0);
        assert_eq!(parse_int_or_zero("0x1f"), 0.0);
        assert!(parse_int_or_zero(&"9".repeat(400)).is_infinite());
    }
}
