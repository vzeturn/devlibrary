//! The `fo.guest_picture` SQL (RT-1558 S032, ADR 0207): SELECT-only, an avatar only (never a
//! signature or an ID scan), every value a parameter, the bracketed database names the only
//! interpolated text.

use super::super::sql_fo_guest_picture::*;
use super::sql::{bound, free};

#[test]
fn the_guest_sql_reads_the_first_guest_of_an_in_house_folio_of_the_room() {
    for has in [
        "{0}.dbo.Folio F",
        "LEFT JOIN {0}.dbo.AdditionalName A",
        "COALESCE(A.FolioSubNum, 0) = COALESCE(F.FolioSubNum, 0)",
        "F.FolioStatus = 2",
        "F.FolioNum = @Folio",
        "RTRIM(F.RoomCode) = @Room",
        "TOP (1)",
    ] {
        assert!(GUEST_SQL.contains(has), "{has}");
    }
    let sql = guest_statement("SMILE_FO");
    assert!(sql.contains("FROM [SMILE_FO].dbo.Folio F"));
    assert_eq!(free(&sql, true), bound(&guest_parameters("101", 50012)));
}

#[test]
fn the_picture_sql_reads_an_avatar_only_and_never_the_bytes_of_one_above_the_cap() {
    for has in [
        "{1}.dbo.ProfilePicture",
        "ISNULL(IsAvata, 0) = 1",
        "ISNULL(IsSignature, 0) = 0",
        "CASE WHEN DATALENGTH(Picture) <= @Cap THEN CAST(Picture AS varbinary(max)) END",
        "IdAddition = @Id",
        "LTRIM(RTRIM(ProfileID)) = @Profile",
    ] {
        assert!(PICTURE_SQL.contains(has), "{has}");
    }
    let sql = picture_statement("SMILE_Picture");
    assert!(sql.contains("FROM [SMILE_Picture].dbo.ProfilePicture"));
    let params = picture_parameters(77, 0);
    assert_eq!(free(&sql, true), bound(&params));
    assert!(matches!(
        params[0].value(),
        dl_tds::ParamValue::I32(Some(524_288))
    ));
    assert!(matches!(
        params[2].value(),
        dl_tds::ParamValue::VarChar(Some(p)) if p == "0"
    ));
    assert_eq!(DEFAULT_PICTURE_DATABASE, "SMILE_Picture");
}

#[test]
fn every_read_is_select_only() {
    for sql in [GUEST_SQL, PICTURE_SQL] {
        for never in ["INSERT", "UPDATE", "DELETE", "EXEC", "ALTER", "LIKE"] {
            assert!(!sql.contains(never), "{never} in {sql}");
        }
    }
    assert!(!GUEST_SQL.contains("{1}"));
    assert!(!PICTURE_SQL.contains("{0}"));
}
