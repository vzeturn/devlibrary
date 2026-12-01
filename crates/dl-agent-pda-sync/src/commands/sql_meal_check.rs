//! [`FoMealSource`] and [`MealCheckUnit`] on the store (RT-1737 S117). The Front Office database
//! is the RVC's `Para InterfaceDB`, else `SMILE_FO` (`resolve_database`: plain name,
//! `HAS_DBACCESS`, bracketed, the only interpolated text); every value is a parameter. The read is
//! SELECT only, no transaction; the write runs in the command transaction on the POS database.
//! `Folio`/`BreakfastCode` column names are the live vendor ones; the `POSMealCheck` column
//! nullability and whether `Seq` is an identity are unverified on a real store, so the insert
//! takes `SCOPE_IDENTITY()` when `Seq` is an identity and `MAX(Seq) + 1` under an update lock
//! otherwise. Grants: script 260 (210 while the temporary full grant stands) (`db_datareader`/`db_datawriter` on the POS and FO databases).

use dl_tds::{Param, ParamValue, Row};

use super::error::Result;
use super::fo_common::{configured_database, has_access, is_database_name, resolve_database};
use super::meal_check::{FoMealRead, FoMealSource, MealCheckUnit, MealCheckWrite, MealFoDatabase};
use super::meal_groups::FoMealGroupsRead;
use super::sql;
use super::sql_meal_groups;
use super::sql_store::{SqlSiteCommandStore, SqlSiteCommandUnit};
use super::sql_txn_room_charge::fo;
use crate::contracts::mapping::tcvn3;
use crate::contracts::wire::{FoMealPackage, PosMealCheckPostPayload, meal_check_reasons as why};
use crate::util::ctx::Ctx;

/// The folio filter of `sp_LoadMealCheck` on `{0}` (the bracketed Front Office database):
/// checked in, breakfast included, an active package, staying over `@D`.
pub(super) const FOLIO_FILTER: &str = concat!(
    "  FROM {0}.dbo.Folio f\n",
    "  JOIN {0}.dbo.BreakfastCode b ON b.BreakfastCode = f.BreakfastCode AND ISNULL(b.InActive, 0) = 0\n",
    " WHERE f.FolioStatus = 2 AND ISNULL(f.IncludeBF, 0) = 1\n",
    "   AND @D > CAST(f.ArrivalDate AS date) AND @D <= CAST(f.DepartureDate AS date)\n"
);

/// `NumGuestBF + NumChildBF`, or `NumAdult + NumChild` when that is 0 (`sp_LoadMealCheck`).
pub(super) const ENTITLED: &str = concat!(
    "CAST(CASE WHEN ISNULL(f.NumGuestBF, 0) + ISNULL(f.NumChildBF, 0) > 0\n",
    "          THEN ISNULL(f.NumGuestBF, 0) + ISNULL(f.NumChildBF, 0)\n",
    "          ELSE ISNULL(f.NumAdult, 0) + ISNULL(f.NumChild, 0) END AS int)"
);

/// The columns of one entitled folio ([`package`]), followed by [`ENTITLED`].
pub(super) const PACKAGE_COLUMNS: &str = concat!(
    "SELECT f.FolioNum, RTRIM(f.RoomCode) AS RoomCode, RTRIM(b.BreakfastCode) AS BreakfastCode,\n",
    "       CAST(ISNULL(b.BFDescription, '') AS varbinary(400)) AS BFDescription,\n",
    "       "
);

/// The meal packages of `@Room` on `@MealDate` (`yyyy-MM-dd`, style 23).
pub fn read_statement(database: &str) -> String {
    fo(
        &format!(
            "DECLARE @D date = CONVERT(date, @MealDate, 23);\n{PACKAGE_COLUMNS}{ENTITLED} AS Entitled\n{FOLIO_FILTER}   AND RTRIM(f.RoomCode) = @Room\n ORDER BY f.FolioNum;"
        ),
        database,
    )
}

/// The `POSMealCheck` columns the post writes after `Seq`.
const INSERT_COLUMNS: &str = "FolioNum, RoomCode, Arrival, Departure, ProfileNum, LastName, FirstName, GroupCode, SPCode, SPName, Qty, Price, Amount, TrnCode, TrnSubCode, SPDate, RVC, MealPeriod, PostBy, PostTime, IsChild";

