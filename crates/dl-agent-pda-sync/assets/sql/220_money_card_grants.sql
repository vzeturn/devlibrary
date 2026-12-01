-- Money card verbs (ADR 0208, RT-1558 S033b): moneycard.issue / moneycard.topup / moneycard.balance on a site-authoritative
-- tenant, POS WIN frmMoneyCardAdd parity in local mode. The batches are crates/dl-agent-pda-sync/src/commands/sql_money_card.rs:
-- the issue inserts a MoneyCardAccount row and fills it like the vendor CheckIn (after closing a leftover account of the card
-- like CheckOutPending), the top-up inserts one MoneyCardTrn row (vendor Add_Trn), the balance reads both tables. These are
-- exactly those table accesses: SELECT and INSERT on the two tables and UPDATE on the MoneyCardAccount columns the vendor
-- updates; nothing on MoneyCardTrn beyond SELECT/INSERT, never DELETE. The identity is read back with SCOPE_IDENTITY (no
-- IDENTITY_INSERT). No schema change and no vendor object is altered (docs/internal/pos-compat.md); idempotent (GRANT is
-- repeatable). A build without the tables (money cards never installed) gets nothing, the verbs then refuse with
-- moneycard_tables_missing; a column a build lacks is skipped (COL_LENGTH), so only the columns it has are granted. A grant that
-- still fails fails the step (logged by the bootstrap), and the verbs are refused with SQL_GRANTS_MISSING until it is repaired.
DECLARE @grants TABLE (obj sysname, perm nvarchar(10), col sysname NULL);
INSERT INTO @grants (obj, perm, col) VALUES
    -- the read of the three verbs and the new rows of the issue and the top-up.
    (N'MoneyCardAccount',  N'SELECT', NULL),
    (N'MoneyCardAccount',  N'INSERT', NULL),
    (N'MoneyCardTrn',      N'SELECT', NULL),
    (N'MoneyCardTrn',      N'INSERT', NULL),
    -- the issue fills the new account like the vendor CheckIn (AccountStatus 100, then 0).
    (N'MoneyCardAccount',  N'UPDATE', N'AccountID'),
    (N'MoneyCardAccount',  N'UPDATE', N'AccName'),
    (N'MoneyCardAccount',  N'UPDATE', N'AccNotes'),
    (N'MoneyCardAccount',  N'UPDATE', N'CreateTime'),
    (N'MoneyCardAccount',  N'UPDATE', N'CreateBy'),
    (N'MoneyCardAccount',  N'UPDATE', N'ValidFrom'),
    (N'MoneyCardAccount',  N'UPDATE', N'ValidTo'),
    (N'MoneyCardAccount',  N'UPDATE', N'AccountType'),
    (N'MoneyCardAccount',  N'UPDATE', N'AccountStatus'),
    (N'MoneyCardAccount',  N'UPDATE', N'CardDeposit'),
    (N'MoneyCardAccount',  N'UPDATE', N'CreateOnShift'),
    (N'MoneyCardAccount',  N'UPDATE', N'CreditLimit'),
    (N'MoneyCardAccount',  N'UPDATE', N'CardNumber'),
    -- the issue closes a leftover account of the card first, like the vendor CheckOutPending (AccountStatus 9).
    (N'MoneyCardAccount',  N'UPDATE', N'CloseTime'),
    (N'MoneyCardAccount',  N'UPDATE', N'CloseBy'),
    (N'MoneyCardAccount',  N'UPDATE', N'CloseOnShift'),
    (N'MoneyCardAccount',  N'UPDATE', N'CardReturned'),
    (N'MoneyCardAccount',  N'UPDATE', N'COMode'),
    (N'MoneyCardAccount',  N'UPDATE', N'CONotes');

DECLARE @obj sysname, @perm nvarchar(10), @col sysname, @sql nvarchar(max);
DECLARE g CURSOR LOCAL FAST_FORWARD FOR SELECT obj, perm, col FROM @grants;
OPEN g;
FETCH NEXT FROM g INTO @obj, @perm, @col;
WHILE @@FETCH_STATUS = 0
BEGIN
    IF OBJECT_ID(N'dbo.' + QUOTENAME(@obj), N'U') IS NOT NULL
        AND (@col IS NULL OR COL_LENGTH(N'dbo.' + QUOTENAME(@obj), @col) IS NOT NULL)
    BEGIN
        SET @sql = N'GRANT ' + @perm + N' ON OBJECT::dbo.' + QUOTENAME(@obj)
            + CASE WHEN @col IS NULL THEN N'' ELSE N' (' + QUOTENAME(@col) + N')' END + N' TO [pda_sync];';
        EXECUTE sys.sp_executesql @sql;
    END;
    FETCH NEXT FROM g INTO @obj, @perm, @col;
END;
CLOSE g;
DEALLOCATE g;
