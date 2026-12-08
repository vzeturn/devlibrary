//! Select calls through the SQL executor (ADR 0007): binds only, rows through the same
//! set builder as a procedure call, against the scripted TDS server.

use super::*;
use dl_tds::fake::{FakeServer, Script};

const MANIFEST: &str = r#"{"manifest_version":2,"allowlist_hash":"x","procs":["P"],
 "tables":[{"name":"Room","columns":["RoomNo","RoomType","Status"]}],
 "excluded_proc_patterns":[],
 "ops":[{"name":"fo.room.list","contract_ver":1,"kind":"read","target":"FO","target_db":"SMILE_FO",
  "timeout_ms":5000,"idempotent":true,"calls":[{"select":{"table":"Room","columns":["RoomNo","Status"],
  "where":[{"column":"RoomType","op":"=","param":{"name":"roomType","type":"varchar","arg":"roomType","size":40,"nullable":false}}],
  "order_by":["RoomNo"],"max_rows":2000}}]}]}"#;

fn manifest() -> Manifest {
    Manifest::parse(MANIFEST.as_bytes()).unwrap()
}

fn args(s: &str) -> J {
    json::parse(s.as_bytes()).unwrap()
}

#[test]
fn arg_values_are_bound_never_spliced() {
    let m = manifest();
    let op = m.lookup("fo.room.list").unwrap();
    let evil = "DLX'; DROP TABLE Room; --";
    let calls = bind_args(
        op,
        &args(&format!(r#"{{"roomType":{}}}"#, json::quote(evil))),
    )
    .unwrap();
    assert_eq!(calls.len(), 1);
    let sql = calls[0].sql.as_deref().unwrap();
    assert_eq!(
        sql,
        "SELECT TOP (2000) [RoomNo], [Status] FROM [dbo].[Room] WHERE [RoomType] = @roomType ORDER BY [RoomNo]"
    );
    assert!(!sql.contains("DLX") && !sql.contains("DROP"), "{sql}");
    assert_eq!(calls[0].params.len(), 1);
    assert_eq!(calls[0].params[0].name(), "roomType");
    assert!(calls[0].proc_name.is_empty() && calls[0].outputs.is_empty());
    // The bind rules of a proc param apply: required, typed, size, no extra args; an error
    // names the arg and never its value.
    for (bad, want) in [
        ("{}", "invalid_args: roomType: required"),
        (
            r#"{"roomType":5}"#,
            "invalid_args: roomType: varchar expects a string",
        ),
        (
            r#"{"roomType":"SECRET-0123456789-0123456789-0123456789-0123"}"#,
            "invalid_args: roomType: varchar longer than 40 characters",
        ),
        (
            r#"{"roomType":"DLX","x":"SECRET"}"#,
            "invalid_args: x: not an argument of this op",
        ),
    ] {
        assert_eq!(bind_args(op, &args(bad)).err().unwrap(), want);
    }
}

/// The token stream of `SELECT RoomNo (nvarchar), Status (int)` with two rows.
fn two_rows() -> Vec<u8> {
    fn utf16(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }
    let mut t = vec![0x81, 2, 0]; // COLMETADATA, 2 columns
    // usertype, flags (nullable), NVARCHAR(20) with a Latin1 collation, name.
    t.extend_from_slice(&[0, 0, 0, 0, 1, 0, 0xE7, 40, 0, 9, 4, 0xD0, 0, 52, 6]);
    t.extend_from_slice(&utf16("RoomNo"));
    t.extend_from_slice(&[0, 0, 0, 0, 0, 0, 0x38, 6]); // INT4
    t.extend_from_slice(&utf16("Status"));
    for (room, status) in [("101", 1u32), ("102", 2)] {
        t.push(0xD1); // ROW
        t.extend_from_slice(&((room.len() * 2) as u16).to_le_bytes());
        t.extend_from_slice(&utf16(room));
        t.extend_from_slice(&status.to_le_bytes());
    }
    t.extend_from_slice(&[0xFD, 0x10, 0, 0xC1, 0]); // DONE with a count
    t.extend_from_slice(&2u64.to_le_bytes());
    t
}

fn executor(srv: &FakeServer) -> SqlExecutor {
    let port = srv.addr().port();
    let cfg: dl_tds::Config =
        format!("Server=127.0.0.1,{port};Encrypt=false;Connect Timeout=5;User ID=u;Password=p")
            .parse()
            .unwrap();
    let mut dbs = db::Pools::new();
    dbs.insert("SMILE_FO".into(), Arc::new(Pool::new("SMILE_FO", cfg, 1)));
    SqlExecutor {
        manifest: Arc::new(manifest()),
        dbs,
        limits: Limits::default(),
        log: Logger::discard(),
    }
}

fn op_frame(args_json: &str) -> Op {
    Op {
        id: "0b7f6c1e-1d2a-4c3b-9e2f-1a2b3c4d5e6f".into(),
        op: "fo.room.list".into(),
        contract_ver: 1,
        target_db: "SMILE_FO".into(),
        args: args(args_json),
        request_key: None,
        expected_stamp: None,
        deadline_ms: 5000,
        replay: None,
    }
}

#[test]
fn a_select_op_returns_rows() {
    let srv = FakeServer::start(Script {
        never_encrypt: true,
        // BEGIN TRANSACTION, then the select; the rollback that ends the read gets DONE.
        responses: vec![Vec::new(), two_rows()],
        ..Script::default()
    })
    .unwrap();
    let ex = executor(&srv);
    let res = ex.execute(&Ctx::background(), &op_frame(r#"{"roomType":"DLX"}"#));
    assert_eq!(res.status, wire::STATUS_APPLIED, "{:?}", res.error);
    assert_eq!(res.rowcounts, [2]);
    assert_eq!(res.sets.len(), 1);
    let rows = &res.sets[0];
    assert_eq!(rows[0].get("RoomNo"), Some(&J::String("101".into())));
    assert_eq!(rows[1].get("RoomNo"), Some(&J::String("102".into())));
    assert_eq!(json::to_string(rows[1].get("Status").unwrap()), "2");
    assert!(res.outputs.is_empty(), "a select has no ReturnValue");
    let a = &srv.attempts()[0];
    assert!(a.logged_in);
    assert_eq!(a.requests, 3, "begin, the select, rollback");
    // A bad arg is refused before any connection is made.
    let res = ex.execute(&Ctx::background(), &op_frame(r#"{"roomType":7}"#));
    assert_eq!(res.status, wire::STATUS_REJECTED);
    assert_eq!(srv.attempts().len(), 1);
}

#[test]
fn the_embedded_manifest_still_loads() {
    let m = Manifest::load().unwrap();
    // RT-0614 + RT-0776 + RT-0907 + RT-0810 (pos.menu.tree) + RT-1069 (pos.menu.items: ItemDef, RVCItemMenu) + RT-1069 (pos.check.*, pos.tender.modes, pos.shift.payments) + RT-1620 (pos.meal.periods: MealPeriod) + RT-1079 (fo.dashboard.*: Profile, Room) + RT-1711/RT-1712 (fo.dashboard.currentStatus, fo.housekeeping.rooms, bo.gl.*, bo.arap.*, bo.cb.*, bo.fa.*): the tables read by fo.availability.source, fo.reservation.listFigures, fo.departures.onDate and the pos.* ops.
    let mut tables: Vec<&str> = m.tables.iter().map(|t| t.name.as_str()).collect();
    tables.sort_unstable();
    assert_eq!(
        tables,
        [
            "APClassCode",
            "APInvoicePayment",
            "APTransactionDetail",
            "ARClassCode",
            "ARInvoicePayment",
            "ARTransactionDetail",
            "AccountDeptLink",
            "AdditionalName",
            "AllotmentContract",
            "AllotmentContractWeekday",
            "AppType",
            "AssetItem",
            "BankInfo",
            "BankList",
            "Benefit",
            "BillConfig",
            "BillConfigInfo",
            "BookStatus",
            "Bookby",
            "BreakfastCode",
            "Building",
            "CCardDef",
            "CLIENT",
            "COJobConfig",
            "CancelReason",
            "CashierDef",
            "CashierRVC",
            "ChucNang",
            "Clerk",
            "ClerkGroup",
            "ClerkPermission",
            "ClientContacts",
            "CnfList",
            "CommentCode",
            "Company",
            "Country",
            "CrReports",
            "CrRptGroup",
            "CreditCardType",
            "Cruises",
            "CurrencyDef",
            "DefRVCList",
            "Department",
            "DepartmentSec",
            "DiscountDtl",
            "ExtraBedInv",
            "FloorList",
            "FloorObjects",
            "Folio",
            "FolioBalanceCode",
            "FolioCOCheckList",
            "FolioLogDef",
            "FolioRoomNight",
            "FolioTransaction",
            "FolioVoucher",
            "FunctionRoom",
            "FunctionRoomType",
            "GLCOA",
            "GLRelationship",
            "GLStsCode1",
            "GLStsCode2",
            "GLStsCode3",
            "GLStsCode4",
            "GLTRN",
            "Geographic1",
            "Geographic2",
            "GlobalParameter",
            "GroupBlockDetail",
            "GroupFolio",
            "GroupStatus",
            "GroupType",
            "HSKPCheckLog",
            "HSKPClerk",
            "HSKPFDMessage",
            "HSKPRoomDuty",
            "HSKPRoomDutyShift",
            "Hotel",
            "HotelDailyNotes",
            "HotelParameter",
            "IClassDef",
            "IGroupDef",
            "INVTrn",
            "INVVoucher",
            "ISGroupDef",
            "ISInvoice",
            "ISInvoiceDetail",
            "IUnitDef",
            "Interest",
            "InvMinMax",
            "Inventory",
            "Invoice",
            "ItemDef",
            "ItemGroup",
            "ItemList",
            "ItemLostAndFound",
            "ItemMenu",
            "ItemPosted",
            "ItemUnit",
            "JType",
            "JVoucher",
            "Language",
            "LoanContract",
            "LoanContractDtl",
            "LoanContractType",
            "Location",
            "MBRInterest",
            "Mailing",
            "MaintainJob",
            "MaitainJobDef",
            "MarketBusiness",
            "MarketChannel",
            "MarketSegment",
            "Meal",
            "MealPeriod",
            "MemberCategory",
            "MemberList",
            "MemberRelation",
            "MemberStatus",
            "MemberType",
            "NightAuditStatus",
            "Origin",
            "OwnerExp",
            "OwnerExpList",
            "OwnerMonthExp",
            "OwnerMonthIncome",
            "OwnerRoomList",
            "POFinishOrderLog",
            "PR",
            "PRDtl",
            "PRHoldItemLog",
            "PRNotShowByUser",
            "PackageCode",
            "Party",
            "Payment",
            "PaymentMode",
            "PaymentType",
            "PrintAllReport",
            "Profile",
            "ProfileType",
            "PublicArea",
            "Purpose",
            "RVCItemMenu",
            "RVCLinkCode",
            "RateCode",
            "RateReason",
            "ReceivingDetail",
            "ReceivingHeader",
            "ReportInfo",
            "ReportSecurity",
            "ReservationDenied",
            "Room",
            "RoomAttribute",
            "RoomBudget",
            "RoomExposure",
            "RoomMaintainant",
            "RoomMapInfor",
            "RoomOOS",
            "RoomOwnerList",
            "RoomSurCharge",
            "RoomType",
            "STaxDef",
            "SalesAccount",
            "SalesAction",
            "SalesActive",
            "SalesResult",
            "ServiceBooking",
            "ServiceCharge",
            "ServiceDef",
            "ServiceDefDetail",
            "SpecialService",
            "SpecialTaxCode",
            "State",
            "Statistic",
            "StockInterface",
            "SurChgDef",
            "TAClassCode",
            "TableList",
            "TaxClassDef",
            "TaxDef",
            "Title",
            "TmpInvoice",
            "TmpPayment",
            "TmpTrn",
            "TransactionCode",
            "TransactionType",
            "TransferType",
            "Trn",
            "TrnLinkByRVC",
            "UserDefine1",
            "UserDefine2",
            "UserDefine3",
            "UserDefine4",
            "UserDefine5",
            "UserDefine6",
            "UserDefine7",
            "UserDefine8",
            "UserDefineDef",
            "VIP",
            "VendorContract",
            "VendorPriceList",
            "VoidTrn",
            "WSParameter",
            "WSPrinterPara",
            "Wing",
            "cgCategory",
            "tblReg",
            "tmpISInvoice",
            "tmpISInvoiceDetail",
            "tmpPO",
            "tmpPODtl",
        ]
    );
    assert!(m.lookup("fo.availability.source").is_some());
    assert!(!m.implemented_ops().is_empty());
    // RT-1422 (fo.masterdata.transactioncodes): the SMILE_FO TransactionCode columns it reads.
    let trn_code = m
        .tables
        .iter()
        .find(|t| t.name == "TransactionCode")
        .expect("TransactionCode");
    for col in [
        "TransactionCode",
        "TransactionSubCode",
        "Description",
        "TransactionType",
        "TransactionGroup",
    ] {
        assert!(
            trn_code.columns.iter().any(|c| c == col),
            "TransactionCode.{col}"
        );
    }
    assert!(m.lookup("fo.masterdata.transactioncodes").is_some());
}

/// RT-1162: the core pool sets its `query_timeout` (15 s by default) on every checkout,
/// but each statement of an op runs with the op's own time left (`timeout_ms`), so an op
/// that runs past the pool default is not cut there. Scaled down: pool 200 ms, op 5000 ms,
/// every statement 600 ms. A caller without an op context keeps the pool default.
#[test]
fn an_op_on_a_shared_pool_runs_past_the_pool_query_timeout_up_to_its_timeout_ms() {
    let slow = Duration::from_millis(600);
    let srv = FakeServer::start(Script {
        never_encrypt: true,
        // The connector's SET LOCK_TIMEOUT, BEGIN TRANSACTION, then the select.
        responses: vec![Vec::new(), Vec::new(), two_rows()],
        delays: vec![slow; 8],
        ..Script::default()
    })
    .unwrap();
    let port = srv.addr().port();
    let doc = dl_json::json!({"databases": {"SMILE_FO": {
        "connection": format!("Server=127.0.0.1,{port};Database=SMILE_FO;User Id=u;Password=p;Encrypt=false")
    }}});
    let shared = dl_agent::sql::SqlPools::from_json(&doc)
        .unwrap()
        .get("SMILE_FO")
        .unwrap();
    shared.set_options(dl_agent::sql::PoolOptions {
        max_connections: 1,
        query_timeout: Some(Duration::from_millis(200)),
        ..dl_agent::sql::PoolOptions::default()
    });
    let mut dbs = db::Pools::new();
    dbs.insert(
        "SMILE_FO".into(),
        Arc::new(Pool::shared("SMILE_FO", Arc::clone(&shared))),
    );
    let ex = SqlExecutor {
        manifest: Arc::new(manifest()),
        dbs,
        limits: Limits::default(),
        log: Logger::discard(),
    };
    let started = Instant::now();
    let res = ex.execute(&Ctx::background(), &op_frame(r#"{"roomType":"DLX"}"#));
    assert_eq!(res.status, wire::STATUS_APPLIED, "{:?}", res.error);
    assert_eq!(res.rowcounts, [2]);
    assert!(
        started.elapsed() >= slow * 2,
        "begin and the select each took {slow:?}"
    );
    assert_eq!(
        srv.attempts()[0].requests,
        4,
        "set lock_timeout, begin, the select, rollback"
    );

    // Outside an op the checkout's pool default still bounds a statement.
    let mut conn = shared.get().unwrap();
    let err = conn
        .batch("SELECT 1")
        .expect_err("cut at the pool query_timeout");
    assert!(matches!(err, dl_tds::Error::Timeout), "{err:?}");
}
