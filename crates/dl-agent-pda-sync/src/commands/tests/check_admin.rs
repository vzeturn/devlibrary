//! The bill owner change and the bill lock SQL (RT-2107 gaps 2): bound exactly their free parameters and the
//! vendor protocol of `cmdChgOpenBy_Click` and the `CheckOpenLog` rows of the check screen.

use super::sql::{bound, free};
use crate::commands::params as p;
use crate::contracts::wire::{OrderCheckLockPayload, OrderCheckOwnerPayload};

fn owner() -> OrderCheckOwnerPayload {
    OrderCheckOwnerPayload {
        rvc_no: 4,
        check_no: 7001,
        new_owner: "clerk-9".to_owned(),
        cashier: "mgr-1".to_owned(),
    }
}

fn lock(mode: &str, workstation: Option<&str>) -> OrderCheckLockPayload {
    OrderCheckLockPayload {
        rvc_no: 4,
        check_no: 7001,
        mode: mode.to_owned(),
        cashier: "mgr-1".to_owned(),
        workstation: workstation.map(str::to_owned),
    }
}

#[test]
fn the_owner_batch_is_bound_exactly_its_free_parameters() {
    assert_eq!(
        bound(&p::check_owner_parameters(&owner())),
        free(p::CHANGE_OWNER, true)
    );
}

#[test]
fn the_lock_batch_is_bound_exactly_its_free_parameters() {
    // The four names of the override's sp_executesql are its own, not parameters of the batch.
    let mut names = free(p::CHECK_LOCK, true);
    for own in ["ovby", "ovpc", "r", "c"] {
        assert!(names.remove(own), "{own} is named in the override call");
    }
    assert_eq!(
        bound(&p::check_lock_parameters(&lock("lock", Some("PDA-03")))),
        names
    );
}

#[test]
fn the_owner_change_writes_open_by_of_an_open_bill_to_an_active_cashier_only() {
    let sql = p::CHANGE_OWNER;
    // Vendor: Update [tmp]Invoice Set OpenBy = new Where CheckNo (POS WIN 136496-136540).
    assert!(sql.contains("SET OpenBy         = @NewOwner"));
    assert!(sql.contains("WHERE RVC = @RVCNo AND CheckNo = @CheckNo AND Status = 1"));
    // The vendor owner list: not a trainee, not disabled, not a non-cashier.
    assert!(sql.contains("ISNULL(IsTrainee, 0) = 0"));
    assert!(sql.contains("ISNULL(IsDisable, 0) = 0"));
    assert!(sql.contains("ISNULL(NotCashier, 0) = 0"));
    let guard = sql.find("SELECT 2 AS IsOut").unwrap();
    let write = sql.find("UPDATE dbo.TmpInvoice").unwrap();
    assert!(guard < write, "the owner is checked before the write");
}

#[test]
fn the_lock_follows_the_check_open_log_protocol() {
    let sql = p::CHECK_LOCK;
    // Vendor 16851-16880: override closes the other row, then the open INSERT; release 17114-17117.
    assert!(sql.contains(
        "SET isOpen = 0, OverrideBy = @OvBy, OverrideTime = GETDATE(), OverridePC = @OvPC"
    ));
    assert!(sql.contains(
        "INSERT INTO dbo.CheckOpenLog (RVC, CheckNo, OpenBy, OpenPC, OpenTime, isOpen, LastAction)"
    ));
    assert!(sql.contains("SET isOpen = 0, CloseTime = GETDATE()"));
    let held = sql.find("SELECT 3 AS IsOut, @HeldBy AS HeldBy").unwrap();
    let override_ = sql.find("EXEC sp_executesql").unwrap();
    let insert = sql.find("INSERT INTO dbo.CheckOpenLog").unwrap();
    assert!(held < override_ && override_ < insert);
}

#[test]
fn the_override_columns_are_written_only_where_the_login_may_update_them() {
    let sql = p::CHECK_LOCK;
    for col in ["OverrideBy", "OverrideTime", "OverridePC"] {
        assert!(
            sql.contains(&format!(
                "HAS_PERMS_BY_NAME('dbo.CheckOpenLog', 'OBJECT', 'UPDATE', '{col}', 'COLUMN') = 1"
            )),
            "{col}"
        );
    }
    assert!(
        sql.contains("ELSE\n        UPDATE dbo.CheckOpenLog SET isOpen = 0"),
        "without them the override still closes the row"
    );
}

#[test]
fn a_missing_workstation_is_sent_as_text_and_the_batch_names_ntpda() {
    let params = p::check_lock_parameters(&lock("unlock", None));
    assert!(params.iter().any(|x| x.name() == "Workstation"));
    assert!(p::CHECK_LOCK.contains("ISNULL(NULLIF(@Workstation, N''), 'NTPDA')"));
}
