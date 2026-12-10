-- master.upsert (ADR 0147, RT-0844, ADR 0151): the store-side write of a cloud-owned master row, as narrow column grants to [pda_sync].
-- item_class: the name and change stamp of dbo.IClassDef. RT-0832 adds PaymentMode.PDesc, TaxClassDef.TaxRate, STaxDef.STaxRate and
-- CurrencyDef.ExRate (nothing else of those tables), each only when the build has that column. Reading the row (and its UPDLOCK) needs no
-- extra grant: SELECT comes from db_datareader (050). No schema change, no vendor object is altered
-- (docs/internal/pos-compat.md); idempotent (GRANT is repeatable). The statement that uses this grant is the UpdateSql of
-- the entities of MasterEntities (Commands/IMasterCommandUnit.cs; a test pins the pairing). A build without the table grants
-- nothing, and the command is then refused by SQL Server as a missing row/permission instead of failing the bootstrap.
IF OBJECT_ID(N'dbo.IClassDef', N'U') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT UPDATE ON OBJECT::dbo.IClassDef (ClsName, LastChangeTime) TO [pda_sync];';

IF COL_LENGTH(N'dbo.PaymentMode', N'PDesc') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT UPDATE ON OBJECT::dbo.PaymentMode (PDesc) TO [pda_sync];';

IF COL_LENGTH(N'dbo.TaxClassDef', N'TaxRate') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT UPDATE ON OBJECT::dbo.TaxClassDef (TaxRate) TO [pda_sync];';

IF COL_LENGTH(N'dbo.STaxDef', N'STaxRate') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT UPDATE ON OBJECT::dbo.STaxDef (STaxRate) TO [pda_sync];';

IF COL_LENGTH(N'dbo.CurrencyDef', N'ExRate') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT UPDATE ON OBJECT::dbo.CurrencyDef (ExRate) TO [pda_sync];';

-- RT-0833 (ADR 0154): areas, tables/beds and outlet parameters. A create is a whole-row INSERT (SQL Server has no column-scoped
-- INSERT); the statement names its columns (InsertSql of MasterEntities) and the agent checks the key is absent under UPDLOCK,HOLDLOCK
-- in the same transaction. Updates stay column-scoped; TableStatus and every other vendor column are never written by master.upsert. The same Para grant
-- serves txn.counters (ADR 0161, Commands/SqlTxnCounterUnit.cs), which only ever raises a GetRVCSeqNumber counter row.
IF OBJECT_ID(N'dbo.TableArea', N'U') IS NOT NULL AND COL_LENGTH(N'dbo.TableArea', N'TableAreaName') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT INSERT ON OBJECT::dbo.TableArea TO [pda_sync]; GRANT UPDATE ON OBJECT::dbo.TableArea (TableAreaName) TO [pda_sync];';

IF OBJECT_ID(N'dbo.TableList', N'U') IS NOT NULL AND COL_LENGTH(N'dbo.TableList', N'IsActive') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT INSERT ON OBJECT::dbo.TableList TO [pda_sync]; GRANT UPDATE ON OBJECT::dbo.TableList (Description, TableArea, IsActive, LastChangedBy, LastChangedTime) TO [pda_sync];';

IF OBJECT_ID(N'dbo.Para', N'U') IS NOT NULL AND COL_LENGTH(N'dbo.Para', N'ParaStr') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT INSERT ON OBJECT::dbo.Para TO [pda_sync]; GRANT UPDATE ON OBJECT::dbo.Para (ParaStr) TO [pda_sync];';

-- RT-0831 (ADR 0156, 0157): the menu. Updates: item name/price/group/class/flags and its change stamp, group name, menu category
-- name/flag/order, the shown flag of an item in a category, discount code fields and its void stamp, meal period name/hours/status.
-- INSERT (no column-scoped form exists) for the cloud's creates, which copy the vendor columns they do not edit from a template row.
-- No DELETE: hiding is a field. An update never writes PrintName, stock, cost, recipe, report group or any other vendor column.
IF OBJECT_ID(N'dbo.ItemDef', N'U') IS NOT NULL AND COL_LENGTH(N'dbo.ItemDef', N'LastChangeBy') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT INSERT ON OBJECT::dbo.ItemDef TO [pda_sync]; GRANT UPDATE ON OBJECT::dbo.ItemDef (IName, Price, IGroup, IClass, IActive, OpenPrice, isPkg, LastChangeBy, LastChangeTime) TO [pda_sync];';

