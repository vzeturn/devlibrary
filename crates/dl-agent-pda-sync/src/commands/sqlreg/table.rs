//! The read statements of the pda-sync module as registry statements (RT-2017 R5, ADR 0013
//! appendix E).
//!
//! Every text comes from a constant or a builder of the command units (pinned by sha256 in
//! `dl-agent-ops/pins/pda-sync.tsv` and `pda-sync.variants.tsv`); this table calls the very same
//! constants and builders and writes no SQL of its own. A statement that reads another SMILE
//! database by three-part name (the RVC's Front Office database, its A/R database, the picture
//! database) is registered with a dynamic database placeholder (`{fo}`, `{ar}`, `{pic}`): the
//! builder's bracketed name `[X]` is the one interpolated text, and the executor validates it as
//! `[A-Za-z0-9_]+` and puts it back bracketed ([`dl_agent_ops::stmt::Stmt::render`]).
//!
//! Names are SMILE domains of the database each text reads (`pos.check`, `pos.payment`,
//! `pos.outlet`, `fo.hotel`, `fo.stay`, `fo.profile`, `fo.group`, `bo.ar`), never the module.
//! The session is the store's `pda_sync` login on the POS database in every family: the FO, AR
//! and picture texts reach their database by three-part name, as they do in the legacy mode.

use dl_agent_ops::stmt::{Hole, Stmt, StmtParam, StmtParamType, StmtRegistry};
use dl_tds::{Param, ParamValue};

use super::super::batches_foc::FOC_SETTLE;
use super::super::batches_folio::CHECK_REOPEN;
use super::super::batches_void_closed::CHECK_VOID_CLOSED;
use super::super::{
    batches_discount, batches_money, batches_other_pay, fo_common, fo_inhouse, pos_bills,
    pos_revenue, sql_discount, sql_fo_ar, sql_fo_guest_picture, sql_fo_hotel_date,
    sql_fo_post_batch, sql_meal_check, sql_meal_groups, sql_money, sql_money_card, sql_other_pay,
    sql_po_number_read, sql_text, sql_txn_room_charge,
};

#[path = "table_txn.rs"]
mod txn;

#[path = "table_r6c.rs"]
mod r6c;

#[path = "table_master.rs"]
mod master;

/// SMILE_POS: the connection of every legacy read.
pub const POS: &str = "SMILE_POS";
/// SMILE_FO: the RVC's Front Office database (and its picture database).
pub const FO: &str = "SMILE_FO";
/// SMILE_BO: the outlet's A/R database.
pub const BO: &str = "SMILE_BO";

/// The databases a read may name, in registry order.
pub const FAMILIES: [&str; 3] = [POS, FO, BO];

/// The database name the builders are called with to find their one interpolated token.
const PROBE: &str = "PdaRegistryProbeDb";