/// The values of [`INSERT_COLUMNS`] from the entitled folio and package.
const INSERT_VALUES: &str = concat!(
    "f.FolioNum, LEFT(RTRIM(f.RoomCode), 10), f.ArrivalDate, f.DepartureDate, f.ProfileNumber,\n",
    "       f.LastName, f.FirstName, f.GroupCode, RTRIM(b.BreakfastCode), LEFT(b.BFDescription, 200),\n",
    "       @Qty, ISNULL(b.BFAmount, 0), @Qty * ISNULL(b.BFAmount, 0), @TrnCode, @TrnSub,\n",
    "       CAST(@D AS datetime), @Rvc, @MealPeriod, @Clerk, GETDATE(), 0\n"
);

/// The folio and package of a post. In house (`@Late` = 0) it must pass the
/// `sp_LoadMealCheck` filter; a late post (the folio checked out before the post ran, `@Late`
/// = 1) needs only the folio, its package and a meal date after arrival: the meal was taken
/// while the cloud read the folio as in house, so the row is written as POS WIN would have.
const POST_PICK: &str = concat!(
    "  FROM {0}.dbo.Folio f\n",
    "  JOIN {0}.dbo.BreakfastCode b ON b.BreakfastCode = f.BreakfastCode\n",
    " WHERE f.FolioNum = @FolioNum AND RTRIM(b.BreakfastCode) = @PackageCode\n",
    "   AND @D > CAST(f.ArrivalDate AS date)\n",
    "   AND (@Late = 1 OR (f.FolioStatus = 2 AND ISNULL(f.IncludeBF, 0) = 1 AND ISNULL(b.InActive, 0) = 0\n",
    "        AND @D <= CAST(f.DepartureDate AS date)))\n"
);

/// One `POSMealCheck` row for `@FolioNum` and `@PackageCode` ([`POST_PICK`]); answers its `Seq`
/// (NULL when nothing was written) and `Late` (1 when the folio was no longer in house).
pub fn insert_statement(database: &str) -> String {
    let pick = POST_PICK;
    let sql = format!(
        concat!(
            "DECLARE @D date = CONVERT(date, @MealDate, 23);\n",
            "DECLARE @Seq bigint = NULL;\n",
            "DECLARE @Late bit = CASE WHEN EXISTS (SELECT 1 FROM {{0}}.dbo.Folio WHERE FolioNum = @FolioNum AND FolioStatus = 2) THEN 0 ELSE 1 END;\n",
            "IF COLUMNPROPERTY(OBJECT_ID('dbo.POSMealCheck'), 'Seq', 'IsIdentity') = 1\n",
            "BEGIN\n",
            "INSERT INTO dbo.POSMealCheck ({cols})\n",
            "SELECT TOP (1) {vals}{pick};\n",
            "IF @@ROWCOUNT = 1 SET @Seq = CAST(SCOPE_IDENTITY() AS bigint);\n",
            "END\n",
            "ELSE\n",
            "BEGIN\n",
            "DECLARE @Next bigint = (SELECT ISNULL(MAX(Seq), 0) + 1 FROM dbo.POSMealCheck WITH (UPDLOCK, HOLDLOCK));\n",
            "INSERT INTO dbo.POSMealCheck (Seq, {cols})\n",
            "SELECT TOP (1) @Next, {vals}{pick};\n",
            "IF @@ROWCOUNT = 1 SET @Seq = @Next;\n",
            "END\n",
            "SELECT @Seq AS Seq, CAST(@Late AS int) AS Late;"
        ),
        cols = INSERT_COLUMNS,
        vals = INSERT_VALUES,
        pick = pick,
    );
    fo(&sql, database)
}

/// Deletes exactly the row a post wrote.
pub const DELETE_SQL: &str =
    "DELETE FROM dbo.POSMealCheck WHERE Seq = @Seq AND RVC = @Rvc AND FolioNum = @FolioNum;";

