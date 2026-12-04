//! The statements of the membership module as registry statements (RT-2055 R3, ADR 0013).
//!
//! Every SQL text the module sends to SMILE_FO comes from a const or a builder of this crate
//! (pinned by sha256 in `dl-agent-ops/pins/membership*.tsv`); this table calls the
//! very same builders with hole tokens (`{list}`, `{set}`, ...) to get the template the
//! registry pins. Where the text has a free part (a numbered parameter list, the columns the
//! install has, the fields that changed) the token is a typed [Hole]: the executor accepts a runtime
//! text only when it is the template with each hole filled by what its kind allows. No SQL
//! text is written in this file: that is what keeps the pins unchanged.

use dl_agent_ops::stmt::{Hole, Stmt, StmtParam, StmtParamType, StmtRegistry};

use crate::checkout::sql::{cancelled_sql, checked_out_sql, walk_in_page_sql, walk_in_sql};
use crate::earn::sql::{
    BOOKING_CLASSIFICATION_SQL, CHECKED_OUT_AT_SQL, Stay, WALK_IN_CLASSIFICATION_SQL,
    booking_keys_predicate, revenue_lines_sql, revenue_sum_sql, rm_chg_trn_sql,
    walk_in_keys_predicate,
};
use crate::smile::OccupancyColumns;
use crate::smile::folio_sql::{
    CATALOG_SQL, OCCUPANCY_SCHEMA_SQL, extra_bed_special_qty_sql, folio_sql, guests_sql,
    revenues_sql, room_charge_since_sql,
};
use crate::smile::occupancy_sql::{
    EXTRA_BED_ROWS_SQL, EXTRA_BED_SCHEMA_SQL, GROUP_BLOCKS_SQL, OCCUPANCY_SQL, PROBE_SQL,
    ROOM_BLOCKS_SQL, ROOM_TYPES_SQL, ROOMS_SQL, SPECIAL_BY_DATE_SQL, SPECIAL_ROWS_SQL, with_range,
};
use crate::smile::tds::{BROKER_SQL, CORE_SQL, FOREIGN_SQL, RECOVERY_SQL};
use crate::terms::catalog::{
    SCHEMA_SQL as TERMS_SCHEMA_SQL, SERVICE_RATES_SQL, TAX_RATES_SQL, code_tax_sql, specials_sql,
};
use crate::writer::additional_name::{CONFIRM_KEYS_SQL, DELETE_ROW_SQL, rows_sql, update_row_sql};
use crate::writer::applock::APPLOCK_PROC;
use crate::writer::bed_terms_reader::{
    HOTEL_DATE_SQL, HOTEL_PROBE_SQL, PARAMETERS_SQL, SCHEMA_SQL as BED_SCHEMA_SQL,
    SERVICE_RATE_SQL, SPECIAL_SQL, STOCK_SQL, TAX_RATE_SQL, code_tax_sql as bed_code_tax_sql,
    room_tax_sql,
};
use crate::writer::folio::{
    CANCEL_NAMES_SQL, DELETE_RATES_SQL, DUPE_SQL, NOTE_SQL, PROC_CANCEL_NUMBER,
    PROC_CONFIRM_NUMBER, PROC_FOLIO_NUMBER, update_sql,
};
use crate::writer::link::LINK_ROW_SQL;
use crate::writer::lookup::{HAND_ENTERED_SQL, lookup_sql, special_bed_rows_sql};
use crate::writer::post::{POST_PROC, has_posted_sql};
use crate::writer::profile::{
    ADOPT_LEGACY_SQL, BY_EXTERNAL_SQL, PROC_PROFILE_NUMBER, fill_blank_sql,
};
use crate::writer::schema::{COLUMNS_SQL, insert_text};
use crate::writer::special_rows::{
    DELETE_ROWS_SQL, NSEQ_IDENTITY_SQL, NSEQ_NEXT, current_rows_sql,
};
use crate::writer::travel_agent::FIND_SQL;

/// The database every statement of the module runs on.
pub const FAMILY: &str = "SMILE_FO";

