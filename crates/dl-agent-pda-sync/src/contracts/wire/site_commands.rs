//! Site command contract v1 (`Wire/SiteCommands.cs`, ADR 0029).

use std::time::Duration;

use crate::contracts::json::{self, WireJson};
use crate::contracts::map::StrMap;
use crate::contracts::time::DateTime;
use crate::contracts::utf16_len;
use crate::util::stj::{Obj, ReadError, Writer};

/// How a site command is delivered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SiteCommandDelivery {
    /// A user waits: only queued while an agent is live, expires after the TTL.
    Interactive,
    /// A cloud intent that waits for the agent however long the site is offline.
    Durable,
}

/// Per-type delivery rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SiteCommandSpec {
    /// Wire type.
    pub type_: &'static str,
    /// Delivery.
    pub delivery: SiteCommandDelivery,
    /// Attempts before the command is dead.
    pub max_attempts: i32,
}

/// Wire names of the command types of contract v1.
pub mod site_command_types {
    /// KDS accept / unaccept / done / undone of lines of an open check.
    pub const KDS_LINE_STATE: &str = "kds.line_state";
    /// New table reservation.
    pub const RESERVATION_SAVE: &str = "reservation.save";
    /// Cancel a table reservation.
    pub const RESERVATION_CANCEL: &str = "reservation.cancel";
    /// Resend every row of the named sync streams (ADR 0102).
    pub const SYNC_RESNAPSHOT: &str = "sync.resnapshot";
    /// Store-cloud reconciliation (ADR 0126): compare the agent's shadow with the cloud
    /// manifest per bucket.
    pub const SYNC_VERIFY: &str = "sync.verify";
    /// Cloud-originated master-data write (ADR 0147).
    pub const MASTER_UPSERT: &str = "master.upsert";
    /// Read-only daily revenue totals of one RVC from SMILE_POS (ADR 0149, RT-0843).
    pub const POS_REVENUE_SUMMARY: &str = "pos.revenue_summary";
    /// Read-only POS WIN bills of one RVC and business date (RT-0842).
    pub const POS_BILL_LIST: &str = "pos.bill_list";
    /// Read-only search of the in-house guests of an RVC's Front Office database (RT-1296).
    pub const FO_INHOUSE_SEARCH: &str = "fo.inhouse_search";
    /// Read-only search of the A/R (city ledger) accounts of the store's AR database by
    /// account number, VAT code, name or invoice name (RT-1558 S030, ADR 0200). Interactive.
    pub const FO_AR_SEARCH: &str = "fo.ar_search";
    /// Read-only avatar of one in-house folio's guest (RT-1558 S032, ADR 0207). Interactive.
    pub const FO_GUEST_PICTURE: &str = "fo.guest_picture";
    /// Read-only POS business date and Front Office hotel date of one RVC (RT-1610 S102).
    /// Interactive: a manager waits for it on the close-day screen.
    pub const FO_HOTEL_DATE: &str = "fo.hotel_date";
    /// Read-only meal packages of the folios in house in one room (RT-1737 S117). Interactive.
    pub const FO_MEAL_PACKAGE: &str = "fo.meal_package";
    /// Read-only Front Office groups in house with a meal package, or one group's entitled
    /// folios (RT-1738 S121). Interactive.
    pub const FO_MEAL_GROUPS: &str = "fo.meal_groups";
    /// One used meal written to (or, reversing, deleted from) `dbo.POSMealCheck` (RT-1737 S117).
    pub const POS_MEAL_CHECK_POST: &str = "pos.meal_check_post";
    /// The cloud's active tip groups written to `dbo.TipGroup` as one full snapshot (RT-1776 S097,
    /// ADR 0219).
    pub const POS_TIP_GROUP_SYNC: &str = "pos.tip_group_sync";
    /// Read-only reconcile of the order rows the agent's commands left in SMILE_POS
    /// (RT-1365, ADR 0182). Check numbers only.
    pub const POS_ORDER_RESIDUE: &str = "pos.order_residue";
    /// Read-only, masked look at `tmpInvoice.PONumber`, the guest `order.po_number` writes
    /// (RT-1501); the raw text never leaves the store.
    pub const POS_PO_NUMBER_READ: &str = "pos.po_number_read";
}

