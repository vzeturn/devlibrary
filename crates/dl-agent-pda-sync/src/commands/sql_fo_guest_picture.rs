//! `SqlFoPictureSource` (RT-1558 S032, ADR 0207): `fo.guest_picture` as `pda_sync`. Two
//! SELECTs, no transaction, nothing written: the folio's first guest in the RVC's Front Office
//! database (`Folio` + `AdditionalName`, resolved and access-checked like `fo.inhouse_search`),
//! then that guest's avatar in the picture database (`Agent:PictureDatabase`, default
//! `SMILE_Picture`: no `GlobPara`/`Para` key names it), used only as a plain identifier the
//! login has `HAS_DBACCESS` to. The two database names are the only interpolated text,
//! bracketed; every value is a parameter. Only rows with `IsAvata = 1` and no `IsSignature` are
//! read (never an ID scan or a signature), and a picture above the cap is measured, never read.
//! A missing database or table or a missing grant is no picture (`picture_unavailable`), never
//! an error. The guest and picture keys follow azolo-pms `profile-picture.ts` (`IdAddition`,
//! `ProfileID` = `AProfileNum` as text, `'0'` when none). Unverified on a real store.

use std::sync::Arc;
use std::time::Duration;

use dl_tds::{Client, Param, ParamValue, Results, Value};

use super::error::{CommandError, Result};
use super::fo_common::{DATABASE_ACCESS_SQL, is_database_name, resolve_database};
use super::fo_guest_picture::{FoPictureRead, FoPictureSource};
use super::sql::{self, COMMAND_TIMEOUT};
use super::sql_store::SqlSiteCommandStore;
use crate::contracts::wire::{
    FoGuestPicturePayload, fo_guest_picture_reasons as why, txn_reasons::FOLIO_DATABASE_INVALID,
};
use crate::util::ctx::Ctx;

/// The picture database when `Agent:PictureDatabase` names none.
pub const DEFAULT_PICTURE_DATABASE: &str = "SMILE_Picture";

/// Timeout of each read.
const TIMEOUT: Duration = Duration::from_secs(5);

/// The folio's first guest (`AdditionalName`, joined on folio and sub-folio as azolo-pms
/// does): one row with a NULL guest when the folio is in house without one, no row when it is
/// not in house in that room. `{0}` is the bracketed Front Office database.
pub const GUEST_SQL: &str = concat!(
    "SELECT TOP (1) CAST(A.IdAddition AS bigint) AS IdAddition,\n",
    "       CAST(ISNULL(A.AProfileNum, 0) AS bigint) AS AProfileNum\n",
    "  FROM {0}.dbo.Folio F\n",
    "  LEFT JOIN {0}.dbo.AdditionalName A ON A.FolioNum = F.FolioNum\n",
    "       AND COALESCE(A.FolioSubNum, 0) = COALESCE(F.FolioSubNum, 0)\n",
    " WHERE F.FolioStatus = 2 AND F.FolioNum = @Folio AND RTRIM(F.RoomCode) = @Room\n",
    " ORDER BY CASE WHEN A.IdAddition IS NULL THEN 1 ELSE 0 END, A.IdAddition;"
);

/// The guest's newest avatar (its own `IdAddition` first, then one of its profile from another
/// stay): an avatar only, never a signature; the bytes only when at most `@Cap`. `{1}` is the
/// bracketed picture database.
pub const PICTURE_SQL: &str = concat!(
    "SELECT TOP (1) DATALENGTH(Picture) AS Size,\n",
    "       CASE WHEN DATALENGTH(Picture) <= @Cap THEN CAST(Picture AS varbinary(max)) END AS Picture\n",
    "  FROM {1}.dbo.ProfilePicture\n",
    " WHERE ISNULL(IsAvata, 0) = 1 AND ISNULL(IsSignature, 0) = 0 AND DATALENGTH(Picture) > 0\n",
    "   AND (IdAddition = @Id OR (@Profile <> '0' AND LTRIM(RTRIM(ProfileID)) = @Profile))\n",
    " ORDER BY CASE WHEN IdAddition = @Id THEN 0 ELSE 1 END, seq DESC;"
);

/// [`GUEST_SQL`] on `[database]`.
pub fn guest_statement(database: &str) -> String {
    GUEST_SQL.replace("{0}", &format!("[{database}]"))
}

/// The parameters of [`GUEST_SQL`]: `@Folio` and `@Room` (as `varchar`, like `RoomCode`).
pub fn guest_parameters(room_no: &str, folio_num: i64) -> Vec<Param> {
    vec![
        Param::new("Folio", folio_num),
        Param::new("Room", ParamValue::VarChar(Some(room_no.to_owned()))),
    ]
}

/// [`PICTURE_SQL`] on `[database]`.
pub fn picture_statement(database: &str) -> String {
    PICTURE_SQL.replace("{1}", &format!("[{database}]"))
}

