//! A cloud's op allow-list (RT-2016): the union manifest holds every op this build runs, and a
//! binding may narrow it to the ops its cloud needs (`allowed_ops` in the binding's config).
//! An op outside the list is refused before the journal or any database is touched.

use std::collections::HashSet;
use std::sync::Arc;

use crate::ctx::Ctx;
use crate::registry::Registry;
use crate::wire::{self, Op, OpResult};

use super::{Executor, rejected};

/// The refusal message of an op the binding does not allow.
pub const NOT_ALLOWED_MESSAGE: &str = "op_not_allowed_for_this_cloud";

/// Runs only the ops of `allowed`.
pub struct Restricted {
    inner: Arc<dyn Executor>,
    allowed: HashSet<String>,
    names: Option<Arc<Registry>>,
}

impl Restricted {
    /// `inner` limited to the op names `allowed`.
    pub fn new(inner: Arc<dyn Executor>, allowed: &[String]) -> Restricted {
        Restricted {
            inner,
            allowed: allowed.iter().cloned().collect(),
            names: None,
        }
    }

    /// Checks an old name as the op it leads to (`allowed` holds new names).
    #[must_use]
    pub fn with_names(mut self, names: Arc<Registry>) -> Restricted {
        self.names = Some(names);
        self
    }
}

impl Executor for Restricted {
    fn execute(&self, ctx: &Ctx, op: &Op) -> OpResult {
        let name = self
            .names
            .as_ref()
            .map_or(op.op.as_str(), |r| r.canonical(&op.op));
        if !self.allowed.contains(name) {
            return rejected(&op.id, wire::ERR_OP_REJECTED, NOT_ALLOWED_MESSAGE);
        }
        self.inner.execute(ctx, op)
    }

    fn contract_max(&self) -> i64 {
        self.inner.contract_max()
    }
}

/// The hello `ops` (`name@ver`) of the allowed names; all of them when `allowed` is empty.
pub fn filter_ops(ops: Vec<String>, allowed: &[String]) -> Vec<String> {
    if allowed.is_empty() {
        return ops;
    }
    ops.into_iter()
        .filter(|o| {
            allowed
                .iter()
                .any(|a| o.split('@').next() == Some(a.as_str()))
        })
        .collect()
}

/// Names in `allowed` the manifest does not execute (empty: all fine).
pub fn unknown_ops(implemented: &[String], allowed: &[String]) -> Vec<String> {
    allowed
        .iter()
        .filter(|a| {
            !implemented
                .iter()
                .any(|o| o.split('@').next() == Some(a.as_str()))
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::Manifest;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Count(AtomicUsize);
    impl Executor for Count {
        fn execute(&self, _: &Ctx, op: &Op) -> OpResult {
            self.0.fetch_add(1, Ordering::SeqCst);
            rejected(&op.id, "X", "inner")
        }
        fn contract_max(&self) -> i64 {
            7
        }
    }

    fn op(name: &str) -> Op {
        Op {
            id: "id".into(),
            op: name.into(),
            contract_ver: 1,
            target_db: "SMILE_FO".into(),
            args: dl_json::Value::Null,
            request_key: None,
            expected_stamp: None,
            deadline_ms: 1000,
            replay: None,
        }
    }

    #[test]
    fn refuses_outside_the_list_before_the_inner_executor() {
        let inner = Arc::new(Count(AtomicUsize::new(0)));
        let r = Restricted::new(inner.clone(), &["fo.hotelDate.get".to_owned()]);
        let no = r.execute(&Ctx::background(), &op("pos.check.get"));
        assert_eq!(no.status, wire::STATUS_REJECTED);
        assert_eq!(no.error.unwrap().message, NOT_ALLOWED_MESSAGE);
        assert_eq!(inner.0.load(Ordering::SeqCst), 0);
        let yes = r.execute(&Ctx::background(), &op("fo.hotelDate.get"));
        assert_eq!(yes.error.unwrap().message, "inner");
        assert_eq!(inner.0.load(Ordering::SeqCst), 1);
        assert_eq!(r.contract_max(), 7);
    }

    #[test]
    fn hello_ops_follow_the_list() {
        let all = Manifest::load().unwrap().implemented_ops();
        assert!(all.len() > 3);
        assert_eq!(filter_ops(all.clone(), &[]), all);
        let some = filter_ops(all.clone(), &["fo.hotelDate.get".to_owned()]);
        assert_eq!(some.len(), 1);
        assert!(some[0].starts_with("fo.hotelDate.get@"));
        assert_eq!(
            unknown_ops(&all, &["fo.hotelDate.get".into(), "nope.op".into()]),
            ["nope.op"]
        );
    }
}