/// Values of [`KdsLineStatePayload::action`].
pub mod kds_line_actions {
    /// Accept.
    pub const ACCEPT: &str = "accept";
    /// Unaccept.
    pub const UNACCEPT: &str = "unaccept";
    /// Done.
    pub const DONE: &str = "done";
    /// Undone.
    pub const UNDONE: &str = "undone";
    /// All actions.
    pub const ALL: &[&str] = &[ACCEPT, UNACCEPT, DONE, UNDONE];
}

/// Rejection reasons both sides key on (ADR 0100).
pub mod site_command_reasons {
    /// The check no longer matches the state the user saw.
    pub const CHECK_CHANGED: &str = "check_changed";
    /// The master row changed on the site since the editor read it (ADR 0147).
    pub const MASTER_CHANGED: &str = "master_changed";
}

/// Cloud to site command contract (ADR 0029).
pub mod site_command_contract {
    use super::*;
    use crate::contracts::wire::{
        money_card_types, money_command_types as m, order_command_types as o, pos_stock_types,
        table_command_types as t, txn_ar_correction_types, txn_ar_post_types,
        txn_command_types as x, txn_fo_post_types, txn_stock_count_types, txn_stock_issue_types,
        txn_stock_receipt_types, txn_stock_types,
    };

    /// Contract version.
    pub const VERSION: i32 = 1;
    /// A dispatched command not answered within the lease is handed out again.
    pub const DISPATCH_LEASE: Duration = Duration::from_secs(60);
    /// Lifetime of an interactive command.
    pub const INTERACTIVE_TTL: Duration = Duration::from_secs(60);
    /// An agent is live when it polled or sent a heartbeat this recently.
    pub const AGENT_LIVE_WINDOW: Duration = Duration::from_secs(30);
    /// Longest retry delay.
    pub const MAX_BACKOFF: Duration = Duration::from_secs(300);
    /// How long an API request waits for the agent's result (ADR 0100).
    pub const RESULT_WAIT: Duration = Duration::from_secs(4);
    /// Latency budget from queueing to commit; slower is a site event.
    pub const SLOW_COMMAND: Duration = Duration::from_secs(1);

    const fn spec(
        type_: &'static str,
        delivery: SiteCommandDelivery,
        max_attempts: i32,
    ) -> SiteCommandSpec {
        SiteCommandSpec {
            type_,
            delivery,
            max_attempts,
        }
    }

    use SiteCommandDelivery::{Durable, Interactive};

