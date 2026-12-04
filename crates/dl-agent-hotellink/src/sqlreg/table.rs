//! The statements of the Hotel Link module as registry statements (RT-2055 R4, ADR 0013).
//!
//! Every SQL text the module sends to SMILE_FO comes from a constant or a builder of
//! `crate::pms::sql` (pinned by sha256 in `dl-agent-ops/pins/hotellink.tsv`); this table calls the
//! very same builders with hole tokens (`{ph}`, `{set}`, ...) to get the template the registry
//! pins. Where the text has a free part (a numbered `IN` list, the columns of an insert, the
//! fields an update changes) the token is a typed [Hole]: the executor accepts a runtime text only
//! when it is the template with each hole filled by what its kind allows. No SQL text is written in
//! this file: that is what keeps the pins unchanged.
//!
//! Names are SMILE domains of the front office database (`fo.reservation.*`, `fo.room.*`,
//! `fo.availability.*`, `fo.rate.*`, `fo.profile.*`, `fo.hotel.*`), never the module.

use dl_agent_ops::stmt::{Hole, Stmt, StmtParam, StmtParamType, StmtRegistry};

use crate::pms::ALLOWED_UPDATE_COLS;
use crate::pms::sql::*;

/// The database every statement of the module runs on.
pub const FAMILY: &str = "SMILE_FO";

