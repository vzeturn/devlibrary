//! Wire DTOs and constants (port of `MM.PdaOrder.Sync.Contracts/Wire`). Every DTO of the
//! snake_case contexts implements [`WireJson`](crate::contracts::WireJson).

mod blobs;
mod check_admin;
mod check_split;
mod discount;
mod envelope;
mod fingerprint;
mod fo_ar;
mod fo_guest_picture;
mod fo_hotel_date;
mod fo_inhouse;
mod foc;
mod hops;
mod legacy_import;
mod line_edit;
mod meal_check;
mod meal_groups;
mod money;
mod money_card;
mod order;
mod other_pay;
mod pos_bills;
mod pos_order_residue;
mod pos_po_number_read;
mod pos_revenue;
mod pos_stock;
mod pos_verbs;
mod print;
mod site_commands;
mod site_events;
mod staff_sync;
mod streams;
mod sync_verify;
mod table_commands;
mod tip_group;
mod txn_ar_correction;
mod txn_ar_post;
mod txn_commands;
mod txn_counters;
mod txn_fo_post;
mod txn_room_charge;
mod txn_shift;
mod txn_stock;
mod txn_stock_count;
mod txn_stock_issue;
mod txn_stock_receipt;
mod void_closed;

pub use blobs::{SyncBlobRef, SyncBlobRefBatch, SyncBlobRefsAck, blob_contract};
pub use check_admin::{OrderCheckLockPayload, OrderCheckOwnerPayload, check_lock_modes};
pub use check_split::{OrderCheckSplitPayload, check_split_kinds};
pub use discount::{
    OrderDiscountApplyPayload, OrderDiscountApplyResult, OrderDiscountRemovePayload,
    OrderDiscountRemoveResult, discount_command_reasons,
};
pub use envelope::{
    CommandStatus, StreamLag, StreamResnapshot, SyncBatch, SyncCommand, SyncCommandResult,
    SyncHeartbeat, SyncMode, SyncRow, SyncTombstone, wire_version,
};
pub use fingerprint::{CheckStateFingerprint, CheckStateHeader, CheckStateLine, check_aggregate};
pub use fo_ar::{FoArAccount, FoArSearchPayload, FoArSearchResult};
pub use fo_guest_picture::{FoGuestPicturePayload, FoGuestPictureResult, fo_guest_picture_reasons};
pub use fo_hotel_date::{FoHotelDatePayload, FoHotelDateResult, fo_hotel_date_reasons};
pub use fo_inhouse::{FoInHouseGuest, FoInHouseSearchPayload, FoInHouseSearchResult};
pub use foc::{OrderFocSettlePayload, foc_command_reasons};
pub use hops::{BatchHops, ResultHops, with_t_sent};
pub use legacy_import::{
    LegacyImportAck, LegacyImportBranchAck, LegacyImportHostPrinterAck, LegacyImportTableAck,
    legacy_import_wire,
};
pub use line_edit::{OrderItemNotePayload, OrderItemQtyPayload};
pub use meal_check::{
    FoMealPackage, FoMealPackagePayload, FoMealPackageResult, PosMealCheckPostPayload,
    PosMealCheckPostResult, meal_check_outcomes, meal_check_reasons,
};
pub use meal_groups::{FoMealGroup, FoMealGroupsPayload, FoMealGroupsResult};
pub use money::{
    OrderCheckClosePayload, OrderCheckCloseResult, OrderCheckReopenPayload, OrderCheckReopenResult,
    OrderRoomChargePayload, OrderTenderAddPayload, OrderTenderRemovePayload, money_command_reasons,
    money_command_types,
};
pub use money_card::{
    MoneyCardBalancePayload, MoneyCardBalanceResult, MoneyCardIssuePayload, MoneyCardStoreAccount,
    MoneyCardStoreEntry, MoneyCardTopUpPayload, MoneyCardTopUpResult, money_card_reasons,
    money_card_types,
};
pub use order::{
    OrderCheckLine, OrderCheckOpenPayload, OrderCheckResult, OrderComboPostPayload,
    OrderCoversPayload, OrderItemPostPayload, OrderItemVoidPayload, OrderSendPayload,
    order_aggregate, order_command_reasons, order_command_types,
};
pub use other_pay::{OrderRoundingSetPayload, OrderTipAddPayload};
pub use pos_bills::{
    PosBill, PosBillListPayload, PosBillListResult, PosBillPayment, pos_bill_statuses,
};
pub use pos_order_residue::{
    PosOrderResiduePayload, PosOrderResidueResult, PosResidueCheck, PosResidueInfo,
};
pub use pos_po_number_read::{PosPoNumberReadPayload, PosPoNumberReadResult, PosPoNumberRow};
pub use pos_revenue::{PosRevenueDay, PosRevenueSummaryPayload, PosRevenueSummaryResult};
pub use pos_stock::{
    PosStockBalance, PosStockBalancePayload, PosStockBalanceResult, pos_stock_types,
};
pub use pos_verbs::{
    MemberPointsBalancePayload, OrderCurrencyTenderPayload, OrderDepositSettlePayload,
    OrderGiftcardTenderPayload, OrderTenderDepositPayload, OrderTenderForeignPayload,
    OrderTenderGiftcardPayload, pos_verb_reasons,
};
pub use print::{
    PrintQueueAutoFill, PrintQueueInfo, PrintQueueReport, PrintQueueReportResult,
    print_queue_kinds, print_queue_limits, print_spooler_address,
};
pub use site_commands::{
    KdsLineStatePayload, KdsLineStateResult, MasterUpsertPayload, MasterUpsertResult,
    ReservationCancelPayload, ReservationSavePayload, ReservationSavedResult, SiteCommandDelivery,
    SiteCommandSpec, SyncResnapshotPayload, SyncResnapshotResult, kds_line_actions,
    site_command_contract, site_command_reasons, site_command_types,
};
pub use site_events::{
    SiteEvent, SiteEventBatch, site_event_levels, site_event_limits, site_event_sources,
};
pub use staff_sync::{
    StaffClerk, StaffSnapshot, staff_function_ids, staff_pin_status, staff_sync_error_codes,
    staff_sync_limits, staff_sync_routes,
};
pub use streams::sync_streams;
pub use sync_verify::{
    SyncVerifyCommandResult, SyncVerifyPayload, SyncVerifySkippedTable, SyncVerifyTableResult,
    sync_verify_repair,
};
pub use table_commands::{
    OrderCheckCancelEmptyPayload, OrderCheckExpectation, OrderCheckMergePayload,
    OrderItemsMovePayload, OrderMultiCheckResult, OrderPoNumberPayload, OrderTableChangePayload,
    OrderTableTransferPayload, is_local_timestamp, multi_check_aggregate, table_command_reasons,
    table_command_types,
};
pub use tip_group::{
    PosTipGroupSyncPayload, PosTipGroupSyncResult, TipGroupRow, tip_group_outcomes,
    tip_group_reasons,
};
pub use txn_ar_correction::{
    MAX_ACCOUNT as AR_CORRECTION_MAX_ACCOUNT, TxnArFolioTransferPayload, TxnArFolioTransferResult,
    TxnArUnapplyPayload, TxnArUnapplyResult, txn_ar_correction_outcomes, txn_ar_correction_reasons,
    txn_ar_correction_scope, txn_ar_correction_types,
};
pub use txn_ar_post::{
    MAX_ACCOUNT as AR_POST_MAX_ACCOUNT, TxnArPostInvoicePayload, TxnArPostInvoiceResult,
    txn_ar_post_outcomes, txn_ar_post_reasons, txn_ar_post_scope, txn_ar_post_types,
};
pub use txn_commands::{
    TxnSnapshotPayload, TxnSnapshotResult, TxnTableRows, json_int64 as txn_json_int64,
    txn_command_types, txn_outcomes, txn_reasons, txn_scopes,
};
pub use txn_counters::{
    TxnCounterFloor, TxnCounterState, TxnCountersPayload, TxnCountersResult, txn_counter_names,
};
pub use txn_fo_post::{
    MAX_FOLIO as FO_POST_MAX_FOLIO, MAX_LINES as FO_POST_MAX_LINES, STS_CODES as FO_POST_STS_CODES,
    TxnFoPostBatchPayload, TxnFoPostBatchResult, TxnFoPostLine, txn_fo_post_outcomes,
    txn_fo_post_reasons, txn_fo_post_scope, txn_fo_post_types,
};
pub use txn_room_charge::{
    TxnRoomChargePayload, TxnRoomChargeResult, TxnRoomChargeVoidPayload, room_charge_hash_line,
    txn_room_charge_scope,
};
pub use txn_shift::{
    TxnCashPayload, TxnShiftMoneyLine, TxnShiftPayload, TxnShiftResult, is_amount as txn_is_amount,
    is_moment as txn_is_moment,
};
pub use txn_stock::{
    TxnStockDepletePayload, TxnStockLine, TxnStockRestorePayload, TxnStockResult, stock_hash_line,
    txn_stock_reasons, txn_stock_scope, txn_stock_types,
};
pub use txn_stock_count::{
    TxnStockCountLine, TxnStockCountPayload, TxnStockCountResult, stock_count_hash_line,
    txn_stock_count_scope, txn_stock_count_types,
};
pub use txn_stock_issue::{
    TxnStockIssueLine, TxnStockIssuePayload, TxnStockIssueResult, stock_issue_hash_line,
    txn_stock_issue_scope, txn_stock_issue_types,
};
pub use txn_stock_receipt::{
    TxnStockReceiptLine, TxnStockReceiptPayload, TxnStockReceiptResult, stock_receipt_hash_line,
    txn_stock_receipt_scope, txn_stock_receipt_types,
};
pub use void_closed::{
    OrderCheckVoidClosedPayload, OrderCheckVoidClosedResult, void_closed_command_reasons,
};
