//! Every SQL text the module sends to SMILE_FO (RT-2055 R4). The texts used to sit inline in
//! `repo.rs`, `mapping.rs`, `audit.rs` and `insert.rs`; they moved here byte for byte (the sha256
//! pins in `dl-agent-ops/pins/hotellink.tsv` did not change for a moved literal) so the op registry
//! ([`crate::sqlreg`]) can register the same constants and builders instead of a copy.
//!
//! A builder with a free part (a numbered `IN` list, the columns that changed, the key column) takes the
//! fragment as an argument: the repository passes the real one, the registry table passes a `{token}`
//! and so gets the template its typed holes describe.

use std::fmt::Display;

/// `columnMaxLens`: the string columns of a table and their widths.
pub(crate) const COLUMN_LENGTHS_SQL: &str = "SELECT COLUMN_NAME, CHARACTER_MAXIMUM_LENGTH
FROM INFORMATION_SCHEMA.COLUMNS
WHERE TABLE_NAME = @p1 AND CHARACTER_MAXIMUM_LENGTH IS NOT NULL";

/// Cancels one folio.
pub(crate) const CANCEL_FOLIO_SQL: &str = "UPDATE Folio SET CancelNum = @p1, LastChangeClerkID = @p3, LastChangeTime = GETDATE() WHERE Id = @p2";

/// Cancels the additional name of a folio.
pub(crate) const CANCEL_NAME_SQL: &str =
    "UPDATE AdditionalName SET ACancelNum = @p1 WHERE FolioNum = @p2";

/// The nightly rates of a folio.
pub(crate) const FOLIO_RATES_SQL: &str = "SELECT FolioNum, hDate, ISNULL(RateAmount, 0), ToDate, ISNULL(RateOverride, 0) FROM FolioRate WHERE FolioNum = @p1 ORDER BY hDate";

/// Deletes the nightly rates of a folio.
pub(crate) const DELETE_RATES_SQL: &str = "DELETE FROM FolioRate WHERE FolioNum = @p1";

/// Updates the guest of the additional name.
pub(crate) const UPDATE_NAME_SQL: &str = "UPDATE AdditionalName SET LastName = @p1, Email = @p2, ArrivalTime = @p3, DepartureTime = @p4 WHERE FolioNum = @p5 AND ACancelNum = 0";

/// Stamps a folio changed.
pub(crate) const STAMP_SQL: &str = "UPDATE Folio SET LastChangeTime = GETDATE(), LastChangeClerkID = @p1 WHERE FolioNum = @p2 AND ISNULL(CancelNum, 0) = 0";

/// FolioLog row for the live folio.
pub(crate) const LOG_LIVE_SQL: &str = "INSERT INTO FolioLog (FolioID, FolioNum, FolioSubNum, FieldName, OldValue, NewValue, ChangedClerk, ChangedTime)
SELECT Id, FolioNum, ISNULL(FolioSubNum, 0), @p1, @p2, @p3, @p4, GETDATE()
FROM Folio WHERE FolioNum = @p5 AND ISNULL(CancelNum, 0) = 0";

/// FolioLog row for a folio in any state.
pub(crate) const LOG_ANY_SQL: &str = "INSERT INTO FolioLog (FolioID, FolioNum, FolioSubNum, FieldName, OldValue, NewValue, ChangedClerk, ChangedTime)
SELECT TOP 1 Id, FolioNum, ISNULL(FolioSubNum, 0), @p1, @p2, @p3, @p4, GETDATE()
FROM Folio WHERE FolioNum = @p5 ORDER BY Id DESC";

/// A global parameter.
pub(crate) const GLOBAL_PARAM_SQL: &str =
    "SELECT ParaString FROM GlobalParameter WHERE ParaName = @p1";

/// Seeds a global parameter when absent.
pub(crate) const SEED_PARAM_SQL: &str =
    "IF NOT EXISTS (SELECT 1 FROM GlobalParameter WHERE ParaName=@p1)
    INSERT INTO GlobalParameter (ParaName, ParaString) VALUES (@p1, @p2)";

