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
    // RT-0614 + RT-0776 + RT-0907 + RT-0810 (pos.menu.tree) + RT-1069 (pos.menu.items: ItemDef, RVCItemMenu) + RT-1069 (pos.check.*, pos.tender.modes, pos.shift.payments) + RT-1620 (pos.meal.periods: MealPeriod) + RT-1079 (fo.dashboard.*: Profile, Room) + RT-1711/RT-1712 (fo.dashboard.currentStatus, fo.housekeeping.rooms, bo.gl.*, bo.arap.*, bo.cb.*, bo.fa.*) + RT-2712 (fo.telephone.*, fo.report.breakfast*: BreakFastCheck, TelProp, TelephonePending): + RT-3208 (fo.report.list.clientSegments: ClientSts): the tables read by fo.availability.source, fo.reservation.listFigures, fo.departures.onDate and the pos.* ops.
    let mut tables: Vec<&str> = m.tables.iter().map(|t| t.name.as_str()).collect();
    tables.sort_unstable();
    assert_eq!(
        tables,
        [
            "APAccGroup",
            "APClassCode",
            "APInvoicePayment",
            "APTransactionDetail",
            "ARAccGroup",
            "ARClassCode",
            "ARInvoicePayment",
            "ARTransactionDetail",
            "AccountDeptLink",
            "AdditionalName",
            "AllotmentContract",
            "AllotmentContractWeekday",
            "AppType",
            "AssetDeprPost",
            "AssetItem",
            "BankInfo",
            "BankList",
            "Benefit",
            "BillConfig",
            "BillConfigInfo",
            "BillInfor",
            "BookStatus",
            "Bookby",
            "BreakFastCheck",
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
            "ClientSts",
            "CnfList",
            "CommentCode",
            "Company",
            "Country",
            "CrReports",
            "CrRptGroup",
            "CreditCardType",
            "Cruises",
            "CurrencyDef",
            "DRBudgetTable",
            "DRDetailTable",
            "DailyRevenueReport",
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
            "Folio_Special",
            "FunctionRoom",
            "FunctionRoomType",
            "GLCOA",
            "GLMSTH",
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
            "GuestCheckinbyCard",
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
            "InvoiceTable",
            "ItemDef",
            "ItemGroup",
            "ItemList",
            "ItemLostAndFound",
            "ItemMenu",
            "ItemPosted",
            "ItemUnit",
            "JType",
            "JVoucher",
            "JVoucherLoad",
            "Language",
            "LoanContract",
            "LoanContractDtl",
            "LoanContractType",
            "Location",
            "MBRBusinessType",
            "MBRCrdCardType",
            "MBRInterest",
            "MBRPaymentMode",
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
            "PC_tmpINVVoucher",
            "POFinishOrderLog",
            "POSInvoice",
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
            "ProfileVisitDetail",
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
            "TaxTable",
            "TelProp",
            "TelephonePending",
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
            "tmpGLTRN",
            "tmpINVTrn",
            "tmpINVVoucher",
            "tmpISInvoice",
            "tmpISInvoiceDetail",
            "tmpJVoucher",
            "tmpPO",
            "tmpPODtl",
            "tmpReceivingDetail",
            "tmpReceivingHeader",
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

// RT-2782: bo.arap.arDocuments / apDocuments read an optional InvSeq range. The ops come
// from the embedded manifest, so the shipped SQL is what is pinned.
const AR_SQL_V1: &str = "SELECT TOP (10000) [InvSeq], [ClientFolioNum], [InvoicePaymentFlag], [InvoicePaymentNum], [GLPeriod], [CreatedDate], [DueDate], [VoucherNo], [Description], [FolioNum], [FolioBalanceCode], [OriginalAmount], [Balance], [GLAmount], [GLBalance], [InvoiceSeri], [InvoiceNumber], [InWords1], [InWords2], [DisputedFlag], [isTax], [GroupCode], [RefNo], [PostToGL] FROM [dbo].[ARInvoicePayment] WHERE [ClientFolioNum] >= @clientFrom AND [ClientFolioNum] <= @clientTo ORDER BY [CreatedDate], [InvSeq]";
const AP_SQL_V1: &str = "SELECT TOP (10000) [InvSeq], [ClientFolioNum], [InvoicePaymentFlag], [InvoicePaymentNum], [GLPeriod], [CreatedDate], [DueDate], [VoucherNo], [Description], [FolioNum], [FolioBalanceCode], [OriginalAmount], [Balance], [GLAmount], [GLBalance], [InvoiceSeri], [InvoiceNumber], [InWords1], [InWords2], [DisputedFlag], [isTax], [GroupCode], [RefNo], [PostToGL] FROM [dbo].[APInvoicePayment] WHERE [ClientFolioNum] >= @clientFrom AND [ClientFolioNum] <= @clientTo ORDER BY [CreatedDate], [InvSeq]";

fn range_sql(name: &str, a: &str) -> Result<String, String> {
    let m = Manifest::load().unwrap();
    let op = m.lookup(name).unwrap();
    bind_args(op, &args(a)).map(|calls| calls[0].sql.clone().unwrap())
}

#[test]
fn doc_reads_without_the_range_args_keep_the_v1_sql_and_params() {
    let m = Manifest::load().unwrap();
    for (name, v1) in [
        ("bo.arap.arDocuments", AR_SQL_V1),
        ("bo.arap.apDocuments", AP_SQL_V1),
    ] {
        let op = m.lookup(name).unwrap();
        assert_eq!(op.contract_ver, 2, "{name}: the range args are contract 2");
        for a in [
            r#"{"clientFrom":1,"clientTo":9}"#,
            r#"{"clientFrom":1,"clientTo":9,"invSeqFrom":null,"invSeqTo":null}"#,
        ] {
            let calls = bind_args(op, &args(a)).unwrap();
            assert_eq!(calls[0].sql.as_deref(), Some(v1), "{name} {a}");
            let names: Vec<&str> = calls[0].params.iter().map(|p| p.name()).collect();
            assert_eq!(names, ["clientFrom", "clientTo"], "{name} {a}");
            // The client-name call never takes the range.
            assert!(!calls[1].sql.as_deref().unwrap().contains("InvSeq"));
        }
    }
}

#[test]
fn doc_reads_with_the_range_args_filter_on_invseq_inclusive() {
    let m = Manifest::load().unwrap();
    for (name, v1) in [
        ("bo.arap.arDocuments", AR_SQL_V1),
        ("bo.arap.apDocuments", AP_SQL_V1),
    ] {
        let op = m.lookup(name).unwrap();
        let (head, order) = v1.split_once(" ORDER BY ").unwrap();
        let both = r#"{"clientFrom":1,"clientTo":9,"invSeqFrom":100,"invSeqTo":199}"#;
        let calls = bind_args(op, &args(both)).unwrap();
        assert_eq!(
            calls[0].sql.as_deref(),
            Some(
                format!(
                    "{head} AND [InvSeq] >= @invSeqFrom AND [InvSeq] <= @invSeqTo ORDER BY {order}"
                )
                .as_str()
            ),
            "{name}"
        );
        let names: Vec<&str> = calls[0].params.iter().map(|p| p.name()).collect();
        assert_eq!(names, ["clientFrom", "clientTo", "invSeqFrom", "invSeqTo"]);
        // One bound alone applies alone; bigint values past 32 bits are accepted.
        let from = r#"{"clientFrom":1,"clientTo":9,"invSeqFrom":5000000000}"#;
        let to = r#"{"clientFrom":1,"clientTo":9,"invSeqTo":0}"#;
        assert_eq!(
            bind_args(op, &args(from)).unwrap()[0].sql.as_deref(),
            Some(format!("{head} AND [InvSeq] >= @invSeqFrom ORDER BY {order}").as_str())
        );
        assert_eq!(
            bind_args(op, &args(to)).unwrap()[0].sql.as_deref(),
            Some(format!("{head} AND [InvSeq] <= @invSeqTo ORDER BY {order}").as_str())
        );
    }
}

#[test]
fn doc_reads_refuse_bad_range_arg_types() {
    for name in ["bo.arap.arDocuments", "bo.arap.apDocuments"] {
        for (bad, want) in [
            (r#""12""#, "bigint expects an integer"),
            ("1.5", "bigint expects an integer"),
            ("true", "bigint expects an integer"),
            ("[1]", "bigint expects an integer"),
            ("99999999999999999999", "bigint out of range"),
        ] {
            for arg in ["invSeqFrom", "invSeqTo"] {
                let a = format!(r#"{{"clientFrom":1,"clientTo":9,"{arg}":{bad}}}"#);
                assert_eq!(
                    range_sql(name, &a).unwrap_err(),
                    format!("invalid_args: {arg}: {want}"),
                    "{name} {a}"
                );
            }
        }
        // The client range stays required and no other arg is accepted.
        assert_eq!(
            range_sql(name, r#"{"clientFrom":1}"#).unwrap_err(),
            "invalid_args: clientTo: required"
        );
        assert_eq!(
            range_sql(name, r#"{"clientFrom":1,"clientTo":9,"invSeq":3}"#).unwrap_err(),
            "invalid_args: invSeq: not an argument of this op"
        );
    }
}
