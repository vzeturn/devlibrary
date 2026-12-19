//! Executes the site commands of contract v1 against the store database
//! (`SiteCommandExecutor.cs`, `.Orders.cs`, `.Tables.cs`, `.Combo.cs`; sync S9, ADR 0029).
//! Each command runs in one SQL transaction with its `Pda_SyncCommandLog` row, so a
//! redelivered command id returns the logged result instead of writing twice. A command
//! the agent cannot run (unknown type, invalid payload) is rejected without touching the
//! database; a business refusal (check closed, reservation gone) is logged like an
//! applied command so a replay answers the same.

use std::collections::HashSet;
use std::sync::Arc;

use dl_json::Value as Json;
use dl_uuid::Uuid;

use super::error::{CommandError, Result};
use super::money_card::MoneyCardSource;
use super::po_number_read::PoNumberReadSource;
use super::resnapshot::ResnapshotCommandHandler;
use super::schema_guard::LogOnlyEvents;
use super::schema_guard::TableSchemaGuard;
use super::units::{CommandWork, SiteCommandStore, SiteCommandUnit};
use crate::capture::CaptureNudge;
use crate::config::time::SharedClock;
use crate::contracts::WireJson;
use crate::contracts::mapping::CatalogRowMapper;
use crate::contracts::time::DateTimeOffset;
use crate::contracts::wire::{
    CheckStateFingerprint, CommandStatus, KdsLineStatePayload, KdsLineStateResult,
    OrderCheckCancelEmptyPayload, OrderCheckExpectation, OrderCheckMergePayload,
    OrderCheckOpenPayload, OrderCheckResult, OrderComboPostPayload, OrderCoversPayload,
    OrderItemPostPayload, OrderItemVoidPayload, OrderItemsMovePayload, OrderMultiCheckResult,
    OrderSendPayload, OrderTableChangePayload, OrderTableTransferPayload, ReservationCancelPayload,
    ReservationSavePayload, ReservationSavedResult, SyncCommand, SyncCommandResult,
    check_aggregate, kds_line_actions, money_card_types, money_command_types,
    order_command_reasons as order, order_command_types, pos_stock_types, site_command_reasons,
    site_command_types, table_command_reasons as table, table_command_types,
    txn_ar_correction_types, txn_ar_post_types, txn_command_types, txn_fo_post_types,
    txn_stock_count_types, txn_stock_issue_types, txn_stock_receipt_types, txn_stock_types,
};
use crate::legacy_export::{LEGACY_EXPORT, LegacyExportCommandHandler};
use crate::reporting::{Logger, SiteEvents, Value};
use crate::util::ctx::Ctx;

mod ar_correction;
mod ar_post_invoice;
mod cashier;
mod check_admin;
mod check_split;
mod discount;
mod fo_post_batch;
mod fo_reads;
mod line_edit;
mod master;
mod meal_check_post;
mod money;
mod other_pay;
mod pos_reads;
mod pos_verbs;
mod stock_bill;
mod stock_count;
mod stock_issue;
mod stock_receipt;
mod stock_run;
mod tip_group;
mod txn;
mod txn_counters;
mod txn_room_charge;
mod txn_shift;

/// Rejection reasons the cloud stores in `sync.commands.last_error`
/// (`SiteCommandExecutor.Reasons`).
pub mod reasons {
    /// The agent does not know the command type.
    pub const UNKNOWN_TYPE: &str = "unknown_command_type";
    /// The payload is not a valid instance (`invalid_payload: <problem>`).
    pub const INVALID_PAYLOAD: &str = "invalid_payload";
    /// The check is not open in the RVC.
    pub const CHECK_NOT_FOUND: &str = "check_not_found";
    /// The KDS accept columns are missing on `tmpTrnInfo`.
    pub const KDS_ACCEPT_UNSUPPORTED: &str = "kds_accept_unsupported";
    /// Unaccept of lines none of which was accepted.
    pub const NOT_ACCEPTED: &str = "not_accepted";
    /// Undone of lines none of which was done.
    pub const NOT_DONE: &str = "not_done";
    /// The reservation is not in the RVC.
    pub const RESERVATION_NOT_FOUND: &str = "reservation_not_found";
    /// The check in SMILE_POS no longer matches the expected state the user saw.
    pub const CHECK_CHANGED: &str = super::site_command_reasons::CHECK_CHANGED;
    /// An expected state was sent for an aggregate that is not a check.
    pub const NOT_A_CHECK: &str = "expected_hash_without_check";
}

/// Category of the executor's log lines.
pub const CATEGORY: &str = "MM.PdaOrder.SyncAgent.Commands.SiteCommandExecutor";

