-- txn.fo_post_batch (RT-1558 S027, ADR 0217): one agent-owned table in the POS database. Additive and idempotent; no vendor
-- object is touched (docs/internal/pos-compat.md).
-- dbo.Pda_FoPostLog: one row per Front Office post key (fo:{rvc}:{check}:{batch}) the agent has settled, written in the same
--   transaction as the vendor folio post calls (script 195), so a re-sent batch replays its answer and never posts twice.
--   Outcome 'posted' (the lines went to FolioNum/BalanceCode) or 'voided' (a reversal reached the store before its batch: the key
--   is a tombstone and the late batch posts nothing). ReversesKey names the batch a reversal undoes. A held or failed batch
--   writes no row (it rolls back), so the cloud may send it again once the folio is fixed.
IF OBJECT_ID(N'dbo.Pda_FoPostLog', N'U') IS NULL
    CREATE TABLE dbo.Pda_FoPostLog (
        PostKey     VARCHAR(64)      NOT NULL CONSTRAINT PK_Pda_FoPostLog PRIMARY KEY,
        Outcome     VARCHAR(12)      NOT NULL,
        FolioNum    BIGINT           NOT NULL,
        BalanceCode VARCHAR(10)      NOT NULL,
        PostedLines INT              NOT NULL,
        PostedTotal DECIMAL(20,2)    NOT NULL,
        ReversesKey VARCHAR(64)      NULL,
        CommandId   UNIQUEIDENTIFIER NULL,
        LoggedAtUtc DATETIME2(3)     NOT NULL CONSTRAINT DF_Pda_FoPostLog_LoggedAtUtc DEFAULT SYSUTCDATETIME()
    );
GRANT SELECT, INSERT ON OBJECT::dbo.Pda_FoPostLog TO [pda_sync];
