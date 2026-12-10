-- RT-1429 (reverts RT-1425): [pda_sync] goes back to the narrow per-verb grants (050..260). Agent-run, idempotent repair, no data
-- touched. In the POS database this runs in, [pda_sync] is dropped from db_datawriter and the database-wide EXECUTE is revoked;
-- db_datareader stays there (script 050 adds it as the read baseline of the narrow model). In SMILE_FO and SMILE_BO, when the
-- server has them, it is also dropped from db_datareader (their reads are the per-table SELECT grants of 160/175..177/190/195/230/
-- 245/255/260). The per-object grants of the earlier scripts stay and run before this one, so reads and writes never lose their
-- narrow grant first. Never db_owner or sysadmin; no schema change, no vendor object altered, no other login or password touched;
-- a repeat changes nothing (each DROP MEMBER / REVOKE is guarded by the state it removes).
DECLARE @db sysname, @proc nvarchar(300), @reader nvarchar(1000);
DECLARE @sql nvarchar(max);
DECLARE @pos sysname = DB_NAME();
DECLARE @dbs TABLE (name sysname NOT NULL PRIMARY KEY);
INSERT INTO @dbs (name)
SELECT DISTINCT d.name FROM (VALUES (DB_NAME()), (N'SMILE_FO'), (N'SMILE_BO')) d(name) WHERE DB_ID(d.name) IS NOT NULL;
WHILE EXISTS (SELECT 1 FROM @dbs)
BEGIN
    SELECT TOP (1) @db = name FROM @dbs ORDER BY name;
    SET @reader = CASE WHEN @db = @pos THEN N''
        ELSE N'IF EXISTS (SELECT 1 FROM sys.database_role_members m JOIN sys.database_principals r ON r.principal_id = m.role_principal_id AND r.name = N''db_datareader'' JOIN sys.database_principals u ON u.principal_id = m.member_principal_id AND u.name = N''pda_sync'') EXECUTE sys.sp_droprolemember N''db_datareader'', N''pda_sync'';' END;
    SET @sql = N'IF DATABASE_PRINCIPAL_ID(N''pda_sync'') IS NOT NULL
BEGIN
    ' + @reader + N'
    IF EXISTS (SELECT 1 FROM sys.database_role_members m JOIN sys.database_principals r ON r.principal_id = m.role_principal_id AND r.name = N''db_datawriter'' JOIN sys.database_principals u ON u.principal_id = m.member_principal_id AND u.name = N''pda_sync'') EXECUTE sys.sp_droprolemember N''db_datawriter'', N''pda_sync'';
    IF EXISTS (SELECT 1 FROM sys.database_permissions p
               JOIN sys.database_principals u ON u.principal_id = p.grantee_principal_id AND u.name = N''pda_sync''
               WHERE p.class = 0 AND p.state = ''G'' AND p.permission_name = ''EXECUTE'')
        REVOKE EXECUTE FROM [pda_sync];
END';
    SET @proc = QUOTENAME(@db) + N'.sys.sp_executesql';
    EXECUTE @proc @sql;
    DELETE FROM @dbs WHERE name = @db;
END
