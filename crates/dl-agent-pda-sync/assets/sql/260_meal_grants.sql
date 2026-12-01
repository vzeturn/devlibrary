-- fo.meal_package, fo.meal_groups and pos.meal_check_post (RT-1737 S117, RT-1738 S121, ADR 0233 / ADR 0235; RT-1751 for the grants).
-- The statements are crates/dl-agent-pda-sync/src/commands/sql_meal_check.rs and sql_meal_groups.rs. Run from the POS database like
-- the rest. In the Front Office database named by dbo.Para 'InterfaceDB' (default SMILE_FO; first RVC row, name checked against
-- ^[A-Za-z0-9_]+$ and bracketed) [pda_sync] gets a user (when it has none) and SELECT on Folio (the in-house filter of
-- sp_LoadMealCheck), BreakfastCode (the package and its amount) and GroupFolio (the group name): exactly the three tables the meal
-- reads join, nothing else. In the POS database [pda_sync] gets SELECT, INSERT and DELETE on POSMealCheck only: SELECT for the
-- MAX(Seq) of a table without an identity and for the DELETE's WHERE, INSERT for the row of the post, DELETE for the removal of
-- exactly that row on a rolled-back command; never UPDATE. Self-contained; no schema change, no vendor object is altered
-- (docs/internal/pos-compat.md); idempotent (GRANT is repeatable). Without a usable Front Office database, or a table a build lacks,
-- it grants nothing for that; the verb is then refused, never the bootstrap. Unverified on a real store.
DECLARE @fo sysname = (SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.Para WHERE ParaName = N'InterfaceDB' AND ParaStr IS NOT NULL AND LTRIM(RTRIM(ParaStr)) <> N'' ORDER BY RVC);
IF @fo IS NULL SET @fo = N'SMILE_FO';
IF @fo NOT LIKE N'%[^A-Za-z0-9_]%' AND DB_ID(@fo) IS NOT NULL AND DB_ID(@fo) <> DB_ID()
BEGIN
    DECLARE @sql nvarchar(max) = N'USE ' + QUOTENAME(@fo) + N';
        IF NOT EXISTS (SELECT 1 FROM sys.database_principals WHERE name = N''pda_sync'')
            CREATE USER [pda_sync] FOR LOGIN [pda_sync];
        IF OBJECT_ID(N''dbo.Folio'', N''U'') IS NOT NULL
            GRANT SELECT ON OBJECT::dbo.Folio TO [pda_sync];
        IF OBJECT_ID(N''dbo.BreakfastCode'', N''U'') IS NOT NULL
            GRANT SELECT ON OBJECT::dbo.BreakfastCode TO [pda_sync];
        IF OBJECT_ID(N''dbo.GroupFolio'', N''U'') IS NOT NULL
            GRANT SELECT ON OBJECT::dbo.GroupFolio TO [pda_sync];';
    EXECUTE sys.sp_executesql @sql;
END
IF OBJECT_ID(N'dbo.POSMealCheck', N'U') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT SELECT, INSERT, DELETE ON OBJECT::dbo.POSMealCheck TO [pda_sync];';
