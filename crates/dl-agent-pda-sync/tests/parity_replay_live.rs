//! RT-2195 wave 1 (ADR 0244, branch A): POS WIN 6.091 replayed as SQL on clone A against
//! the agent verbs on clone B. Each `scenarios/*.yaml` statement is transcribed from the
//! decompile and cited (never copied from `batches*.rs`); only the vendor procs it calls
//! execute for real. Each phase snapshots both clones, diffs them with `dl-parity-oracle`
//! and writes `report.md`/`report.json` under `temp/parity-replay/<scenario>/<phase>`.
//! The exit is 0 (equal) or 1 (different), never 2; the differences are classified in the
//! RT-2195 report, the agent is not changed here.
//!
//! Gated on `PDA_SYNC_TEST_SQL`; run with `--test-threads=1`:
//! `scripts/live-sql-host.sh parity_replay_live`.

mod live_support;
mod parity_allow;
#[path = "live_support/scenario_checks.rs"]
mod scenario_checks;

use std::collections::HashMap;

use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, OrderCheckCancelEmptyPayload, OrderCheckClosePayload, OrderCheckExpectation,
    OrderCheckMergePayload, OrderCheckOpenPayload, OrderCheckOwnerPayload, OrderCheckReopenPayload,
    OrderCheckResult, OrderCheckSplitPayload, OrderCheckVoidClosedPayload, OrderComboPostPayload,
    OrderCoversPayload, OrderCurrencyTenderPayload, OrderDepositSettlePayload,
    OrderDiscountApplyPayload, OrderDiscountRemovePayload, OrderFocSettlePayload,
    OrderGiftcardTenderPayload, OrderItemNotePayload, OrderItemPostPayload, OrderItemQtyPayload,
    OrderItemVoidPayload, OrderItemsMovePayload, OrderPoNumberPayload, OrderRoundingSetPayload,
    OrderSendPayload, OrderTableChangePayload, OrderTableTransferPayload, OrderTenderAddPayload,
    OrderTenderRemovePayload, OrderTipAddPayload, SyncCommand, check_aggregate,
    money_command_types as m, multi_check_aggregate, order_aggregate, order_command_types as o,
    table_command_types as t,
};
use dl_parity_oracle::rules::Rules;
use dl_parity_oracle::{EXIT_DIFFERENT, EXIT_EQUAL, compare, exit_code, report};
use dl_tds::Param;
use live_support::oracle::{Clones, deliver, snap};
use live_support::orders::{Live, cell, command, dec};

const RVC: i32 = 1;
const CASHIER: &str = "TST";

/// One cited POS WIN statement of a scenario file.
struct Step {
    cite: String,
    capture: Option<String>,
    phase: Option<String>,
    sql: String,
}

struct Scenario {
    seed: String,
    steps: Vec<Step>,
}

/// The restricted YAML of `scenarios/*.yaml` (see the header of each file).
fn parse(text: &str) -> Scenario {
    let mut seed = String::new();
    let mut steps: Vec<Step> = Vec::new();
    let mut block: Option<&str> = None; // "seed" | "sql"
    for line in text.lines() {
        if line.starts_with('#') {
            continue;
        }
        if block == Some("seed") && line.starts_with("  ") && !line.starts_with("  - ") {
            seed.push_str(&line[2..]);
            seed.push('\n');
            continue;
        }
        if block == Some("sql") && line.starts_with("      ") {
            let s = steps.last_mut().unwrap();
            s.sql.push_str(&line[6..]);
            s.sql.push('\n');
            continue;
        }
        block = None;
        let t = line.trim();
        if t == "seed_sql: |" {
            block = Some("seed");
        } else if let Some(c) = t.strip_prefix("- cite:") {
            steps.push(Step {
                cite: c.trim().trim_matches('"').to_owned(),
                capture: None,
                phase: None,
                sql: String::new(),
            });
        } else if let Some(c) = t.strip_prefix("capture:") {
            steps.last_mut().unwrap().capture = Some(c.trim().to_owned());
        } else if let Some(p) = t.strip_prefix("phase:") {
            steps.last_mut().unwrap().phase = Some(p.trim().to_owned());
        } else if t == "sql: |" {
            block = Some("sql");
        }
    }
    assert!(
        steps
            .iter()
            .all(|s| !s.sql.trim().is_empty() && !s.cite.is_empty())
    );
    Scenario { seed, steps }
}

fn fill(sql: &str, vars: &HashMap<String, String>) -> String {
    let mut out = sql.to_owned();
    for (k, v) in vars {
        out = out.replace(&format!("{{{k}}}"), v);
    }
    assert!(
        !out.contains("{y}") && !out.contains("{check}"),
        "unfilled: {out}"
    );
    out
}

