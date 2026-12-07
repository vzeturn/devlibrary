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

use dl_agent_ops::stmt::{Stmt, StmtParam, StmtParamType, StmtRegistry};

use super::super::{
    fo_common, fo_inhouse, pos_bills, pos_revenue, sql_fo_ar, sql_fo_guest_picture,
    sql_fo_hotel_date, sql_fo_post_batch, sql_meal_check, sql_meal_groups, sql_po_number_read,
    sql_txn_room_charge,
};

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
    variant: Option<&'static str>,
    text: String,
    params: &'static str,
    dbs: Vec<&'static str>,
}

fn c(text: impl Into<String>, params: &'static str) -> C {
    C {
        variant: None,
        text: text.into(),
        params,
        dbs: Vec::new(),
    }
}

impl C {
    fn v(mut self, variant: &'static str) -> C {
        self.variant = Some(variant);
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
        dbs: vec![ph],
    }
}

fn with(mut call: C, params: &'static str) -> C {
    call.params = params;
    call
}

/// One op: name, family (database) and its texts.
struct D {
    op: &'static str,
    family: &'static str,
    calls: Vec<C>,
}

fn d(op: &'static str, family: &'static str, calls: Vec<C>) -> D {
    D { op, family, calls }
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

fn build(def: &D, call: &C) -> Stmt {
    let mut st = Stmt::new(def.op, def.family, &call.text);
    if let Some(v) = call.variant {
        st = st.variant(v);
    }
    for ph in &call.dbs {
        st = st.dynamic_db(ph);
    }
    for p in parse_params(call.params) {
        st = st.param(p);
    }
    st
}

/// The module's registered statements.
pub fn registry() -> StmtRegistry {
    let mut reg = StmtRegistry::new();
    for def in defs() {
        for call in &def.calls {
            reg.add(build(&def, call))
                .expect("a valid pda-sync statement");
        }
    }
    reg
}

/// One op of the table, for the registry export: name and database. Every op is a read.
pub(crate) fn ops() -> Vec<(&'static str, &'static str)> {
    defs().iter().map(|d| (d.op, d.family)).collect()
}
