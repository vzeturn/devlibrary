//! The `fo.meal_groups` SQL (RT-1738 S121, ADR 0235) on the RVC's Front Office database
//! (`resolve_database`, bracketed, the only interpolated text; every value a parameter). A group
//! is `Folio.GroupCode` over the folios that pass the `sp_LoadMealCheck` filter, its name the
//! `GroupFolio.GroupName` (TCVN3 bytes, decoded here; `MM_Pos_GetMealGroups` of the PMS port reads
//! the same join). SELECT only; grants: script 260 (210 while the temporary full grant stands) (`db_datareader` on the FO database).

use dl_tds::{Param, ParamValue, Row};

use super::error::Result;
use super::meal_groups::FoMealGroupsRead;
use super::sql;
use super::sql_meal_check::{ENTITLED, FOLIO_FILTER, PACKAGE_COLUMNS, package};
use super::sql_txn_room_charge::fo;
use super::sqlreg::Reader;
use crate::contracts::mapping::tcvn3;
use crate::contracts::wire::FoMealGroup;
use crate::util::ctx::Ctx;

/// The most groups one read answers before the search ranks them.
pub const MAX_READ: usize = 500;

/// The groups in house with a meal package on `@MealDate`, every one or only `@Group` (NULL:
/// every one), by code: code, name bytes, entitled folios and meals.
pub fn groups_statement(database: &str) -> String {
    let sql = format!(
        concat!(
            "DECLARE @D date = CONVERT(date, @MealDate, 23);\n",
            "SELECT TOP ({max}) x.GroupCode, CAST(ISNULL(g.GroupName, '') AS varbinary(400)) AS GroupName, x.Folios, x.Entitled\n",
            "  FROM (SELECT RTRIM(f.GroupCode) AS GroupCode, COUNT(*) AS Folios, SUM({entitled}) AS Entitled\n",
            "{filter}",
            "   AND RTRIM(ISNULL(f.GroupCode, '')) <> '' AND (@Group IS NULL OR f.GroupCode = @Group)\n",
            "  GROUP BY RTRIM(f.GroupCode)) x\n",
            "  OUTER APPLY (SELECT TOP (1) gf.GroupName FROM {{0}}.dbo.GroupFolio gf WHERE gf.GroupCode = x.GroupCode) g\n",
            " ORDER BY x.GroupCode;"
        ),
        max = MAX_READ,
        entitled = ENTITLED,
        filter = FOLIO_FILTER,
    );
    fo(&sql, database)
}

/// The entitled folios of group `@Group` on `@MealDate`, the room read's columns.
pub fn group_packages_statement(database: &str) -> String {
    fo(
        &format!(
            "DECLARE @D date = CONVERT(date, @MealDate, 23);\n{PACKAGE_COLUMNS}{ENTITLED} AS Entitled\n{FOLIO_FILTER}   AND f.GroupCode = @Group\n ORDER BY RTRIM(f.RoomCode), f.FolioNum;"
        ),
        database,
    )
}

/// The parameters of both statements: `@Group` is a `varchar` like `Folio.GroupCode`.
pub fn parameters(meal_date: &str, group_code: Option<&str>) -> Vec<Param> {
    vec![
        Param::new("MealDate", ParamValue::VarChar(Some(meal_date.to_owned()))),
        Param::new("Group", ParamValue::VarChar(group_code.map(str::to_owned))),
    ]
}

fn group(row: &Row) -> Result<FoMealGroup> {
    Ok(FoMealGroup {
        group_code: sql::text(row, 0).unwrap_or_default(),
        group_name: sql::bytes(row, 1).map(tcvn3::decode).unwrap_or_default(),
        folios: sql::int32(row, 2)?,
        entitled: sql::int32(row, 3)?,
    })
}

/// Reads the groups (and with `group_code` that group's folios) from `database`.
pub fn read<R: Reader + ?Sized>(
    c: &mut R,
    database: &str,
    meal_date: &str,
    group_code: Option<&str>,
    ctx: &Ctx,
) -> Result<FoMealGroupsRead> {
    let params = parameters(meal_date, group_code);
    let rows = c.read(&groups_statement(database), &params, ctx)?;
    let groups = rows.rows().iter().map(group).collect::<Result<Vec<_>>>()?;
    let packages = match group_code {
        Some(_) if !groups.is_empty() => {
            let rows = c.read(&group_packages_statement(database), &params, ctx)?;
            rows.rows()
                .iter()
                .map(package)
                .collect::<Result<Vec<_>>>()?
        }
        _ => Vec::new(),
    };
    Ok(FoMealGroupsRead {
        groups,
        packages,
        reason: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_group_read_keeps_the_sp_load_meal_check_filter_with_only_the_database_interpolated() {
        let s = groups_statement("SMILE_FO");
        assert!(s.contains("FROM [SMILE_FO].dbo.Folio f"));
        assert!(s.contains("f.FolioStatus = 2 AND ISNULL(f.IncludeBF, 0) = 1"));
        assert!(
            s.contains("@D > CAST(f.ArrivalDate AS date) AND @D <= CAST(f.DepartureDate AS date)")
        );
        assert!(s.contains(
            "RTRIM(ISNULL(f.GroupCode, '')) <> '' AND (@Group IS NULL OR f.GroupCode = @Group)"
        ));
        assert!(s.contains("GROUP BY RTRIM(f.GroupCode)) x"));
        assert!(s.contains("FROM [SMILE_FO].dbo.GroupFolio gf WHERE gf.GroupCode = x.GroupCode"));
        assert!(s.contains("SELECT TOP (500) x.GroupCode"));
        assert!(!s.contains("{0}"));

        let p = group_packages_statement("SMILE_FO");
        assert!(p.contains("CAST(ISNULL(b.BFDescription, '') AS varbinary(400)) AS BFDescription"));
        assert!(p.contains("AND f.GroupCode = @Group"));
        assert!(p.contains("ORDER BY RTRIM(f.RoomCode), f.FolioNum;"));
        assert!(!p.contains("{0}"));

        let names: Vec<_> = parameters("2026-12-01", None)
            .iter()
            .map(|p| p.name().to_owned())
            .collect();
        assert_eq!(names, ["MealDate", "Group"]);
    }
}
