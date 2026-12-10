//! `fo.guest_picture` contract (`Wire/FoGuestPicture.cs`, RT-1558 S032, ADR 0207): the avatar
//! picture of the guest of one in-house folio, POS WIN `frmRoomGuestInfo.LoadFolioPic`. Only an
//! avatar (`SMILE_Picture.dbo.ProfilePicture`, `IsAvata = 1`) is ever answered: never a
//! passport or ID scan, never a signature (Law 91/2025/QH15).

use crate::contracts::json::{self, WireJson};
use crate::contracts::utf16_len;
use crate::util::stj::{Obj, ReadError, Writer};
use dl_uuid::Uuid;

/// The reasons of a [`FoGuestPictureResult`] without a picture (`FoGuestPictureReasons`).
pub mod fo_guest_picture_reasons {
    /// The folio is not in house in the room named.
    pub const FOLIO_NOT_IN_HOUSE: &str = "folio_not_in_house";
    /// The guest has no avatar.
    pub const NONE: &str = "picture_none";
    /// The avatar is larger than [`super::FoGuestPicturePayload::MAX_BYTES`]: not read.
    pub const TOO_LARGE: &str = "picture_too_large";
    /// The picture database, its table or the guest table is missing, or `pda_sync` may not
    /// read it.
    pub const UNAVAILABLE: &str = "picture_unavailable";
    /// The bytes are not a JPEG, PNG, GIF or BMP image.
    pub const FORMAT_UNKNOWN: &str = "picture_format_unknown";
}

/// Payload of `fo.guest_picture` (`FoGuestPicturePayload`): the avatar of the guest of folio
/// `folio_num`, which must be in house in room `room_no` of RVC `rvc`'s Front Office database.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FoGuestPicturePayload {
    /// RVC whose Front Office database is read.
    pub rvc: i32,
    /// The room the folio is in house in (a guard: a folio number alone answers nothing).
    pub room_no: String,
    /// `FolioNum`.
    pub folio_num: i64,
}

impl FoGuestPicturePayload {
    /// `MaxRoom`, in UTF-16 units after trimming.
    pub const MAX_ROOM: usize = 20;
    /// `MaxBytes`: a larger avatar is measured, never read (512 KiB).
    pub const MAX_BYTES: usize = 512 * 1024;

    /// One aggregate per read: a slow read never holds the next one back
    /// (`fo-picture:{rvc}:{pictureId:N}`).
    pub fn aggregate_key(rvc: i32, picture_id: Uuid) -> String {
        format!("fo-picture:{rvc}:{}", picture_id.simple())
    }

    /// The validation problem, `None` when valid (`FoGuestPicturePayload.Problem`, same text).
    pub fn problem(&self) -> Option<&'static str> {
        if self.rvc <= 0 {
            return Some("rvc must be positive");
        }
        let room = utf16_len(self.room_no.trim());
        if !(1..=Self::MAX_ROOM).contains(&room) {
            return Some("room must be 1..20 characters");
        }
        if self.folio_num <= 0 {
            return Some("folio must be positive");
        }
        None
    }
}

impl WireJson for FoGuestPicturePayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc").int(self.rvc.into());
        w.key("room_no").string(&self.room_no);
        w.key("folio_num").int(self.folio_num);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(FoGuestPicturePayload {
            rvc: o.int("rvc")?,
            room_no: o.string("room_no")?,
            folio_num: o.int("folio_num")?,
        })
    }
}

/// Result of `fo.guest_picture` (`FoGuestPictureResult`): the avatar as base64 with its MIME
/// type, or no picture and the [`fo_guest_picture_reasons`] value why.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FoGuestPictureResult {
    /// RVC asked.
    pub rvc: i32,
    /// Folio asked.
    pub folio_num: i64,
    /// `image/jpeg`, `image/png`, `image/gif` or `image/bmp`, with a picture only.
    pub content_type: Option<String>,
    /// The picture bytes, standard base64, with a picture only.
    pub base64: Option<String>,
    /// Why there is no picture.
    pub reason: Option<String>,
}

impl WireJson for FoGuestPictureResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc").int(self.rvc.into());
        w.key("folio_num").int(self.folio_num);
        json::opt_str(w, "content_type", &self.content_type);
        json::opt_str(w, "base64", &self.base64);
        json::opt_str(w, "reason", &self.reason);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(FoGuestPictureResult {
            rvc: o.int("rvc")?,
            folio_num: o.int("folio_num")?,
            content_type: o.opt_string("content_type")?,
            base64: o.opt_string("base64")?,
            reason: o.opt_string("reason")?,
        })
    }
}