/// CLIENT by name.
pub(crate) const CLIENT_BY_NAME_SQL: &str =
    "SELECT TOP 1 ClientFolioNum, ClientName FROM CLIENT WHERE ClientName = @p1";

/// CLIENT by folio number.
pub(crate) const CLIENT_BY_NUM_SQL: &str =
    "SELECT TOP 1 ClientFolioNum, ClientName FROM CLIENT WHERE ClientFolioNum = @p1";

/// ClientContacts by name.
pub(crate) const CONTACT_SQL: &str =
    "SELECT TOP 1 ClientFolioNum, ContactName FROM ClientContacts WHERE ContactName = @p1";

/// ClientSts by client code.
pub(crate) const CLIENT_STS_SQL: &str = "SELECT TOP 1 ClientCode, Origin, MSegment,
       UDef1, UDef2, UDef3, UDef4, UDef5, UDef6, UDef7, UDef8
FROM ClientSts WHERE ClientCode = @p1";

/// The hotel date.
pub(crate) const HOTEL_DATE_SQL: &str = "SELECT TOP 1 HotelDate FROM HotelParameter";

/// The connection test.
pub(crate) const PING_SQL: &str = "SELECT 1";

/// Creates RoomTypeMapped when missing.
pub(crate) const MAPPING_TABLE_SQL: &str = "IF OBJECT_ID('RoomTypeMapped') IS NULL
    CREATE TABLE RoomTypeMapped (
        RoomId NVARCHAR(50) NULL,
        RoomTypeCode NVARCHAR(50) NOT NULL,
        SplitPart INT NULL,
        TotalPart INT NULL,
        IsBooking BIT NOT NULL DEFAULT 0
    )";

/// Rows of RoomTypeMapped.
pub(crate) const MAPPING_COUNT_SQL: &str = "SELECT COUNT(*) FROM RoomTypeMapped";

/// Seeds RoomTypeMapped from RoomType.
pub(crate) const MAPPING_SEED_SQL: &str =
    "INSERT INTO RoomTypeMapped (RoomId, RoomTypeCode, SplitPart, TotalPart, IsBooking)
 SELECT '', rt.RoomTypeCode, NULL, NULL, 0
   FROM RoomType rt
  WHERE LTRIM(RTRIM(rt.RoomTypeCode)) <> ''
    AND rt.RoomTypeCode <> '**'
    AND NOT EXISTS (SELECT 1 FROM RoomTypeMapped m WHERE m.RoomTypeCode = rt.RoomTypeCode)";

/// All RoomTypeMapped rows.
pub(crate) const MAPPING_LIST_SQL: &str =
    "SELECT RoomId, RoomTypeCode, SplitPart, TotalPart, IsBooking FROM RoomTypeMapped";

/// The availability chart.
pub(crate) const AVAILABILITY_SQL: &str = "EXEC AvailabilityChart @RoomType, @sDate, @NumDate";

/// The next folio number.
pub(crate) const FOLIO_NUM_SQL: &str = "EXEC GetFolioNum";

/// A mapping row with this pair exists.
pub(crate) const MAPPING_DUP_PAIR_SQL: &str =
    "SELECT COUNT(1) FROM RoomTypeMapped WHERE RoomId=@p1 AND RoomTypeCode=@p2";

/// The booking row of a room exists.
pub(crate) const MAPPING_DUP_BOOKING_SQL: &str =
    "SELECT COUNT(1) FROM RoomTypeMapped WHERE RoomId=@p1 AND IsBooking=1";

/// Adds a mapping row.
pub(crate) const MAPPING_INSERT_SQL: &str = "INSERT INTO RoomTypeMapped (RoomId, RoomTypeCode, SplitPart, TotalPart, IsBooking) VALUES (@p1, @p2, @p3, @p4, @p5)";

