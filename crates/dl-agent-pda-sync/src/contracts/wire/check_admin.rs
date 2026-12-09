//! `order.check_owner` and `order.check_lock` (RT-2107 gaps 2): change the owner of an open check and take, force or
//! release the bill lock POS WIN keeps in `dbo.CheckOpenLog`.

use crate::contracts::json::{self, WireJson};
use crate::contracts::utf16_len;
use crate::util::stj::{Obj, ReadError, Writer};

/// Values of [`OrderCheckLockPayload::mode`].
pub mod check_lock_modes {
    /// Take the lock (refused while another cashier holds it).
    pub const LOCK: &str = "lock";
    /// Take the lock over from another cashier (POS WIN's override).
    pub const FORCE: &str = "force";
    /// Release the lock the cashier holds.
    pub const UNLOCK: &str = "unlock";
    /// All of them.
    pub const ALL: &[&str] = &[LOCK, FORCE, UNLOCK];
}

/// Payload of [`order_command_types::CHECK_OWNER`](super::order_command_types::CHECK_OWNER): the open check
/// `check_no` gets a new owner (`tmpInvoice.OpenBy`), POS WIN's "Change Open By".
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderCheckOwnerPayload {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// The new owner: a `CashierDef.Initial` that is neither trainee, disabled nor a non-cashier.
    pub new_owner: String,
    /// The cashier who makes the change (`LastChgCashier`).
    pub cashier: String,
}

impl OrderCheckOwnerPayload {
    /// Longest owner (`tmpInvoice.OpenBy` is `nchar(10)`).
    pub const MAX_OWNER: usize = 10;
    /// Longest cashier (`CheckOpenLog.OverrideBy` is `varchar(20)`).
    pub const MAX_CASHIER: usize = 20;

    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if self.rvc_no <= 0 {
            return Some("rvc_no must be positive");
        }
        if self.check_no <= 0 {
            return Some("check_no must be positive");
        }
        let owner = self.new_owner.trim();
        if owner.is_empty() || utf16_len(owner) > Self::MAX_OWNER {
            return Some("new_owner must be 1..10 characters");
        }
        let cashier = self.cashier.trim();
        if cashier.is_empty() || utf16_len(cashier) > Self::MAX_CASHIER {
            return Some("cashier must be 1..20 characters");
        }
        None
    }
}

impl WireJson for OrderCheckOwnerPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("new_owner").string(&self.new_owner);
        w.key("cashier").string(&self.cashier);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderCheckOwnerPayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            new_owner: o.string("new_owner")?,
            cashier: o.string("cashier")?,
        })
    }
}

/// Payload of [`order_command_types::CHECK_LOCK`](super::order_command_types::CHECK_LOCK): the bill lock of one
/// check (`dbo.CheckOpenLog`), one of [`check_lock_modes::ALL`].
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OrderCheckLockPayload {
    /// RVC.
    pub rvc_no: i32,
    /// Check.
    pub check_no: i64,
    /// One of [`check_lock_modes::ALL`].
    pub mode: String,
    /// The cashier taking, forcing or releasing the lock (`CheckOpenLog.OpenBy` / `OverrideBy`).
    pub cashier: String,
    /// The workstation (`CheckOpenLog.OpenPC` / `OverridePC`); absent = empty.
    pub workstation: Option<String>,
}

impl OrderCheckLockPayload {
    /// Longest cashier (`CheckOpenLog.OverrideBy` is `varchar(20)`).
    pub const MAX_CASHIER: usize = 20;
    /// Longest workstation (`CheckOpenLog.OpenPC` is `varchar(100)`).
    pub const MAX_WORKSTATION: usize = 100;

    /// The validation problem, `None` when valid.
    pub fn problem(&self) -> Option<&'static str> {
        if self.rvc_no <= 0 {
            return Some("rvc_no must be positive");
        }
        if self.check_no <= 0 {
            return Some("check_no must be positive");
        }
        if !check_lock_modes::ALL.contains(&self.mode.as_str()) {
            return Some("mode must be lock, force or unlock");
        }
        let cashier = self.cashier.trim();
        if cashier.is_empty() || utf16_len(cashier) > Self::MAX_CASHIER {
            return Some("cashier must be 1..20 characters");
        }
        if self
            .workstation
            .as_deref()
            .is_some_and(|w| utf16_len(w.trim()) > Self::MAX_WORKSTATION)
        {
            return Some("workstation must be at most 100 characters");
        }
        None
    }

    /// The workstation to write, trimmed, empty when absent.
    pub fn workstation_text(&self) -> String {
        self.workstation
            .as_deref()
            .map(str::trim)
            .unwrap_or_default()
            .to_string()
    }
}

impl WireJson for OrderCheckLockPayload {
    fn write_json(&self, w: &mut Writer) {
        w.begin_object();
        w.key("rvc_no").int(self.rvc_no.into());
        w.key("check_no").int(self.check_no);
        w.key("mode").string(&self.mode);
        w.key("cashier").string(&self.cashier);
        json::opt_str(w, "workstation", &self.workstation);
        w.end_object();
    }

    fn read_json(o: Obj<'_>) -> Result<Self, ReadError> {
        Ok(OrderCheckLockPayload {
            rvc_no: o.int("rvc_no")?,
            check_no: o.int("check_no")?,
            mode: o.string("mode")?,
            cashier: o.string("cashier")?,
            workstation: o.opt_string("workstation")?,
        })
    }
}