/// Runs one statement as the administrator on `db`; the first value of the first row.
fn exec_on(admin: &dl_tds::Config, db: &str, sql: &str, cite: &str) -> Option<String> {
    let mut c = dl_tds::Client::connect(&admin.clone().with_database(db)).unwrap();
    let r = c
        .query(sql, &[])
        .unwrap_or_else(|e| panic!("{cite}: {e}\n{sql}"));
    let first = r
        .sets()
        .iter()
        .find_map(|s| s.rows().first().map(|row| cell(row.value(0))));
    c.close();
    first
}

/// What the agent runs on clone B for each phase.
struct Agent<'a> {
    t: &'a Live,
    db: String,
    cfg: dl_tds::Config,
    check: i64,
    line: i64,
    /// Second sale line of the split scenario (phase `baseline2`).
    line2: i64,
    check2: i64,
    table: &'static str,
}

impl Agent<'_> {
    fn go(&self, c: &SyncCommand) -> Option<OrderCheckResult> {
        let r = deliver(&self.cfg, c);
        if r.status != CommandStatus::Applied {
            // A refusal is a finding of the replay, kept in the diff, never a panic.
            eprintln!("AGENT {} refused: {:?} {:?}", c.type_, r.status, r.reason);
            return None;
        }
        OrderCheckResult::result_from(r.result.as_ref())
    }

    fn seen(&self) -> String {
        self.t.seen_on(&self.db, self.check)
    }

    fn key(&self) -> String {
        check_aggregate::key(RVC, self.check)
    }

    fn baseline(&mut self) {
        self.open_post_send(1);
    }

    /// Opens T01 for 2 guests, posts `lines` TST01 lines at 25,000 and sends the order.
    fn open_post_send(&mut self, lines: usize) {
        let opened = self.open();
        self.post(&opened, lines);
        self.send();
    }

    /// order.check_open; returns the fingerprint the first post must carry.
    fn open(&mut self) -> String {
        let open = OrderCheckOpenPayload {
            rvc_no: RVC,
            table_no: self.table.to_owned(),
            num_guest: 2,
            cashier: CASHIER.to_owned(),
        };
        let opened = self
            .go(&command(
                o::CHECK_OPEN,
                open.to_element(),
                &order_aggregate::open(RVC, dl_uuid::Uuid::new_v4()),
                None,
            ))
            .expect("order.check_open on clone B");
        self.check = opened.check_no;
        opened.fingerprint_after
    }

    fn post(&mut self, opened: &str, lines: usize) {
        let post = OrderItemPostPayload {
            rvc_no: RVC,
            check_no: self.check,
            cashier: CASHIER.to_owned(),
            item_code: "TST01".to_owned(),
            qty: dec("1"),
            seat_no: 0,
            price: dec("25000"),
            note: None,
            open_name: None,
            allow_zero_open_price: false,
        };
        let posted = self
            .go(&command(
                o::ITEM_POST,
                post.to_element(),
                &self.key(),
                Some(opened),
            ))
            .expect("order.item_post on clone B");
        self.line = posted.lines[0].line_seq;
        for _ in 1..lines {
            let seen = self.seen();
            let again = self
                .go(&command(
                    o::ITEM_POST,
                    post.to_element(),
                    &self.key(),
                    Some(&seen),
                ))
                .expect("second order.item_post on clone B");
            // The answer lists every line of the check: take the one that is not the first.
            self.line2 = again
                .lines
                .iter()
                .map(|l| l.line_seq)
                .find(|s| *s != self.line)
                .expect("second line in the order.item_post answer");
        }
    }

    fn send(&mut self) {
        let send = OrderSendPayload {
            rvc_no: RVC,
            check_no: self.check,
            table_no: None,
            cashier: CASHIER.to_owned(),
            pda_handled: None,
        };
        let seen = self.seen();
        self.go(&command(
            o::SEND,
            send.to_element(),
            &self.key(),
            Some(&seen),
        ));
    }

    fn tender(&mut self, payment_type: &str, card_type: Option<i32>, reference: Option<&str>) {
        let p = OrderTenderAddPayload {
            rvc_no: RVC,
            check_no: self.check,
            cashier: CASHIER.to_owned(),
            payment_type: payment_type.to_owned(),
            amount: dec("25000"),
            tendered: dec("25000"),
            reference: reference.map(str::to_owned),
            card_type,
            bill_no: None,
            trn_code: None,
            trn_sub: None,
        };
        let s = self.seen();
        self.go(&command(
            m::TENDER_ADD,
            p.to_element(),
            &self.key(),
            Some(&s),
        ));
    }

    /// A money verb on the check, guarded by the state the agent sees; a refusal stops the replay.
    fn money(&mut self, kind: &str, payload: dl_json::Value) {
        let s = self.seen();
        let c = command(kind, payload, &self.key(), Some(&s));
        let r = deliver(&self.cfg, &c);
        assert_eq!(
            r.status,
            CommandStatus::Applied,
            "{}: {:?}",
            c.type_,
            r.reason
        );
    }

    fn settle_deposit(&mut self) {
        let p = OrderDepositSettlePayload {
            rvc_no: RVC,
            check_no: self.check,
            cashier: CASHIER.to_owned(),
            card_id: "CARD00001234".to_owned(),
        };
        self.money(m::DEPOSIT_SETTLE, p.to_element());
    }

    fn line_of(&self, trn_code: i32) -> Option<i64> {
        let mut c =
            dl_tds::Client::connect(&self.t.pos.admin.clone().with_database(&self.db)).unwrap();
        let r = c
            .query(
                "SELECT CAST(TrnSeq AS bigint) FROM dbo.tmpTrn WHERE CheckNo = @c AND TrnCode = @code",
                &[
                    Param::new("c", self.check),
                    Param::new("code", i64::from(trn_code)),
                ],
            )
            .unwrap();
        let seq = r.rows().first().map(|row| row.get(0).unwrap());
        c.close();
        seq
    }

    /// A second open, sent check with one line on T02; `check` stays the T01 one.
    fn second(&mut self) {
        let first = (self.check, self.line, self.line2);
        self.table = "T02";
        self.open_post_send(1);
        self.check2 = self.check;
        (self.check, self.line, self.line2) = first;
    }

    /// A package and two more lines on the first check, then the second sale line turned into a paid modifier of the
    /// first and the last line into a refund line of it on the clone (the same UPDATEs the POS WIN side of
    /// `movegroup` runs).
    fn group_setup(&mut self) {
        for (item_code, price) in [("CMB1", "40000"), ("TST01", "25000"), ("TST01", "25000")] {
            let seen = self.seen();
            let p = OrderItemPostPayload {
                rvc_no: RVC,
                check_no: self.check,
                cashier: CASHIER.to_owned(),
                item_code: item_code.to_owned(),
                qty: dec("1"),
                seat_no: 0,
                price: dec(price),
                note: None,
                open_name: None,
                allow_zero_open_price: false,
            };
            self.go(&command(
                o::ITEM_POST,
                p.to_element(),
                &self.key(),
                Some(&seen),
            ));
        }
        self.send();
        exec_on(
            &self.t.pos.admin,
            &self.db,
            &format!(
                "UPDATE dbo.tmpTrn SET Rsv1 = '{}' WHERE TrnSeq = {}; \
                 UPDATE dbo.tmpTrn SET Refund = 1, RefundRef = {} WHERE TrnSeq = \
                 (SELECT MAX(TrnSeq) FROM dbo.tmpTrn WHERE CheckNo = {} AND ItemCode = 'TST01'); SELECT 0;",
                self.line, self.line2, self.line, self.check
            ),
            "paid modifier and refund line (setup)",
        );
    }

    fn head_of(&self, item_code: &str) -> i64 {
        let mut c =
            dl_tds::Client::connect(&self.t.pos.admin.clone().with_database(&self.db)).unwrap();
        let r = c
            .query(
                "SELECT CAST(TrnSeq AS bigint) FROM dbo.tmpTrn WHERE CheckNo = @c AND ItemCode = @i",
                &[Param::new("c", self.check), Param::new("i", item_code)],
            )
            .unwrap();
        let seq = r.rows()[0].get::<i64>(0).unwrap();
        c.close();
        seq
    }

    fn multi(&self, verb: &str, payload: dl_json::Value, other: i64) {
        let (key, _) = multi_check_aggregate::keys(RVC, self.check, other);
        // A multi-check verb carries its expected states in checks[]; an expected_hash is refused.
        let c = command(verb, payload, &key, None);
        let r = deliver(&self.cfg, &c);
        if r.status != CommandStatus::Applied {
            eprintln!("AGENT {} refused: {:?} {:?}", c.type_, r.status, r.reason);
        }
    }

    fn expectations(&self) -> Vec<OrderCheckExpectation> {
        [self.check, self.check2]
            .into_iter()
            .map(|check_no| OrderCheckExpectation {
                check_no,
                expected: self.t.seen_on(&self.db, check_no),
            })
            .collect()
    }

    fn table_change(&mut self, table: &str, num_guest: i32) {
        let p = OrderTableChangePayload {
            rvc_no: RVC,
            check_no: self.check,
            table_no: table.to_owned(),
            num_guest,
            cashier: CASHIER.to_owned(),
        };
        let s = self.seen();
        self.go(&command(
            t::TABLE_CHANGE,
            p.to_element(),
            &self.key(),
            Some(&s),
        ));
    }

    fn phase(&mut self, name: &str) {
        match name {
            "second" => self.second(),
            "itemsmove" => {
                let p = OrderItemsMovePayload {
                    rvc_no: RVC,
                    from_check_no: self.check,
                    to_check_no: self.check2,
                    trn_seqs: vec![self.line2],
                    cashier: CASHIER.to_owned(),
                    checks: self.expectations(),
                };
                self.multi(t::ITEMS_MOVE, p.to_element(), self.check2);
            }
            "grpsetup" => self.group_setup(),
            "movegroup" => {
                let p = OrderItemsMovePayload {
                    rvc_no: RVC,
                    from_check_no: self.check,
                    to_check_no: self.check2,
                    trn_seqs: vec![self.line, self.head_of("CMB1")],
                    cashier: CASHIER.to_owned(),
                    checks: self.expectations(),
                };
                self.multi(t::ITEMS_MOVE, p.to_element(), self.check2);
            }
            "merge" => {
                let p = OrderCheckMergePayload {
                    rvc_no: RVC,
                    target_check_no: self.check2,
                    source_check_no: self.check,
                    cashier: CASHIER.to_owned(),
                    checks: self.expectations(),
                };
                self.multi(t::CHECK_MERGE, p.to_element(), self.check2);
            }
            "tablechange" => self.table_change("T02", 3),
            "tabletransfer" => {
                let p = OrderTableTransferPayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    to_table_no: "T02".to_owned(),
                    cashier: CASHIER.to_owned(),
                };
                let s = self.seen();
                self.go(&command(
                    t::TABLE_TRANSFER,
                    p.to_element(),
                    &self.key(),
                    Some(&s),
                ));
            }
            "covers" => {
                let p = OrderCoversPayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    num_guest: 4,
                    num_child: 1,
                    cashier: CASHIER.to_owned(),
                };
                let s = self.seen();
                self.go(&command(o::COVERS, p.to_element(), &self.key(), Some(&s)));
            }
            "ponumber" => {
                let p = OrderPoNumberPayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    po_number: Some("PO-7788".to_owned()),
                };
                let key = OrderPoNumberPayload::aggregate_key(RVC, self.check);
                self.go(&command(t::PO_NUMBER, p.to_element(), &key, None));
            }
            "combo" => {
                self.open();
                let p = OrderComboPostPayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    cashier: CASHIER.to_owned(),
                    combo_code: "CMB1".to_owned(),
                    qty: dec("1"),
                    seat_no: 0,
                    price: dec("40000"),
                    note: None,
                    selected_components: None,
                };
                let s = self.seen();
                self.go(&command(
                    o::COMBO_POST,
                    p.to_element(),
                    &self.key(),
                    Some(&s),
                ));
                self.send();
            }
            "pkgitem" => {
                let opened = self.open();
                let p = OrderItemPostPayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    cashier: CASHIER.to_owned(),
                    item_code: "CMB1".to_owned(),
                    qty: dec("1"),
                    seat_no: 0,
                    price: dec("40000"),
                    note: None,
                    open_name: None,
                    allow_zero_open_price: false,
                };
                self.go(&command(
                    o::ITEM_POST,
                    p.to_element(),
                    &self.key(),
                    Some(&opened),
                ));
                self.send();
            }
            "baseline" => self.baseline(),
            "baseline2" => self.open_post_send(2),
            // cancelempty.yaml: a cutoff far in the future makes the new check "stale".
            "cancel" => {
                self.open();
                let p = OrderCheckCancelEmptyPayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    table_no: "T01".to_owned(),
                    cashier: CASHIER.to_owned(),
                    opened_before: "2099-01-01T00:00:00".to_owned(),
                };
                // The empty-bill cancel refuses an expected_hash.
                self.go(&command(
                    t::CHECK_CANCEL_EMPTY,
                    p.to_element(),
                    &self.key(),
                    None,
                ));
            }
            // voidline.yaml: the line is still unsent (no order.send).
            "voidline" => {
                let opened = self.open();
                self.post(&opened, 1);
                let p = OrderItemVoidPayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    trn_seq: self.line,
                    cashier: CASHIER.to_owned(),
                    sent: false,
                    reason: None,
                    author_cashier: None,
                };
                let s = self.seen();
                self.go(&command(
                    o::ITEM_VOID,
                    p.to_element(),
                    &self.key(),
                    Some(&s),
                ));
            }
            // voidsent.yaml: the line is sent, so the void carries its reason.
            "voidsent" => {
                let p = OrderItemVoidPayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    trn_seq: self.line,
                    cashier: CASHIER.to_owned(),
                    sent: true,
                    reason: Some("Wrong item".to_owned()),
                    author_cashier: Some(CASHIER.to_owned()),
                };
                let s = self.seen();
                self.go(&command(
                    o::ITEM_VOID,
                    p.to_element(),
                    &self.key(),
                    Some(&s),
                ));
            }
            "untender" => {
                let Some(trn_seq) = self.line_of(200) else {
                    eprintln!("AGENT order.tender_remove skipped: no TrnCode 200 line on clone B");
                    return;
                };
                let p = OrderTenderRemovePayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    trn_seq,
                    cashier: CASHIER.to_owned(),
                };
                let s = self.seen();
                self.go(&command(
                    m::TENDER_REMOVE,
                    p.to_element(),
                    &self.key(),
                    Some(&s),
                ));
            }
            "split" => {
                // order.check_split answers an OrderMultiCheckResult, not an OrderCheckResult.
                let s = self.seen();
                let p = OrderCheckSplitPayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    kind: "items".to_owned(),
                    trn_seqs: vec![self.line2],
                    cashier: CASHIER.to_owned(),
                    state_fingerprint: s.clone(),
                };
                // The split carries its expected state in state_fingerprint; an expected_hash is refused.
                let c = command(t::CHECK_SPLIT, p.to_element(), &self.key(), None);
                let r = deliver(&self.cfg, &c);
                if r.status != CommandStatus::Applied {
                    eprintln!("AGENT {} refused: {:?} {:?}", c.type_, r.status, r.reason);
                }
            }
            "note" => {
                let p = OrderItemNotePayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    trn_seq: self.line,
                    note: Some("No ice".to_owned()),
                    cashier: CASHIER.to_owned(),
                };
                let s = self.seen();
                self.go(&command(
                    o::ITEM_NOTE,
                    p.to_element(),
                    &self.key(),
                    Some(&s),
                ));
            }
            // The seed's CASH mode has PType 0; TENDER_ADD joins dbo.PaymentMode on PType.
            "tender" => self.tender("0", None, None),
            // card.yaml seeds PaymentMode C.CARD (PType C.CARD, TrnCode 400); card type 1, PaymentInfo 1234.
            "currency" => {
                let p = OrderCurrencyTenderPayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    cashier: CASHIER.to_owned(),
                    pay_base: dec("25000"),
                    base_cash: dec("5000"),
                    cr_code: 2,
                    foreign_amount: dec("1"),
                    foreign_base: dec("25000"),
                    change_base: dec("5000"),
                };
                self.money(m::CURRENCY_TENDER, p.to_element());
            }
            "giftcard" => {
                let p = OrderGiftcardTenderPayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    cashier: CASHIER.to_owned(),
                    card_id: "CARD00001234".to_owned(),
                    amount: dec("25000"),
                    note: None,
                };
                self.money(m::GIFTCARD_TENDER, p.to_element());
            }
            // tip.yaml: one TrnCode 800 line of 10,000 on the sent check.
            "tip" => {
                let p = OrderTipAddPayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    cashier: CASHIER.to_owned(),
                    amount: dec("10000"),
                };
                self.money(m::TIP_ADD, p.to_element());
            }
            // rounding.yaml: the agent stores the NEGATION of the cloud amount, so -500 lands as the +500 POS WIN writes.
            "rounding" => {
                let p = OrderRoundingSetPayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    cashier: CASHIER.to_owned(),
                    amount: Some(dec("-500")),
                };
                self.money(m::ROUNDING_SET, p.to_element());
            }
            // owner.yaml: new owner NEW is seeded as an active CashierDef row.
            "owner" => {
                let p = OrderCheckOwnerPayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    new_owner: "NEW".to_owned(),
                    cashier: CASHIER.to_owned(),
                };
                let s = self.seen();
                self.go(&command(
                    o::CHECK_OWNER,
                    p.to_element(),
                    &self.key(),
                    Some(&s),
                ));
            }
            "deposit" => self.settle_deposit(),
            "release" => {
                let mut c =
                    dl_tds::Client::connect(&self.t.pos.admin.clone().with_database(&self.db))
                        .unwrap();
                c.batch("UPDATE dbo.ItemDef SET ICost = 4000 WHERE ICode = 'TST01'")
                    .unwrap();
                c.close();
                self.settle_deposit();
            }
            // foc.yaml: a full-bill FOC on the sent check.
            "foc" => {
                let p = OrderFocSettlePayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    cashier: CASHIER.to_owned(),
                    trn_code: 510,
                    trn_sub: 1,
                    amount: dec("25000"),
                    label: "OFFICE CHECK".to_owned(),
                    note: Some("VIP".to_owned()),
                };
                let s = self.seen();
                self.go(&command(
                    m::FOC_SETTLE,
                    p.to_element(),
                    &self.key(),
                    Some(&s),
                ));
            }
            // itemqty.yaml: the line is still unsent, 1 -> 3.
            "itemqty" => {
                let opened = self.open();
                self.post(&opened, 1);
                let p = OrderItemQtyPayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    trn_seq: self.line,
                    cashier: CASHIER.to_owned(),
                    qty: dec("3"),
                };
                let s = self.seen();
                self.go(&command(o::ITEM_QTY, p.to_element(), &self.key(), Some(&s)));
            }
            "card" => self.tender("C.CARD", Some(1), Some("1234")),
            "qr" => self.tender("PAYMENT", None, Some("QR123")),
            "close" => {
                let p = OrderCheckClosePayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    cashier: CASHIER.to_owned(),
                };
                let s = self.seen();
                self.go(&command(
                    m::CHECK_CLOSE,
                    p.to_element(),
                    &self.key(),
                    Some(&s),
                ));
            }
            // reopen.yaml: a closed check has no state fingerprint, so the reopen carries none.
            "reopen" => {
                let p = OrderCheckReopenPayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    cashier: CASHIER.to_owned(),
                };
                self.go(&command(m::CHECK_REOPEN, p.to_element(), &self.key(), None));
            }
            // void.yaml: like the reopen, a closed check has no state fingerprint; the verb answers its own result shape.
            "void" => {
                let p = OrderCheckVoidClosedPayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    cashier: CASHIER.to_owned(),
                    reason: "Wrong item".to_owned(),
                };
                let c = command(m::CHECK_VOID_CLOSED, p.to_element(), &self.key(), None);
                let r = deliver(&self.cfg, &c);
                // A refused void would leave B closed and fail on every table: stop with the reason instead.
                assert_eq!(
                    r.status,
                    CommandStatus::Applied,
                    "{}: {:?}",
                    c.type_,
                    r.reason
                );
            }
            "apply" => {
                self.baseline();
                let p = OrderDiscountApplyPayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    target_trn_seq: None,
                    dsc_code: "D10".to_owned(),
                    percent: Some(dec("10")),
                    amount: None,
                    reason: None,
                    cashier: CASHIER.to_owned(),
                    workstation: Some("1".to_owned()),
                    state_fingerprint: self.seen(),
                };
                let s = self.seen();
                self.go(&command(
                    m::DISCOUNT_APPLY,
                    p.to_element(),
                    &self.key(),
                    Some(&s),
                ));
            }
            "remove" => {
                let mut c =
                    dl_tds::Client::connect(&self.t.pos.admin.clone().with_database(&self.db))
                        .unwrap();
                let r = c
                    .query(
                        "SELECT CAST(TrnSeq AS bigint) FROM dbo.tmpTrn WHERE CheckNo = @c AND TrnCode = 110",
                        &[Param::new("c", self.check)],
                    )
                    .unwrap();
                let seq: Option<i64> = r.rows().first().map(|row| row.get(0).unwrap());
                c.close();
                let Some(trn_seq) = seq else {
                    eprintln!(
                        "AGENT order.discount_remove skipped: no TrnCode 110 line on clone B"
                    );
                    return;
                };
                let p = OrderDiscountRemovePayload {
                    rvc_no: RVC,
                    check_no: self.check,
                    trn_seq,
                    cashier: CASHIER.to_owned(),
                    state_fingerprint: self.seen(),
                };
                let s = self.seen();
                self.go(&command(
                    m::DISCOUNT_REMOVE,
                    p.to_element(),
                    &self.key(),
                    Some(&s),
                ));
            }
            other => panic!("no agent verbs for phase {other}"),
        }
    }
}