/// One text of an op: the registry statement before it is built.
struct C {
    variant: Option<String>,
    text: String,
    params: &'static str,
    /// Parameters taken from the module's own builder (RT-2017 R6a), see [`built`].
    built: Vec<StmtParam>,
    dbs: Vec<&'static str>,
    /// Typed holes of a template the module fills (RT-2017 R6b).
    holes: Vec<(&'static str, Hole)>,
    /// Accepts parameters the text composes (`@p0`...) or one it never reads (RT-2017 R6b).
    open: bool,
}

/// The declared type of a parameter the module builds: the dl-tds value it binds.
fn type_of(p: &Param) -> StmtParamType {
    match p.value() {
        ParamValue::Bool(_) => StmtParamType::Bit,
        ParamValue::U8(_) => StmtParamType::TinyInt,
        ParamValue::I16(_) => StmtParamType::SmallInt,
        ParamValue::I32(_) => StmtParamType::Int,
        ParamValue::I64(_) => StmtParamType::BigInt,
        ParamValue::F64(_) => StmtParamType::Float,
        ParamValue::Decimal(_) => StmtParamType::Decimal,
        ParamValue::String(_) => StmtParamType::NVarChar,
        ParamValue::VarChar(_) => StmtParamType::VarChar,
        ParamValue::Bytes(_) => StmtParamType::VarBinary,
        ParamValue::Date(_) => StmtParamType::Date,
        ParamValue::DateTime(_) => StmtParamType::DateTime2,
        other => panic!(
            "parameter {} binds {other:?}, which a registry statement cannot declare",
            p.name()
        ),
    }
}

fn is_null(v: &ParamValue) -> bool {
    match v {
        ParamValue::Null => true,
        ParamValue::Bool(x) => x.is_none(),
        ParamValue::U8(x) => x.is_none(),
        ParamValue::I16(x) => x.is_none(),
        ParamValue::I32(x) => x.is_none(),
        ParamValue::I64(x) => x.is_none(),
        ParamValue::F64(x) => x.is_none(),
        ParamValue::Decimal(x) => x.is_none(),
        ParamValue::String(x) | ParamValue::VarChar(x) => x.is_none(),
        ParamValue::Bytes(x) => x.is_none(),
        ParamValue::Date(x) => x.is_none(),
        ParamValue::DateTime(x) => x.is_none(),
        _ => false,
    }
}

/// A text with the parameters its builder makes for an empty (`Default`) payload (RT-2017 R6a):
/// names, order and types are the builder's own, so the registry cannot drift from the module.
/// A parameter the empty payload leaves NULL (an optional field) is declared nullable; every
/// other one is required.
fn built(text: impl Into<String>, params: &[Param]) -> C {
    C {
        variant: None,
        text: text.into(),
        params: "",
        built: params
            .iter()
            .map(|p| {
                let sp = StmtParam::new(p.name(), type_of(p));
                if is_null(p.value()) { sp.null() } else { sp }
            })
            .collect(),
        dbs: Vec::new(),
        holes: Vec::new(),
        open: false,
    }
}

fn c(text: impl Into<String>, params: &'static str) -> C {
    C {
        variant: None,
        text: text.into(),
        params,
        built: Vec::new(),
        dbs: Vec::new(),
        holes: Vec::new(),
        open: false,
    }
}

impl C {
    fn v(mut self, variant: impl Into<String>) -> C {
        self.variant = Some(variant.into());
        self
    }

    /// Declares a typed hole of the template.
    fn h(mut self, name: &'static str, hole: Hole) -> C {
        self.holes.push((name, hole));
        self
    }

