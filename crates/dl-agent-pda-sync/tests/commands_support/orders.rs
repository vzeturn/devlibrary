//! The SMILE_POS rows of the fake's order verbs: KDS lines, `tmpInvoice` headers and the
//! order book.

use std::collections::{BTreeMap, HashMap, HashSet};

use dl_agent_pda_sync::contracts::wire::OrderCheckLine;
use dl_decimal::Decimal;

/// A KDS line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
    pub accepted: bool,
    pub accepted_by: Option<String>,
    pub done: bool,
}

/// A `tmpInvoice` header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub table_no: String,
    pub guests: i32,
    pub status: i32,
    pub children: i32,
}

/// The SMILE_POS rows the order verbs touch.
#[derive(Debug, Clone)]
pub struct OrderBook {
    pub checks: HashMap<(i32, i64), Check>,
    pub lines: BTreeMap<(i64, i64), OrderCheckLine>,
    /// The permanent rows of closed checks (`dbo.Trn`), back to `lines` on a reopen.
    pub closed_lines: BTreeMap<(i64, i64), OrderCheckLine>,
    /// SMILE_FO postings of room charges, one entry per close (+) or reopen (-).
    pub folio: Vec<Decimal>,
    pub items: HashSet<String>,
    /// The `tmpInvoice.OpenBy` a bill owner change wrote.
    pub owners: HashMap<(i32, i64), String>,
    /// The cashiers `CashierDef` lists as active.
    pub cashiers: HashSet<String>,
    /// The cashier whose `CheckOpenLog` row holds a bill (`isOpen = 1`).
    pub locks: HashMap<(i32, i64), String>,
    pub next_check_no: i64,
    pub next_trn_seq: i64,
}

impl Default for OrderBook {
    fn default() -> Self {
        OrderBook {
            checks: HashMap::new(),
            lines: BTreeMap::new(),
            closed_lines: BTreeMap::new(),
            folio: Vec::new(),
            items: ["CF01", "TEA"].iter().map(|s| (*s).to_owned()).collect(),
            owners: HashMap::new(),
            cashiers: ["clerk-7", "clerk-9", "mgr-1"]
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            locks: HashMap::new(),
            next_check_no: 7001,
            next_trn_seq: 1,
        }
    }
}
