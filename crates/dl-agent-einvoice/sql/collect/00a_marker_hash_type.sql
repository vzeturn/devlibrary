-- Runs after 00_marker_table.sql (byte-wise name order).
-- RT-2055/2019: a MMEI_Collected that predates this script can carry SourceHash as
-- (n)varchar. The select procs then fail to compile on every install (error 257,
-- "Implicit conversion from nvarchar to varbinary"), the old no-parameter proc
-- stays, and every collect cycle errors. Normalise the column to varbinary(32)
-- by copy (an in-place type change refuses the implicit conversion). The
-- bytes sp_MarkCollected stored in a char column read back exactly through an
-- explicit CONVERT; a value that is not 32 bytes cannot be a fingerprint and
-- becomes NULL (that bill is re-collected once). Dynamic SQL keeps the batch
-- compilable on a table that does not have the new column yet; only
-- compatibility-level-100 syntax is used. Re-runnable after a partial run.
IF EXISTS (SELECT 1 FROM sys.columns
           WHERE object_id = OBJECT_ID('dbo.MMEI_Collected') AND name = 'SourceHash'
             AND system_type_id <> TYPE_ID('varbinary'))
BEGIN
    IF COL_LENGTH('dbo.MMEI_Collected', 'SourceHash_vb') IS NULL
        EXEC('ALTER TABLE dbo.MMEI_Collected ADD SourceHash_vb varbinary(32) NULL');
    EXEC('UPDATE dbo.MMEI_Collected
          SET SourceHash_vb = CASE WHEN DATALENGTH(CONVERT(varbinary(max), SourceHash)) = 32
                                   THEN CONVERT(varbinary(32), SourceHash) END');
    DECLARE @dc sysname, @drop nvarchar(400);
    SELECT @dc = d.name FROM sys.default_constraints d
        JOIN sys.columns c ON c.object_id = d.parent_object_id AND c.column_id = d.parent_column_id
        WHERE d.parent_object_id = OBJECT_ID('dbo.MMEI_Collected') AND c.name = 'SourceHash';
    -- A function call inside the EXEC argument is a syntax error (102): build the text first.
    IF @dc IS NOT NULL
    BEGIN
        SET @drop = N'ALTER TABLE dbo.MMEI_Collected DROP CONSTRAINT ' + QUOTENAME(@dc);
        EXEC(@drop);
    END
    EXEC('ALTER TABLE dbo.MMEI_Collected DROP COLUMN SourceHash');
    EXEC sp_rename 'dbo.MMEI_Collected.SourceHash_vb', 'SourceHash', 'COLUMN';
END
GO
