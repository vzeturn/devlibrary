//! Capture switches, section `Agent:Capture` (RT-1318), bound by
//! [`AgentOptions::load`](super::AgentOptions::load).

use super::{Binder, ConfigError};

/// Default of [`CaptureFlags::change_tracking_retry_seconds`].
pub const DEFAULT_CHANGE_TRACKING_RETRY_SECONDS: i32 = 60;

/// Capture switches, section `Agent:Capture` (RT-1318).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureFlags {
    /// `capture.change_tracking` (`Agent:Capture:ChangeTracking`, also read as
    /// `Agent:Capture:change_tracking`): turn SQL Server Change Tracking on for the
    /// captured tables in the grants check (ADR 0011 D2) and read them with it (RT-1318
    /// S10). Default off: while it is off the agent issues no Change Tracking statement at
    /// all and every table is polled.
    pub change_tracking: bool,
    /// `Agent:Capture:ChangeTrackingTables` (RT-1318 S10): the captured tables Change
    /// Tracking may read, matched ignoring case. Empty, the default, means every eligible
    /// table; a table left out stays on signature polling.
    pub change_tracking_tables: Vec<String>,
    /// `Agent:Capture:ChangeTrackingRetrySeconds` (RT-1318 S10): how long a table whose
    /// Change Tracking read failed stays on polling before the reader tries it again
    /// (default 60; below 1 counts as 1).
    pub change_tracking_retry_seconds: i32,
    /// `Agent:Capture:OpenCtWake` (RT-1318 L1): Change Tracking on the open-check (`Tmp*`)
    /// tables that have a primary key, read only as a wake signal: a change there has the
    /// open-check pass re-read that check at once (no phase-1 signatures). The `$open`
    /// shadow and the polling job stay authoritative. Default off; needs
    /// `capture.change_tracking`.
    pub open_ct_wake: bool,
    /// `Agent:Capture:CommandTimeoutSeconds`: hard cap of one SELECT in steady state
    /// (default 15; clamped to 1..3600 where used).
    pub command_timeout_seconds: i32,
    /// `Agent:Capture:SnapshotCommandTimeoutSeconds`: the cap while the initial load runs
    /// (default 300; clamped to 1..3600 where used). Big POS databases need minutes per
    /// first-pass statement.
    pub snapshot_command_timeout_seconds: i32,
}

impl Default for CaptureFlags {
    fn default() -> CaptureFlags {
        CaptureFlags {
            change_tracking: false,
            change_tracking_tables: Vec::new(),
            change_tracking_retry_seconds: DEFAULT_CHANGE_TRACKING_RETRY_SECONDS,
            open_ct_wake: false,
            command_timeout_seconds: 15,
            snapshot_command_timeout_seconds: 300,
        }
    }
}

/// Binds `{section}:Capture` into `o`.
pub(super) fn bind(b: &Binder<'_>, section: &str, o: &mut CaptureFlags) -> Result<(), ConfigError> {
    let c = format!("{section}:Capture");
    b.bool(&format!("{c}:ChangeTracking"), &mut o.change_tracking)?;
    b.bool(&format!("{c}:change_tracking"), &mut o.change_tracking)?;
    let mut tables = Vec::new();
    b.string_list(&format!("{c}:ChangeTrackingTables"), &mut tables);
    o.change_tracking_tables.extend(
        tables
            .into_iter()
            .flatten()
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty()),
    );
    b.int(
        &format!("{c}:ChangeTrackingRetrySeconds"),
        &mut o.change_tracking_retry_seconds,
    )?;
    b.bool(&format!("{c}:OpenCtWake"), &mut o.open_ct_wake)?;
    b.int(
        &format!("{c}:CommandTimeoutSeconds"),
        &mut o.command_timeout_seconds,
    )?;
    b.int(
        &format!("{c}:SnapshotCommandTimeoutSeconds"),
        &mut o.snapshot_command_timeout_seconds,
    )
}

#[cfg(test)]
mod tests {
    use super::super::AgentOptions;
    use crate::config::providers::{ConfigError, Configuration, Provider};

    fn load(pairs: &[(&str, Option<&str>)]) -> Result<AgentOptions, ConfigError> {
        let mut c = Configuration::new();
        c.add(Provider::memory("m", pairs.iter().copied()));
        AgentOptions::load(&c)
    }

    #[test]
    fn change_tracking_is_off_unless_configured() {
        // RT-1318 brief: the flag capture.change_tracking defaults to false.
        let o = load(&[]).unwrap().capture;
        assert!(!o.change_tracking);
        assert!(o.change_tracking_tables.is_empty());
        assert_eq!(o.change_tracking_retry_seconds, 60);
        for key in [
            "Agent:Capture:ChangeTracking",
            "agent:capture:changetracking",
            "Agent:Capture:change_tracking",
        ] {
            assert!(
                load(&[(key, Some("true"))])
                    .unwrap()
                    .capture
                    .change_tracking,
                "{key}"
            );
        }
        assert!(
            !load(&[("Agent:Capture:ChangeTracking", Some("False"))])
                .unwrap()
                .capture
                .change_tracking
        );
    }

    #[test]
    fn the_open_ct_wake_is_off_unless_configured() {
        // RT-1318 L1: Agent:Capture:OpenCtWake defaults to false.
        assert!(!load(&[]).unwrap().capture.open_ct_wake);
        for key in ["Agent:Capture:OpenCtWake", "agent:capture:openctwake"] {
            assert!(
                load(&[(key, Some("true"))]).unwrap().capture.open_ct_wake,
                "{key}"
            );
        }
        assert!(load(&[("Agent:Capture:OpenCtWake", Some("x"))]).is_err());
    }

    #[test]
    fn statement_timeouts_default_to_15_and_300_and_can_be_set() {
        let o = load(&[]).unwrap().capture;
        assert_eq!(o.command_timeout_seconds, 15);
        assert_eq!(o.snapshot_command_timeout_seconds, 300);
        let o = load(&[
            ("Agent:Capture:CommandTimeoutSeconds", Some("20")),
            ("agent:capture:snapshotcommandtimeoutseconds", Some("900")),
        ])
        .unwrap()
        .capture;
        assert_eq!(o.command_timeout_seconds, 20);
        assert_eq!(o.snapshot_command_timeout_seconds, 900);
    }

    #[test]
    fn the_change_tracking_allow_list_and_retry_are_read() {
        let o = load(&[
            ("Agent:Capture:ChangeTrackingTables:0", Some(" Invoice ")),
            ("agent:capture:changetrackingtables:1", Some("CGGroup")),
            ("Agent:Capture:ChangeTrackingTables:2", Some("  ")),
            ("Agent:Capture:ChangeTrackingRetrySeconds", Some("15")),
        ])
        .unwrap()
        .capture;
        assert_eq!(o.change_tracking_tables, vec!["Invoice", "CGGroup"]);
        assert_eq!(o.change_tracking_retry_seconds, 15);
        assert!(load(&[("Agent:Capture:ChangeTrackingRetrySeconds", Some("x"))]).is_err());
    }
}
