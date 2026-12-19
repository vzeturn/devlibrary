//! The `check-smile` sub-command (`MM.Membership.Agent --check-smile [--diagnose]`).
//!
//! ```text
//! dl-agent check-smile [--diagnose] [--config-dir <dir>]
//! ```
//!
//! Opens the SMILE connection from `config.dpapi` and prints one line per check; exits
//! non-zero when one fails. `--diagnose` runs the whole diagnosis the hub can ask for
//! ([`crate::diagnose::run`]); without it only the connection is tried.

use std::path::PathBuf;
use std::sync::Arc;

use dl_agent::Error;
use dl_agent::tool::{Tool, ToolContext};
use dl_cli::{Arg, Command, Matches};

use crate::config::{ConfigStore, Dpapi, default_dir};
use crate::diagnose::{self, Check, Diagnosis};
use crate::identity::Tracker;
use crate::module::NAME as MODULE;
use crate::smile::{SmileHealth, TdsSmile};

/// The registered sub-command name.
pub const NAME: &str = "check-smile";

/// The tool to register with `App::tool`.
pub fn membership_check_smile_tool() -> Tool {
    Tool {
        name: NAME,
        grammar,
        run,
    }
}

fn grammar(cmd: Command) -> Command {
    cmd.about("Checks that SMILE answers (--diagnose: the full diagnosis the hub can request)")
        .arg(Arg::flag("diagnose").help("Run every diagnostic check, not only the connection"))
        .arg(Arg::option("config-dir").help("Where config.dpapi lives"))
}

/// What the command does once it has a SMILE connection: the lines to print and whether
/// every check passed.
pub fn execute(diagnose_all: bool, smile: &dyn SmileHealth, tracker: &Tracker) -> Diagnosis {
    if diagnose_all {
        return diagnose::run(smile, tracker);
    }
    let ping = smile.ping();
    let ok = ping.is_ok();
    Diagnosis {
        smile_ok: ok,
        checks: vec![Check {
            name: "smile_connection",
            ok,
            detail: ping.err().map(|e| e.to_string()).unwrap_or_default(),
        }],
    }
}

fn run(ctx: &ToolContext<'_>, m: &Matches) -> Result<(), Error> {
    let fallback = ctx.data_dir.join("modules").join(MODULE);
    let dir = m
        .value("config-dir")
        .map_or_else(|| default_dir(&fallback), PathBuf::from);
    let cfg = ConfigStore::new(&dir, Arc::new(Dpapi))
        .load()
        .map_err(|e| Error::Config(format!("config.dpapi: {e}")))?
        .ok_or(Error::NotEnrolled)?;
    let smile = Arc::new(
        TdsSmile::new(&cfg.smile_connection_string)
            .map_err(|e| Error::Config(format!("SMILE connection string: {e}")))?,
    );
    let tracker = Tracker::new(smile.clone());
    if m.flag("diagnose") {
        // The identity reading is one of the checks: take it now.
        let _ = tracker.refresh_if_due(true);
    }
    let d = execute(m.flag("diagnose"), smile.as_ref(), &tracker);
    for line in d.lines() {
        println!("{line}");
    }
    if d.smile_ok {
        Ok(())
    } else {
        Err(Error::Module("SMILE check failed".to_owned()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::{IdentityProbe, Snapshot};
    use crate::smile::SmileError;

    struct Down;
    impl SmileHealth for Down {
        fn ping(&self) -> Result<(), SmileError> {
            Err(SmileError::Unavailable("down".into()))
        }
    }

    impl IdentityProbe for Down {
        fn read_identity(&self) -> Result<Snapshot, SmileError> {
            Err(SmileError::Unavailable("down".into()))
        }
    }

    #[test]
    fn diagnose_flag_is_parsed() {
        let cmd = grammar(Command::new(NAME));
        cmd.debug_assert();
        let on = cmd
            .parse_from_with_env([NAME, "--diagnose"], |_| None)
            .unwrap();
        assert!(on.flag("diagnose"));
        let off = cmd.parse_from_with_env([NAME], |_| None).unwrap();
        assert!(!off.flag("diagnose"));
    }

    #[test]
    fn diagnose_runs_every_check_and_plain_only_the_connection() {
        let tracker = Tracker::new(Arc::new(Down));
        let full = execute(true, &Down, &tracker);
        assert!(!full.smile_ok);
        assert_eq!(full.checks.len(), 2);
        let plain = execute(false, &Down, &tracker);
        assert!(!plain.smile_ok);
        assert_eq!(plain.checks.len(), 1);
        assert!(plain.lines()[0].starts_with("FAIL smile_connection"));
    }
}
