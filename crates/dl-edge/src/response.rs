//! Responses and their serialization (RFC 9112 section 4 and 6).

use dl_http::{Headers, StatusCode};
use dl_time::OffsetDateTime;

/// A response returned by a [`Handler`](crate::Handler).
///
/// The server owns the framing and safety headers: `Content-Length`, `Transfer-Encoding`,
/// `Connection` and `Date` set by a handler are dropped, and `Cache-Control: no-store` is
/// always sent. `Access-Control-*` headers set by a handler are dropped too: only the CORS
/// policy of the server (one app origin) decides them.
#[derive(Debug, Clone)]
pub struct Response {
    /// The status. 1xx codes are not allowed from a handler (answered as 500).
    pub status: StatusCode,
    /// The header fields.
    pub headers: Headers,
    /// The body; not sent for `HEAD`, `204` and `304`.
    pub body: Vec<u8>,
}

impl Response {
    /// An empty response with `status`.
    pub fn new(status: StatusCode) -> Response {
        Response {
            status,
            headers: Headers::new(),
            body: Vec::new(),
        }
    }

    /// A response with `status` (a code in `100..=999`; anything else becomes 500) and a
    /// JSON body.
    pub fn json(status: u16, body: impl Into<Vec<u8>>) -> Response {
        Response::with_type(status, "application/json", body)
    }

    /// A response with `status` and a UTF-8 text body.
    pub fn text(status: u16, body: impl Into<Vec<u8>>) -> Response {
        Response::with_type(status, "text/plain; charset=utf-8", body)
    }

    fn with_type(status: u16, content_type: &str, body: impl Into<Vec<u8>>) -> Response {
        let mut r = Response::new(status_code(status));
        r.set("Content-Type", content_type);
        r.body = body.into();
        r
    }

    /// Adds a header field.
    ///
    /// # Errors
    /// [`dl_http::Error::InvalidHeader`] for a bad name or a value with control characters.
    pub fn with_header(mut self, name: &str, value: &str) -> Result<Response, dl_http::Error> {
        self.headers.append(name, value)?;
        Ok(self)
    }

    /// The server's own error body: `{"ok":false,"error":"<code>"}`. `code` is a static
    /// lower-case token, never peer input.
    pub(crate) fn error(status: u16, code: &str) -> Response {
        Response::json(status, format!("{{\"ok\":false,\"error\":\"{code}\"}}"))
    }

    /// Sets (replacing) a header whose name and value are constants of this crate.
    pub(crate) fn set(&mut self, name: &str, value: &str) {
        // Both arguments are crate constants or validated config; a failure would be a bug
        // in this crate, and dropping the header is the safe outcome for a response.
        if self.headers.insert(name, value).is_err() {
            self.headers.remove(name);
        }
    }

    /// Removes every `Access-Control-*` header (a handler must not widen the CORS policy).
    pub(crate) fn strip_cors(&mut self) {
        let names: Vec<String> = self
            .headers
            .iter()
            .filter(|(n, _)| n.to_ascii_lowercase().starts_with("access-control-"))
            .map(|(n, _)| n.to_owned())
            .collect();
        for name in names {
            self.headers.remove(&name);
        }
    }

    /// Serializes status line, headers and (unless `head_only` or the status forbids one)
    /// the body.
    pub(crate) fn to_bytes(&self, head_only: bool, keep_alive: bool) -> Vec<u8> {
        let code = self.status.as_u16();
        let bodiless = code == 204 || code == 304 || (100..200).contains(&code);
        let mut out = Vec::with_capacity(256 + self.body.len());
        out.extend_from_slice(format!("HTTP/1.1 {code} {}\r\n", reason(code)).as_bytes());
        for (name, value) in self.headers.iter() {
            let ours = [
                "content-length",
                "transfer-encoding",
                "connection",
                "date",
                "cache-control",
            ];
            if ours.iter().any(|o| name.eq_ignore_ascii_case(o)) {
                continue;
            }
            push_field(&mut out, name, value);
        }
        push_field(&mut out, "Cache-Control", "no-store");
        push_field(&mut out, "X-Content-Type-Options", "nosniff");
        push_field(&mut out, "Date", &OffsetDateTime::now_utc().to_http_date());
        push_field(
            &mut out,
            "Connection",
            if keep_alive { "keep-alive" } else { "close" },
        );
        if !bodiless {
            push_field(&mut out, "Content-Length", &self.body.len().to_string());
        }
        out.extend_from_slice(b"\r\n");
        if !head_only && !bodiless {
            out.extend_from_slice(&self.body);
        }
        out
    }
}

fn push_field(out: &mut Vec<u8>, name: &str, value: &str) {
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(b": ");
    out.extend_from_slice(value.as_bytes());
    out.extend_from_slice(b"\r\n");
}

/// A status code from a number; out of range becomes 500.
pub(crate) fn status_code(code: u16) -> StatusCode {
    StatusCode::new(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR)
}

/// Reason phrases of the statuses this server sends (RFC 9110 section 15 and RFC 6585);
/// other codes get an empty phrase, which the grammar allows.
pub(crate) fn reason(code: u16) -> &'static str {
    match code {
        100 => "Continue",
        101 => "Switching Protocols",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        413 => "Content Too Large",
        414 => "URI Too Long",
        417 => "Expectation Failed",
        421 => "Misdirected Request",
        422 => "Unprocessable Content",
        426 => "Upgrade Required",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        505 => "HTTP Version Not Supported",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(bytes: &[u8]) -> String {
        String::from_utf8(bytes.to_vec()).unwrap()
    }

    #[test]
    fn framing_is_ours() {
        let r = Response::json(200, "{}")
            .with_header("Content-Length", "999")
            .unwrap()
            .with_header("Connection", "upgrade")
            .unwrap()
            .with_header("Cache-Control", "max-age=60")
            .unwrap()
            .with_header("X-A", "b")
            .unwrap();
        let s = text(&r.to_bytes(false, true));
        assert!(s.starts_with("HTTP/1.1 200 OK\r\n"), "{s}");
        assert!(s.contains("Content-Length: 2\r\n"));
        assert!(!s.contains("999") && !s.contains("upgrade") && !s.contains("max-age"));
        assert!(s.contains("Cache-Control: no-store\r\n"));
        assert!(s.contains("Connection: keep-alive\r\n"));
        assert!(s.contains("X-A: b\r\n"));
        assert!(s.contains("Date: "));
        assert!(s.ends_with("\r\n\r\n{}"));
    }

    #[test]
    fn head_and_bodiless_statuses() {
        let r = Response::json(200, "abc");
        let s = text(&r.to_bytes(true, false));
        assert!(s.contains("Content-Length: 3\r\n") && s.contains("Connection: close\r\n"));
        assert!(s.ends_with("\r\n\r\n"));
        let r = Response::json(204, "ignored");
        let s = text(&r.to_bytes(false, true));
        assert!(
            !s.contains("Content-Length") && s.ends_with("\r\n\r\n"),
            "{s}"
        );
    }

    #[test]
    fn out_of_range_status_is_500() {
        assert_eq!(Response::json(42, "").status.as_u16(), 500);
        assert_eq!(Response::json(1000, "").status.as_u16(), 500);
    }

    #[test]
    fn error_body() {
        let r = Response::error(421, "host_mismatch");
        assert_eq!(text(&r.body), r#"{"ok":false,"error":"host_mismatch"}"#);
    }
}
