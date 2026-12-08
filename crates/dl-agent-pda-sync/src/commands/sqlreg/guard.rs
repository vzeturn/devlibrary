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

use std::collections::BTreeMap;

use super::super::error::Result;
use super::{Key, Names, WireCall, WireLog, push, refused, resolver};

#[derive(Clone)]
struct Scope {
    check: bool,
    wire: Option<WireLog>,
    /// The databases each typed database hole (`{fo}`, `{bo}`) may name: the ones the verb
    /// resolved and checked ([`choose_db`]), nothing else (RT-2017 R6b review). A stock verb
    /// whose stores sit in two SMILE_BO databases resolves both (RT-2017 R6c).
    dbs: BTreeMap<String, Vec<String>>,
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
    let _restore = set(Some(Scope {
        check,
        wire,
        dbs: BTreeMap::new(),
    }));
    f()
}

/// Records the database the verb resolved for the typed database hole `hole` (`fo`: the RVC's
/// Front Office database, `bo`: the stock store's SMILE_BO database), once the module has checked
/// it (a valid name the login can open). A template with that hole is then admitted only with a
/// name chosen so, for the rest of the scope; outside a scope it does nothing.
pub fn choose_db(hole: &str, name: &str) {
    SCOPE.with(|s| {
        if let Some(scope) = s.borrow_mut().as_mut() {
            let list = scope.dbs.entry(hole.to_owned()).or_default();
            if !list.iter().any(|n| n == name) {
                list.push(name.to_owned());
            }
        }
    });
}

/// Every combination of the databases chosen in a scope (one name per hole); one empty set when
/// none was chosen.
fn combinations(dbs: &BTreeMap<String, Vec<String>>) -> Vec<Names> {
    let mut out = vec![Names::new()];
    for (hole, names) in dbs {
        let mut next = Vec::with_capacity(out.len() * names.len());
        for base in &out {
            for n in names {
                let mut m = base.clone();
                m.insert(hole.clone(), n.clone());
                next.push(m);
            }
        }
        out = next;
    }
    out
}

/// The databases chosen in this thread's scope ([`choose_db`]), as every combination; one empty
/// set outside a scope.
pub(crate) fn chosen() -> Vec<Names> {
    SCOPE.with(|s| {
        s.borrow()
            .as_ref()
            .map_or_else(|| vec![Names::new()], |x| combinations(&x.dbs))
    })
}

/// The registered statement of `text` under one of the chosen database combinations.
///
/// # Errors
/// What the closest candidate objected to.
pub(crate) fn find(
    text: &str,
    params: &[Param],
    choices: &[Names],
) -> std::result::Result<(Key, Names), String> {
    let mut why = "not a registered statement".to_owned();
    for names in choices {
        match resolver().find(text, params, names) {
            Ok(found) => return Ok(found),
            Err(m) => why = m,
        }
    }
    Err(why)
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
        find(text, params, &combinations(&scope.dbs)).map_err(|m| refused(&m))?;
    }
    if let Some(log) = &scope.wire {
        push(log, WireCall::of(text, params));
    }
    Ok(())
}
