//! The `fo.hotel_date` SQL (RT-1610 S102): SELECT only, every value a parameter, the FO
//! database the only interpolated text; and the date parts it turns into `yyyy-MM-dd`.

use super::super::fo_hotel_date::pos_day;
use super::super::sql_fo_hotel_date::*;
use super::super::sql_fo_post_batch::{HOTEL_DATE_SQL, INTERFACE_SQL};
use super::super::sql_txn_room_charge::fo;
use super::sql::{bound, free};
use dl_tds::{Param, Value};

#[test]
fn the_sql_reads_the_rvc_para_and_the_hotel_parameter_only() {
    for has in [
        "FROM dbo.Para",
        "WHERE RVC = @Rvc",
        "ParaName = 'CurYear'",
        "ParaName = 'CurMonth'",
        "ParaName = 'CurDay'",
        "TRY_CAST(ParaStr AS INT)",
    ] {
        assert!(POS_DATE_SQL.contains(has), "{has}");
    }
    for sql in [POS_DATE_SQL, HOTEL_DATE_SQL, INTERFACE_SQL] {
        for never in ["INSERT", "UPDATE", "DELETE", "EXEC", "TRAN"] {
            assert!(!sql.contains(never), "{never} in {sql}");
        }
    }
    assert_eq!(free(POS_DATE_SQL, true), bound(&[Param::new("Rvc", 4)]));
    let hotel = fo(HOTEL_DATE_SQL, "SMILE_FO");
    assert!(hotel.contains("FROM [SMILE_FO].dbo.HotelParameter"));
    assert!(free(&hotel, true).is_empty());
}

#[test]
fn the_pos_date_is_a_real_day_or_none() {
    assert_eq!(
        pos_day(Some(2026), Some(11), Some(29)).as_deref(),
        Some("2026-11-29")
    );
    assert_eq!(
        pos_day(Some(2028), Some(2), Some(29)).as_deref(),
        Some("2028-02-29")
    );
    for (y, m, d) in [
        (None, Some(11), Some(29)),
        (Some(2026), None, Some(29)),
        (Some(2026), Some(11), None),
        (Some(2026), Some(2), Some(29)),
        (Some(2026), Some(13), Some(1)),
        (Some(2026), Some(11), Some(0)),
        (Some(0), Some(1), Some(1)),
        (Some(12026), Some(1), Some(1)),
        (Some(2026), Some(-1), Some(1)),
    ] {
        assert_eq!(pos_day(y, m, d), None, "{y:?}-{m:?}-{d:?}");
    }
}

#[test]
fn the_hotel_date_is_formatted_absent_or_an_error_for_another_type() {
    assert_eq!(hotel_day(None).unwrap(), None);
    assert_eq!(hotel_day(Some(&Value::Null)).unwrap(), None);
    assert!(hotel_day(Some(&Value::I32(1))).is_err());
}
