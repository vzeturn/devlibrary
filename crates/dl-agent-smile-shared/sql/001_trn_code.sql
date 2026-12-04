-- SA_ shared SMILE read layer, slice 1 (RT-1432): the ONE definition of how a
-- (TransactionCode, TransactionSubCode) pair is matched against dbo.TransactionCode.
-- Installed and self-repaired by dl-agent; no project keeps its own copy of this join.
-- Works on every SMILE_FO schema variant (only Code/Sub/Description are required) and
-- on compatibility level 100 (no 2012+ conversion functions).
--
--   dbo.SA_TrnKey(@v)  normalised key of a code or sub code:
--       NULL / blank / '0' / '00' / ' 000 '  -> '0'
--       digits only (<= 18)                  -> leading zeros stripped ('007' -> '7')
--       anything else                        -> UPPER(LTRIM(RTRIM(v)))
--     so int, decimal and varchar columns, padded or not, compare equal.
--
--   dbo.SA_TrnCode_Resolve(@Code, @Sub, @FallbackSub0, @FallbackCode)
--     returns at most ONE row: TransactionCode, TransactionSubCode (as stored),
--     Description, MatchRank (0 exact sub, 1 fell back to sub 0, 2 fell back to code only).
--     Several matching rows -> non-empty Description first, then lowest sub code.
--     @FallbackSub0 = 1: no exact sub -> the code's sub 0 row.
--     @FallbackCode = 1: still nothing -> the code's lowest sub row.
--     No match -> zero rows (use OUTER APPLY).
IF OBJECT_ID('dbo.SA_TrnCode_Resolve') IS NOT NULL DROP FUNCTION dbo.SA_TrnCode_Resolve;
GO
IF OBJECT_ID('dbo.SA_TrnKey') IS NOT NULL DROP FUNCTION dbo.SA_TrnKey;
GO
CREATE FUNCTION dbo.SA_TrnKey(@v nvarchar(40))
RETURNS TABLE AS RETURN
SELECT K = CASE
    WHEN t.s = N'' THEN CAST('0' AS varchar(40))
    WHEN t.s NOT LIKE N'%[^0-9]%' AND LEN(t.s) <= 18 THEN CONVERT(varchar(40), CONVERT(bigint, t.s))
    ELSE CAST(UPPER(t.s) AS varchar(40)) END
FROM (SELECT s = LTRIM(RTRIM(ISNULL(@v, N'')))) t;
GO
-- RT-2058 (Wyndham): dbo.TransactionCode is not the same on every database that gets this layer (SMILE_POS has
-- no TransactionSubCode, an older SMILE_FO may lack Description, a test database has no table at all). The function
-- is therefore built by dynamic SQL from the columns that really exist: a missing sub code reads as '0', a missing
-- description as blank, a missing table as no rows. Nothing here needs more than compatibility level 100.
DECLARE @hasTc bit = CASE WHEN OBJECT_ID(N'dbo.TransactionCode') IS NULL THEN 0 ELSE 1 END;
DECLARE @hasCode bit = CASE WHEN COL_LENGTH(N'dbo.TransactionCode', N'TransactionCode') IS NULL THEN 0 ELSE 1 END;
DECLARE @hasSub bit = CASE WHEN COL_LENGTH(N'dbo.TransactionCode', N'TransactionSubCode') IS NULL THEN 0 ELSE 1 END;
DECLARE @hasDesc bit = CASE WHEN COL_LENGTH(N'dbo.TransactionCode', N'Description') IS NULL THEN 0 ELSE 1 END;
DECLARE @src nvarchar(max) = CASE WHEN @hasTc = 1 AND @hasCode = 1
    THEN N'(SELECT tc.TransactionCode, '
       + CASE WHEN @hasSub = 1 THEN N'tc.TransactionSubCode' ELSE N'CAST(~0~ AS varchar(10))' END + N' AS TransactionSubCode, '
       + CASE WHEN @hasDesc = 1 THEN N'tc.Description' ELSE N'CAST(~~ AS nvarchar(200))' END + N' AS Description FROM dbo.TransactionCode tc)'
    ELSE N'(SELECT CAST(NULL AS varchar(40)) AS TransactionCode, CAST(NULL AS varchar(40)) AS TransactionSubCode, CAST(NULL AS nvarchar(200)) AS Description WHERE 1 = 0)'
    END;
DECLARE @fn nvarchar(max) = N'
CREATE FUNCTION dbo.SA_TrnCode_Resolve(@Code nvarchar(40), @Sub nvarchar(40), @FallbackSub0 bit, @FallbackCode bit)
RETURNS TABLE AS RETURN
SELECT TOP 1 r.TransactionCode, r.TransactionSubCode, r.Description, r.MatchRank
FROM (
    SELECT tc.TransactionCode, tc.TransactionSubCode, tc.Description,
           MatchRank = CASE WHEN ks.K = kq.K THEN 0 WHEN ks.K = ~0~ THEN 1 ELSE 2 END
    FROM ' + @src + N' tc
    CROSS APPLY dbo.SA_TrnKey(tc.TransactionCode) kc
    CROSS APPLY dbo.SA_TrnKey(tc.TransactionSubCode) ks
    CROSS APPLY dbo.SA_TrnKey(@Sub) kq
    CROSS APPLY dbo.SA_TrnKey(@Code) kw
    WHERE kc.K = kw.K
      AND (ks.K = kq.K
           OR (@FallbackSub0 = 1 AND ks.K = ~0~)
           OR @FallbackCode = 1)
) r
ORDER BY r.MatchRank,
         CASE WHEN LTRIM(RTRIM(ISNULL(r.Description, N~~))) = N~~ THEN 1 ELSE 0 END,
         r.TransactionSubCode;';
SET @fn = REPLACE(@fn, N'~', N'''');
EXEC (@fn);
GO