/// 1 when the POS database has `dbo.POSMealCheck`.
pub const TABLE_SQL: &str =
    "SELECT CASE WHEN OBJECT_ID('dbo.POSMealCheck', 'U') IS NULL THEN 0 ELSE 1 END;";

fn varchar(name: &str, v: &str) -> Param {
    Param::new(name, ParamValue::VarChar(Some(v.to_owned())))
}

/// The parameters of [`read_statement`].
pub fn read_parameters(room: &str, meal_date: &str) -> Vec<Param> {
    vec![varchar("Room", room), varchar("MealDate", meal_date)]
}

/// The parameters of [`insert_statement`].
pub fn insert_parameters(p: &PosMealCheckPostPayload) -> Vec<Param> {
    vec![
        varchar("MealDate", &p.meal_date),
        Param::new("FolioNum", p.folio_num),
        varchar("PackageCode", p.package_code.trim()),
        Param::new("Qty", p.qty),
        Param::new("TrnCode", p.trn_code),
        Param::new("TrnSub", p.trn_sub),
        Param::new("Rvc", p.rvc),
        Param::new("MealPeriod", p.meal_period),
        varchar("Clerk", p.clerk.trim()),
    ]
}

pub(super) fn package(row: &Row) -> Result<FoMealPackage> {
    Ok(FoMealPackage {
        folio_num: sql::int64(row, 0)?,
        room_no: sql::text(row, 1).unwrap_or_default(),
        package_code: sql::text(row, 2).unwrap_or_default(),
        package_name: sql::bytes(row, 3).map(tcvn3::decode).unwrap_or_default(),
        entitled: sql::int32(row, 4)?,
    })
}

impl FoMealSource for SqlSiteCommandStore {
    fn meal_packages(
        &self,
        rvc: i32,
        room: &str,
        meal_date: &str,
        ctx: &Ctx,
    ) -> Result<FoMealRead> {
        let mut c = self.open(ctx)?;
        let r = (|| {
            let Some(database) = resolve_database(&mut c, rvc, ctx)? else {
                return Ok(FoMealRead {
                    packages: Vec::new(),
                    reason: Some(why::DATABASE_INVALID.to_owned()),
                });
            };
            let rows = sql::query(
                &mut c,
                &read_statement(&database),
                &read_parameters(room, meal_date),
                ctx,
            )?;
            let packages = rows
                .rows()
                .iter()
                .map(package)
                .collect::<Result<Vec<_>>>()?;
            Ok(FoMealRead {
                packages,
                reason: None,
            })
        })();
        // A read leaves no transaction behind, so the connection is kept unless it broke.
        self.release(c);
        r
    }

    fn meal_groups(
        &self,
        rvc: i32,
        meal_date: &str,
        group_code: Option<&str>,
        ctx: &Ctx,
    ) -> Result<FoMealGroupsRead> {
        let mut c = self.open(ctx)?;
        let r = (|| {
            let Some(database) = resolve_database(&mut c, rvc, ctx)? else {
                return Ok(FoMealGroupsRead {
                    reason: Some(why::DATABASE_INVALID.to_owned()),
                    ..FoMealGroupsRead::default()
                });
            };
            sql_meal_groups::read(&mut c, &database, meal_date, group_code, ctx)
        })();
        // SELECT only, like the room read: the connection is kept unless it broke.
        self.release(c);
        r
    }
}