/// What the command channel runs a command with (`ICommandExecutor`).
pub trait CommandExecutor: Send + Sync {
    /// Runs `command` once and returns its outcome; an error is a failed command the
    /// cloud retries.
    fn execute(&self, command: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult>;

    /// The outcome already recorded for `command_id` (the store's command log); `None`
    /// when it never ran. Consulted before an expired command is refused.
    fn find_recorded(&self, _command_id: Uuid, _ctx: &Ctx) -> Result<Option<SyncCommandResult>> {
        Ok(None)
    }
}

/// Safe stand-in with no store behind it: refuses everything without side effects
/// (`RejectingCommandExecutor`).
pub struct RejectingCommandExecutor {
    clock: SharedClock,
}

impl RejectingCommandExecutor {
    /// A rejecting executor.
    pub fn new(clock: SharedClock) -> RejectingCommandExecutor {
        RejectingCommandExecutor { clock }
    }
}

impl CommandExecutor for RejectingCommandExecutor {
    fn execute(&self, command: &SyncCommand, _ctx: &Ctx) -> Result<SyncCommandResult> {
        Ok(SyncCommandResult {
            command_id: command.command_id,
            status: CommandStatus::Rejected,
            reason: Some("executor_not_available".to_owned()),
            result: None,
            at_utc: utc_now(&self.clock),
            exec_ms: None,
            hops: Default::default(),
        })
    }
}

/// Re-checks the order grants after SQL Server refused an order verb (the
/// `OrderGrantsMonitor` seam): tells the operator once per episode.
pub trait GrantsCheck: Send + Sync {
    /// Probes the grants now.
    fn check(&self, ctx: &Ctx);
}

/// `clock.GetUtcNow()` as a wire `DateTimeOffset` (offset 0).
pub(crate) fn utc_now(clock: &SharedClock) -> DateTimeOffset {
    DateTimeOffset::from_unix_nanos(clock.now().unix_nanos(), 0)
        .unwrap_or(DateTimeOffset::UNIX_EPOCH)
}

/// Whether `type_` is an order verb: refused at once on a missing grant and nudging
/// capture.
pub fn is_order_verb(type_: &str) -> bool {
    order_command_types::ALL.contains(&type_)
        || table_command_types::ALL.contains(&type_)
        || money_command_types::ALL.contains(&type_)
}

/// The read verbs advertised next to the order verbs (RT-1501), so the cloud can tell an agent
/// that answers them; they are not order verbs ([`is_order_verb`]). The money card verbs
/// (ADR 0208) are advertised too since RT-1751 ([`money_card_types::ALL`], chained in
/// [`runnable_order_types`]): the PDAOrder cloud queues them only for an agent that lists
/// them. They touch no check, so they stay out of [`is_order_verb`].
const ADVERTISED_READS: &[&str] = &[
    site_command_types::POS_PO_NUMBER_READ,
    // RT-1610 S102: the close-day screen tells an agent without the date read from a failure.
    site_command_types::FO_HOTEL_DATE,
    // RT-1737 S117: the meal check tells an agent without the package read from a failure.
    site_command_types::FO_MEAL_PACKAGE,
    // RT-1738 S121: the group search tells an agent without the group read from a failure.
    site_command_types::FO_MEAL_GROUPS,
    // RT-1751: the A/R lookup and the guest picture, so the cloud queues them only for an agent that answers.
    site_command_types::FO_AR_SEARCH,
    site_command_types::FO_GUEST_PICTURE,
];

/// The `txn.*` posting verbs advertised next to the order verbs: the cloud queues them only for
/// an agent that lists them (RT-1558 S027 Front Office batch, S031 A/R invoice, else the rows
/// stay pending). They are not order verbs ([`is_order_verb`]).
const ADVERTISED_TXN: &[&str] = &[
    txn_fo_post_types::FO_POST_BATCH,
    txn_ar_post_types::AR_POST_INVOICE,
    // RT-1737 S117: the meal check write-back into dbo.POSMealCheck.
    site_command_types::POS_MEAL_CHECK_POST,
    // RT-1772 (ADR 0239): the A/R corrections; the cloud refuses a correction while an agent
    // does not advertise them.
    txn_ar_correction_types::AR_UNAPPLY,
    txn_ar_correction_types::AR_FOLIO_TRANSFER,
    // RT-1776 S097: queued only for an agent that advertises the tip group snapshot.
    site_command_types::POS_TIP_GROUP_SYNC,
];

/// The order, table and money command types this agent runs: its heartbeat `commands`
/// (`SiteCommandExecutor.RunnableOrderTypes`, RT-1327), from which the PDA offers a verb
/// only some agents build, such as `order.room_charge`.
pub fn runnable_order_types() -> Vec<String> {
    order_command_types::ALL
        .iter()
        .chain(table_command_types::ALL)
        .chain(money_command_types::ALL)
        .chain(ADVERTISED_READS)
        .chain(money_card_types::ALL)
        .chain(ADVERTISED_TXN)
        .map(|t| (*t).to_owned())
        .collect()
}

/// The site command executor.
pub struct SiteCommandExecutor {
    store: Arc<dyn SiteCommandStore>,
    clock: SharedClock,
    pub(super) log: Logger,
    resnapshot: Option<Arc<ResnapshotCommandHandler>>,
    verify: Option<Arc<super::verify::VerifyCommandHandler>>,
    legacy_export: Option<Arc<LegacyExportCommandHandler>>,
    fo_inhouse: Option<Arc<super::fo_inhouse::FoInHouseSearchCommandHandler>>,
    fo_reads: fo_reads::FoReads,
    pub(super) residue: Option<Arc<dyn super::order_residue::OrderResidueSource>>,
    pub(super) po_number_reads: Option<Arc<dyn PoNumberReadSource>>,
    pub(super) money_card_reads: Option<Arc<dyn MoneyCardSource>>,
    nudge: Option<Arc<dyn CaptureNudge>>,
    grants: Option<Arc<dyn GrantsCheck>>,
    schema: Arc<TableSchemaGuard>,
    /// The host's site events (the reopen audit, RT-1766); log only until `with_events`.
    events: Arc<dyn SiteEvents>,
    reads: pos_reads::PosReads,
    /// The SMILE_BO databases the stock verbs already checked in this run.
    stock_caches: stock_run::StockCaches,
    mapper: Option<Arc<CatalogRowMapper>>,
    pub(super) cashiers: Option<Arc<dyn super::cashier::CashierCommandSupport>>,
}

struct LockedCheck {
    check_no: i64,
    status: Option<i32>,
    matches: bool,
}

impl SiteCommandExecutor {
    /// An executor over `store`; `log` is the root logger. Without
    /// [`with_schema`](Self::with_schema) the table verbs still probe the schema and only
    /// log a refusal.
    pub fn new(store: Arc<dyn SiteCommandStore>, clock: SharedClock, log: &Logger) -> Self {
        let log = log.for_category(CATEGORY);
        let schema = Arc::new(TableSchemaGuard::log_only(&log));
        let events: Arc<dyn SiteEvents> = Arc::new(LogOnlyEvents(log.clone()));
        SiteCommandExecutor {
            store,
            clock,
            log,
            resnapshot: None,
            verify: None,
            legacy_export: None,
            fo_inhouse: None,
            fo_reads: fo_reads::FoReads::default(),
            residue: None,
            po_number_reads: None,
            money_card_reads: None,
            nudge: None,
            grants: None,
            schema,
            events,
            reads: pos_reads::PosReads::default(),
            stock_caches: stock_run::StockCaches::default(),
            mapper: None,
            cashiers: None,
        }
    }