    /// Accepts parameters the text composes or never reads; the declared ones are still checked.
    fn open(mut self) -> C {
        self.open = true;
        self
    }
}

/// A builder's text over `[PROBE]` with the bracketed name replaced by the placeholder `{ph}`.
fn on_db(built: &str, ph: &'static str) -> C {
    let bracketed = format!("[{PROBE}]");
    assert!(
        built.contains(&bracketed),
        "the builder must interpolate the database name"
    );
    C {
        variant: None,
        text: built.replace(&bracketed, &format!("{{{ph}}}")),
        params: "",
        built: Vec::new(),
        dbs: vec![ph],
        holes: Vec::new(),
        open: false,
    }
}

fn with(mut call: C, params: &'static str) -> C {
    call.params = params;
    call
}

/// A text over a database placeholder with the parameters its builder makes (RT-2017 R6c).
fn on_db_built(text: &str, ph: &'static str, params: &[Param]) -> C {
    let mut call = on_db(text, ph);
    call.built = built("", params).built;
    call
}

/// A text with parameters declared one by one (RT-2017 R6c: the master entities, whose
/// parameters follow the entity's columns).
fn typed(text: impl Into<String>, params: Vec<StmtParam>) -> C {
    let mut call = c(text, "");
    call.built = params;
    call
}

/// One op: name, family (database) and its texts.
struct D {
    op: &'static str,
    family: &'static str,
    kind: &'static str,
    calls: Vec<C>,
}

fn d(op: &'static str, family: &'static str, calls: Vec<C>) -> D {
    D {
        op,
        family,
        kind: "read",
        calls,
    }
}

/// A write op (RT-2017 R6a): runs only inside the command's own transaction.
fn w(op: &'static str, family: &'static str, calls: Vec<C>) -> D {
    D {
        op,
        family,
        kind: "write",
        calls,
    }
}

/// `Name:type` (required) or `Name:type?` (may be null).
fn parse_params(spec: &str) -> Vec<StmtParam> {
    spec.split_whitespace()
        .map(|item| {
            let (name, ty) = item.split_once(':').expect("name:type");
            let (ty, nullable) = ty.strip_suffix('?').map_or((ty, false), |t| (t, true));
            let typ = StmtParamType::parse(ty).expect("a known type");
            let p = StmtParam::new(name, typ);
            if nullable { p.null() } else { p }
        })
        .collect()
}

fn fo_db(sql: &str) -> String {
    sql_txn_room_charge::fo(sql, PROBE)
}

fn defs() -> Vec<D> {
    let mut v = reads();
    v.extend(writes());
    v.extend(txn::defs());
    v.extend(r6c::defs());
    v.extend(master::defs());
    v
}

/// The money verbs of RT-2017 R6a and the reads they make inside their command transaction (the
/// fingerprint guard, the check read of the answer), plus the money card reads and writes. Each
/// one is a single statement (a whole T-SQL batch for the money verbs) sent on the command's own
/// connection and transaction; the registry only admits it (see `super::guard`).
fn writes() -> Vec<D> {
    use crate::contracts::wire as p;
    vec![
        // The guard and the answer every order money verb shares.
        d(
            "pos.check.get.state",
            POS,
            vec![c(sql_text::CHECK_STATE, "CheckNo:bigint")],
        ),
        // The open-check probe of the discount verbs.
        d(
            "pos.check.get.status",
            POS,
            vec![c(sql_text::CHECK_STATUS, "RVCNo:int CheckNo:bigint")],
        ),
        d(
            "pos.check.get.header",
            POS,
            vec![c(sql_text::READ_HEADER, "RVCNo:int CheckNo:bigint")],
        ),
        d(
            "pos.check.get.noteTable",
            POS,
            vec![c(sql_text::CG_TRN_EXISTS, "")],
        ),
        d(
            "pos.check.list.lines",
            POS,
            vec![
                c(sql_text::READ_LINES, "CheckNo:bigint").v("plain"),
                c(sql_text::READ_LINES_WITH_NOTES, "CheckNo:bigint").v("notes"),
            ],
        ),
        // order.tender_add / order.foc_settle / order.room_charge / order.tender_remove
        w(
            "pos.payment.add.tender",
            POS,
            vec![built(
                batches_money::TENDER_ADD,
                &sql_money::tender_add_parameters(&p::OrderTenderAddPayload::default()),
            )],
        ),
        w(
            "pos.payment.add.foc",
            POS,
            vec![built(
                FOC_SETTLE,
                &sql_money::foc_settle_parameters(&p::OrderFocSettlePayload::default()),
            )],
        ),
        w(
            "pos.payment.add.roomCharge",
            POS,
            vec![built(
                batches_money::ROOM_CHARGE_ADD,
                &sql_money::room_charge_parameters(&p::OrderRoomChargePayload::default()),
            )],
        ),
        w(
            "pos.payment.remove.tender",
            POS,
            vec![
                built(
                    batches_money::TENDER_REMOVE,
                    &sql_money::tender_remove_parameters(&p::OrderTenderRemovePayload::default()),
                )
                // The builder sends @Cashier, which the batch never reads.
                .open(),
            ],
        ),
        // order.tip_add / order.rounding_set
        w(
            "pos.payment.add.tip",
            POS,
            vec![built(
                batches_other_pay::TIP_ADD,
                &sql_other_pay::tip_add_parameters(&p::OrderTipAddPayload::default()),
            )],
        ),
        w(
            "pos.check.change.rounding",
            POS,
            vec![built(
                batches_other_pay::ROUNDING_SET,
                &sql_other_pay::rounding_set_parameters(&p::OrderRoundingSetPayload::default()),
            )],
        ),
        // order.discount_apply / order.discount_remove
        w(
            "pos.check.apply.discount",
            POS,
            vec![built(
                batches_discount::DISCOUNT_APPLY,
                &sql_discount::discount_apply_parameters(&p::OrderDiscountApplyPayload::default()),
            )],
        ),
        w(
            "pos.check.remove.discount",
            POS,
            vec![built(
                batches_discount::DISCOUNT_REMOVE,
                &sql_discount::discount_remove_parameters(&p::OrderDiscountRemovePayload::default()),
            )],
        ),
        // order.check_close (with the PostToSmile folio post inside the batch) / order.check_reopen /
        // order.check_void_closed
        w(
            "pos.check.close.bill",
            POS,
            vec![built(
                batches_money::CHECK_CLOSE,
                &sql_money::check_close_parameters(&p::OrderCheckClosePayload::default()),
            )],
        ),
        w(
            "pos.check.reopen.bill",
            POS,
            vec![built(
                CHECK_REOPEN,
                &sql_money::check_reopen_parameters(&p::OrderCheckReopenPayload::default()),
            )],
        ),
        w(
            "pos.check.cancel.closedBill",
            POS,
            vec![built(
                CHECK_VOID_CLOSED,
                &sql_money::check_void_closed_parameters(&p::OrderCheckVoidClosedPayload::default()),
            )],
        ),
        // order.giftcard_tender / order.currency_tender / order.deposit_settle / member.points_balance
        w(
            "pos.payment.add.depositTender",
            POS,
            vec![built(
                super::super::batches_pos_verbs::TENDER_DEPOSIT,
                &super::super::params::deposit_tender_parameters(
                    &p::OrderTenderDepositPayload::default(),
                ),
            )],
        ),
        w(
            "pos.payment.add.giftCard",
            POS,
            vec![built(
                super::super::batches_pos_verbs::GIFTCARD_TENDER,
                &super::super::params::giftcard_tender_parameters(
                    &p::OrderGiftcardTenderPayload::default(),
                ),
            )],
        ),
        w(
            "pos.payment.add.currency",
            POS,
            vec![built(
                super::super::batches_pos_verbs::CURRENCY_TENDER,
                &super::super::params::currency_tender_parameters(
                    &p::OrderCurrencyTenderPayload::default(),
                ),
            )],
        ),
        w(
            "pos.payment.add.deposit",
            POS,
            vec![built(
                super::super::batches_pos_verbs::DEPOSIT_SETTLE,
                &super::super::params::deposit_settle_parameters(
                    &p::OrderDepositSettlePayload::default(),
                ),
            )],
        ),
        d(
            "pos.payment.get.memberPoints",
            POS,
            vec![built(
                super::super::batches_pos_verbs::POINTS_BALANCE,
                &super::super::params::member_points_parameters(
                    &p::MemberPointsBalancePayload::default(),
                ),
            )],
        ),
        // moneycard.issue / moneycard.topup / moneycard.balance
        w(
            "pos.payment.create.moneyCard",
            POS,
            vec![built(
                sql_money_card::issue_sql(),
                &sql_money_card::issue_parameters(&p::MoneyCardIssuePayload::default())
                    .expect("the issue parameters of an empty payload"),
            )],
        ),
        w(
            "pos.payment.add.moneyCardTopUp",
            POS,
            vec![built(
                sql_money_card::top_up_sql(),
                &sql_money_card::top_up_parameters(&p::MoneyCardTopUpPayload::default()),
            )],
        ),
        // moneycard.pay / moneycard.payvoid: one text, @Reverse picks the direction
        w(
            "pos.payment.pay.moneyCard",
            POS,
            vec![built(
                sql_money_card::pay_sql(),
                &sql_money_card::pay_parameters(&p::MoneyCardTopUpPayload::default(), false),
            )],
        ),
        d(
            "pos.payment.get.moneyCardBalance",
            POS,
            vec![built(
                sql_money_card::balance_sql(),
                &sql_money_card::balance_parameters(&p::MoneyCardBalancePayload::default()),
            )],
        ),
    ]
}

/// The read verbs of RT-2017 R5.
fn reads() -> Vec<D> {
    vec![
        // pos.revenue_summary
        d(
            "pos.check.list.dailyRevenue",
            POS,
            vec![c(
                pos_revenue::DAILY_REVENUE,
                "Rvc:nvarchar From:nvarchar To:nvarchar",
            )],
        ),
        // pos.bills
        d(
            "pos.check.list.bills",
            POS,
            vec![c(
                pos_bills::POS_BILLS,
                "Rvc:int Year:int Month:int Day:int Cap:int",
            )],
        ),
        d(
            "pos.payment.list.billTenders",
            POS,
            vec![c(
                pos_bills::POS_BILL_TENDERS,
                "Rvc:int Year:int Month:int Day:int",
            )],
        ),
        // pos.po_number_read
        d(
            "pos.check.get.poNumberColumn",
            POS,
            vec![c(sql_po_number_read::COLUMN_SQL, "")],
        ),
        d(
            "pos.check.list.poNumbers",
            POS,
            vec![c(sql_po_number_read::SQL, "Take:int CheckNo:bigint?")],
        ),
        // The outlet settings the FO and A/R reads start from.
        d(
            "pos.outlet.get.businessDate",
            POS,
            vec![c(sql_fo_hotel_date::POS_DATE_SQL, "Rvc:int")],
        ),
        d(
            "pos.outlet.get.foInterface",
            POS,
            vec![c(sql_fo_post_batch::INTERFACE_SQL, "Rvc:int")],
        ),
        d(
            "pos.outlet.get.foDatabase",
            POS,
            vec![c(fo_inhouse::INTERFACE_DB_SQL, "Rvc:int")],
        ),
        d(
            "pos.outlet.get.arDatabase",
            POS,
            vec![c(sql_fo_ar::AR_DATABASE_SQL, "Rvc:int")],
        ),
        d(
            "pos.outlet.get.databaseAccess",
            POS,
            vec![c(fo_common::DATABASE_ACCESS_SQL, "Name:nvarchar")],
        ),
        // fo.hotel_date
        d(
            "fo.hotel.get.currentDate",
            FO,
            vec![on_db(&fo_db(sql_fo_post_batch::HOTEL_DATE_SQL), "fo")],
        ),
        // fo.inhouse_search
        d(
            "fo.stay.search.inHouse",
            FO,
            vec![
                with(
                    on_db(&fo_db(fo_inhouse::SEARCH_SQL), "fo"),
                    "Limit:int Q:varchar",
                )
                .v("number"),
                with(on_db(&fo_db(fo_inhouse::IN_HOUSE_SQL), "fo"), "Limit:int").v("all"),
            ],
        ),
        // fo.guest_picture
        d(
            "fo.profile.get.guest",
            FO,
            vec![with(
                on_db(&sql_fo_guest_picture::guest_statement(PROBE), "fo"),
                "Folio:bigint Room:varchar",
            )],
        ),
        d(
            "fo.profile.get.picture",
            FO,
            vec![with(
                on_db(&sql_fo_guest_picture::picture_statement(PROBE), "pic"),
                "Cap:int Id:bigint Profile:varchar",
            )],
        ),
        // fo.meal_packages / fo.meal_groups
        d(
            "fo.stay.list.mealPackages",
            FO,
            vec![with(
                on_db(&sql_meal_check::read_statement(PROBE), "fo"),
                "Room:varchar MealDate:varchar",
            )],
        ),
        d(
            "fo.group.list.mealEntitlements",
            FO,
            vec![with(
                on_db(&sql_meal_groups::groups_statement(PROBE), "fo"),
                "MealDate:varchar Group:varchar?",
            )],
        ),
        d(
            "fo.group.list.mealPackages",
            FO,
            vec![with(
                on_db(&sql_meal_groups::group_packages_statement(PROBE), "fo"),
                "MealDate:varchar Group:varchar?",
            )],
        ),
        // fo.ar_search
        d(
            "bo.ar.search.accounts",
            BO,
            vec![
                with(
                    on_db(&sql_fo_ar::statement(true, PROBE), "ar"),
                    "Limit:int No:bigint Q:varchar",
                )
                .v("number"),
                with(
                    on_db(&sql_fo_ar::statement(false, PROBE), "ar"),
                    "Limit:int",
                )
                .v("all"),
            ],
        ),
    ]
}

/// The registry statement of one text of an op.
///
/// # Errors
/// A declared parameter the text never reads (RT-2017 R6b review): only an explicit
/// [`C::open`] accepts a parameter the module sends but the text does not read, and then that
/// parameter stays undeclared instead of being declared and unused.
fn build(def: &D, call: &C) -> Result<Stmt, String> {
    let mut st = Stmt::new(def.op, def.family, &call.text);
    if let Some(v) = &call.variant {
        st = st.variant(v);
    }
    for ph in &call.dbs {
        st = st.dynamic_db(ph);
    }
    // A money batch that posts to the Front Office runs its three-part-name statements through
    // sp_executesql over the RVC's InterfaceDB (RT-2017 R6a): the pinned batch text is what is
    // admitted, the dynamic statement inside it is the batch's own.
    if def.kind == "write" && call.text.to_ascii_lowercase().contains("sp_executesql") {
        st = st.executesql();
    }
    for (name, hole) in &call.holes {
        st = st.hole(name, hole.clone());
    }
    if call.open {
        st = st.open_params();
    }
    // A parameter may also stand in a text one of the holes holds (RT-2017 R6c: the vendor
    // procedure's arguments `{a} = @User`).
    let mut lower = call.text.to_ascii_lowercase();
    for (_, hole) in &call.holes {
        if let Hole::Items(list) | Hole::Choice(list) = hole {
            for item in list {
                lower.push('\n');
                lower.push_str(&item.to_ascii_lowercase());
            }
        }
    }
    let reads = |name: &str| {
        name.ends_with('#') || lower.contains(&format!("@{}", name.to_ascii_lowercase()))
    };
    for p in parse_params(call.params) {
        if !reads(&p.name) {
            return Err(format!(
                "{}: parameter {} is declared but the text never reads it",
                def.op, p.name
            ));
        }
        st = st.param(p);
    }
    for p in &call.built {
        // The legacy builder sends a parameter its text never reads (`order.tender_remove`
        // sends @Cashier): the wire must stay identical and a declared parameter must be read,
        // so such a text is marked `.open()` in the table and that one stays undeclared; every
        // other one is declared and checked by name, type and nullability (RT-2017 R6a).
        if reads(&p.name) {
            st = st.param(p.clone());
        } else if !call.open {
            return Err(format!(
                "{}: the builder sends {}, which the text never reads; mark the text .open()",
                def.op, p.name
            ));
        }
    }
    Ok(st)
}

/// The module's registered statements.
pub fn registry() -> StmtRegistry {
    let mut reg = StmtRegistry::new();
    for def in defs() {
        for call in &def.calls {
            let st = build(&def, call).unwrap_or_else(|e| panic!("{e}"));
            reg.add(st).expect("a valid pda-sync statement");
        }
    }
    reg
}

/// The R6b templates with typed holes (key, text), pinned as builder variants.
#[cfg(test)]
pub(crate) fn txn_templates() -> Vec<(String, String)> {
    txn::templates()
}

/// Every R6c text (key, text), pinned as builder variants: a template as registered, a text over
/// a database placeholder over `CT_Demo_FO` (RT-2017 R6c).
#[cfg(test)]
pub(crate) fn r6c_texts() -> Vec<(String, String)> {
    let mut defs = r6c::defs();
    defs.extend(master::defs());
    let mut out = Vec::new();
    for def in defs {
        for call in &def.calls {
            let key = match &call.variant {
                Some(v) => format!("sqlreg.{}#{v}", def.op),
                None => format!("sqlreg.{}", def.op),
            };
            let mut text = call.text.clone();
            for ph in &call.dbs {
                text = text.replace(&format!("{{{ph}}}"), "[CT_Demo_FO]");
            }
            out.push((key, text));
        }
    }
    out
}
/// One op of the table, for the registry export: name, database and kind (`read`/`write`).
pub(crate) fn ops() -> Vec<(&'static str, &'static str, &'static str)> {
    defs().iter().map(|d| (d.op, d.family, d.kind)).collect()
}

#[cfg(test)]
mod build_tests {
    use super::*;