impl MealCheckUnit for SqlSiteCommandUnit<'_> {
    fn meal_table_exists(&mut self, ctx: &Ctx) -> Result<bool> {
        let r = sql::query(self.c, TABLE_SQL, &[], ctx)?;
        Ok(sql::scalar(&r).map(sql::to_i32).transpose()? == Some(1))
    }

    fn meal_fo_database(&mut self, rvc: i32, ctx: &Ctx) -> Result<MealFoDatabase> {
        let name = configured_database(self.c, rvc, ctx)?;
        if !is_database_name(&name) {
            return Ok(MealFoDatabase::Invalid);
        }
        Ok(if has_access(self.c, &name, ctx)? {
            MealFoDatabase::Ready(name)
        } else {
            MealFoDatabase::Unreachable(name)
        })
    }

    fn insert_meal_check(
        &mut self,
        database: &str,
        p: &PosMealCheckPostPayload,
        ctx: &Ctx,
    ) -> Result<Option<MealCheckWrite>> {
        let r = sql::query(
            self.c,
            &insert_statement(database),
            &insert_parameters(p),
            ctx,
        )?;
        let Some(row) = r.first().and_then(|s| s.rows().first()) else {
            return Ok(None);
        };
        let Some(seq) = sql::value(row, 0).map(sql::to_i64).transpose()? else {
            return Ok(None);
        };
        let late = sql::value(row, 1).map(sql::to_i32).transpose()? == Some(1);
        Ok(Some(MealCheckWrite { seq, late }))
    }

    fn delete_meal_check(
        &mut self,
        seq: i64,
        p: &PosMealCheckPostPayload,
        ctx: &Ctx,
    ) -> Result<u64> {
        let params = [
            Param::new("Seq", seq),
            Param::new("Rvc", p.rvc),
            Param::new("FolioNum", p.folio_num),
        ];
        sql::execute(self.c, DELETE_SQL, &params, ctx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_read_follows_sp_load_meal_check_with_only_the_database_interpolated() {
        let s = read_statement("SMILE_FO");
        assert!(s.contains("FROM [SMILE_FO].dbo.Folio f"));
        assert!(s.contains("JOIN [SMILE_FO].dbo.BreakfastCode b ON b.BreakfastCode = f.BreakfastCode AND ISNULL(b.InActive, 0) = 0"));
        assert!(s.contains("f.FolioStatus = 2 AND ISNULL(f.IncludeBF, 0) = 1"));
        assert!(
            s.contains("@D > CAST(f.ArrivalDate AS date) AND @D <= CAST(f.DepartureDate AS date)")
        );
        assert!(s.contains(
            "ELSE ISNULL(f.NumAdult, 0) + ISNULL(f.NumChild, 0) END AS int) AS Entitled"
        ));
        assert!(s.contains("RTRIM(f.RoomCode) = @Room"));
        assert!(!s.contains("{0}"));
        let names: Vec<_> = read_parameters("101", "2026-12-01")
            .iter()
            .map(|p| p.name().to_owned())
            .collect();
        assert_eq!(names, ["Room", "MealDate"]);
    }

    #[test]
    fn the_insert_copies_the_entitled_folio_and_answers_its_seq() {
        let s = insert_statement("SMILE_FO");
        assert!(s.contains("INSERT INTO dbo.POSMealCheck (FolioNum, RoomCode"));
        assert!(s.contains("INSERT INTO dbo.POSMealCheck (Seq, FolioNum"));
        assert!(s.contains("f.FolioNum = @FolioNum AND RTRIM(b.BreakfastCode) = @PackageCode"));
        assert!(s.contains("f.ProfileNumber"));
        assert!(s.contains("WITH (UPDLOCK, HOLDLOCK)"));
        assert!(s.ends_with("SELECT @Seq AS Seq, CAST(@Late AS int) AS Late;"));
        assert!(!s.contains("{0}"));
        assert!(DELETE_SQL.contains("Seq = @Seq AND RVC = @Rvc AND FolioNum = @FolioNum"));
    }

    #[test]
    fn a_late_post_drops_only_the_in_house_filter() {
        let s = insert_statement("SMILE_FO");
        assert!(s.contains("DECLARE @Late bit = CASE WHEN EXISTS (SELECT 1 FROM [SMILE_FO].dbo.Folio WHERE FolioNum = @FolioNum AND FolioStatus = 2) THEN 0 ELSE 1 END;"));
        assert!(
            s.contains("WHERE f.FolioNum = @FolioNum AND RTRIM(b.BreakfastCode) = @PackageCode")
        );
        assert!(s.contains("@D > CAST(f.ArrivalDate AS date)"));
        assert!(s.contains("AND (@Late = 1 OR (f.FolioStatus = 2 AND ISNULL(f.IncludeBF, 0) = 1 AND ISNULL(b.InActive, 0) = 0"));
        assert!(!s.contains("{0}") && !s.contains("{{0}}"));
    }
}