    /// Runs `sync.resnapshot` with `handler` (without one the type is unknown).
    pub fn with_resnapshot(mut self, handler: Arc<ResnapshotCommandHandler>) -> Self {
        self.resnapshot = Some(handler);
        self
    }

    /// Runs `sync.verify` with `handler` (without one the type is unknown).
    pub fn with_verify(mut self, handler: Arc<super::verify::VerifyCommandHandler>) -> Self {
        self.verify = Some(handler);
        self
    }

    /// Runs `pos.order_residue` reading from `source` (without one the type is unknown).
    pub fn with_residue(
        mut self,
        source: Arc<dyn super::order_residue::OrderResidueSource>,
    ) -> Self {
        self.residue = Some(source);
        self
    }

    /// Runs `pos.po_number_read` reading from `source` (without one the type is unknown).
    pub fn with_po_number_reads(mut self, source: Arc<dyn PoNumberReadSource>) -> Self {
        self.po_number_reads = Some(source);
        self
    }

    /// Runs `moneycard.balance` reading from `source` (without one the type is unknown).
    pub fn with_money_card_reads(mut self, source: Arc<dyn MoneyCardSource>) -> Self {
        self.money_card_reads = Some(source);
        self
    }

    /// Runs `fo.inhouse_search` with `handler` (without one the type is unknown).
    pub fn with_fo_inhouse(
        mut self,
        handler: Arc<super::fo_inhouse::FoInHouseSearchCommandHandler>,
    ) -> Self {
        self.fo_inhouse = Some(handler);
        self
    }

    /// Runs `legacy.export` with `handler` (without one the type is unknown).
    pub fn with_legacy_export(mut self, handler: Arc<LegacyExportCommandHandler>) -> Self {
        self.legacy_export = Some(handler);
        self
    }

    /// Nudges capture after an applied order verb.
    pub fn with_nudge(mut self, nudge: Arc<dyn CaptureNudge>) -> Self {
        self.nudge = Some(nudge);
        self
    }

    /// Re-checks the grants after a permission error.
    pub fn with_grants(mut self, grants: Arc<dyn GrantsCheck>) -> Self {
        self.grants = Some(grants);
        self
    }

    /// Runs `master.upsert` entity `cashier` (ADR 0150) with the staff sync's PIN key and
    /// nudge (without one the entity is unsupported).
    pub fn with_cashiers(
        mut self,
        support: Arc<dyn super::cashier::CashierCommandSupport>,
    ) -> Self {
        self.cashiers = Some(support);
        self
    }

    /// The host's schema guard (reports `SCHEMA_UNSUPPORTED` site events).
    pub fn with_schema(mut self, schema: Arc<TableSchemaGuard>) -> Self {
        self.schema = schema;
        self
    }

    /// Reports the reopen audit through `events` (the host's site events).
    pub fn with_events(mut self, events: Arc<dyn SiteEvents>) -> Self {
        self.events = events;
        self
    }

    /// Runs `command` (`ExecuteAsync`).
    pub fn execute(&self, command: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        // RT-2017 R6a: a covered verb's statements are admitted by the registry in registry mode.
        let dispatched = match self.store.sql_scope(&command.type_) {
            Some((check, wire)) => {
                super::sqlreg::guard::scoped(check, wire, || self.dispatch(command, ctx))
            }
            None => self.dispatch(command, ctx),
        };
        let result = match dispatched {
            Ok(r) => r,
            Err(e)
                if (is_order_verb(&command.type_)
                    || txn_command_types::is_txn(Some(&command.type_))
                    || money_card_types::WRITES.contains(&command.type_.as_str())
                    || command.type_ == site_command_types::POS_MEAL_CHECK_POST
                    || command.type_ == site_command_types::POS_TIP_GROUP_SYNC)
                    && e.is_permission_denied() =>
            {
                // Terminal, not retried to dead (GR1): the transaction rolled back and
                // nothing was written, so a replay after `grants` applies normally.
                self.log.warn_ex(
                    e.to_exception(),
                    "Site command {Id} ({Type}) refused by SQL Server: pda_sync lacks a grant (error {Number})",
                    &[
                        Value::from(command.command_id),
                        Value::from(command.type_.as_str()),
                        Value::from(e.sql_number().unwrap_or(0)),
                    ],
                );
                if let Some(g) = &self.grants {
                    g.check(ctx);
                }
                self.reject(command, order::SQL_GRANTS_MISSING)
            }
            Err(e) => return Err(e),
        };
        self.log.info(
            "Site command {Id} ({Type}) {Status} {Reason}",
            &[
                Value::from(command.command_id),
                Value::from(command.type_.as_str()),
                Value::from(result.status.name()),
                result.reason.as_deref().map_or(Value::Null, Value::from),
            ],
        );
        // Read-your-writes (ADR 0104 §4): an applied order verb asks capture to read the
        // open checks now, so the cloud mirror reaches the result's fingerprint quickly.
        // RT-1309: the command's own check is re-read whatever its signature says.
        if result.status == CommandStatus::Applied
            && is_order_verb(&command.type_)
            && let Some(n) = &self.nudge
        {
            match check_aggregate::try_parse(Some(&command.aggregate_key)) {
                Some((_, check_no)) => n.nudge_open_check(&check_no.to_string()),
                None => n.nudge_open_checks(),
            }
        }
        Ok(result)
    }

    /// The outcome logged for `command_id` (`FindRecordedAsync`).
    pub fn find_recorded(&self, command_id: Uuid, ctx: &Ctx) -> Result<Option<SyncCommandResult>> {
        self.store.find_recorded(command_id, ctx)
    }