/// Rules of every replay diff: each one names why the column or table cannot match.
const RULES: &str = r#"
[[ignore_table]]
match = "Pda_*"
reason = "agent-only journal tables; POS WIN never writes them"

[[ignore_column]]
match = "*Time"
reason = "wall clock of the run (OpenTime/CloseTime/sTime/...): A and B run seconds apart"

[[ignore_column]]
match = "*Date"
reason = "wall clock of the run (TrnDate/PayDate/...): A and B run seconds apart"

[[ignore_column]]
match = "UpdateTime"
reason = "wall clock of the run"

[[ignore_table]]
match = "CheckOpenLog"
reason = "PDA lock row of the open check (OpenPC NTPDA); POS WIN does not write it on these paths (agent order.check_open lock, ADR 0182 order residue)"

[[ignore_table]]
match = "PDASendOrder"
reason = "PDA send queue row of order.send; POS WIN prints the order itself (PrintOrder 170758; ADR 0182 order residue)"

[[ignore_column]]
match = "VoidTrn.StsCode3"
reason = "void time as text (GetDate() into a varchar, spec V5): wall clock of the run"

[[ignore_column]]
match = "WSID"
reason = "workstation name: the agent writes 'NTPDA', the replay runs as workstation '1' (mdlMain.CreateNewCheck 163060)"

