-- txn.ar_post_invoice (RT-1558 S031): one agent-owned table in the POS database. Additive and idempotent; no vendor object is
-- touched (docs/internal/pos-compat.md).
-- dbo.Pda_ArPostLog: one row per A/R post key (ar:{rvc}:{check}:{posting}) the agent has settled, written in the same transaction
--   as the AR invoice write (script 255), so a re-sent posting replays its answer and never writes twice. Outcome 'posted' (the
--   invoice InvoicePaymentNum went to ArDatabase), 'deleted' (a reversal removed the invoice of ReversesKey), 'voided' (a reversal
--   reached the store before its posting: the key is a tombstone and the late posting writes nothing) or 'skipped' (GlobPara
--   ARNotPostToDB = 1). A refused posting writes no row (it rolls back), so the cloud may send it again once the store is fixed.
IF OBJECT_ID(N'dbo.Pda_ArPostLog', N'U') IS NULL
    CREATE TABLE dbo.Pda_ArPostLog (
        PostKey           VARCHAR(64)      NOT NULL CONSTRAINT PK_Pda_ArPostLog PRIMARY KEY,
        Outcome           VARCHAR(12)      NOT NULL,
        AccountNo         BIGINT           NOT NULL,
        Amount            DECIMAL(20,2)    NOT NULL,
        InvoicePaymentNum BIGINT           NULL,
        ArDatabase        VARCHAR(128)     NULL,
        Reference         NVARCHAR(50)     NULL,
        ReversesKey       VARCHAR(64)      NULL,
        CommandId         UNIQUEIDENTIFIER NULL,
        LoggedAtUtc       DATETIME2(3)     NOT NULL CONSTRAINT DF_Pda_ArPostLog_LoggedAtUtc DEFAULT SYSUTCDATETIME()
    );
GRANT SELECT, INSERT ON OBJECT::dbo.Pda_ArPostLog TO [pda_sync];
