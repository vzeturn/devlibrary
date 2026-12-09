-- Least privilege: read the POS database, write only the agent's own tables. Idempotent (GRANT/sp_addrolemember are repeatable).
-- sp_addrolemember (not ALTER ROLE ... ADD MEMBER, SQL Server 2012+) so the script also runs on SQL Server 2008 / 2008 R2.
IF NOT EXISTS (
    SELECT 1 FROM sys.database_role_members m
    JOIN sys.database_principals r ON r.principal_id = m.role_principal_id AND r.name = N'db_datareader'
    JOIN sys.database_principals u ON u.principal_id = m.member_principal_id AND u.name = N'pda_sync')
    EXECUTE sys.sp_addrolemember N'db_datareader', N'pda_sync';
GRANT SELECT, INSERT, UPDATE ON OBJECT::dbo.Pda_SyncCommandLog TO [pda_sync];
GRANT SELECT, INSERT, UPDATE, DELETE ON OBJECT::dbo.Pda_SyncState TO [pda_sync];
GRANT VIEW DATABASE STATE TO [pda_sync];
