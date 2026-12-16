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

/// `Math.max(a, b)`: NaN wins (`f64::max` would drop it).
pub fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.max(b)
    }
}

/// Default `Array.prototype.sort` order on strings: UTF-16 code units.
pub fn js_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// `String(n)` for the integers and exponent forms the ports print.
pub fn js_num_str(v: f64) -> String {
    if v.is_nan() {
        "NaN".into()
    } else if v.is_infinite() {
        (if v > 0.0 { "Infinity" } else { "-Infinity" }).into()
    } else if v == 0.0 {
        "0".into()
    } else if v.abs() >= 1e21 || v.abs() < 1e-6 {
        let s = format!("{v:e}");
        if s.contains("e-") {
            s
        } else {
            s.replace('e', "e+")
        }
    } else {
        v.to_string()
    }
}

/// `n.toFixed(1)`: exact ties (only odd multiples of 0.25 are exact) round up like JS, not to even.
pub fn to_fixed1(v: f64) -> String {
    if !v.is_finite() || v.abs() >= 1e21 {
        return js_num_str(v);
    }
    let a = v.abs();
    let q = a * 4.0;
    let body = if q.fract() == 0.0 && q % 2.0 == 1.0 {
        let n = (a * 10.0).trunc() + 1.0;
        format!("{}.{}", (n / 10.0).trunc(), n % 10.0)
    } else {
        format!("{a:.1}")
    };
    if v < 0.0 { format!("-{body}") } else { body }
}

/// JS `Number(text)`: trimmed, empty is 0, `0x`/`0o`/`0b` integers, `±Infinity`, decimal literals; anything else NaN.
pub fn js_to_number(text: &str) -> f64 {
    let t = text.trim_matches(is_js_ws);
    if t.is_empty() {
        return 0.0;
    }
    let radix = match t.get(..2) {
        Some("0x" | "0X") => 16,
        Some("0o" | "0O") => 8,
        Some("0b" | "0B") => 2,
        _ => 0,
    };
    if radix != 0 {
        let digits = &t[2..];
        if digits.is_empty() {
            return f64::NAN;
        }
        let mut v = 0.0_f64;
        for c in digits.chars() {
            let Some(d) = c.to_digit(radix) else {
                return f64::NAN;
            };
            v = v * f64::from(radix) + f64::from(d);
        }
        return v;
    }
    let (neg, body) = match t.as_bytes()[0] {
        b'-' => (true, &t[1..]),
        b'+' => (false, &t[1..]),
        _ => (false, t),
    };
    if body == "Infinity" {
        return if neg { f64::NEG_INFINITY } else { f64::INFINITY };
    }
    let b = body.as_bytes();
    let digits = |from: usize| b[from..].iter().take_while(|c| c.is_ascii_digit()).count();
    let int = digits(0);
    let mut end = int;
    let mut frac = 0;
    if b.get(end) == Some(&b'.') {
        frac = digits(end + 1);
        end += 1 + frac;
    }
    if int + frac == 0 {
        return f64::NAN;
    }
    if matches!(b.get(end), Some(b'e' | b'E')) {
        let mut p = end + 1;
        if matches!(b.get(p), Some(b'+' | b'-')) {
            p += 1;
        }
        let e = digits(p);
        if e == 0 {
            return f64::NAN;
        }
        end = p + e;
    }
    if end != b.len() {
        return f64::NAN;
    }
    body.parse::<f64>().map_or(f64::NAN, |v| if neg { -v } else { v })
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