    /// Every command type with its delivery rule.
    pub const SPECS: &[SiteCommandSpec] = &[
        spec(site_command_types::KDS_LINE_STATE, Interactive, 3),
        spec(site_command_types::RESERVATION_SAVE, Durable, 8),
        spec(site_command_types::RESERVATION_CANCEL, Durable, 8),
        spec(site_command_types::MASTER_UPSERT, Durable, 3),
        spec(site_command_types::SYNC_RESNAPSHOT, Durable, 8),
        spec(site_command_types::SYNC_VERIFY, Durable, 3),
        // RT-1427: the read-only SMILE_POS reads, ported from the PDAOrder agent.
        spec(site_command_types::POS_REVENUE_SUMMARY, Durable, 3),
        spec(site_command_types::POS_BILL_LIST, Durable, 3),
        spec(site_command_types::FO_INHOUSE_SEARCH, Interactive, 1),
        // RT-1558 S030: a clerk waits for the A/R account search too.
        spec(site_command_types::FO_AR_SEARCH, Interactive, 1),
        spec(site_command_types::FO_GUEST_PICTURE, Interactive, 1),
        spec(site_command_types::FO_HOTEL_DATE, Interactive, 1),
        // RT-1737 S117: the meal check waits for the package read; the write-back waits for the store.
        spec(site_command_types::FO_MEAL_PACKAGE, Interactive, 1),
        // RT-1738 S121: the group search and a group's lookup are a cashier's wait too.
        spec(site_command_types::FO_MEAL_GROUPS, Interactive, 1),
        spec(site_command_types::POS_MEAL_CHECK_POST, Durable, 8),
        spec(site_command_types::POS_ORDER_RESIDUE, Durable, 3),
        spec(site_command_types::POS_PO_NUMBER_READ, Durable, 3),
        // RT-1776 S097 (ADR 0219): the tip groups snapshot into dbo.TipGroup.
        spec(site_command_types::POS_TIP_GROUP_SYNC, Durable, 8),
        // RT-1024 (ADR 0165): read-only SMILE_BO stock balance; ported to Rust by RT-1427.
        spec(pos_stock_types::STOCK_BALANCE, Durable, 3),
        spec(o::CHECK_OPEN, Interactive, 3),
        spec(o::ITEM_POST, Interactive, 3),
        spec(o::SEND, Interactive, 3),
        spec(o::ITEM_VOID, Interactive, 3),
        spec(o::COVERS, Interactive, 3),
        spec(o::COMBO_POST, Interactive, 3),
        // RT-2107 slice 2: the clerk waits for a note or quantity edit like an item post.
        spec(o::ITEM_NOTE, Interactive, 3),
        spec(o::ITEM_QTY, Interactive, 3),
        // RT-2107 gaps 2: owner change and bill lock, both short and awaited by the clerk.
        spec(o::CHECK_OWNER, Interactive, 3),
        spec(o::CHECK_LOCK, Interactive, 3),
        spec(t::TABLE_CHANGE, Interactive, 3),
        spec(t::TABLE_TRANSFER, Interactive, 3),
        spec(t::CHECK_MERGE, Interactive, 3),
        spec(t::ITEMS_MOVE, Interactive, 3),
        spec(t::CHECK_SPLIT, Interactive, 3),
        // ADR 0174 (RT-1297): tenders and close; a cashier waits for them.
        spec(m::TENDER_ADD, Interactive, 3),
        spec(m::TENDER_REMOVE, Interactive, 3),
        spec(m::CHECK_CLOSE, Interactive, 3),
        spec(m::ROOM_CHARGE, Interactive, 3),
        spec(m::CHECK_REOPEN, Interactive, 3), // RT-1766 S085
        // RT-2107: a cashier waits for the discount like a tender.
        spec(m::DISCOUNT_APPLY, Interactive, 3),
        spec(m::DISCOUNT_REMOVE, Interactive, 3),
        // RT-2107 S5: tip and rounding lines answer the till like a tender.
        spec(m::TIP_ADD, Interactive, 3),
        spec(m::ROUNDING_SET, Interactive, 3),
        spec(m::FOC_SETTLE, Interactive, 3),        // RT-2107 S6
        spec(m::TENDER_DEPOSIT, Interactive, 3),    // RT-3816 deposit tender
        spec(m::GIFTCARD_TENDER, Interactive, 3),   // RT-2107 gift card
        spec(m::TENDER_GIFTCARD, Interactive, 3),   // RT-3818 the cloud's name of it
        spec(m::CURRENCY_TENDER, Interactive, 3),   // RT-2107 foreign currency
        spec(m::TENDER_FOREIGN, Interactive, 3),    // RT-3599 the cloud's name of it
        spec(m::DEPOSIT_SETTLE, Interactive, 3),    // RT-2107 deposit
        spec(m::POINTS_BALANCE, Interactive, 3),    // RT-2107 member points read
        spec(m::CHECK_VOID_CLOSED, Interactive, 3), // RT-2107 closed-bill void
        // ADR 0208: the money card verbs; the command log dedupes a write, a read is tried once.
        spec(money_card_types::ISSUE, Interactive, 3),
        spec(money_card_types::TOPUP, Interactive, 3),
        spec(money_card_types::PAY, Interactive, 3), // RT-1959, log dedupes
        spec(money_card_types::PAYVOID, Interactive, 3),
        spec(money_card_types::BALANCE, Interactive, 1),
        spec(t::CHECK_CANCEL_EMPTY, Durable, 8),
        // RT-1413: the guest of a check; waits for the store like the empty-bill cleanup.
        spec(t::PO_NUMBER, Durable, 8),
        // ADR 0160 (RT-0935): shift and cash verbs of a cloud-authoritative tenant, same delivery
        // as the snapshot (RT-1427: ported from the PDAOrder agent).
        spec(x::SHIFT_OPEN, Durable, 10),
        spec(x::SHIFT_CLOSE, Durable, 10),
        spec(x::CASH_IN, Durable, 10),
        spec(x::CASH_OUT, Durable, 10),
        spec(x::COUNTERS, Durable, 10),
        // ADR 0162 (RT-0908): room charge and its void into the Front Office folio, same
        // delivery as the other txn verbs.
        spec(x::ROOM_CHARGE, Durable, 10),
        spec(x::ROOM_CHARGE_VOID, Durable, 10),
        // ADR 0164 (RT-1022): recipe stock depletion and its restore into SMILE_BO, same delivery
        // as the other txn verbs (RT-1427: ported from the PDAOrder agent).
        spec(txn_stock_types::DEPLETE, Durable, 10),
        spec(txn_stock_types::RESTORE, Durable, 10),
        // ADR 0167 (RT-1114): the physical count voucher into SMILE_BO, same delivery as the
        // other stock verbs.
        spec(txn_stock_count_types::STOCK_COUNT, Durable, 10),
        // ADR 0169 (RT-1113): the goods receipt (100 / 10) into SMILE_BO, same delivery as the
        // other stock verbs.
        spec(txn_stock_receipt_types::STOCK_RECEIPT, Durable, 10),
        // ADR 0168 (RT-1112): the stock issue voucher (200 / 50) into SMILE_BO, same delivery as
        // the other stock verbs.
        spec(txn_stock_issue_types::STOCK_ISSUE, Durable, 10),
        // ADR 0217 (RT-1558 S027): one Front Office batch of a closed cloud bill (or its
        // reversal), same delivery as the room charge.
        spec(txn_fo_post_types::FO_POST_BATCH, Durable, 10),
        // RT-1558 S031: the A/R invoice of a closed cloud bill (or its deletion on reopen), same
        // delivery as the FO batch.
        spec(txn_ar_post_types::AR_POST_INVOICE, Durable, 10),
        // RT-1772 (ADR 0239): the A/R corrections, same delivery as the A/R invoice.
        spec(txn_ar_correction_types::AR_UNAPPLY, Durable, 10),
        spec(txn_ar_correction_types::AR_FOLIO_TRANSFER, Durable, 10),
    ];

