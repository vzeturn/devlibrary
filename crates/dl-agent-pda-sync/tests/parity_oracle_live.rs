//! RT-2195 (ADR 0244): the parity oracle on two clones of the live SMILE_POS fixture. The
//! bootstrapped fixture is backed up and restored twice (A and B); `order.check_open` +
//! `order.item_post` run on clone B only, through the production executor as `pda_sync`;
//! `dl-parity-oracle` snapshots both clones and the diff shows exactly the rows the two
//! verbs wrote. The untouched source against clone A diffs to zero.
//!
//! Gated on `PDA_SYNC_TEST_SQL`; run with `--test-threads=1` (the `pda_sync` login is
//! server-wide): `scripts/live-sql-host.sh parity_oracle_live`.

mod live_support;

use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, OrderCheckOpenPayload, OrderCheckResult, OrderItemPostPayload, SyncCommand,
    check_aggregate, order_aggregate, order_command_types as o,
};
use dl_parity_oracle::rules::Rules;
use dl_parity_oracle::{EXIT_DIFFERENT, EXIT_EQUAL, Report, compare, exit_code, report};
use live_support::oracle::{Clones, deliver, snap};
use live_support::orders::{CLERK, Live, command, dec};

const RVC: i32 = 25;

/// One delivery on the database `cfg` names, as `pda_sync`.
fn run(cfg: &dl_tds::Config, c: &SyncCommand) -> OrderCheckResult {
    let r = deliver(cfg, c);
    assert_eq!(
        r.status,
        CommandStatus::Applied,
        "{}: {:?}",
        c.type_,
        r.reason
    );
    OrderCheckResult::result_from(r.result.as_ref()).expect("an order check result")
}

/// `table:missing/extra/changed` of every table with a difference.
fn summary(r: &Report) -> Vec<String> {
    r.tables
        .iter()
        .filter(|t| t.differences() > 0)
        .map(|t| {
            format!(
                "{}:{}/{}/{}",
                t.table,
                t.missing.len(),
                t.extra.len(),
                t.changed.len()
            )
        })
        .collect()
}

#[test]
fn diff_of_two_clones_shows_exactly_the_rows_the_verbs_wrote() {
    // The generated catalog shape has no `CheckActivities.ActCode` (unmapped vendor column),
    // which `order.check_open` writes; the vendor schema types it int NULL.
    let Some(t) = Live::start_with(|pos| {
        for (col, ty) in [("ActCode", "int"), ("Activity", "varchar(50)")] {
            pos.exec(&format!(
                "IF COL_LENGTH('dbo.CheckActivities', '{col}') IS NULL ALTER TABLE dbo.CheckActivities ADD [{col}] {ty} NULL;"
            ));
        }
    }) else {
        return;
    };
    let src = t.pos.database.clone();
    let (a, b) = (format!("{src}_a"), format!("{src}_b"));
    let _clones = Clones::of(&t.pos.admin, &src, &[a.clone(), b.clone()]);
    let on_b = t.agent.clone().with_database(&b);

    let open = OrderCheckOpenPayload {
        rvc_no: RVC,
        table_no: "T9".to_owned(),
        num_guest: 2,
        cashier: CLERK.to_owned(),
    };
    let opened = run(
        &on_b,
        &command(
            o::CHECK_OPEN,
            open.to_element(),
            &order_aggregate::open(RVC, dl_uuid::Uuid::new_v4()),
            None,
        ),
    );
    let check = opened.check_no;
    let post = OrderItemPostPayload {
        rvc_no: RVC,
        check_no: check,
        cashier: CLERK.to_owned(),
        item_code: "CK01".to_owned(),
        qty: dec("1"),
        seat_no: 0,
        price: dec("10000"),
        note: None,
        open_name: None,
        allow_zero_open_price: false,
    };
    let posted = run(
        &on_b,
        &command(
            o::ITEM_POST,
            post.to_element(),
            &check_aggregate::key(RVC, check),
            Some(&opened.fingerprint_after),
        ),
    );
    assert_eq!(posted.lines.len(), 1);

    let root = std::env::temp_dir().join(format!(
        "parity-oracle-live-{}",
        dl_uuid::Uuid::new_v4().simple()
    ));
    let admin = &t.pos.admin;
    let s_src = snap(admin, &src, &root.join("src"));
    let s_a = snap(admin, &a, &root.join("a"));
    let s_b = snap(admin, &b, &root.join("b"));
    assert!(
        s_a.tables.len() > 50,
        "every user table: {}",
        s_a.tables.len()
    );

    // The untouched source and clone A: equal, exit 0.
    let same = compare(&s_src, &s_a, &Rules::default()).unwrap();
    assert_eq!(summary(&same), Vec::<String>::new());
    assert_eq!(exit_code(&Ok(same)), EXIT_EQUAL);

    // A against B: only what the two verbs wrote.
    let raw = compare(&s_a, &s_b, &Rules::default()).unwrap();
    report::write(&raw, &root.join("report-raw")).unwrap();
    eprintln!("{}", report::markdown(&raw));
    let rules = Rules::parse(
        "[[ignore_table]]\nmatch = \"Pda_*\"\nreason = \"agent-only journal tables; POS WIN never writes them\"\n",
    )
    .unwrap();
    let r = compare(&s_a, &s_b, &rules).unwrap();
    report::write(&r, &root.join("report")).unwrap();
    assert_eq!(
        summary(&r),
        [
            "dbo.Para:0/0/2",
            "dbo.checkopenlog:0/1/0",
            "dbo.tmpInvoice:0/1/0",
            "dbo.tmpInvoiceInfo:0/1/0",
            "dbo.tmpTrn:0/1/0",
        ],
        "raw summary: {:?}",
        summary(&raw)
    );
    let inv = r.table("tmpInvoice").unwrap();
    let check_cell = inv.extra[0]
        .row
        .iter()
        .find(|(c, _)| c == "CheckNo")
        .unwrap();
    assert_eq!(check_cell.1.as_i64(), Some(check));
    let trn = &r.table("tmpTrn").unwrap().extra[0].row;
    let col = |name: &str| trn.iter().find(|(c, _)| c == name).unwrap().1.clone();
    assert_eq!(col("ItemCode").as_str(), Some("CK01"));
    assert_eq!(col("TrnSeq").as_i64(), Some(posted.lines[0].line_seq));
    // The raw diff also holds the two agent journal rows (one per command).
    assert!(summary(&raw).contains(&"dbo.Pda_SyncCommandLog:0/2/0".to_owned()));
    let para = r.table("Para").unwrap();
    assert!(
        para.changed
            .iter()
            .all(|c| c.columns.iter().all(|d| d.column == "ParaStr")),
        "{:?}",
        para.changed
    );
    assert_eq!(exit_code(&Ok(r)), EXIT_DIFFERENT);
    let _ = std::fs::remove_dir_all(&root);
}