/// Another row holds the new pair.
pub(crate) const MAPPING_CONFLICT_SQL: &str = "SELECT COUNT(1) FROM RoomTypeMapped
WHERE RoomId=@p1 AND RoomTypeCode=@p2
  AND NOT (
    RoomId=@p3 AND RoomTypeCode=@p4 AND IsBooking=@p5
    AND ((SplitPart=@p6) OR (SplitPart IS NULL AND @p6 IS NULL))
    AND ((TotalPart=@p7) OR (TotalPart IS NULL AND @p7 IS NULL))
  )";

/// Another booking row holds the room.
pub(crate) const MAPPING_CONFLICT_BOOKING_SQL: &str = "SELECT COUNT(1) FROM RoomTypeMapped
WHERE RoomId=@p1 AND IsBooking=1
  AND NOT (
    RoomId=@p2 AND RoomTypeCode=@p3 AND IsBooking=@p4
    AND ((SplitPart=@p5) OR (SplitPart IS NULL AND @p5 IS NULL))
    AND ((TotalPart=@p6) OR (TotalPart IS NULL AND @p6 IS NULL))
  )";

/// Replaces a mapping row.
pub(crate) const MAPPING_UPDATE_SQL: &str = "UPDATE RoomTypeMapped
SET RoomId=@p1, RoomTypeCode=@p2, SplitPart=@p3, TotalPart=@p4, IsBooking=@p5
WHERE RoomId=@p6 AND RoomTypeCode=@p7 AND IsBooking=@p8
  AND ((SplitPart=@p9) OR (SplitPart IS NULL AND @p9 IS NULL))
  AND ((TotalPart=@p10) OR (TotalPart IS NULL AND @p10 IS NULL))";

/// The folio columns an audit reads.
pub(crate) const AUDIT_COLS: &str = "FolioNum, ConfirmNum, ISNULL(ExternalConfirmNumber, ''), ISNULL(Booker, ''),
       ISNULL(BookStatus, 0), ISNULL(FolioStatus, 0), ISNULL(CancelNum, 0), ISNULL(RoomCode, ''),
       ISNULL(RoomTypeCode, ''), ISNULL(NumRoom, 1), ArrivalDate, DepartureDate, ISNULL(UserInfo1, ''),
       ISNULL(LastName, ''), ISNULL(ReservationClerkID, ''), ISNULL(LastChangeClerkID, ''), LastChangeTime";

/// A mapping row equal to the original, NULL-safe.
pub(crate) const MATCH_ORIG: &str = "RoomId=@p1 AND RoomTypeCode=@p2 AND IsBooking=@p3
  AND ((SplitPart=@p4) OR (SplitPart IS NULL AND @p4 IS NULL))
  AND ((TotalPart=@p5) OR (TotalPart IS NULL AND @p5 IS NULL))";

/// `EXEC GetConfirmNum`: the next confirmation number.
pub(crate) const CONFIRM_NUM_SQL: &str = "EXEC GetConfirmNum";

/// `EXEC GetCancelNum`: the next cancel number.
pub(crate) const CANCEL_NUM_SQL: &str = "EXEC GetCancelNum";

/// The live (not cancelled) folios whose `key_col` equals `@p1`.
pub(crate) fn live_folios_sql(key_col: &str) -> String {
    format!(
        "SELECT Id, FolioNum, ConfirmNum, BookStatus, RoomCode, FolioStatus, Booker,
       UserInfo1, RoomTypeCode, ArrivalDate, DepartureDate,
       ISNULL(NumAdult, 0), ISNULL(NumChild, 0), ISNULL(RateAmount, 0), ISNULL(IncludeBF, 0),
       BreakfastCode, ISNULL(NumGuestBF, 0), ISNULL(NumChildBF, 0),
       LastName, TelNumM, MailM
FROM Folio
WHERE {key_col} = @p1
  AND ISNULL(CancelNum, 0) = 0"
    )
}

/// A folio of this booking a user (not the agent) cancelled: `ph` the booking keys, `a` and `b` the
/// numbers of the two agent clerk parameters.
pub(crate) fn user_cancelled_sql(ph: &str, a: impl Display, b: impl Display) -> String {
    format!(
        "SELECT TOP 1 1 FROM Folio
WHERE (Booker IN ({ph})
    OR ExternalConfirmNumber IN ({ph}))
  AND ISNULL(CancelNum, 0) <> 0
  AND ISNULL(LastChangeClerkID, '') NOT IN (@p{}, @p{})",
        a, b
    )
}