[[trim]]
match = "*"
reason = "char(n) padding: POS WIN and the agent write the same text into fixed-width columns"
"#;

fn replay(name: &str, text: &str) {
    let Some(t) = Live::start_vendor() else {
        return;
    };
    let sc = parse(text);
    let src = t.pos.database.clone();
    if !sc.seed.trim().is_empty() {
        exec_on(&t.pos.admin, &src, &sc.seed, "seed_sql (synthetic)");
    }
    let (a, b) = (format!("{src}_ra"), format!("{src}_rb"));
    let _clones = Clones::of(&t.pos.admin, &src, &[a.clone(), b.clone()]);
    let admin = &t.pos.admin;
    for db in [&a, &b] {
        exec_on(admin, db, REBIND_SMILE_POS, "rebind smile_pos (clone)");
    }
    let known = parity_allow::parse(include_str!("../scenarios/known-diffs.txt"));
    let mut unknown: Vec<String> = Vec::new();

    let mut vars: HashMap<String, String> = HashMap::new();
    vars.insert("rvc".into(), RVC.to_string());
    vars.insert("clerk".into(), CASHIER.into());
    vars.insert("wsid".into(), "1".into());
    for (k, p) in [("y", "CurYear"), ("m", "CurMonth"), ("d", "CurDay")] {
        vars.insert(k.into(), t.para(RVC, p).to_string());
    }
    let mut agent = Agent {
        t: &t,
        db: b.clone(),
        cfg: t.agent.clone().with_database(&b),
        check: 0,
        line: 0,
        line2: 0,
        check2: 0,
        table: "T01",
    };
    let rules = Rules::parse(RULES).unwrap();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../temp/parity-replay")
        .join(name);
    let mut phases = 0;
    for step in &sc.steps {
        let sql = fill(&step.sql, &vars);
        let got = exec_on(admin, &a, &sql, &step.cite);
        if let Some(cap) = &step.capture {
            let v = got.unwrap_or_else(|| panic!("{}: capture {cap} read no row", step.cite));
            // mdlMain.GetTrnSeq 161585: every GetRVCSeqNumber number POS WIN writes (CheckNo,
            // LastTrn, LastPayment, CloseNumber) is gRVCNo * 100000000 + SeqNum.
            let seq: i64 = v.parse().unwrap();
            let full = (i64::from(RVC) * 100_000_000 + seq).to_string();
            if cap == "seq" {
                vars.insert("check".into(), full);
                vars.insert(cap.clone(), v);
            } else {
                vars.insert(cap.clone(), full);
            }
        }
        let Some(phase) = &step.phase else { continue };
        phases += 1;
        agent.phase(phase);
        eprintln!(
            "PHASE {name}/{phase}: A check {:?}, B check {}",
            vars.get("check"),
            agent.check
        );
        let dir = root.join(phase);
        let s_a = snap(admin, &a, &dir.join("a"));
        let s_b = snap(admin, &b, &dir.join("b"));
        let r = compare(&s_a, &s_b, &rules).unwrap();
        report::write(&r, &dir).unwrap();
        eprintln!("{}", report::markdown(&r));
        for td in r.tables.iter().filter(|td| td.differences() > 0) {
            unknown.extend(parity_allow::violations(
                &known,
                &format!("{name}/{phase}"),
                td,
            ));
        }
        let code = exit_code(&Ok(r));
        assert!(
            code == EXIT_EQUAL || code == EXIT_DIFFERENT,
            "{name}/{phase}: exit {code}"
        );
        let _ = std::fs::remove_dir_all(dir.join("a"));
        let _ = std::fs::remove_dir_all(dir.join("b"));
    }
    assert!(phases > 0, "{name}: no phase");
    assert!(
        unknown.is_empty(),
        "{name}: A/B diffs not in scenarios/known-diffs.txt: {}",
        unknown.join(", ")
    );
}