/// One text of an op: the registry statement before it is built.
struct C {
    variant: Option<&'static str>,
    text: String,
    params: &'static str,
    holes: Vec<(&'static str, Hole)>,
    open: bool,
    proc_call: bool,
}

fn c(text: impl Into<String>, params: &'static str) -> C {
    C {
        variant: None,
        text: text.into(),
        params,
        holes: Vec::new(),
        open: false,
        proc_call: false,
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
    /// The statement writes columns the install has: any parameter named like a column.
    fn open(mut self) -> C {
        self.open = true;
        self
    }
    fn proc_call(mut self) -> C {
        self.proc_call = true;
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

fn ex() -> Hole {
    Hole::Expr
}

fn pl() -> Hole {
    Hole::ParamList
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

fn lookup_cols() -> [String; 8] {
    [
        "{c0}", "{c1}", "{c2}", "{c3}", "{c4}", "{c5}", "{c6}", "{c7}",
    ]
    .map(String::from)
}

fn special_cols() -> [String; 4] {
    ["{n0}", "{n1}", "{n2}", "{n3}"].map(String::from)
}

fn lookup_holes(c: C) -> C {
    (0..8).fold(c, |c, i| {
        c.h(["c0", "c1", "c2", "c3", "c4", "c5", "c6", "c7"][i], ex())
    })
}

fn special_holes(c: C) -> C {
    (0..4).fold(c, |c, i| c.h(["n0", "n1", "n2", "n3"][i], ex()))
}

fn insert(table: &str, values: Hole) -> C {
    c(insert_text(table, "{cols}", "{vals}"), "")
        .open()
        .h("cols", Hole::IdentList)
        .h("vals", values)
}

fn scope_choice() -> Hole {
    Hole::Choice(
        [Stay::Booking(String::new()), Stay::WalkIn(0.into())]
            .iter()
            .map(|s| s.revenue_scope().to_owned())
            .collect(),
    )
}

/// `PostOneTransaction`'s parameters, as the writer binds them.
const POST_PARAMS: &str = "FolioNum:nvarchar BillAmount:decimal BillExRate:decimal TransactionCode:nvarchar TransactionSubCode:nvarchar sTransactionDate:nvarchar RoomCode:nvarchar RefNumber:nvarchar TransactionAmount:decimal FolioBalanceCode:nvarchar MealPeriodNumber:int Comment:nvarchar sSystemTime:nvarchar OriginAmount:decimal OriginCurrency:nvarchar OriginFolioNumber:nvarchar PostingClerkID:nvarchar NumberCover:int OriginRoom:nvarchar Discount:decimal";

/// The earn pair predicate's parameters.
const EARN: &str = "EarnAny#:nvarchar EarnC#:varchar EarnS#:varchar?";

fn defs() -> Vec<D> {
    let flags = [(false, false), (false, true), (true, false), (true, true)];
    let mut out = Vec::new();

    // The identity probe and the schema probes.
    out.push(d("fo.hotel.get.identityCore", false, vec![c(CORE_SQL, "")]));
    out.push(d(
        "fo.hotel.get.identityRecovery",
        false,
        vec![c(RECOVERY_SQL, "")],
    ));
    out.push(d(
        "fo.hotel.get.identityBroker",
        false,
        vec![c(BROKER_SQL, "")],
    ));
    out.push(d(
        "fo.folio.get.foreignWrite",
        false,
        vec![c(FOREIGN_SQL, "")],
    ));
    out.push(d(
        "fo.hotel.get.occupancySchema",
        false,
        vec![c(OCCUPANCY_SCHEMA_SQL, "")],
    ));
    out.push(d(
        "fo.hotel.get.extraBedSchema",
        false,
        vec![c(EXTRA_BED_SCHEMA_SQL, "")],
    ));
    out.push(d(
        "fo.hotel.get.termsSchema",
        false,
        vec![c(TERMS_SCHEMA_SQL, "")],
    ));
    out.push(d(
        "fo.hotel.get.bedTermsSchema",
        false,
        vec![c(BED_SCHEMA_SQL, "")],
    ));
    out.push(d(
        "fo.hotel.get.tableColumns",
        false,
        vec![c(COLUMNS_SQL, "Table:nvarchar")],
    ));

    // The folio scan.
    out.push(d(
        "fo.folio.list.changed",
        false,
        flags
            .iter()
            .map(|(n, e)| {
                let cols = OccupancyColumns {
                    num_enf: *n,
                    extra_bed: *e,
                    ..OccupancyColumns::default()
                };
                let v = ["plain", "extraBed", "numEnf", "numEnfExtraBed"]
                    [usize::from(*n) * 2 + usize::from(*e)];
                c(folio_sql(cols), "MaxRow:int WatermarkP:datetime").v(v)
            })
            .collect(),
    ));
    out.push(d(
        "fo.folio.list.roomChargeSince",
        false,
        vec![c(room_charge_since_sql(), "WatermarkP:datetime")],
    ));
    out.push(d(
        "fo.folio.list.guestContacts",
        false,
        vec![
            c(guests_sql("{column}", "{list}"), "FolioNum#:decimal")
                .h("column", Hole::Ident)
                .h("list", pl()),
        ],
    ));
    out.push(d(
        "fo.transaction.list.earnRevenue",
        false,
        vec![
            c(
                revenues_sql("{list}", "{earn}"),
                "FolioNum#:varchar EarnAny#:nvarchar EarnC#:varchar EarnS#:varchar?",
            )
            .h("list", pl())
            .h("earn", ex()),
        ],
    ));
    out.push(d(
        "fo.folio.list.extraBedSpecialQty",
        false,
        vec![
            c(
                extra_bed_special_qty_sql("{list}", "{cancel}"),
                "FolioNum#:decimal Code:nvarchar",
            )
            .h("list", pl())
            .h("cancel", ex()),
        ],
    ));
    out.push(d(
        "fo.service.get.extraBedCatalog",
        false,
        vec![c(CATALOG_SQL, "ExtraBedCode:varchar")],
    ));

    // The occupancy scan.
    out.push(d(
        "fo.stay.get.occupancyProbe",
        false,
        vec![c(with_range(PROBE_SQL), "FromP:datetime ToP:datetime")],
    ));
    out.push(d(
        "fo.stay.list.occupancy",
        false,
        vec![c(
            with_range(OCCUPANCY_SQL),
            "FromP:datetime ToP:datetime Max:bigint",
        )],
    ));
    out.push(d(
        "fo.room.list.blocks",
        false,
        vec![c(
            with_range(ROOM_BLOCKS_SQL),
            "FromP:datetime ToP:datetime",
        )],
    ));
    out.push(d(
        "fo.group.list.blocks",
        false,
        vec![c(
            with_range(GROUP_BLOCKS_SQL),
            "FromP:datetime ToP:datetime",
        )],
    ));
    out.push(d("fo.room.list.rooms", false, vec![c(ROOMS_SQL, "")]));
    out.push(d(
        "fo.room.list.typeLines",
        false,
        vec![c(ROOM_TYPES_SQL, "")],
    ));
    out.push(d(
        "fo.hotel.get.specialByDate",
        false,
        vec![c(SPECIAL_BY_DATE_SQL, "Name:nvarchar HotelId:nvarchar?")],
    ));
    out.push(d(
        "fo.stay.list.extraBedSpecialRows",
        false,
        vec![c(
            with_range(SPECIAL_ROWS_SQL),
            "FromP:datetime ToP:datetime Max:bigint Code:nvarchar",
        )],
    ));
    out.push(d(
        "fo.stay.list.extraBedRows",
        false,
        vec![
            c(
                with_range(EXTRA_BED_ROWS_SQL),
                "FromP:datetime ToP:datetime Max:bigint",
            )
            .open(),
        ],
    ));

    // The terms catalog.
    out.push(d(
        "fo.service.list.specials",
        false,
        vec![
            c(specials_sql(false), "").v("unnamed"),
            c(specials_sql(true), "").v("named"),
        ],
    ));
    out.push(d(
        "fo.transaction.list.codeTax",
        false,
        vec![
            c(code_tax_sql(false, "{codes}"), "Codes#:nvarchar")
                .v("plain")
                .h("codes", pl()),
            c(code_tax_sql(true, "{codes}"), "Codes#:nvarchar")
                .v("serviceTax")
                .h("codes", pl()),
        ],
    ));
    out.push(d(
        "fo.transaction.list.taxRates",
        false,
        vec![c(TAX_RATES_SQL, "Codes#:nvarchar").h("codes", pl())],
    ));
    out.push(d(
        "fo.transaction.list.serviceRates",
        false,
        vec![c(SERVICE_RATES_SQL, "Codes#:nvarchar").h("codes", pl())],
    ));

    // The extra-bed terms the writer reads before a booking.
    out.push(d(
        "fo.hotel.get.bedHotelId",
        false,
        vec![c(HOTEL_PROBE_SQL, "Names#:nvarchar").h("names", pl())],
    ));
    out.push(d(
        "fo.hotel.get.bedParameters",
        false,
        vec![c(PARAMETERS_SQL, "HotelId:nvarchar Names#:nvarchar").h("names", pl())],
    ));
    out.push(d(
        "fo.hotel.get.bedStock",
        false,
        vec![c(STOCK_SQL, "HotelId:nvarchar")],
    ));
    out.push(d(
        "fo.hotel.get.hotelDate",
        false,
        vec![c(HOTEL_DATE_SQL, "HotelId:nvarchar")],
    ));
    out.push(d(
        "fo.service.get.special",
        false,
        vec![c(SPECIAL_SQL, "Code:nvarchar")],
    ));
    out.push(d(
        "fo.transaction.get.bedCodeTax",
        false,
        vec![
            c(bed_code_tax_sql(false), "Code:nvarchar Sub:nvarchar?").v("plain"),
            c(bed_code_tax_sql(true), "Code:nvarchar Sub:nvarchar?").v("serviceTax"),
        ],
    ));
    out.push(d(
        "fo.transaction.get.bedRoomTax",
        false,
        vec![
            c(room_tax_sql(false), "").v("plain"),
            c(room_tax_sql(true), "").v("serviceTax"),
        ],
    ));
    out.push(d(
        "fo.transaction.get.taxRate",
        false,
        vec![c(TAX_RATE_SQL, "Code:nvarchar")],
    ));
    out.push(d(
        "fo.transaction.get.serviceRate",
        false,
        vec![c(SERVICE_RATE_SQL, "Code:nvarchar")],
    ));

    // The check-out scans.
    out.push(d(
        "fo.folio.list.checkedOut",
        false,
        vec![c(checked_out_sql("{list}"), "Tag:nvarchar Codes#:nvarchar").h("list", pl())],
    ));
    out.push(d(
        "fo.folio.list.cancelled",
        false,
        vec![c(cancelled_sql("{list}"), "Codes#:nvarchar").h("list", pl())],
    ));
    out.push(d(
        "fo.folio.list.walkInCheckouts",
        false,
        vec![
            c(
                walk_in_sql("{column}", "{exclude}"),
                "SinceP:datetime Max:int Ex#:decimal",
            )
            .h("column", Hole::Ident)
            .h("exclude", ex()),
        ],
    ));
    out.push(d(
        "fo.folio.list.walkInCheckoutsPage",
        false,
        vec![
            c(
                walk_in_page_sql("{column}", false),
                "FromP:datetime ToP:datetime Max:int",
            )
            .v("first")
            .h("column", Hole::Ident),
            c(
                walk_in_page_sql("{column}", true),
                "FromP:datetime ToP:datetime Max:int CursorAtP:datetime CursorConf:decimal",
            )
            .v("cursor")
            .h("column", Hole::Ident),
        ],
    ));

    // The earn reads.
    out.push(d(
        "fo.transaction.get.earnRevenueSum",
        false,
        vec![
            c(
                revenue_sum_sql("{scope}", "{pairs}"),
                &*format!("Ext:nvarchar? Conf:decimal? {EARN}").leak(),
            )
            .h("scope", scope_choice())
            .h("pairs", ex()),
        ],
    ));
    out.push(d(
        "fo.transaction.list.earnRevenueLines",
        false,
        vec![
            c(
                revenue_lines_sql("{scope}", None),
                "Ext:nvarchar? Conf:decimal?",
            )
            .v("all")
            .h("scope", scope_choice()),
            c(
                revenue_lines_sql("{scope}", Some("{pairs}")),
                &*format!("Ext:nvarchar? Conf:decimal? {EARN}").leak(),
            )
            .v("qualified")
            .h("scope", scope_choice())
            .h("pairs", ex()),
        ],
    ));
    out.push(d(
        "fo.folio.list.bookingClassification",
        false,
        vec![c(BOOKING_CLASSIFICATION_SQL, "Key:nvarchar")],
    ));
    out.push(d(
        "fo.folio.list.walkInClassification",
        false,
        vec![c(WALK_IN_CLASSIFICATION_SQL, "Key:decimal")],
    ));
    out.push(d(
        "fo.folio.get.checkedOutAt",
        false,
        vec![c(CHECKED_OUT_AT_SQL, "Code:nvarchar")],
    ));
    out.push(d(
        "fo.folio.list.roomChargeKeys",
        false,
        vec![
            c(
                rm_chg_trn_sql(&booking_keys_predicate("{list}")),
                "Keys#:nvarchar",
            )
            .v("booking")
            .h("list", pl()),
            c(
                rm_chg_trn_sql(&walk_in_keys_predicate("{list}")),
                "Keys#:decimal",
            )
            .v("walkIn")
            .h("list", pl()),
        ],
    ));

    // The writer.
    out.push(d(
        "fo.folio.get.duplicate",
        false,
        vec![c(DUPE_SQL, "Ext:nvarchar Room:nvarchar")],
    ));
    out.push(d(
        "fo.folio.get.note",
        false,
        vec![c(NOTE_SQL, "FolioNum:decimal")],
    ));
    out.push(d(
        "fo.folio.get.linkRow",
        false,
        vec![c(LINK_ROW_SQL, "FolioNum:decimal")],
    ));
    out.push(d(
        "fo.folio.get.handEntered",
        false,
        vec![c(
            HAND_ENTERED_SQL,
            "RoomType:nvarchar Arrival:datetime Departure:datetime",
        )],
    ));
    out.push(d(
        "fo.folio.list.lookup",
        false,
        vec![
            lookup_holes(c(
                lookup_sql(lookup_cols(), "{where}"),
                "Ext:nvarchar? Nums#:decimal",
            ))
            .h("where", ex()),
        ],
    ));
    out.push(d(
        "fo.folio.list.specialRows",
        false,
        vec![
            special_holes(c(
                special_bed_rows_sql(special_cols(), "{list}", "{cancel}"),
                "Nums#:decimal",
            ))
            .h("list", pl())
            .h("cancel", ex()),
        ],
    ));
    out.push(d(
        "fo.folio.get.hasPosted",
        false,
        vec![
            c(
                has_posted_sql("{list}"),
                "Folios#:varchar Ref:varchar Clerk:varchar",
            )
            .h("list", pl()),
        ],
    ));
    out.push(d(
        "fo.folio.list.guestNames",
        false,
        vec![c(rows_sql("{isChild}"), "FolioNum:decimal").h("isChild", ex())],
    ));
    out.push(d(
        "fo.folio.get.confirmKeys",
        false,
        vec![c(CONFIRM_KEYS_SQL, "FolioNum:decimal")],
    ));
    out.push(d(
        "fo.folio.list.specialAgentRows",
        false,
        vec![
            c(
                current_rows_sql("{cancelled}"),
                "FolioNum:decimal Marker:nvarchar",
            )
            .h("cancelled", ex()),
        ],
    ));
    out.push(d(
        "fo.folio.get.nseqIdentity",
        false,
        vec![c(NSEQ_IDENTITY_SQL, "")],
    ));
    out.push(d(
        "fo.profile.get.byExternal",
        false,
        vec![c(BY_EXTERNAL_SQL, "Ext:varchar")],
    ));
    out.push(d(
        "fo.profile.get.travelAgent",
        false,
        vec![c(FIND_SQL, "Code:bigint")],
    ));

    out.push(d(
        "fo.folio.update.fields",
        true,
        vec![
            c(update_sql("{set}"), "FolioNum:decimal")
                .open()
                .h("set", Hole::SetList),
        ],
    ));
    out.push(d(
        "fo.folio.delete.rates",
        true,
        vec![c(DELETE_RATES_SQL, "FolioNum:decimal")],
    ));
    out.push(d(
        "fo.folio.update.cancelNames",
        true,
        vec![c(CANCEL_NAMES_SQL, "CancelNum:decimal FolioNum:decimal")],
    ));
    out.push(d(
        "fo.folio.create.folio",
        true,
        vec![insert("Folio", Hole::ValueList(vec![]))],
    ));
    out.push(d(
        "fo.folio.create.rate",
        true,
        vec![insert("FolioRate", Hole::ValueList(vec![]))],
    ));
    out.push(d(
        "fo.folio.create.guestName",
        true,
        vec![insert("AdditionalName", Hole::ValueList(vec![]))],
    ));
    out.push(d(
        "fo.folio.create.special",
        true,
        vec![insert(
            "Folio_Special",
            Hole::ValueList(vec![NSEQ_NEXT.to_owned()]),
        )],
    ));
    out.push(d(
        "fo.profile.create.profile",
        true,
        vec![insert("Profile", Hole::ValueList(vec![]))],
    ));
    out.push(d(
        "fo.folio.update.guestName",
        true,
        vec![
            c(
                update_row_sql("{set}"),
                "IdAddition:decimal FolioNum:decimal",
            )
            .open()
            .h("set", Hole::SetList),
        ],
    ));
    out.push(d(
        "fo.folio.delete.guestName",
        true,
        vec![c(DELETE_ROW_SQL, "Id:decimal FolioNum:decimal")],
    ));
    out.push(d(
        "fo.folio.delete.specialAgentRows",
        true,
        vec![c(DELETE_ROWS_SQL, "FolioNum:decimal Marker:nvarchar")],
    ));
    out.push(d(
        "fo.profile.update.adoptLegacy",
        true,
        vec![c(
            ADOPT_LEGACY_SQL,
            "Code:varchar ProfileNumber:decimal Legacy:varchar",
        )],
    ));
    out.push(d(
        "fo.profile.update.fillBlank",
        true,
        vec![
            c(fill_blank_sql("{set}"), "ProfileNumber:decimal")
                .open()
                .h("set", Hole::SetList),
        ],
    ));

    // The stored procedures.
    out.push(d(
        "fo.folio.get.folioNumber",
        true,
        vec![c(PROC_FOLIO_NUMBER, "").proc_call()],
    ));
    out.push(d(
        "fo.folio.get.confirmNumber",
        true,
        vec![c(PROC_CONFIRM_NUMBER, "").proc_call()],
    ));
    out.push(d(
        "fo.folio.get.cancelNumber",
        true,
        vec![c(PROC_CANCEL_NUMBER, "").proc_call()],
    ));
    out.push(d(
        "fo.profile.get.profileNumber",
        true,
        vec![c(PROC_PROFILE_NUMBER, "").proc_call()],
    ));
    out.push(d(
        "fo.transaction.post.discount",
        true,
        vec![c(POST_PROC, POST_PARAMS).proc_call()],
    ));
    out.push(d(
        "fo.hotel.get.applock",
        true,
        vec![
            c(
                APPLOCK_PROC,
                "Resource:nvarchar LockMode:nvarchar LockOwner:nvarchar LockTimeout:int",
            )
            .proc_call(),
        ],
    ));
    out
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
    if call.proc_call {
        st = st.proc_call();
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
                .expect("a valid membership statement");
        }
    }
    reg
}

/// One op of the table, for the registry export: name, whether it writes, statements.
pub(crate) fn ops() -> Vec<(&'static str, bool)> {
    defs().iter().map(|d| (d.op, d.write)).collect()
}
