-- OW1c order verbs (ADR 0107): the store-side write of order.covers, as a narrow column grant to [pda_sync]. No schema
-- change and no vendor object is altered (docs/internal/pos-compat.md); idempotent (GRANT is repeatable). The batch that uses
-- it is OrderCommandSql.SetCovers (Commands/OrderCommandSql.BatchesOw1c.cs), ported verbatim from the legacy PDA order
-- repository (a test pins the pairing). Reads are db_datareader (050_grants.sql). 070_order_grants.sql is applied and stays
-- as it is; the verbs ADR 0107 keeps guarded (combo, transfer/merge, split, member, course) get no grant.

-- order.covers: the guest and child count of an open check, and who changed it when. The open check already inserts these
-- columns (070), so every supported build has them.
GRANT UPDATE ON OBJECT::dbo.tmpInvoice (NGuest, NChild, LastChgCashier, LastChgTime) TO [pda_sync];

-- order.check_owner (RT-2107 gaps 2, POS WIN cmdChgOpenBy_Click): OpenBy of an open check. The owner list reads CashierDef
-- (db_datareader, 050); LastChgCashier/LastChgTime are granted above. Guarded: a build without the column fails no grant.
IF COL_LENGTH(N'dbo.tmpInvoice', N'OpenBy') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT UPDATE ON OBJECT::dbo.tmpInvoice (OpenBy) TO [pda_sync];';

-- order.check_lock force (RT-2107 gaps 2, POS WIN override of a held bill): who overrode the other terminal's hold, when and
-- from where. isOpen/CloseTime/LastAction are granted by 090; the INSERT of the hold itself by 070. The batch reads
-- HAS_PERMS_BY_NAME and, without all three, closes the row without the override columns.
IF COL_LENGTH(N'dbo.checkopenlog', N'OverrideBy') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT UPDATE ON OBJECT::dbo.checkopenlog (OverrideBy) TO [pda_sync];';
IF COL_LENGTH(N'dbo.checkopenlog', N'OverrideTime') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT UPDATE ON OBJECT::dbo.checkopenlog (OverrideTime) TO [pda_sync];';
IF COL_LENGTH(N'dbo.checkopenlog', N'OverridePC') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT UPDATE ON OBJECT::dbo.checkopenlog (OverridePC) TO [pda_sync];';