/// Vendor procs name the POS database `smile_pos` outright (`spitemposted` line 11 reads
/// `smile_pos.dbo.Trn`; on a store the database has that name). A clone has another name, so
/// each such module is re-created on the clone with the prefix pointed at itself (208 otherwise).
const REBIND_SMILE_POS: &str = r#"SET NOCOUNT ON;
IF DB_NAME() <> N'smile_pos'
BEGIN
    DECLARE @d nvarchar(max), @i int;
    DECLARE m CURSOR LOCAL FAST_FORWARD FOR
        SELECT definition FROM sys.sql_modules
        WHERE definition LIKE N'%smile[_]pos.%' OR definition LIKE N'%\[smile[_]pos\].%' ESCAPE N'\';
    OPEN m;
    FETCH NEXT FROM m INTO @d;
    WHILE @@FETCH_STATUS = 0
    BEGIN
        SET @d = REPLACE(REPLACE(@d, N'[smile_pos].', N''), N'smile_pos.', N'');
        SET @i = PATINDEX(N'%CREATE%', @d);
        SET @d = STUFF(@d, @i, 6, N'ALTER');
        EXEC (@d);
        FETCH NEXT FROM m INTO @d;
    END;
    CLOSE m;
    DEALLOCATE m;
END;
SELECT 0;"#;