    fn op(calls: Vec<C>) -> D {
        w("pos.check.change.probe", POS, calls)
    }

    #[test]
    fn a_declared_parameter_the_text_never_reads_fails_the_build() {
        // RT-2017 R6b review: no silent switch to an open statement.
        let def = op(Vec::new());
        let unused = c("UPDATE T SET A = 1 WHERE K = @K", "K:int Rvc:int");
        let e = build(&def, &unused).unwrap_err();
        assert!(e.contains("Rvc is declared"), "{e}");
        // Marking it open does not excuse a declared one either.
        assert!(build(&def, &unused.open()).is_err());
        // Open is how a sent-but-unread parameter is accepted: left undeclared.
        let st = build(&def, &c("UPDATE T SET A = 1 WHERE K = @K", "K:int").open()).unwrap();
        assert!(st.open_params);
        assert_eq!(st.params.len(), 1);
        let st = build(&def, &c("UPDATE T SET A = 1 WHERE K = @K", "K:int")).unwrap();
        assert!(
            !st.open_params,
            "a text is open only when the table says so"
        );
    }

    #[test]
    fn a_builder_parameter_the_text_never_reads_needs_an_explicit_open() {
        let def = op(Vec::new());
        let params = [Param::new("K", 1i32), Param::new("Cashier", "c".to_owned())];
        let text = "UPDATE T SET A = 1 WHERE K = @K";
        let e = build(&def, &built(text, &params)).unwrap_err();
        assert!(e.contains("Cashier"), "{e}");
        let st = build(&def, &built(text, &params).open()).unwrap();
        assert!(st.open_params);
        assert_eq!(
            st.params
                .iter()
                .map(|p| p.name.as_str())
                .collect::<Vec<_>>(),
            ["K"]
        );
    }
}
