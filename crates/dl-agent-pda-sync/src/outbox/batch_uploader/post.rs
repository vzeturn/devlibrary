//! The batch POST (RT-1318): `t_sent` stamped, gzip when the body is large.

use dl_http::Method;

use super::BatchUploader;
use crate::contracts::wire::with_t_sent;
use crate::outbox::error::UploadError;
use crate::transport::compress::gzip_if_large;
use crate::transport::{SyncHttpClient, SyncResponse};
use crate::util::ctx::Ctx;
use crate::util::hop_clock;

impl BatchUploader {
    /// The uploader compressing a batch of `min_bytes` or more (RT-1318); 0 sends every
    /// batch plain.
    #[must_use]
    pub fn with_gzip_min_bytes(mut self, min_bytes: i32) -> BatchUploader {
        self.gzip_min_bytes = min_bytes;
        self
    }

    /// One batch POST, gzip when it is large.
    pub(super) fn post_batch(
        &self,
        ctx: &Ctx,
        path: &str,
        payload: &[u8],
        bearer: &str,
    ) -> Result<SyncResponse, UploadError> {
        // RT-1318: the batch is handed to the transport now (`t_sent`).
        let body = with_t_sent(payload, hop_clock::now_field());
        let (body, gzip) = gzip_if_large(&body, self.gzip_min_bytes);
        let send = if gzip {
            SyncHttpClient::send_gzip
        } else {
            SyncHttpClient::send
        };
        Ok(send(
            &self.http,
            ctx,
            Method::Post,
            path,
            &body,
            Some(bearer),
        )?)
    }
}