#[test]
fn replay_note() {
    replay("note", include_str!("../scenarios/note.yaml"));
}

#[test]
fn replay_cash() {
    replay("cash", include_str!("../scenarios/cash.yaml"));
}

#[test]
fn replay_owner() {
    replay("owner", include_str!("../scenarios/owner.yaml"));
}

#[test]
fn replay_rounding() {
    replay("rounding", include_str!("../scenarios/rounding.yaml"));
}

#[test]
fn replay_tip() {
    replay("tip", include_str!("../scenarios/tip.yaml"));
}

#[test]
fn replay_discount() {
    replay("discount", include_str!("../scenarios/discount.yaml"));
}

#[test]
fn replay_card() {
    replay("card", include_str!("../scenarios/card.yaml"));
}

#[test]
fn replay_qr() {
    replay("qr", include_str!("../scenarios/qr.yaml"));
}

#[test]
fn replay_reopen() {
    replay("reopen", include_str!("../scenarios/reopen.yaml"));
}

#[test]
fn replay_void() {
    replay("void", include_str!("../scenarios/void.yaml"));
}

#[test]
fn replay_voidline() {
    replay("voidline", include_str!("../scenarios/voidline.yaml"));
}

#[test]
fn replay_voidsent() {
    replay("voidsent", include_str!("../scenarios/voidsent.yaml"));
}