-- RT-0979 (ADR 0160): combos. The item flag isPkg above marks one; its components are PkgDef rows (quantity, own price, use-item-price
-- flag, order). INSERT for a new component; no DELETE, a component is never removed by the cloud.
IF OBJECT_ID(N'dbo.PkgDef', N'U') IS NOT NULL AND COL_LENGTH(N'dbo.PkgDef', N'DisplayOrder') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT INSERT ON OBJECT::dbo.PkgDef TO [pda_sync]; GRANT UPDATE ON OBJECT::dbo.PkgDef (IQty, IPrice, UseItemPrice, DisplayOrder) TO [pda_sync];';

IF COL_LENGTH(N'dbo.IGroupDef', N'GName') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT INSERT ON OBJECT::dbo.IGroupDef TO [pda_sync]; GRANT UPDATE ON OBJECT::dbo.IGroupDef (GName) TO [pda_sync];';

IF OBJECT_ID(N'dbo.ItemMenu', N'U') IS NOT NULL AND COL_LENGTH(N'dbo.ItemMenu', N'MenuOrder') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT INSERT ON OBJECT::dbo.ItemMenu TO [pda_sync]; GRANT UPDATE ON OBJECT::dbo.ItemMenu (MenuName, MenuActive, MenuOrder) TO [pda_sync];';

IF COL_LENGTH(N'dbo.RVCItemMenu', N'ItemShow') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT INSERT ON OBJECT::dbo.RVCItemMenu TO [pda_sync]; GRANT UPDATE ON OBJECT::dbo.RVCItemMenu (ItemShow) TO [pda_sync];';

-- RT-2108: rvc_item_price writes the outlet sell price of an existing RVCItem row; update only (no INSERT), and the key, the print
-- name and the flags are never written.
IF COL_LENGTH(N'dbo.RVCItem', N'Price') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT UPDATE ON OBJECT::dbo.RVCItem (Price) TO [pda_sync];';
IF COL_LENGTH(N'dbo.RVCItem', N'WPrice') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT UPDATE ON OBJECT::dbo.RVCItem (WPrice) TO [pda_sync];';

IF OBJECT_ID(N'dbo.DiscountCode', N'U') IS NOT NULL AND COL_LENGTH(N'dbo.DiscountCode', N'VoidedAt') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT INSERT ON OBJECT::dbo.DiscountCode TO [pda_sync]; GRANT UPDATE ON OBJECT::dbo.DiscountCode (DscName, DscByAmount, DscAmount, isOpen, IsVoided, VoidedBy, VoidedAt) TO [pda_sync];';

IF OBJECT_ID(N'dbo.MealPeriod', N'U') IS NOT NULL AND COL_LENGTH(N'dbo.MealPeriod', N'Status') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT INSERT ON OBJECT::dbo.MealPeriod TO [pda_sync]; GRANT UPDATE ON OBJECT::dbo.MealPeriod (MealName, FromTime, ToTime, Status) TO [pda_sync];';

-- RT-1557 (ADR 0186): the FO posting links PostToSmile joins. Update only (no INSERT): account code, folio and sub-account of an
-- existing RVCLinkCode row; the key (outlet, meal period, link item) and LinkType are never written.
IF OBJECT_ID(N'dbo.RVCLinkCode', N'U') IS NOT NULL AND COL_LENGTH(N'dbo.RVCLinkCode', N'SubAccNo') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT UPDATE ON OBJECT::dbo.RVCLinkCode (LinkCode, LinkFolio, SubAccNo) TO [pda_sync];';

