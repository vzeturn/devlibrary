//! The `fo.ar_search` SQL (RT-1558 S030): it reads A/R accounts only, every value is a
//! parameter and the database (`GlobPara ARDatabase`) is the only interpolated text.

use super::super::fo_common::DATABASE_ACCESS_SQL;
use super::super::sql_fo_ar::*;
use super::sql::{bound, free};
use dl_tds::Param;

#[test]
fn the_sql_reads_ar_accounts_only_with_every_value_a_parameter() {
    for sql in [SQL, SQL_ALL] {
        for has in [
            "ISNULL(IsAR, 0) = 1",
            "ISNULL(Deleted, 0) = 0",
            "TOP (@Limit)",
            "{0}.dbo.CLIENT",
            "AS varbinary(400)) AS ClientName",
            "AS varbinary(100)) AS VATCode",
            "CAST(ISNULL(CreditHoldFlag, 0) AS int)",
        ] {
            assert!(sql.contains(has), "{has}");
        }
        for never in ["INSERT", "UPDATE", "DELETE", "{1}", "LIKE", "TRAN"] {
            assert!(!sql.contains(never), "{never}");
        }
    }
    assert!(SQL.contains("CAST(ClientFolioNum AS bigint) = @No"));
    assert!(SQL.contains("LTRIM(RTRIM(VATCode)) = @Q"));
    assert!(!SQL_ALL.contains("@Q") && !SQL_ALL.contains("@No"));
    assert!(AR_DATABASE_SQL.contains("ParaName = 'ARDatabase'"));
    assert!(AR_DATABASE_SQL.contains("FROM dbo.GlobPara"));
    assert_eq!(AR_CAP, 2000);
}

#[test]
fn a_number_binds_the_account_and_the_query_and_a_text_binds_only_the_cap() {
    let by_number = statement(true, "SMILE_BO");
    assert!(by_number.contains("FROM [SMILE_BO].dbo.CLIENT"));
    let number = parameters("305", 10);
    assert_eq!(free(&by_number, true), bound(&number));
    assert!(matches!(
        number[1].value(),
        dl_tds::ParamValue::I64(Some(305))
    ));
    let too_long = parameters(&"9".repeat(30), 10);
    assert!(matches!(
        too_long[1].value(),
        dl_tds::ParamValue::I64(Some(-1))
    ));

    let by_name = statement(false, "AR_2");
    assert!(by_name.contains("FROM [AR_2].dbo.CLIENT"));
    let name = parameters("cong ty", 10);
    assert_eq!(free(&by_name, true), bound(&name));
    assert!(matches!(
        name[0].value(),
        dl_tds::ParamValue::I32(Some(AR_CAP))
    ));
    assert_eq!(free(AR_DATABASE_SQL, true), bound(&[Param::new("Rvc", 4)]));
    assert_eq!(
        free(DATABASE_ACCESS_SQL, true),
        bound(&[super::super::sql::text_param("Name", Some("SMILE_BO"))])
    );
}
