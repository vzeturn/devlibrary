//! `fo.hotel_date` contract (`Wire/FoHotelDate.cs`, RT-1610 S102): the store's POS business date
//! of one RVC (`dbo.Para` `CurYear`/`CurMonth`/`CurDay`) next to the Front Office hotel date
//! (`<InterfaceDB>.dbo.HotelParameter.HotelDate`), so a manager sees whether they agree. Read only.

use crate::contracts::json::{self, WireJson};
use crate::util::stj::{Obj, ReadError, Writer};
use dl_uuid::Uuid;

/// Values of [`FoHotelDateResult::reason`]: why the hotel date is missing (never an error).
pub mod fo_hotel_date_reasons {
    /// The RVC has no Front Office interface (`Para InterfaceType` not 1 or `InterfaceDB` blank).
    pub const INTERFACE_OFF: &str = "fo_interface_off";
    /// `InterfaceDB` is not a plain identifier or the agent's login has no access to it.
    pub const DATABASE_INVALID: &str = "fo_database_invalid";
    /// `HotelParameter` holds no hotel date.
    pub const HOTEL_DATE_MISSING: &str = "fo_hotel_date_missing";
}

/// Payload of `fo.hotel_date` (`FoHotelDatePayload`): the dates of RVC `rvc`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FoHotelDatePayload {
    /// RVC asking.
    pub rvc: i32,
}

impl FoHotelDatePayload {
    /// One aggregate per read (`fo-date:{rvc}:{readId:N}`): a slow read never holds the next back.
    pub fn aggregate_key(rvc: i32, read_id: Uuid) -> String {
        format!("fo-date:{rvc}:{}", read_id.simple())
    }

    /// The validation problem, `None` when valid (`FoHotelDatePayload.Problem`, same text).
    pub fn problem(&self) -> Option<&'static str> {
        (self.rvc <= 0).then_some("rvc must be positive")
    }
}

impl WireJson for FoHotelDatePayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc").int(self.rvc.into());
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(FoHotelDatePayload { rvc: o.int("rvc")? })
    }
}

/// Result of `fo.hotel_date` (`FoHotelDateResult`): both dates as `yyyy-MM-dd` (absent when
/// unset) and the reason the hotel date is absent.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FoHotelDateResult {
    /// RVC asked.
    pub rvc: i32,
    /// The POS business date of the RVC (`Para` `Cur*`), `None` when unset or not a real day.
    pub pos_date: Option<String>,
    /// The Front Office hotel date, `None` with a [`reason`](Self::reason).
    pub hotel_date: Option<String>,
    /// One of [`fo_hotel_date_reasons`] when `hotel_date` is absent.
    pub reason: Option<String>,
}

impl WireJson for FoHotelDateResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc").int(self.rvc.into());
        json::opt_str(w, "pos_date", &self.pos_date);
        json::opt_str(w, "hotel_date", &self.hotel_date);
        json::opt_str(w, "reason", &self.reason);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(FoHotelDateResult {
            rvc: o.int("rvc")?,
            pos_date: o.opt_string("pos_date")?,
            hotel_date: o.opt_string("hotel_date")?,
            reason: o.opt_string("reason")?,
        })
    }
}
