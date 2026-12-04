-- txn.ar_unapply / txn.ar_folio_transfer (RT-1772, ADR 0239): one agent-owned table in the POS database. Additive and idempotent;
-- no vendor object is touched (docs/internal/pos-compat.md).
-- dbo.Pda_ArCorrectionLog: one row per A/R correction key (arcorr:{rvc}:{correction}) the agent has settled, written in the same
--   transaction as the AR write (script 285), so a re-sent correction replays its answer and never writes twice. Kind 'unapply' or
--   'transfer'; Outcome 'unapplied' (the ARApply rows of PaymentNum on InvoiceNum went), 'transferred' (the invoice's detail rows
--   moved from AccountNo to ToAccountNo), 'deleted' (a delete moved the invoice of ReversesKey back) or 'voided' (a delete reached
--   the store before its transfer: the key is a tombstone and the late transfer moves nothing). A refused correction writes no
--   row (it rolls back), so the cloud may send it again once the store is fixed.
IF OBJECT_ID(N'dbo.Pda_ArCorrectionLog', N'U') IS NULL
    CREATE TABLE dbo.Pda_ArCorrectionLog (
        CorrectionKey     VARCHAR(64)      NOT NULL CONSTRAINT PK_Pda_ArCorrectionLog PRIMARY KEY,
        Kind              VARCHAR(12)      NOT NULL,
        Outcome           VARCHAR(12)      NOT NULL,
        AccountNo         BIGINT           NOT NULL,
        ToAccountNo       BIGINT           NULL,
        InvoiceNum        BIGINT           NOT NULL,
        PaymentNum        BIGINT           NULL,
        Amount            DECIMAL(20,2)    NOT NULL,
        RowsTouched       BIGINT           NOT NULL,
        ArDatabase        VARCHAR(128)     NULL,
        ReversesKey       VARCHAR(64)      NULL,
        Reason            NVARCHAR(200)    NULL,
        Actor             NVARCHAR(100)    NULL,
        Approver          NVARCHAR(100)    NULL,
        CommandId         UNIQUEIDENTIFIER NULL,
        LoggedAtUtc       DATETIME2(3)     NOT NULL CONSTRAINT DF_Pda_ArCorrectionLog_LoggedAtUtc DEFAULT SYSUTCDATETIME()
    );
GRANT SELECT, INSERT ON OBJECT::dbo.Pda_ArCorrectionLog TO [pda_sync];