    fn dispatch(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        use order_command_types as o;
        use site_command_types as s;
        use table_command_types as t;
        match c.type_.as_str() {
            s::KDS_LINE_STATE => self.kds_line_state(c, ctx),
            s::RESERVATION_SAVE => self.reservation_save(c, ctx),
            s::RESERVATION_CANCEL => self.reservation_cancel(c, ctx),
            s::MASTER_UPSERT => self.master_upsert(c, ctx),
            s::SYNC_RESNAPSHOT => match &self.resnapshot {
                Some(h) => h.execute(c),
                None => Ok(self.reject(c, reasons::UNKNOWN_TYPE)),
            },
            s::SYNC_VERIFY => match &self.verify {
                Some(h) => h.execute(c, ctx),
                None => Ok(self.reject(c, reasons::UNKNOWN_TYPE)),
            },
            s::FO_INHOUSE_SEARCH => match &self.fo_inhouse {
                Some(h) => h.execute(c, ctx),
                None => Ok(self.reject(c, reasons::UNKNOWN_TYPE)),
            },
            s::FO_AR_SEARCH => self.fo_ar_search(c, ctx),
            s::FO_GUEST_PICTURE => self.fo_guest_picture(c, ctx),
            s::FO_HOTEL_DATE => self.fo_hotel_date(c, ctx),
            s::FO_MEAL_PACKAGE => self.fo_meal_package(c, ctx),
            s::FO_MEAL_GROUPS => self.fo_meal_groups(c, ctx),
            s::POS_MEAL_CHECK_POST => self.pos_meal_check_post(c, ctx),
            s::POS_ORDER_RESIDUE => self.pos_order_residue(c, ctx),
            s::POS_PO_NUMBER_READ => self.pos_po_number_read(c, ctx),
            s::POS_TIP_GROUP_SYNC => self.pos_tip_group_sync(c, ctx),
            money_card_types::ISSUE => self.money_card_issue(c, ctx),
            money_card_types::TOPUP => self.money_card_top_up(c, ctx),
            money_card_types::PAY => self.money_card_pay(c, false, ctx),
            money_card_types::PAYVOID => self.money_card_pay(c, true, ctx),
            money_card_types::BALANCE => self.money_card_balance(c, ctx),
            s::POS_REVENUE_SUMMARY => self.pos_revenue(c, ctx),
            s::POS_BILL_LIST => self.pos_bills(c, ctx),
            pos_stock_types::STOCK_BALANCE => self.pos_stock_balance(c, ctx),
            LEGACY_EXPORT => match &self.legacy_export {
                Some(h) => h.execute(c, ctx),
                None => Ok(self.reject(c, reasons::UNKNOWN_TYPE)),
            },
            o::CHECK_OPEN => self.check_open(c, ctx),
            o::ITEM_POST => self.item_post(c, ctx),
            o::SEND => self.send(c, ctx),
            o::ITEM_VOID => self.item_void(c, ctx),
            o::COVERS => self.covers(c, ctx),
            o::COMBO_POST => self.combo_post(c, ctx),
            o::ITEM_NOTE => self.item_note(c, ctx),
            o::ITEM_QTY => self.item_qty(c, ctx),
            o::CHECK_OWNER => self.check_owner(c, ctx),
            o::CHECK_LOCK => self.check_lock(c, ctx),
            t::TABLE_CHANGE => self.table_change(c, ctx),
            t::TABLE_TRANSFER => self.table_transfer(c, ctx),
            t::CHECK_MERGE => self.check_merge(c, ctx),
            t::ITEMS_MOVE => self.items_move(c, ctx),
            t::CHECK_SPLIT => self.check_split(c, ctx),
            money_command_types::TENDER_ADD => self.tender_add(c, ctx),
            money_command_types::TENDER_REMOVE => self.tender_remove(c, ctx),
            money_command_types::ROOM_CHARGE => self.room_charge(c, ctx),
            money_command_types::CHECK_CLOSE => self.check_close(c, ctx),
            money_command_types::CHECK_REOPEN => self.check_reopen(c, ctx),
            money_command_types::FOC_SETTLE => self.foc_settle(c, ctx),
            money_command_types::GIFTCARD_TENDER => self.giftcard_tender(c, ctx),
            money_command_types::CURRENCY_TENDER => self.currency_tender(c, ctx),
            money_command_types::TENDER_FOREIGN => self.tender_foreign(c, ctx),
            money_command_types::TENDER_GIFTCARD => self.tender_giftcard(c, ctx),
            money_command_types::TENDER_DEPOSIT => self.deposit_tender(c, ctx),
            money_command_types::DEPOSIT_SETTLE => self.deposit_settle(c, ctx),
            money_command_types::POINTS_BALANCE => self.points_balance(c, ctx),
            money_command_types::CHECK_VOID_CLOSED => self.check_void_closed(c, ctx),
            money_command_types::DISCOUNT_APPLY => self.discount_apply(c, ctx),
            money_command_types::DISCOUNT_REMOVE => self.discount_remove(c, ctx),
            money_command_types::TIP_ADD => self.tip_add(c, ctx),
            money_command_types::ROUNDING_SET => self.rounding_set(c, ctx),
            t::CHECK_CANCEL_EMPTY => self.check_cancel_empty(c, ctx),
            t::PO_NUMBER => self.po_number(c, ctx),
            txn_command_types::SNAPSHOT => self.txn_snapshot(c, ctx),
            txn_stock_types::DEPLETE => self.txn_stock_deplete(c, ctx),
            txn_stock_types::RESTORE => self.txn_stock_restore(c, ctx),
            txn_stock_count_types::STOCK_COUNT => self.txn_stock_count(c, ctx),
            txn_stock_receipt_types::STOCK_RECEIPT => self.txn_stock_receipt(c, ctx),
            txn_stock_issue_types::STOCK_ISSUE => self.txn_stock_issue(c, ctx),
            txn_command_types::SHIFT_OPEN | txn_command_types::SHIFT_CLOSE => {
                self.txn_shift(c, ctx)
            }
            txn_command_types::CASH_IN | txn_command_types::CASH_OUT => self.txn_cash(c, ctx),
            txn_command_types::COUNTERS => self.txn_counters(c, ctx),
            txn_command_types::ROOM_CHARGE => self.txn_room_charge(c, ctx),
            txn_command_types::ROOM_CHARGE_VOID => self.txn_room_charge_void(c, ctx),
            txn_fo_post_types::FO_POST_BATCH => self.txn_fo_post_batch(c, ctx),
            txn_ar_post_types::AR_POST_INVOICE => self.txn_ar_post_invoice(c, ctx),
            txn_ar_correction_types::AR_UNAPPLY => self.txn_ar_unapply(c, ctx),
            txn_ar_correction_types::AR_FOLIO_TRANSFER => self.txn_ar_folio_transfer(c, ctx),
            _ => Ok(self.reject(c, reasons::UNKNOWN_TYPE)),
        }
    }