/// The parameters of [`PICTURE_SQL`]: the cap, the guest's `IdAddition` and its profile as
/// the text VB6 writes into `ProfileID` (`'0'` for none).
pub fn picture_parameters(id_addition: i64, profile: i64) -> Vec<Param> {
    let cap = i32::try_from(FoGuestPicturePayload::MAX_BYTES).unwrap_or(i32::MAX);
    vec![
        Param::new("Cap", cap),
        Param::new("Id", id_addition),
        Param::new("Profile", ParamValue::VarChar(Some(profile.to_string()))),
    ]
}

/// A missing object (208), a database the login cannot open (916, 4060) or a missing grant
/// (229, 230, 262) is no picture; any other error is the command's error.
pub fn is_unavailable(e: &CommandError) -> bool {
    e.is_permission_denied() || matches!(e.sql_number(), Some(208 | 916 | 4060))
}

/// The `fo.guest_picture` source on the store's connection.
pub struct SqlFoPictureSource {
    store: Arc<SqlSiteCommandStore>,
    database: String,
}

impl SqlFoPictureSource {
    /// A source reading pictures from `database` (`None` or blank = [`DEFAULT_PICTURE_DATABASE`]).
    pub fn new(store: Arc<SqlSiteCommandStore>, database: Option<&str>) -> SqlFoPictureSource {
        let database = database
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .unwrap_or(DEFAULT_PICTURE_DATABASE)
            .to_owned();
        SqlFoPictureSource { store, database }
    }

    fn read(
        &self,
        c: &mut Client,
        fo: &str,
        room_no: &str,
        folio_num: i64,
        ctx: &Ctx,
    ) -> Result<FoPictureRead> {
        let guests = sql::query(
            c,
            &guest_statement(fo),
            &guest_parameters(room_no, folio_num),
            ctx,
        );
        let Some(guests) = available(guests)? else {
            return Ok(FoPictureRead::Missing(why::UNAVAILABLE));
        };
        let Some(guest) = guests.rows().first() else {
            return Ok(FoPictureRead::Missing(why::FOLIO_NOT_IN_HOUSE));
        };
        let Some(id) = sql::value(guest, 0).map(sql::to_i64).transpose()? else {
            return Ok(FoPictureRead::Missing(why::NONE));
        };
        let profile = sql::value(guest, 1)
            .map(sql::to_i64)
            .transpose()?
            .unwrap_or(0);
        if !self.accessible(c, ctx)? {
            return Ok(FoPictureRead::Missing(why::UNAVAILABLE));
        }
        let pictures = sql::query(
            c,
            &picture_statement(&self.database),
            &picture_parameters(id, profile),
            ctx,
        );
        let Some(pictures) = available(pictures)? else {
            return Ok(FoPictureRead::Missing(why::UNAVAILABLE));
        };
        let Some(row) = pictures.rows().first() else {
            return Ok(FoPictureRead::Missing(why::NONE));
        };
        if usize::try_from(sql::int64(row, 0)?)
            .map_or(true, |n| n > FoGuestPicturePayload::MAX_BYTES)
        {
            return Ok(FoPictureRead::Missing(why::TOO_LARGE));
        }
        Ok(match sql::bytes(row, 1) {
            Some(b) if !b.is_empty() => FoPictureRead::Found(b.to_vec()),
            _ => FoPictureRead::Missing(why::NONE),
        })
    }

    /// The picture database is a plain identifier the login may open.
    fn accessible(&self, c: &mut Client, ctx: &Ctx) -> Result<bool> {
        if !is_database_name(&self.database) {
            return Ok(false);
        }
        let r = sql::query(
            c,
            DATABASE_ACCESS_SQL,
            &[sql::text_param("Name", Some(&self.database))],
            ctx,
        )?;
        Ok(matches!(sql::scalar(&r), Some(Value::I32(1))))
    }
}

/// [`is_unavailable`] errors as `None`.
fn available(r: Result<Results>) -> Result<Option<Results>> {
    match r {
        Ok(r) => Ok(Some(r)),
        Err(e) if is_unavailable(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

impl FoPictureSource for SqlFoPictureSource {
    fn picture(&self, rvc: i32, room_no: &str, folio_num: i64, ctx: &Ctx) -> Result<FoPictureRead> {
        let mut c = self.store.open(ctx)?;
        let r = (|| {
            let Some(fo) = resolve_database(&mut c, rvc, ctx)? else {
                return Ok(FoPictureRead::Refused(FOLIO_DATABASE_INVALID.to_owned()));
            };
            c.set_timeout(Some(TIMEOUT))?;
            let read = self.read(&mut c, &fo, room_no, folio_num, ctx);
            c.set_timeout(Some(COMMAND_TIMEOUT))?;
            read
        })();
        // A read leaves no transaction behind, so the connection is kept unless it broke.
        self.store.release(c);
        r
    }
}