/// The folios of this booking the agent cancelled itself.
pub(crate) fn agent_cancelled_sql(ph: &str, a: impl Display, b: impl Display) -> String {
    format!(
        "SELECT TOP 50 FolioNum FROM Folio
WHERE (Booker IN ({ph})
    OR ExternalConfirmNumber IN ({ph}))
  AND ISNULL(CancelNum, 0) <> 0
  AND ISNULL(LastChangeClerkID, '') IN (@p{}, @p{})
ORDER BY FolioNum",
        a, b
    )
}

/// `UPDATE Folio SET ...`: `set` is `, Col = @pN` per changed column, `n` the number of the key parameter.
pub(crate) fn update_fields_sql(set: &str, n: &str) -> String {
    format!(
        "UPDATE Folio SET LastChangeTime = GETDATE(), LastChangeClerkID = @p1{set} WHERE FolioNum = @p{n} AND ISNULL(CancelNum, 0) = 0"
    )
}

/// `INSERT INTO table (cols) VALUES (vals)`.
pub(crate) fn insert_sql(table: &str, cols: &str, vals: &str) -> String {
    format!("INSERT INTO {} ({}) VALUES ({})", table, cols, vals)
}

/// The audit by keys: `ph` the key placeholders.
pub(crate) fn audit_keyed_sql(ph: &str) -> String {
    format!(
        "SELECT TOP (@p1) {AUDIT_COLS} FROM Folio
WHERE ExternalConfirmNumber IN ({ph}) OR Booker IN ({ph})
ORDER BY ArrivalDate, FolioNum"
    )
}

/// The audit window.
pub(crate) fn audit_window_sql() -> String {
    format!(
        "SELECT TOP (@p1) {AUDIT_COLS} FROM Folio
WHERE ArrivalDate >= @p2
  AND (ISNULL(CancelNum, 0) = 0 OR ISNULL(LastChangeClerkID, '') NOT IN (@p4, @p5))
  AND (UserInfo1 LIKE 'rt:%' OR UserInfo1 LIKE '#%' OR ReservationClerkID = @p3
       OR ISNULL(ExternalConfirmNumber, '') <> '')
ORDER BY ArrivalDate, FolioNum"
    )
}

/// The newest FolioLog rows of the folios `ph` lists.
pub(crate) fn audit_log_sql(ph: &str) -> String {
    format!("SELECT FolioNum, FieldName, OldValue, NewValue, ChangedClerk, ChangedTime FROM (
  SELECT FolioNum, ISNULL(FieldName, '') AS FieldName, ISNULL(CAST(OldValue AS nvarchar(1000)), '') AS OldValue,
         ISNULL(CAST(NewValue AS nvarchar(1000)), '') AS NewValue, ISNULL(ChangedClerk, '') AS ChangedClerk, ChangedTime,
         ROW_NUMBER() OVER (PARTITION BY FolioNum ORDER BY ChangedTime DESC) AS rn
  FROM FolioLog WHERE FolioNum IN ({})) x
WHERE rn <= @p1 ORDER BY FolioNum, ChangedTime DESC", ph)
}

/// The nightly rates of the folios `ph` lists.
pub(crate) fn audit_rates_sql(ph: &str) -> String {
    format!(
        "SELECT FolioNum, hDate, ISNULL(RateAmount, 0) FROM FolioRate WHERE FolioNum IN ({}) ORDER BY FolioNum, hDate",
        ph
    )
}

/// How many mapping rows equal the original.
pub(crate) fn mapping_count_orig_sql() -> String {
    format!("SELECT COUNT(1) FROM RoomTypeMapped WHERE {MATCH_ORIG}")
}

/// Deletes the mapping rows equal to the original.
pub(crate) fn mapping_delete_orig_sql() -> String {
    format!("DELETE FROM RoomTypeMapped WHERE {MATCH_ORIG}")
}
