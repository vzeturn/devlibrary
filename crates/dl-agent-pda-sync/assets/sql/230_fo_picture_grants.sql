-- fo.guest_picture and the room lookup read the folio's guest and its avatar like POS WIN frmRoomGuestInfo (RT-1558 S032,
-- ADR 0207). Run from the POS database like the rest. In the Front Office database named by dbo.Para 'InterfaceDB' (default
-- SMILE_FO; first RVC row, name checked against ^[A-Za-z0-9_]+$ and bracketed) [pda_sync] gets a user (when it has none) and
-- SELECT on AdditionalName (the guest of the folio); in SMILE_Picture it gets a user and SELECT on ProfilePicture (the agent
-- reads avatar rows only, IsAvata = 1 and not a signature, never an ID scan). Self-contained; no schema change, no vendor object
-- is altered (docs/internal/pos-compat.md); idempotent (GRANT is repeatable). Without the database or the table it grants
-- nothing for that; the picture is then answered as unavailable, never the bootstrap. A PictureDatabase other than
-- SMILE_Picture in the agent settings needs the same grant by hand. Unverified on a real store.
DECLARE @fo sysname = (SELECT TOP 1 LTRIM(RTRIM(ParaStr)) FROM dbo.Para WHERE ParaName = N'InterfaceDB' AND ParaStr IS NOT NULL AND LTRIM(RTRIM(ParaStr)) <> N'' ORDER BY RVC);
IF @fo IS NULL SET @fo = N'SMILE_FO';
IF @fo NOT LIKE N'%[^A-Za-z0-9_]%' AND DB_ID(@fo) IS NOT NULL AND DB_ID(@fo) <> DB_ID()
BEGIN
    DECLARE @sql nvarchar(max) = N'USE ' + QUOTENAME(@fo) + N';
        IF NOT EXISTS (SELECT 1 FROM sys.database_principals WHERE name = N''pda_sync'')
            CREATE USER [pda_sync] FOR LOGIN [pda_sync];
        IF OBJECT_ID(N''dbo.AdditionalName'', N''U'') IS NOT NULL
            GRANT SELECT ON OBJECT::dbo.AdditionalName TO [pda_sync];';
    EXECUTE sys.sp_executesql @sql;
END
IF DB_ID(N'SMILE_Picture') IS NOT NULL AND DB_ID(N'SMILE_Picture') <> DB_ID()
BEGIN
    DECLARE @pic nvarchar(max) = N'USE [SMILE_Picture];
        IF NOT EXISTS (SELECT 1 FROM sys.database_principals WHERE name = N''pda_sync'')
            CREATE USER [pda_sync] FOR LOGIN [pda_sync];
        IF OBJECT_ID(N''dbo.ProfilePicture'', N''U'') IS NOT NULL
            GRANT SELECT ON OBJECT::dbo.ProfilePicture TO [pda_sync];';
    EXECUTE sys.sp_executesql @pic;
END
