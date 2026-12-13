//! Gzip of large uploads (RT-1318). The cloud reads a batch gzip or plain (ADR 0202 of
//! PDAOrder): `Content-Encoding` on POST, the magic bytes in a session frame.

use std::borrow::Cow;

/// A body from this size on is compressed. Below it a batch fits the first TCP window
/// (about 14 KB), so compressing saves no round trip.
pub const UPLOAD_GZIP_MIN_BYTES: i32 = 8 * 1024;

/// `body` gzip compressed and `true`, when it is `min_bytes` or longer and gets smaller;
/// else `body` as it is. `min_bytes` 0 or less never compresses.
#[must_use]
pub fn gzip_if_large(body: &[u8], min_bytes: i32) -> (Cow<'_, [u8]>, bool) {
    let large = usize::try_from(min_bytes).is_ok_and(|min| min > 0 && body.len() >= min);
    if large {
        let gz = dl_flate::gzip::compress(body, dl_flate::Level::Fast);
        if gz.len() < body.len() {
            return (Cow::Owned(gz), true);
        }
    }
    (Cow::Borrowed(body), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_large_body_that_shrinks_is_compressed() {
        let large = br#"{"ItemCode":"A0001","Qty":1}"#.repeat(500);
        let (out, gzip) = gzip_if_large(&large, UPLOAD_GZIP_MIN_BYTES);
        assert!(gzip && out.len() < large.len() / 5, "{}", out.len());
        assert_eq!(
            dl_flate::gzip::decompress(&out, large.len()).unwrap(),
            large
        );

        for (body, min) in [
            (&large[..100], UPLOAD_GZIP_MIN_BYTES),
            (&large[..], 0),
            (&large[..], -1),
        ] {
            let (out, gzip) = gzip_if_large(body, min);
            assert!(!gzip);
            assert_eq!(&*out, body);
        }
        // Gzip would only add its header and trailer.
        let (_, gzip) = gzip_if_large(b"ab", 1);
        assert!(!gzip);
    }
}