-- RT-1557 S020 (ADR 0186): trn_link writes the FO link columns of an existing TrnLinkByRVC row; the key (outlet, TrnCode,
-- TrnSubCode) is never written.
IF OBJECT_ID(N'dbo.TrnLinkByRVC', N'U') IS NOT NULL AND COL_LENGTH(N'dbo.TrnLinkByRVC', N'LinkTaxCode') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT UPDATE ON OBJECT::dbo.TrnLinkByRVC (LinkCode, LinkFolio, LinkSrcCode, LinkSTaxCode, LinkTaxCode) TO [pda_sync];';

-- RT-1557 S021 (ADR 0186): discount_detail_link writes the FO link and BO accounts of an existing DiscountDtl row; the key
-- (outlet, meal period, discount code, item class) and the discount % are never written.
IF OBJECT_ID(N'dbo.DiscountDtl', N'U') IS NOT NULL AND COL_LENGTH(N'dbo.DiscountDtl', N'TaxAccount') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT UPDATE ON OBJECT::dbo.DiscountDtl (LinkCode, LinkFolio, AccountCode, SrcAccount, STaxAccount, TaxAccount) TO [pda_sync];';

-- RT-1557 S022 (ADR 0186): tax_class_link, special_tax_link and surcharge_link write the FO links of an existing tax class,
-- special tax or service charge class; the code and the rate are never written by these entities.
IF OBJECT_ID(N'dbo.TaxClassDef', N'U') IS NOT NULL AND COL_LENGTH(N'dbo.TaxClassDef', N'PostAccLink') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT UPDATE ON OBJECT::dbo.TaxClassDef (PreAccLink, MidAccLink, PostAccLink) TO [pda_sync];';
IF OBJECT_ID(N'dbo.STaxDef', N'U') IS NOT NULL AND COL_LENGTH(N'dbo.STaxDef', N'LinkCode') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT UPDATE ON OBJECT::dbo.STaxDef (LinkCode) TO [pda_sync];';
IF OBJECT_ID(N'dbo.SurChgDef', N'U') IS NOT NULL AND COL_LENGTH(N'dbo.SurChgDef', N'PostAccLink') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT UPDATE ON OBJECT::dbo.SurChgDef (PreAccLink, MidAccLink, PostAccLink) TO [pda_sync];';

-- RT-1557 S023 (ADR 0186): item_class_link and currency_link write the FO links of an existing item class or currency; the name,
-- the exchange rate and the key are never written by these entities (IClassDef.LastChangeTime is already granted above).
IF OBJECT_ID(N'dbo.IClassDef', N'U') IS NOT NULL AND COL_LENGTH(N'dbo.IClassDef', N'PostAccLink') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT UPDATE ON OBJECT::dbo.IClassDef (PreAccLink, MidAccLink, PostAccLink) TO [pda_sync];';
IF OBJECT_ID(N'dbo.CurrencyDef', N'U') IS NOT NULL AND COL_LENGTH(N'dbo.CurrencyDef', N'PostAccLink') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT UPDATE ON OBJECT::dbo.CurrencyDef (PreAccLink, MidAccLink, PostAccLink) TO [pda_sync];';
-- card_type_link (CCardDef): the FO links of a card type only; the key and the acquirer details are never written.
IF OBJECT_ID(N'dbo.CCardDef', N'U') IS NOT NULL AND COL_LENGTH(N'dbo.CCardDef', N'PostAccLink') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT UPDATE ON OBJECT::dbo.CCardDef (PreAccLink, MidAccLink, PostAccLink) TO [pda_sync];';

-- RT-1557 S018 (ADR 0198): payment_mode_link writes the FO interface fields of an existing payment mode; the key, the code (PMode),
-- the type and the name (payment_mode) are never written by this entity.
IF OBJECT_ID(N'dbo.PaymentMode', N'U') IS NOT NULL AND COL_LENGTH(N'dbo.PaymentMode', N'ZeroPayment') IS NOT NULL
    EXECUTE sys.sp_executesql N'GRANT UPDATE ON OBJECT::dbo.PaymentMode (Interface, IntFolio, TrnCode, TrnSub, VoidTax, VoidSTax, VoidSrc, ZeroPayment) TO [pda_sync];';
