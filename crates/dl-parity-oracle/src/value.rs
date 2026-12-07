//! Cell values: SQL to JSON, canonical text for equality, a total order for sorting.

use std::cmp::Ordering;
use std::str::FromStr;

use dl_decimal::Decimal;
use dl_json::{Number, Value};

/// A SQL Server value as JSON: numbers stay numbers (decimals at their stored scale), text
/// stays untrimmed, binary is `0x` + upper-case hex, dates and GUIDs are their display text.
pub fn from_sql(v: &dl_tds::Value) -> Value {
    use dl_tds::Value as S;
    match v {
        S::Null => Value::Null,
        S::Bool(b) => Value::Bool(*b),
        S::I8(n) => Value::from(i64::from(*n)),
        S::I16(n) => Value::from(i64::from(*n)),
        S::I32(n) => Value::from(i64::from(*n)),
        S::I64(n) => Value::from(*n),
        S::F32(f) => float(f64::from(*f)),
        S::F64(f) => float(*f),
        S::Decimal(d) => decimal(*d),
        S::String(s) => Value::String(s.clone()),
        S::Bytes(b) => Value::String(hex(b)),
        S::Uuid(u) => Value::String(u.to_string()),
        S::Date(d) => Value::String(d.to_string()),
        S::Time(t) => Value::String(t.to_string()),
        S::DateTime(t) => Value::String(t.to_string()),
        S::DateTimeOffset(t) => Value::String(t.to_string()),
        other => Value::String(format!("{other:?}")),
    }
}

fn float(f: f64) -> Value {
    Number::from_f64(f).map_or_else(|| Value::String(f.to_string()), Value::Number)
}

/// A decimal as a JSON number with its exact digits.
pub fn decimal(d: Decimal) -> Value {
    Number::from_raw(&d.to_string()).map_or_else(|| Value::String(d.to_string()), Value::Number)
}

fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(2 + b.len() * 2);
    s.push_str("0x");
    for x in b {
        s.push_str(&format!("{x:02X}"));
    }
    s
}

/// The text of a JSON number.
pub fn number_text(n: &Number) -> String {
    dl_json::to_string(&Value::Number(n.clone()))
}

/// A JSON number as a decimal, when it is one.
pub fn as_decimal(v: &Value) -> Option<Decimal> {
    match v {
        Value::Number(n) => Decimal::from_str(&number_text(n)).ok(),
        _ => None,
    }
}

/// The text two equal cells share: numbers without trailing zeros, a type tag so the
/// number 1 and the text "1" differ.
pub fn canon(v: &Value) -> String {
    match v {
        Value::Null => "null".to_owned(),
        Value::Bool(b) => format!("b:{b}"),
        Value::Number(n) => match as_decimal(v) {
            Some(d) => format!("n:{}", d.normalize()),
            None => format!("n:{}", number_text(n)),
        },
        Value::String(s) => format!("s:{s}"),
        other => format!("j:{}", dl_json::to_string(other)),
    }
}

/// The cell as a report shows it (JSON text).
pub fn show(v: &Value) -> String {
    dl_json::to_string(v)
}

fn rank(v: &Value) -> u8 {
    match v {
        Value::Null => 0,
        Value::Bool(_) => 1,
        Value::Number(_) => 2,
        Value::String(_) => 3,
        Value::Array(_) => 4,
        Value::Object(_) => 5,
    }
}

/// A total order: NULL first, then booleans, numbers by value, text by code point.
pub fn cmp(a: &Value, b: &Value) -> Ordering {
    match (a, b) {
        (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
        (Value::Number(x), Value::Number(y)) => match (as_decimal(a), as_decimal(b)) {
            (Some(p), Some(q)) => p.cmp(&q),
            _ => {
                let (p, q) = (x.as_f64().unwrap_or(0.0), y.as_f64().unwrap_or(0.0));
                p.total_cmp(&q)
            }
        },
        (Value::String(x), Value::String(y)) => x.cmp(y),
        _ if rank(a) != rank(b) => rank(a).cmp(&rank(b)),
        _ => canon(a).cmp(&canon(b)),
    }
}

/// Rows ordered by the `key` columns, then by every column.
pub fn cmp_rows(key: &[usize], a: &[Value], b: &[Value]) -> Ordering {
    for &i in key {
        let o = cmp(&a[i], &b[i]);
        if o != Ordering::Equal {
            return o;
        }
    }
    for (x, y) in a.iter().zip(b) {
        let o = cmp(x, y);
        if o != Ordering::Equal {
            return o;
        }
    }
    a.len().cmp(&b.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_compare_by_value_and_canon_drops_trailing_zeros() {
        let a = decimal(Decimal::from_str("12.50").unwrap());
        let b = decimal(Decimal::from_str("12.5").unwrap());
        assert_eq!(canon(&a), canon(&b));
        assert_eq!(cmp(&Value::from(9i64), &Value::from(10i64)), Ordering::Less);
        assert_ne!(canon(&Value::from(1i64)), canon(&Value::String("1".into())));
    }

    #[test]
    fn sql_values_map_to_json() {
        assert_eq!(
            from_sql(&dl_tds::Value::Bytes(vec![0, 171])),
            Value::String("0x00AB".into())
        );
        assert_eq!(from_sql(&dl_tds::Value::Null), Value::Null);
        assert_eq!(
            show(&from_sql(&dl_tds::Value::Decimal(
                Decimal::from_str("1.230").unwrap()
            ))),
            "1.230"
        );
    }
}