    /// The spec of a type (ordinal).
    pub fn find(type_: Option<&str>) -> Option<&'static SiteCommandSpec> {
        SPECS.iter().find(|s| Some(s.type_) == type_)
    }

    /// Delay before retry number `attempts + 1`: 5 s, 10 s, 20 s ... capped at 5 min.
    pub fn backoff(attempts: i32) -> Duration {
        let n = attempts.clamp(1, 16);
        let seconds = 5f64 * 2f64.powi(n - 1);
        if seconds >= MAX_BACKOFF.as_secs_f64() {
            MAX_BACKOFF
        } else {
            Duration::from_secs_f64(seconds)
        }
    }
}

/// Payload of [`site_command_types::KDS_LINE_STATE`]; `line_seqs` are `TrnNo` values.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct KdsLineStatePayload {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// Lines.
    pub line_seqs: Vec<i64>,
    /// One of [`kds_line_actions::ALL`].
    pub action: String,
    /// Cashier.
    pub cashier: String,
}

impl KdsLineStatePayload {
    /// Most lines per command.
    pub const MAX_LINES: usize = 200;

    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if self.rvc_no <= 0 {
            return Some("rvc_no must be positive");
        }
        if self.check_no <= 0 {
            return Some("check_no must be positive");
        }
        if !(1..=Self::MAX_LINES).contains(&self.line_seqs.len()) {
            return Some("line_seqs must hold 1..200 values");
        }
        if !kds_line_actions::ALL.contains(&self.action.as_str()) {
            return Some("action must be accept, unaccept, done or undone");
        }
        None
    }
}

impl WireJson for KdsLineStatePayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("line_seqs");
        json::write_ints(w, &self.line_seqs);
        w.key("action").string(&self.action);
        w.key("cashier").string(&self.cashier);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(KdsLineStatePayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            line_seqs: o.list("line_seqs", json::int_item)?,
            action: o.string("action")?,
            cashier: o.string("cashier")?,
        })
    }
}