#[test]
fn replay_tenderremove() {
    replay(
        "tenderremove",
        include_str!("../scenarios/tenderremove.yaml"),
    );
}

#[test]
fn replay_cancelempty() {
    replay("cancelempty", include_str!("../scenarios/cancelempty.yaml"));
}

#[test]
fn replay_currency() {
    replay("currency", include_str!("../scenarios/currency.yaml"));
}

#[test]
fn replay_giftcard() {
    replay("giftcard", include_str!("../scenarios/giftcard.yaml"));
}

#[test]
fn replay_deposit() {
    replay("deposit", include_str!("../scenarios/deposit.yaml"));
}

#[test]
fn replay_foc() {
    replay("foc", include_str!("../scenarios/foc.yaml"));
}

#[test]
fn replay_itemqty() {
    replay("itemqty", include_str!("../scenarios/itemqty.yaml"));
}

#[test]
fn replay_itemsmove() {
    replay("itemsmove", include_str!("../scenarios/itemsmove.yaml"));
}

#[test]
fn replay_movegroup() {
    replay("movegroup", include_str!("../scenarios/movegroup.yaml"));
}

#[test]
fn replay_merge() {
    replay("merge", include_str!("../scenarios/merge.yaml"));
}

#[test]
fn replay_tablechange() {
    replay("tablechange", include_str!("../scenarios/tablechange.yaml"));
}

#[test]
fn replay_tabletransfer() {
    replay(
        "tabletransfer",
        include_str!("../scenarios/tabletransfer.yaml"),
    );
}

#[test]
fn replay_covers() {
    replay("covers", include_str!("../scenarios/covers.yaml"));
}

#[test]
fn replay_ponumber() {
    replay("ponumber", include_str!("../scenarios/ponumber.yaml"));
}

#[test]
fn replay_pkgitem() {
    replay("pkgitem", include_str!("../scenarios/pkgitem.yaml"));
}

#[test]
fn replay_combo() {
    replay("combo", include_str!("../scenarios/combo.yaml"));
}

#[test]
fn replay_split() {
    replay("split", include_str!("../scenarios/split.yaml"));
}
