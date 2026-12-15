//! MCP / hub reply decoding.

use dl_json::Value;

use crate::Error;

/// The text of the first content item of a JSON-RPC reply (plain JSON or one SSE `data:` line).
pub(crate) fn reply_text(raw: &str) -> Result<String, Error> {
    let mut body = raw.trim();
    if !body.starts_with('{')
        && let Some(i) = body.find("data:")
    {
        body = body[i + 5..].trim();
        if let Some(j) = body.find('\n') {
            body = body[..j].trim();
        }
    }
    let v = dl_json::parse(body).map_err(|e| Error::Protocol(e.to_string()))?;
    if let Some(m) = v.pointer("/error/message").and_then(Value::as_str) {
        return Err(Error::Hub(m.to_owned()));
    }
    let text = v
        .pointer("/result/content/0/text")
        .and_then(Value::as_str)
        .unwrap_or("null")
        .to_owned();
    if v.pointer("/result/isError")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Err(Error::Hub(text));
    }
    Ok(text)
}

/// A paged reply `{part, next_cursor}`: the part and the next cursor (None on the last page).
pub(crate) fn page_of(text: &str) -> Option<(String, Option<String>)> {
    let v = dl_json::parse(text).ok()?;
    let part = v.get("part")?.as_str()?.to_owned();
    let cursor = v
        .get("next_cursor")
        .and_then(Value::as_str)
        .filter(|c| !c.is_empty())
        .map(str::to_owned);
    Some((part, cursor))
}

/// Strips the `{"result": X}` envelope the hub puts around a return value.
pub(crate) fn unwrap_result(v: Value) -> Value {
    match v {
        Value::Object(mut m) if m.len() == 1 && m.contains_key("result") => {
            m.remove("result").unwrap_or_default()
        }
        other => other,
    }
}