/// One text of an op: the registry statement before it is built.
struct C {
    variant: Option<&'static str>,
    text: String,
    params: &'static str,
    holes: Vec<(&'static str, Hole)>,
    open: bool,
}

fn c(text: impl Into<String>, params: &'static str) -> C {
    C {
        variant: None,
        text: text.into(),
        params,
        holes: Vec::new(),
        open: false,
    }
}

impl C {
    fn v(mut self, variant: &'static str) -> C {
        self.variant = Some(variant);
        self
    }
    fn h(mut self, name: &'static str, kind: Hole) -> C {
        self.holes.push((name, kind));
        self
    }
    /// The statement writes columns the row has: any parameter named like a position.
    fn open(mut self) -> C {
        self.open = true;
        self
    }
}

/// One op: a name, whether it writes and its texts.
struct D {
    op: &'static str,
    write: bool,
    calls: Vec<C>,
}

fn d(op: &'static str, write: bool, calls: Vec<C>) -> D {
    D { op, write, calls }
}

fn one(op: &'static str, write: bool, text: &str, params: &'static str) -> D {
    d(op, write, vec![c(text, params)])
}

/// `Name:type` (required), `Name:type?` (may be null or absent), `Name#:type` (numbered family).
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

fn numbers(from: u32, to: u32) -> Hole {
    Hole::Choice((from..=to).map(|n| n.to_string()).collect())
}

/// The statements of a booking-key query: the keys, then the two agent clerks.
fn clerk_query(text: String) -> C {
    c(text, "p#:nvarchar")
        .h("ph", Hole::ParamList)
        .h("a", numbers(2, 3))
        .h("b", numbers(3, 4))
}

fn insert(table: &str) -> C {
    c(insert_sql(table, "{cols}", "{vals}"), "")
        .open()
        .h("cols", Hole::IdentList)
        .h("vals", Hole::ParamList)
}

/// The five identity parameters of a mapping row, numbered from 1.
const ORIG: &str = "p1:nvarchar p2:nvarchar p3:bit p4:bigint? p5:bigint?";

fn defs() -> Vec<D> {
    vec![
        // The folios of a booking.
        d(
            "fo.reservation.list.liveFolios",
            false,
            vec![c(live_folios_sql("{key}"), "p1:nvarchar").h(
                "key",
                Hole::Choice(vec!["ExternalConfirmNumber".into(), "Booker".into()]),
            )],
        ),
        d(
            "fo.reservation.get.userCancelled",
            false,
            vec![clerk_query(user_cancelled_sql("{ph}", "{a}", "{b}"))],
        ),
        d(
            "fo.reservation.list.agentCancelled",
            false,
            vec![clerk_query(agent_cancelled_sql("{ph}", "{a}", "{b}"))],
        ),
        // The numbers SMILE hands out.
        one(
            "fo.reservation.get.confirmNumber",
            true,
            CONFIRM_NUM_SQL,
            "",
        ),
        one("fo.reservation.get.cancelNumber", true, CANCEL_NUM_SQL, ""),
        one("fo.reservation.get.folioNumber", true, FOLIO_NUM_SQL, ""),
        // Create, change and cancel.
        d("fo.reservation.create.folio", true, vec![insert("Folio")]),
        d("fo.rate.create.folioRate", true, vec![insert("FolioRate")]),
        d(
            "fo.reservation.create.additionalName",
            true,
            vec![insert("AdditionalName")],
        ),
        one(
            "fo.reservation.cancel.folio",
            true,
            CANCEL_FOLIO_SQL,
            "p1:float p2:int p3:nvarchar",
        ),
        one(
            "fo.reservation.cancel.additionalName",
            true,
            CANCEL_NAME_SQL,
            "p1:float p2:float",
        ),
        d(
            "fo.reservation.update.fields",
            true,
            vec![
                c(update_fields_sql("{set}", "{n}"), "p1:nvarchar")
                    .open()
                    .h(
                        "set",
                        Hole::PosSet(
                            ALLOWED_UPDATE_COLS
                                .iter()
                                .map(|s| (*s).to_owned())
                                .collect(),
                        ),
                    )
                    .h("n", numbers(3, ALLOWED_UPDATE_COLS.len() as u32 + 2)),
            ],
        ),
        one(
            "fo.reservation.update.additionalName",
            true,
            UPDATE_NAME_SQL,
            "p1:nvarchar p2:nvarchar p3:nvarchar p4:nvarchar p5:float",
        ),
        one(
            "fo.reservation.mark.changed",
            true,
            STAMP_SQL,
            "p1:nvarchar p2:float",
        ),
        one(
            "fo.reservation.add.log",
            true,
            LOG_LIVE_SQL,
            "p1:nvarchar p2:nvarchar p3:nvarchar p4:nvarchar p5:float",
        ),
        one(
            "fo.reservation.add.logAny",
            true,
            LOG_ANY_SQL,
            "p1:nvarchar p2:nvarchar p3:nvarchar p4:nvarchar p5:float",
        ),
        // Nightly rates.
        one(
            "fo.rate.list.folioRates",
            false,
            FOLIO_RATES_SQL,
            "p1:float",
        ),
        one(
            "fo.rate.delete.folioRates",
            true,
            DELETE_RATES_SQL,
            "p1:float",
        ),
        // Hotel parameters and probes.
        one(
            "fo.hotel.get.columnLengths",
            false,
            COLUMN_LENGTHS_SQL,
            "p1:nvarchar",
        ),
        one(
            "fo.hotel.get.globalParameter",
            false,
            GLOBAL_PARAM_SQL,
            "p1:nvarchar",
        ),
        one(
            "fo.hotel.add.globalParameter",
            true,
            SEED_PARAM_SQL,
            "p1:nvarchar p2:nvarchar",
        ),
        one("fo.hotel.get.businessDate", false, HOTEL_DATE_SQL, ""),
        one("fo.hotel.get.ping", false, PING_SQL, ""),
        // Companies and contacts.
        one(
            "fo.profile.get.clientByName",
            false,
            CLIENT_BY_NAME_SQL,
            "p1:nvarchar",
        ),
        one(
            "fo.profile.get.clientByFolioNum",
            false,
            CLIENT_BY_NUM_SQL,
            "p1:float",
        ),
        one(
            "fo.profile.get.contactByName",
            false,
            CONTACT_SQL,
            "p1:nvarchar",
        ),
        one(
            "fo.profile.get.clientSts",
            false,
            CLIENT_STS_SQL,
            "p1:float",
        ),
        // The room type mapping and the availability chart.
        one("fo.room.apply.mappingTable", true, MAPPING_TABLE_SQL, ""),
        one("fo.room.get.mappingCount", false, MAPPING_COUNT_SQL, ""),
        one("fo.room.add.mappingSeed", true, MAPPING_SEED_SQL, ""),
        one("fo.room.list.mapping", false, MAPPING_LIST_SQL, ""),
        one(
            "fo.room.get.mappingPair",
            false,
            MAPPING_DUP_PAIR_SQL,
            "p1:nvarchar p2:nvarchar",
        ),
        one(
            "fo.room.get.mappingBookingRow",
            false,
            MAPPING_DUP_BOOKING_SQL,
            "p1:nvarchar",
        ),
        one(
            "fo.room.add.mapping",
            true,
            MAPPING_INSERT_SQL,
            "p1:nvarchar p2:nvarchar p3:bigint? p4:bigint? p5:bit",
        ),
        one(
            "fo.room.get.mappingOriginal",
            false,
            &mapping_count_orig_sql(),
            ORIG,
        ),
        one(
            "fo.room.get.mappingPairConflict",
            false,
            MAPPING_CONFLICT_SQL,
            "p1:nvarchar p2:nvarchar p3:nvarchar p4:nvarchar p5:bit p6:bigint? p7:bigint?",
        ),
        one(
            "fo.room.get.mappingBookingConflict",
            false,
            MAPPING_CONFLICT_BOOKING_SQL,
            "p1:nvarchar p2:nvarchar p3:nvarchar p4:bit p5:bigint? p6:bigint?",
        ),
        one(
            "fo.room.update.mapping",
            true,
            MAPPING_UPDATE_SQL,
            "p1:nvarchar p2:nvarchar p3:bigint? p4:bigint? p5:bit p6:nvarchar p7:nvarchar p8:bit p9:bigint? p10:bigint?",
        ),
        one(
            "fo.room.delete.mapping",
            true,
            &mapping_delete_orig_sql(),
            ORIG,
        ),
        one(
            "fo.availability.list.chart",
            false,
            AVAILABILITY_SQL,
            "RoomType:nvarchar sDate:nvarchar NumDate:bigint",
        ),
        // The audit.
        d(
            "fo.reservation.list.audit",
            false,
            vec![
                c(audit_keyed_sql("{ph}"), "p1:bigint p#:nvarchar")
                    .v("keys")
                    .h("ph", Hole::ParamList),
                c(
                    audit_window_sql(),
                    "p1:bigint p2:datetime p3:nvarchar p4:nvarchar p5:nvarchar",
                )
                .v("window"),
            ],
        ),
        d(
            "fo.reservation.list.auditLog",
            false,
            vec![c(audit_log_sql("{ph}"), "p1:bigint p#:float").h("ph", Hole::ParamList)],
        ),
        d(
            "fo.rate.list.auditRates",
            false,
            vec![c(audit_rates_sql("{ph}"), "p#:float").h("ph", Hole::ParamList)],
        ),
    ]
}

fn build(def: &D, call: &C) -> Stmt {
    let mut st = Stmt::new(def.op, FAMILY, &call.text);
    if let Some(v) = call.variant {
        st = st.variant(v);
    }
    for (name, kind) in &call.holes {
        st = st.hole(name, kind.clone());
    }
    if call.open {
        st = st.open_params();
    }
    for p in parse_params(call.params) {
        st = st.param(p);
    }
    st
}

/// The module's statements.
pub fn registry() -> StmtRegistry {
    let mut reg = StmtRegistry::new();
    for def in defs() {
        for call in &def.calls {
            reg.add(build(&def, call))
                .expect("a valid hotellink statement");
        }
    }
    reg
}

/// One op of the table, for the registry export: name, whether it writes.
pub(crate) fn ops() -> Vec<(&'static str, bool)> {
    defs().iter().map(|d| (d.op, d.write)).collect()
}