/// Payload of [`site_command_types::RESERVATION_SAVE`]; times are the site's wall clock.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ReservationSavePayload {
    /// RVC.
    pub rvc_no: i32,
    /// Guest.
    pub guest_info: String,
    /// Adults.
    pub num_adult: i32,
    /// Children.
    pub num_child: i32,
    /// From (site wall clock).
    pub from_date_time: DateTime,
    /// To (site wall clock).
    pub to_date_time: DateTime,
    /// Table.
    pub table_num: String,
    /// Phone.
    pub tel_num: String,
    /// Booker.
    pub booker: Option<String>,
    /// Company.
    pub company_name: Option<String>,
    /// VAT code.
    pub vat_code: Option<String>,
    /// Address.
    pub address: Option<String>,
}

impl ReservationSavePayload {
    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if self.rvc_no <= 0 {
            return Some("rvc_no must be positive");
        }
        if self.guest_info.trim().is_empty() {
            return Some("guest_info is required");
        }
        if self.num_adult < 1 {
            return Some("num_adult must be >= 1");
        }
        if self.num_child < 0 {
            return Some("num_child must be >= 0");
        }
        if self.from_date_time >= self.to_date_time {
            return Some("from_date_time must be before to_date_time");
        }
        None
    }
}

impl WireJson for ReservationSavePayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("guest_info").string(&self.guest_info);
        w.key("num_adult").int(self.num_adult.into());
        w.key("num_child").int(self.num_child.into());
        w.key("from_date_time")
            .unescaped(&self.from_date_time.to_json_string());
        w.key("to_date_time")
            .unescaped(&self.to_date_time.to_json_string());
        w.key("table_num").string(&self.table_num);
        w.key("tel_num").string(&self.tel_num);
        json::opt_str(w, "booker", &self.booker);
        json::opt_str(w, "company_name", &self.company_name);
        json::opt_str(w, "vat_code", &self.vat_code);
        json::opt_str(w, "address", &self.address);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(ReservationSavePayload {
            rvc_no: o.int("rvc_no")?,
            guest_info: o.string("guest_info")?,
            num_adult: o.int("num_adult")?,
            num_child: o.int("num_child")?,
            from_date_time: json::date_time(&o, "from_date_time")?,
            to_date_time: json::date_time(&o, "to_date_time")?,
            table_num: o.string("table_num")?,
            tel_num: o.string("tel_num")?,
            booker: o.opt_string("booker")?,
            company_name: o.opt_string("company_name")?,
            vat_code: o.opt_string("vat_code")?,
            address: o.opt_string("address")?,
        })
    }
}

/// Result of an applied reservation save: the site identity (`nID`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ReservationSavedResult {
    /// `nID`.
    pub id: i32,
}

impl WireJson for ReservationSavedResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("id").int(self.id.into());
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(ReservationSavedResult { id: o.int("id")? })
    }
}

/// Payload of [`site_command_types::RESERVATION_CANCEL`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ReservationCancelPayload {
    /// RVC.
    pub rvc_no: i32,
    /// Reservation id.
    pub id: i32,
    /// Who cancelled.
    pub cancelled_by: String,
}

impl ReservationCancelPayload {
    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if self.rvc_no <= 0 {
            return Some("rvc_no must be positive");
        }
        if self.id <= 0 {
            Some("id must be positive")
        } else {
            None
        }
    }
}

impl WireJson for ReservationCancelPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("id").int(self.id.into());
        w.key("cancelled_by").string(&self.cancelled_by);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(ReservationCancelPayload {
            rvc_no: o.int("rvc_no")?,
            id: o.int("id")?,
            cancelled_by: o.string("cancelled_by")?,
        })
    }
}

/// Result of an applied KDS line state: how many lines changed.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct KdsLineStateResult {
    /// Lines changed.
    pub lines: i32,
}

impl WireJson for KdsLineStateResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("lines").int(self.lines.into());
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(KdsLineStateResult {
            lines: o.int("lines")?,
        })
    }
}

/// Payload of [`site_command_types::SYNC_RESNAPSHOT`]: the streams to resend, parents
/// first, and why.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SyncResnapshotPayload {
    /// Streams.
    pub streams: Vec<String>,
    /// Why.
    pub reason: String,
}

