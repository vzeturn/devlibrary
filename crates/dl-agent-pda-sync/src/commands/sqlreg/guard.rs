//! The checked session of the money verbs (RT-2017 R6a).
//!
//! A money verb runs as one SQL transaction on the store connection, with its
//! `dbo.Pda_SyncCommandLog` row in the same transaction (`SqlSiteCommandStore::run_once`), and
//! several of its batches reach the Front Office or A/R database by three-part name inside that
//! transaction. The dl-agent-ops executor's `tx` opens its own pooled session per database
//! family with its own `BEGIN` (no isolation level, a 10 s lock timeout), so running a verb there
//! would change where the transaction starts and ends. In registry mode the verb therefore keeps
//! the legacy connection, transaction, isolation (`READ COMMITTED`), lock waits, command log and
//! busy re-run byte for byte; what changes is that every statement the verb's own code sends is
//! admitted by the registry first (the registered text and parameters, [`super::Resolver::find`]).
//! A statement the registry does not know fails the verb before it reaches SQL Server, and the
//! store rolls the whole transaction back, as for any other error.
//!
//! The scope is per thread: a command runs on one worker thread from dispatch to commit. The
//! store's own frame (transaction control and the command log row) is not a statement of the
//! verb and runs as before ([`frame`]).

use std::cell::RefCell;

use dl_tds::Param;

use super::super::error::Result;
use super::{WireCall, WireLog, push, refused, resolver};

#[derive(Clone)]
struct Scope {
    check: bool,
    wire: Option<WireLog>,
}

thread_local! {
    static SCOPE: RefCell<Option<Scope>> = const { RefCell::new(None) };
}

struct Restore(Option<Scope>);

impl Drop for Restore {
    fn drop(&mut self) {
        let prev = self.0.take();
        SCOPE.with(|s| *s.borrow_mut() = prev);
    }
}

fn set(scope: Option<Scope>) -> Restore {
    Restore(SCOPE.with(|s| std::mem::replace(&mut *s.borrow_mut(), scope)))
}

/// Runs `f` with every statement admitted by the registry (`check`) and/or recorded on
/// `wire` (the recorded-wire test); the previous scope comes back afterwards, also on a panic.
pub fn scoped<T>(check: bool, wire: Option<WireLog>, f: impl FnOnce() -> T) -> T {
    let _restore = set(Some(Scope { check, wire }));
    f()
}

/// Runs `f` outside the scope: the store's frame (the command log row), which is the same in
/// both modes and not a statement of the verb.
pub fn frame<T>(f: impl FnOnce() -> T) -> T {
    let _restore = set(None);
    f()
}

/// Whether a scope that checks is active on this thread.
pub fn checking() -> bool {
    SCOPE.with(|s| s.borrow().as_ref().is_some_and(|x| x.check))
}

/// Called right before a statement goes on the connection: in a checking scope a text or
/// parameter the registry does not know is refused (nothing is sent); in a recording scope the
/// statement is recorded once admitted.
///
/// # Errors
/// The registry refused the statement.
pub fn admit(text: &str, params: &[Param]) -> Result<()> {
    let Some(scope) = SCOPE.with(|s| s.borrow().clone()) else {
        return Ok(());
    };
    if scope.check {
        resolver().find(text, params).map_err(|m| refused(&m))?;
    }
    if let Some(log) = &scope.wire {
        push(log, WireCall::of(text, params));
    }
    Ok(())
}
