//! Op names across the alias window (RT-2055 phase 4, ADR 0013 section 4).
//!
//! The executor chain, outermost first: [`Aliased`] (an old name becomes the new one and `alias_hit{from}` is
//! counted) -> [`restrict::Restricted`](super::restrict::Restricted) (the binding's profile, narrowed by
//! `allowed_ops`) -> the journal (keyed by request key, an entry written under an old name answers the new name
//! and the other way round) -> [`Renamed`] (the new name becomes the manifest entry that holds the call plan) ->
//! the SQL executor.

use std::sync::Arc;

use super::Executor;
use crate::ctx::Ctx;
use crate::registry::{Registry, Resolved};
use crate::telemetry::Telemetry;
use crate::wire::{Op, OpResult};

/// Resolves an old name to the op it leads to before anything else looks at the name.
pub struct Aliased {
    inner: Arc<dyn Executor>,
    reg: Arc<Registry>,
    telemetry: Option<Arc<Telemetry>>,
}

impl Aliased {
    /// `inner` behind the alias table of `reg`.
    pub fn new(
        inner: Arc<dyn Executor>,
        reg: Arc<Registry>,
        telemetry: Option<Arc<Telemetry>>,
    ) -> Aliased {
        Aliased {
            inner,
            reg,
            telemetry,
        }
    }
}

impl Executor for Aliased {
    fn execute(&self, ctx: &Ctx, op: &Op) -> OpResult {
        if let Some(Resolved::Alias { to }) = self.reg.resolve(&op.op) {
            if let Some(t) = &self.telemetry {
                t.alias_hit(&op.op);
            }
            let mut o = op.clone();
            o.op = to;
            return self.inner.execute(ctx, &o);
        }
        self.inner.execute(ctx, op)
    }

    fn contract_max(&self) -> i64 {
        self.inner.contract_max()
    }
}

/// Hands the SQL executor the manifest name of a new op name.
pub struct Renamed {
    inner: Arc<dyn Executor>,
    reg: Arc<Registry>,
}

impl Renamed {
    /// `inner` (which knows ops by their manifest names) behind the new names of `reg`.
    pub fn new(inner: Arc<dyn Executor>, reg: Arc<Registry>) -> Renamed {
        Renamed { inner, reg }
    }
}

impl Executor for Renamed {
    fn execute(&self, ctx: &Ctx, op: &Op) -> OpResult {
        match self.reg.manifest_name(&op.op) {
            Some(m) if m != op.op => {
                let mut o = op.clone();
                o.op = m.to_owned();
                self.inner.execute(ctx, &o)
            }
            _ => self.inner.execute(ctx, op),
        }
    }

    fn contract_max(&self) -> i64 {
        self.inner.contract_max()
    }
}

#[cfg(test)]
mod tests;