    // ---- results

    pub(super) fn applied(&self, c: &SyncCommand, result: Option<Json>) -> SyncCommandResult {
        SyncCommandResult {
            command_id: c.command_id,
            status: CommandStatus::Applied,
            reason: None,
            result,
            at_utc: utc_now(&self.clock),
            exec_ms: None,
            hops: Default::default(),
        }
    }

    pub(super) fn reject(&self, c: &SyncCommand, reason: &str) -> SyncCommandResult {
        SyncCommandResult {
            command_id: c.command_id,
            status: CommandStatus::Rejected,
            reason: Some(reason.to_owned()),
            result: None,
            at_utc: utc_now(&self.clock),
            exec_ms: None,
            hops: Default::default(),
        }
    }

    fn invalid(&self, c: &SyncCommand, problem: &str) -> SyncCommandResult {
        self.reject(c, &format!("{}: {problem}", reasons::INVALID_PAYLOAD))
    }

    /// The payload of `c`, or the `invalid_payload` rejection.
    pub(super) fn payload<T: WireJson>(
        &self,
        c: &SyncCommand,
        what: &str,
        problem: impl Fn(&T) -> Option<&'static str>,
    ) -> std::result::Result<T, Box<SyncCommandResult>> {
        match T::from_element(&c.payload) {
            None => Err(Box::new(
                self.invalid(c, &format!("payload is not {what} object")),
            )),
            Some(p) => match problem(&p) {
                Some(why) => Err(Box::new(self.invalid(c, why))),
                None => Ok(p),
            },
        }
    }

    /// Runs `work` exactly once per command id. When the command carries an expected
    /// check state, the check is fingerprinted first inside the same transaction and a
    /// mismatch is a logged `check_changed` rejection.
    pub(super) fn run_guarded(
        &self,
        c: &SyncCommand,
        work: CommandWork<'_>,
        ctx: &Ctx,
    ) -> Result<SyncCommandResult> {
        let Some(expected) = c.expected_hash.as_deref() else {
            return self.store.run_once(c.command_id, work, ctx);
        };
        let Some((_, check_no)) = check_aggregate::try_parse(Some(&c.aggregate_key)) else {
            return Ok(self.reject(c, reasons::NOT_A_CHECK));
        };
        let mut guarded = |unit: &mut dyn SiteCommandUnit, t: &Ctx| -> Result<SyncCommandResult> {
            let Some(actual) = unit.check_fingerprint(check_no, t)? else {
                return Ok(self.reject(c, reasons::CHECK_NOT_FOUND));
            };
            if !CheckStateFingerprint::matches(Some(expected), Some(&actual)) {
                self.log.warn(
                    "Site command {Id} ({Type}) refused: check {CheckNo} changed on the site since the user saw it",
                    &[
                        Value::from(c.command_id),
                        Value::from(c.type_.as_str()),
                        Value::from(check_no),
                    ],
                );
                return Ok(self.reject(c, reasons::CHECK_CHANGED));
            }
            work(unit, t)
        };
        self.store.run_once(c.command_id, &mut guarded, ctx)
    }

    // ---- KDS and reservations

