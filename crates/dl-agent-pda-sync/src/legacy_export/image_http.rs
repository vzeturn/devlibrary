//! [`ImageUploader`] over the agent's signed client (RT-1930): `PUT /sync/v1/legacy/images/{sha256}?itemCode=` with the file,
//! `POST /sync/v1/legacy/images/verify` with up to 200 items. A 401 gets one fresh token and one more try; transient failures
//! retry inside the client (safe: the cloud treats the same bytes again as "unchanged").

use std::sync::Arc;

use dl_json::{Map, Value};

use super::image_sync::{ImageItem, ImageUploader, PutAnswer, VerifyAnswer};
use super::sources::{ExportError, Result, stages};
use super::upload::TransportFailure;
use crate::config::codes;
use crate::transport::{SyncHttpClient, SyncResponse, TokenProvider};
use crate::util::ctx::Ctx;

/// Production [`ImageUploader`].
pub struct HttpImageUploader {
    http: Arc<SyncHttpClient>,
    tokens: Arc<TokenProvider>,
}

impl HttpImageUploader {
    /// Over the host's client and token provider.
    pub fn new(http: Arc<SyncHttpClient>, tokens: Arc<TokenProvider>) -> Self {
        HttpImageUploader { http, tokens }
    }

    /// One call, with the one retry after a 401.
    fn call(
        &self,
        ctx: &Ctx,
        send: &dyn Fn(&str) -> std::result::Result<SyncResponse, crate::transport::Error>,
    ) -> Result<SyncResponse> {
        let fail = |e: &crate::transport::Error| {
            let f = TransportFailure::of(e);
            ExportError::new(stages::COMMIT, &f.code, f.message)
        };
        let bearer = self.tokens.get_access_token(ctx).map_err(|e| fail(&e))?;
        let mut resp = send(&bearer).map_err(|e| fail(&e))?;
        if resp.status == 401 {
            self.tokens.invalidate();
            let bearer = self.tokens.get_access_token(ctx).map_err(|e| fail(&e))?;
            resp = send(&bearer).map_err(|e| fail(&e))?;
        }
        if resp.is_success() {
            return Ok(resp);
        }
        let (code, message) = super::upload::parse_problem(&resp.body);
        let code = code.unwrap_or_else(|| format!("HTTP_{}", resp.status));
        Err(ExportError::new(
            stages::COMMIT,
            codes::LEGACY_IMAGES_FAILED,
            format!(
                "the cloud refused the image step ({code}): {}",
                message.unwrap_or_default()
            ),
        ))
    }
}

fn data_of(resp: &SyncResponse) -> Result<Value> {
    resp.data()
        .ok()
        .flatten()
        .filter(Value::is_object)
        .ok_or_else(|| {
            ExportError::new(
                stages::COMMIT,
                codes::LEGACY_IMAGES_FAILED,
                "the cloud answered the image step without a result",
            )
        })
}

fn count(v: &Value, key: &str) -> u32 {
    v.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0)
}

fn names(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

impl ImageUploader for HttpImageUploader {
    fn put(&self, item: &ImageItem, ctx: &Ctx) -> Result<PutAnswer> {
        let path = format!(
            "/sync/v1/legacy/images/{}?itemCode={}",
            item.sha256, item.code
        );
        let resp = self.call(ctx, &|bearer| {
            self.http.put_file(
                ctx,
                &path,
                &item.path,
                &item.sha256,
                "application/octet-stream",
                Some(bearer),
            )
        })?;
        let d = data_of(&resp)?;
        Ok(PutAnswer {
            item_found: d.get("itemFound").and_then(Value::as_bool).unwrap_or(false),
            applied: count(&d, "applied"),
            unchanged: count(&d, "unchanged"),
            kept: count(&d, "kept"),
        })
    }

    fn verify(&self, items: &[ImageItem], ctx: &Ctx) -> Result<VerifyAnswer> {
        let list: Vec<Value> = items
            .iter()
            .map(|i| {
                let mut m = Map::new();
                m.insert("itemCode", i.code.as_str());
                m.insert("sha256", i.sha256.as_str());
                m.insert("bytes", i64::try_from(i.bytes).unwrap_or(i64::MAX));
                Value::Object(m)
            })
            .collect();
        let mut body = Map::new();
        body.insert("items", Value::Array(list));
        let json = Value::Object(body).to_string();
        let resp = self.call(ctx, &|bearer| {
            self.http
                .post_json(ctx, "/sync/v1/legacy/images/verify", &json, Some(bearer))
        })?;
        let d = data_of(&resp)?;
        Ok(VerifyAnswer {
            checked: count(&d, "checked"),
            no_item: names(&d, "noItem"),
            no_image: names(&d, "noImage"),
            mismatch: names(&d, "mismatch"),
        })
    }
}
