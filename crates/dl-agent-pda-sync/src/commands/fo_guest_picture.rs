//! `fo.guest_picture` (RT-1558 S032, ADR 0207): POS WIN `frmRoomGuestInfo.LoadFolioPic`. The
//! avatar (`IsAvata = 1`; never a signature or an ID scan) of the guest of one folio that is in
//! house in the room named, read SELECT-only from the Front Office database and the picture
//! database (`Agent:PictureDatabase`, default `SMILE_Picture`). Like `fo.inhouse_search` it
//! opens no write transaction and writes no `Pda_SyncCommandLog` row (a redelivery reads
//! again). No picture is an Applied answer with a reason, never an error; an unusable Front
//! Office database is the [`txn_reasons::FOLIO_DATABASE_INVALID`](crate::contracts::wire::txn_reasons) rejection.
//! The log carries the RVC and the outcome only: never a room, a folio number, a size or a byte
//! of the picture. The SQL is in `sql_fo_guest_picture`, the verb in `executor/fo_reads.rs`. Unverified on a real store.

use std::sync::Arc;

use dl_encoding::base64::STANDARD;

use super::error::Result;
use super::sql_fo_guest_picture::SqlFoPictureSource;
use super::sql_store::SqlSiteCommandStore;
use crate::contracts::wire::{
    FoGuestPicturePayload, FoGuestPictureResult, fo_guest_picture_reasons as why,
};
use crate::util::ctx::Ctx;

/// What a [`FoPictureSource`] read.
#[derive(Debug, Clone, PartialEq)]
pub enum FoPictureRead {
    /// The read was refused with this `txn_*` reason; nothing was read.
    Refused(String),
    /// No picture, with the [`fo_guest_picture_reasons`](crate::contracts::wire::fo_guest_picture_reasons)
    /// value why.
    Missing(&'static str),
    /// The avatar bytes.
    Found(Vec<u8>),
}

/// Read seam of `fo.guest_picture`: the avatar of one in-house folio's guest.
pub trait FoPictureSource: Send + Sync {
    /// The avatar of the guest of folio `folio_num` of `rvc`, in house in room `room_no`
    /// (already trimmed).
    fn picture(&self, rvc: i32, room_no: &str, folio_num: i64, ctx: &Ctx) -> Result<FoPictureRead>;
}

/// The MIME type of an image by its first bytes: JPEG, PNG, GIF or BMP, `None` otherwise (the
/// cloud serves only these types).
pub fn content_type(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("image/png")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("image/gif")
    } else if bytes.len() > 14 && bytes.starts_with(b"BM") {
        Some("image/bmp")
    } else {
        None
    }
}

/// The answer to a read that was not refused: the picture with its type, or the reason why
/// there is none (empty, above [`FoGuestPicturePayload::MAX_BYTES`], or not an image type).
pub fn answer(rvc: i32, folio_num: i64, read: FoPictureRead) -> FoGuestPictureResult {
    let mut result = FoGuestPictureResult {
        rvc,
        folio_num,
        ..FoGuestPictureResult::default()
    };
    let bytes = match read {
        FoPictureRead::Found(bytes) => bytes,
        FoPictureRead::Missing(reason) => {
            result.reason = Some(reason.to_owned());
            return result;
        }
        FoPictureRead::Refused(reason) => {
            result.reason = Some(reason);
            return result;
        }
    };
    let kind = if bytes.is_empty() {
        Err(why::NONE)
    } else if bytes.len() > FoGuestPicturePayload::MAX_BYTES {
        Err(why::TOO_LARGE)
    } else {
        content_type(&bytes).ok_or(why::FORMAT_UNKNOWN)
    };
    match kind {
        Ok(t) => {
            result.content_type = Some(t.to_owned());
            result.base64 = Some(STANDARD.encode(&bytes));
        }
        Err(reason) => result.reason = Some(reason.to_owned()),
    }
    result
}

/// Convenience for the host: the store as a picture source over `picture_database`
/// (`Agent:PictureDatabase`; `None` or blank = `SMILE_Picture`).
pub fn source_of(
    store: &Arc<SqlSiteCommandStore>,
    picture_database: Option<&str>,
) -> Arc<dyn FoPictureSource> {
    Arc::new(SqlFoPictureSource::new(store.clone(), picture_database))
}