    fn kds_line_state(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "a kds.line_state", KdsLineStatePayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                if !unit.open_check_belongs_to_rvc(p.rvc_no, p.check_no, t)? {
                    return Ok(self.reject(c, reasons::CHECK_NOT_FOUND));
                }
                let needs_accept_columns =
                    p.action == kds_line_actions::ACCEPT || p.action == kds_line_actions::UNACCEPT;
                if needs_accept_columns && !unit.kds_accept_columns_exist(t)? {
                    return Ok(self.reject(c, reasons::KDS_ACCEPT_UNSUPPORTED));
                }
                let mut seen = HashSet::new();
                let seqs: Vec<i64> = p
                    .line_seqs
                    .iter()
                    .copied()
                    .filter(|s| seen.insert(*s))
                    .collect();
                let lines =
                    unit.apply_kds_line_state(p.check_no, &seqs, &p.action, &p.cashier, t)?;
                // Undoing something that is not there is refused, as the legacy
                // SRsp_KdsUnAccept / SRsp_KdsUnDone did; accept and done are idempotent.
                if lines == 0 && p.action == kds_line_actions::UNACCEPT {
                    return Ok(self.reject(c, reasons::NOT_ACCEPTED));
                }
                if lines == 0 && p.action == kds_line_actions::UNDONE {
                    return Ok(self.reject(c, reasons::NOT_DONE));
                }
                Ok(self.applied(c, Some(KdsLineStateResult { lines }.to_element())))
            },
            ctx,
        )
    }

    fn reservation_save(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "a reservation.save", ReservationSavePayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                let id = unit.insert_reservation(&p, t)?;
                Ok(self.applied(c, Some(ReservationSavedResult { id }.to_element())))
            },
            ctx,
        )
    }

    fn reservation_cancel(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "a reservation.cancel", ReservationCancelPayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                Ok(if unit.delete_reservation(p.rvc_no, p.id, t)? {
                    self.applied(c, None)
                } else {
                    self.reject(c, reasons::RESERVATION_NOT_FOUND)
                })
            },
            ctx,
        )
    }

    // ---- order verbs (OW1b, ADR 0104)

    /// Read-your-writes (ADR 0104 §4): the result is the check read inside the command's
    /// transaction.
    #[allow(clippy::too_many_arguments)]
    fn applied_check(
        &self,
        c: &SyncCommand,
        unit: &mut dyn SiteCommandUnit,
        rvc_no: i32,
        check_no: i64,
        ctx: &Ctx,
        trn_seq: Option<i64>,
        sent_seqs: Option<Vec<i64>>,
    ) -> Result<SyncCommandResult> {
        let Some(mut check) = unit.orders().read_check(rvc_no, check_no, ctx)? else {
            return Err(CommandError::invalid(format!(
                "Check {check_no} of RVC {rvc_no} vanished inside its own order command."
            )));
        };
        check.trn_seq = trn_seq;
        check.sent_seqs = sent_seqs;
        Ok(self.applied(c, Some(check.to_element())))
    }

    fn check_open(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "an order.check_open", OrderCheckOpenPayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                let check_no = unit.orders().open_check(&p, t)?;
                self.applied_check(c, unit, p.rvc_no, check_no, t, None, None)
            },
            ctx,
        )
    }

    fn item_post(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "an order.item_post", OrderItemPostPayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                // ADR 0104 §3: a check missing from tmpInvoice is refused; never recreated.
                if unit
                    .orders()
                    .check_status(p.rvc_no, p.check_no, t)?
                    .is_none()
                {
                    return Ok(self.reject(c, order::CHECK_NOT_FOUND));
                }
                if !unit.orders().item_exists(&p.item_code, t)? {
                    return Ok(self.reject(c, order::ITEM_NOT_FOUND));
                }
                let posted = unit.orders().post_item(&p, t)?;
                if let Some(reason) = &posted.reason {
                    return Ok(self.reject(c, reason));
                }
                self.applied_check(c, unit, p.rvc_no, p.check_no, t, Some(posted.trn_seq), None)
            },
            ctx,
        )
    }

    fn send(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "an order.send", OrderSendPayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                if unit
                    .orders()
                    .check_status(p.rvc_no, p.check_no, t)?
                    .is_none()
                {
                    return Ok(self.reject(c, order::CHECK_NOT_FOUND));
                }
                let seqs = unit.orders().pending_send_seqs(p.rvc_no, p.check_no, t)?;
                unit.orders().send(&p, t)?;
                self.applied_check(c, unit, p.rvc_no, p.check_no, t, None, Some(seqs))
            },
            ctx,
        )
    }

    fn item_void(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "an order.item_void", OrderItemVoidPayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                // The legacy batches RAISERROR BILL_NOT_OPEN on a check that is not open;
                // refuse it before writing instead.
                match unit.orders().check_status(p.rvc_no, p.check_no, t)? {
                    None => return Ok(self.reject(c, order::CHECK_NOT_FOUND)),
                    Some(1) => {}
                    Some(_) => return Ok(self.reject(c, order::BILL_NOT_OPEN)),
                }
                let Some(line) = unit
                    .orders()
                    .find_line(p.rvc_no, p.check_no, p.trn_seq, t)?
                else {
                    return Ok(self.reject(c, order::LINE_NOT_FOUND));
                };
                if !line.is_item() {
                    return Ok(self.reject(c, order::NOT_AN_ITEM_LINE));
                }
                // frmCheck.cmdVoid_Click: "Please void Discount on this item first!" (RT-2107).
                if line.discounted {
                    return Ok(self.reject(c, order::DISCOUNT_ON_LINE));
                }
                // ADR 0104 §5: the unsent removal never deletes a line the kitchen has.
                if !p.sent && line.sent {
                    return Ok(self.reject(c, order::ITEM_ALREADY_SENT));
                }
                unit.orders().void_audit(&p, t)?;
                if p.sent {
                    unit.orders().void_sent(&p, t)?;
                } else {
                    unit.orders().void_unsent(&p, t)?;
                }
                self.applied_check(c, unit, p.rvc_no, p.check_no, t, None, None)
            },
            ctx,
        )
    }

    /// OW1c (ADR 0107): sets the covers of an open check with the legacy batch.
    fn covers(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "an order.covers", OrderCoversPayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                match unit.orders().check_status(p.rvc_no, p.check_no, t)? {
                    None => return Ok(self.reject(c, order::CHECK_NOT_FOUND)),
                    Some(1) => {}
                    Some(_) => return Ok(self.reject(c, order::BILL_NOT_OPEN)),
                }
                // The batch repeats both checks before it writes; a refusal here means
                // POS WIN closed the check in between.
                if !unit.orders().set_covers(&p, t)? {
                    let now = unit.orders().check_status(p.rvc_no, p.check_no, t)?;
                    return Ok(self.reject(
                        c,
                        if now.is_none() {
                            order::CHECK_NOT_FOUND
                        } else {
                            order::BILL_NOT_OPEN
                        },
                    ));
                }
                self.applied_check(c, unit, p.rvc_no, p.check_no, t, None, None)
            },
            ctx,
        )
    }

    /// OW1d (ADR 0110): the combo verb; the batch itself decides item_not_found.
    fn combo_post(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "an order.combo.post", OrderComboPostPayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                if unit
                    .orders()
                    .check_status(p.rvc_no, p.check_no, t)?
                    .is_none()
                {
                    return Ok(self.reject(c, order::CHECK_NOT_FOUND));
                }
                let posted = unit.orders().post_combo(&p, t)?;
                if let Some(reason) = &posted.reason {
                    return Ok(self.reject(c, reason));
                }
                self.applied_check(c, unit, p.rvc_no, p.check_no, t, Some(posted.trn_seq), None)
            },
            ctx,
        )
    }

    // ---- table and multi-check verbs (OW1e, ADR 0112)

    pub(super) fn schema_refusal(
        &self,
        c: &SyncCommand,
        unit: &mut dyn SiteCommandUnit,
        ctx: &Ctx,
    ) -> Result<Option<SyncCommandResult>> {
        let missing = self.schema.missing(&c.type_, unit.tables(), ctx)?;
        Ok((!missing.is_empty()).then(|| self.reject(c, table::SCHEMA_UNSUPPORTED)))
    }

    pub(super) fn open_refusal(
        &self,
        c: &SyncCommand,
        unit: &mut dyn SiteCommandUnit,
        rvc_no: i32,
        check_no: i64,
        ctx: &Ctx,
    ) -> Result<Option<SyncCommandResult>> {
        Ok(match unit.orders().check_status(rvc_no, check_no, ctx)? {
            None => Some(self.reject(c, order::CHECK_NOT_FOUND)),
            Some(1) => None,
            Some(_) => Some(self.reject(c, order::BILL_NOT_OPEN)),
        })
    }

    fn table_change(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "an order.table_change", OrderTableChangePayload::problem) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                if let Some(r) = self.schema_refusal(c, unit, t)? {
                    return Ok(r);
                }
                if let Some(r) = self.open_refusal(c, unit, p.rvc_no, p.check_no, t)? {
                    return Ok(r);
                }
                unit.tables().change_table(&p, t)?;
                self.applied_check(c, unit, p.rvc_no, p.check_no, t, None, None)
            },
            ctx,
        )
    }

    fn table_transfer(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(
            c,
            "an order.table_transfer",
            OrderTableTransferPayload::problem,
        ) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.run_guarded(
            c,
            &mut |unit, t| {
                if let Some(r) = self.schema_refusal(c, unit, t)? {
                    return Ok(r);
                }
                if let Some(r) = self.open_refusal(c, unit, p.rvc_no, p.check_no, t)? {
                    return Ok(r);
                }
                let Some(check) = unit.orders().read_check(p.rvc_no, p.check_no, t)? else {
                    return Ok(self.reject(c, order::CHECK_NOT_FOUND));
                };
                let current = check.table_no.as_deref().unwrap_or("").trim();
                if eq_ignore_case(current, p.to_table_no.trim()) {
                    return Ok(self.reject(c, table::SAME_TABLE));
                }
                unit.tables().transfer(&p, t)?;
                self.applied_check(c, unit, p.rvc_no, p.check_no, t, None, None)
            },
            ctx,
        )
    }

    /// A multi-check verb carries its expected states in the payload; one on the command
    /// itself is a contract error.
    fn multi_check_problem(c: &SyncCommand) -> Option<&'static str> {
        c.expected_hash.is_some().then_some(
            "a multi-check command carries its expected states in checks[], not expected_hash",
        )
    }

    /// Closes a stale empty check (ADR 0144, RT-0775). Everything the cloud decided on is
    /// re-checked under the header lock in the command's own transaction: open, on the
    /// named table, opened before the cutoff, no line, no payment; any miss is a logged
    /// rejection with a reason code and nothing is written.
    fn check_cancel_empty(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(
            c,
            "an order.check_cancel_empty",
            |p: &OrderCheckCancelEmptyPayload| {
                p.problem().or_else(|| {
                    c.expected_hash
                        .is_some()
                        .then_some("an empty-bill cancel carries no expected_hash")
                })
            },
        ) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.store.run_once(
            c.command_id,
            &mut |unit, t| {
                if let Some(r) = self.schema_refusal(c, unit, t)? {
                    return Ok(r);
                }
                match unit.tables().lock_check(p.rvc_no, p.check_no, t)? {
                    None => return Ok(self.reject(c, order::CHECK_NOT_FOUND)),
                    Some(1) => {}
                    Some(_) => return Ok(self.reject(c, order::BILL_NOT_OPEN)),
                }
                let Some(facts) =
                    unit.tables()
                        .empty_bill_facts(p.rvc_no, p.check_no, &p.opened_before, t)?
                else {
                    return Ok(self.reject(c, order::CHECK_NOT_FOUND));
                };
                if !eq_ignore_case(&facts.table_no, p.table_no.trim()) {
                    return Ok(self.reject_logged(c, table::TABLE_MISMATCH, &p));
                }
                if !facts.opened_before_cutoff {
                    return Ok(self.reject_logged(c, table::BILL_NOT_STALE, &p));
                }
                if facts.line_count > 0 {
                    return Ok(self.reject_logged(c, table::BILL_NOT_EMPTY, &p));
                }
                if unit
                    .tables()
                    .money_facts(p.rvc_no, p.check_no, t)?
                    .has_payment
                {
                    return Ok(self.reject_logged(c, table::BILL_HAS_PAYMENT, &p));
                }
                unit.tables().cancel_empty(&p, t)?;
                self.applied_checks(c, unit, p.rvc_no, &[], &[p.check_no], t)
            },
            ctx,
        )
    }

    fn reject_logged(
        &self,
        c: &SyncCommand,
        reason: &str,
        p: &OrderCheckCancelEmptyPayload,
    ) -> SyncCommandResult {
        self.log.warn(
            "Site command {Id} ({Type}) refused for check {CheckNo} of RVC {Rvc}: {Reason}",
            &[
                Value::from(c.command_id),
                Value::from(c.type_.as_str()),
                Value::from(p.check_no),
                Value::from(p.rvc_no),
                Value::from(reason),
            ],
        );
        self.reject(c, reason)
    }

    fn check_merge(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "an order.check_merge", |p: &OrderCheckMergePayload| {
            p.problem().or_else(|| Self::multi_check_problem(c))
        }) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        self.store.run_once(
            c.command_id,
            &mut |unit, t| {
                if let Some(r) = self.schema_refusal(c, unit, t)? {
                    return Ok(r);
                }
                let locked = Self::lock_checks(unit, p.rvc_no, &p.checks, t)?;
                if locked.iter().any(|l| l.status.is_none()) {
                    return Ok(self.reject(c, order::CHECK_NOT_FOUND));
                }
                if let Some(r) = self.changed_refusal(c, &locked) {
                    return Ok(r);
                }
                if locked.iter().any(|l| l.status != Some(1)) {
                    return Ok(self.reject(c, order::BILL_NOT_OPEN));
                }
                for l in &locked {
                    if unit
                        .tables()
                        .money_facts(p.rvc_no, l.check_no, t)?
                        .has_payment
                    {
                        return Ok(self.reject(c, table::BILL_HAS_PAYMENT));
                    }
                }
                unit.tables().merge(&p, t)?;
                self.applied_checks(
                    c,
                    unit,
                    p.rvc_no,
                    &[p.target_check_no],
                    &[p.source_check_no],
                    t,
                )
            },
            ctx,
        )
    }

    fn items_move(&self, c: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        let p = match self.payload(c, "an order.items_move", |p: &OrderItemsMovePayload| {
            p.problem().or_else(|| Self::multi_check_problem(c))
        }) {
            Ok(p) => p,
            Err(r) => return Ok(*r),
        };
        // The legacy service refuses a move onto the source itself before it reads.
        if p.from_check_no == p.to_check_no {
            return Ok(self.reject(c, table::INVALID_MOVE_TARGET));
        }
        self.store.run_once(
            c.command_id,
            &mut |unit, t| {
                if let Some(r) = self.schema_refusal(c, unit, t)? {
                    return Ok(r);
                }
                let locked = Self::lock_checks(unit, p.rvc_no, &p.checks, t)?;
                let status_of = |n: i64| locked.iter().find(|l| l.check_no == n).and_then(|l| l.status);
                let (from, to) = (status_of(p.from_check_no), status_of(p.to_check_no));
                if from.is_none() {
                    return Ok(self.reject(c, order::CHECK_NOT_FOUND));
                }
                if to.is_none() {
                    return Ok(self.reject(c, table::INVALID_MOVE_TARGET));
                }
                if let Some(r) = self.changed_refusal(c, &locked) {
                    return Ok(r);
                }
                if from != Some(1) {
                    return Ok(self.reject(c, order::BILL_NOT_OPEN));
                }
                if to != Some(1) {
                    return Ok(self.reject(c, table::INVALID_MOVE_TARGET));
                }
                let from_money = unit.tables().money_facts(p.rvc_no, p.from_check_no, t)?;
                let to_money = unit.tables().money_facts(p.rvc_no, p.to_check_no, t)?;
                if from_money.has_payment || to_money.has_payment {
                    return Ok(self.reject(c, table::BILL_HAS_PAYMENT));
                }
                if from_money.has_discount {
                    return Ok(self.reject(c, table::DISCOUNT_PRESENT));
                }
                let existing: HashSet<i64> = unit
                    .tables()
                    .lock_item_lines(p.rvc_no, p.from_check_no, t)?
                    .into_iter()
                    .collect();
                if existing.is_empty() {
                    return Ok(self.reject(c, order::CHECK_NOT_FOUND));
                }
                let mut seen = HashSet::new();
                let requested: Vec<i64> =
                    p.trn_seqs.iter().copied().filter(|s| seen.insert(*s)).collect();
                if requested.iter().any(|s| !existing.contains(s)) {
                    return Ok(self.reject(c, order::ITEM_NOT_FOUND));
                }
                if let Some(audit_error) = unit.tables().move_items(&p, &requested, t)? {
                    self.log.warn(
                        "Site command {Id} moved {Count} lines {From}->{To}; the store refused the MOVE audit (SQL error {Number})",
                        &[
                            Value::from(c.command_id),
                            Value::from(requested.len()),
                            Value::from(p.from_check_no),
                            Value::from(p.to_check_no),
                            Value::from(audit_error),
                        ],
                    );
                }
                self.applied_checks(c, unit, p.rvc_no, &[p.from_check_no, p.to_check_no], &[], t)
            },
            ctx,
        )
    }

    /// Locks every check header the command touches in ascending check number (the
    /// deadlock-free order ADR 0112 §3 fixes) and fingerprints each one under its lock.
    fn lock_checks(
        unit: &mut dyn SiteCommandUnit,
        rvc_no: i32,
        checks: &[OrderCheckExpectation],
        ctx: &Ctx,
    ) -> Result<Vec<LockedCheck>> {
        let mut ordered: Vec<&OrderCheckExpectation> = checks.iter().collect();
        ordered.sort_by_key(|e| e.check_no);
        let mut locked = Vec::with_capacity(ordered.len());
        for e in ordered {
            let status = unit.tables().lock_check(rvc_no, e.check_no, ctx)?;
            let actual = match status {
                None => None,
                Some(_) => unit.check_fingerprint(e.check_no, ctx)?,
            };
            locked.push(LockedCheck {
                check_no: e.check_no,
                status,
                matches: CheckStateFingerprint::matches(Some(&e.expected), actual.as_deref()),
            });
        }
        Ok(locked)
    }

    fn changed_refusal(
        &self,
        c: &SyncCommand,
        locked: &[LockedCheck],
    ) -> Option<SyncCommandResult> {
        let changed: Vec<String> = locked
            .iter()
            .filter(|l| !l.matches)
            .map(|l| l.check_no.to_string())
            .collect();
        if changed.is_empty() {
            return None;
        }
        self.log.warn(
            "Site command {Id} ({Type}) refused: checks {Checks} changed on the site since the user saw them",
            &[
                Value::from(c.command_id),
                Value::from(c.type_.as_str()),
                Value::from(changed.join(",")),
            ],
        );
        Some(self.reject(c, reasons::CHECK_CHANGED))
    }

    /// Read-your-writes (ADR 0112 §4): every still-open touched check, read in the
    /// command's transaction.
    pub(super) fn applied_checks(
        &self,
        c: &SyncCommand,
        unit: &mut dyn SiteCommandUnit,
        rvc_no: i32,
        open: &[i64],
        removed: &[i64],
        ctx: &Ctx,
    ) -> Result<SyncCommandResult> {
        let mut checks: Vec<OrderCheckResult> = Vec::with_capacity(open.len());
        for check_no in open {
            match unit.orders().read_check(rvc_no, *check_no, ctx)? {
                Some(check) => checks.push(check),
                None => {
                    return Err(CommandError::invalid(format!(
                        "Check {check_no} of RVC {rvc_no} vanished inside its own command."
                    )));
                }
            }
        }
        let result = OrderMultiCheckResult {
            checks,
            removed: removed.to_vec(),
        };
        Ok(self.applied(c, Some(result.to_element())))
    }
}

/// `string.Equals(a, b, StringComparison.OrdinalIgnoreCase)`.
fn eq_ignore_case(a: &str, b: &str) -> bool {
    crate::util::stj::eq_ignore_case(a, b)
}

impl CommandExecutor for SiteCommandExecutor {
    fn execute(&self, command: &SyncCommand, ctx: &Ctx) -> Result<SyncCommandResult> {
        SiteCommandExecutor::execute(self, command, ctx)
    }

    fn find_recorded(&self, command_id: Uuid, ctx: &Ctx) -> Result<Option<SyncCommandResult>> {
        SiteCommandExecutor::find_recorded(self, command_id, ctx)
    }
}