impl SyncResnapshotPayload {
    /// Most streams per command.
    pub const MAX_STREAMS: usize = 16;
    /// Longest reason.
    pub const MAX_REASON: usize = 300;
    /// The one aggregate of every resnapshot command.
    pub const AGGREGATE_KEY: &'static str = "sync:resnapshot";

    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if !(1..=Self::MAX_STREAMS).contains(&self.streams.len()) {
            return Some("streams must hold 1..16 names");
        }
        for s in &self.streams {
            if s.trim().is_empty() || utf16_len(s) > super::sync_streams::MAX_STREAM_LENGTH {
                return Some("each stream must be 1..64 characters");
            }
            if s.starts_with('!') {
                return Some("a set-aside stream cannot be resnapshotted");
            }
        }
        if self.reason.trim().is_empty() {
            return Some("reason is required");
        }
        if utf16_len(&self.reason) > Self::MAX_REASON {
            Some("reason must be at most 300 characters")
        } else {
            None
        }
    }
}

impl WireJson for SyncResnapshotPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("streams");
        json::write_strings(w, &self.streams);
        w.key("reason").string(&self.reason);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(SyncResnapshotPayload {
            streams: o.list("streams", json::string_item)?,
            reason: o.string("reason")?,
        })
    }
}

/// Result of an applied resnapshot: what the agent scheduled.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SyncResnapshotResult {
    /// Streams the next pass resends; empty for a full resnapshot.
    pub streams: Vec<String>,
    /// An unknown stream turned it into a full resnapshot.
    pub full: bool,
    /// The recovery cooldown was skipped.
    pub cooldown_bypassed: bool,
    /// The same streams were already pending.
    pub already_pending: bool,
}

impl WireJson for SyncResnapshotResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("streams");
        json::write_strings(w, &self.streams);
        w.key("full").bool(self.full);
        w.key("cooldown_bypassed").bool(self.cooldown_bypassed);
        w.key("already_pending").bool(self.already_pending);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(SyncResnapshotResult {
            streams: o.list("streams", json::string_item)?,
            full: o.bool("full")?,
            cooldown_bypassed: o.bool("cooldown_bypassed")?,
            already_pending: o.bool("already_pending")?,
        })
    }
}

/// Payload of [`site_command_types::MASTER_UPSERT`] (ADR 0147): `entity` is a master
/// entity wire name, `key` its store key, `fields` the new column values. A `None`
/// `expected_hash` means "create".
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MasterUpsertPayload {
    /// Entity wire name (e.g. `item_class`).
    pub entity: String,
    /// Store key.
    pub key: String,
    /// New column values.
    pub fields: StrMap,
    /// The row hash the editor read; `None` when creating.
    pub expected_hash: Option<String>,
    /// Who edited.
    pub actor: String,
}

impl MasterUpsertPayload {
    /// The validation problem, `None` when valid (`MasterUpsertPayload.Problem`).
    pub fn problem(&self) -> Option<&'static str> {
        if self.entity.trim().is_empty() {
            return Some("Entity is required.");
        }
        if self.key.trim().is_empty() {
            return Some("Key is required.");
        }
        if self.fields.is_empty() {
            return Some("At least one field is required.");
        }
        if self.actor.trim().is_empty() {
            Some("Actor is required.")
        } else {
            None
        }
    }
}

impl WireJson for MasterUpsertPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("entity").string(&self.entity);
        w.key("key").string(&self.key);
        w.key("fields");
        json::write_str_map(w, &self.fields);
        json::opt_str(w, "expected_hash", &self.expected_hash);
        w.key("actor").string(&self.actor);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(MasterUpsertPayload {
            entity: o.string("entity")?,
            key: o.string("key")?,
            fields: json::str_map(&o, "fields")?,
            expected_hash: o.opt_string("expected_hash")?,
            actor: o.string("actor")?,
        })
    }
}

/// Result of an applied master upsert: the row hash re-read after the write, in the same
/// transaction, so the editor's next edit is based on it. Snake_case on the wire like every
/// result, as the C# `MasterUpsertResult`: `{"entity":..,"key":..,"row_hash":..}`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MasterUpsertResult {
    /// Entity wire name.
    pub entity: String,
    /// Store key.
    pub key: String,
    /// Hash of the row after the update.
    pub row_hash: String,
}

impl WireJson for MasterUpsertResult {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("entity").string(&self.entity);
        w.key("key").string(&self.key);
        w.key("row_hash").string(&self.row_hash);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(MasterUpsertResult {
            entity: o.string("entity")?,
            key: o.string("key")?,
            row_hash: o.string("row_hash")?,
        })
    }
}
