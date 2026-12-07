//! RT-2195 (ADR 0244): the parity oracle on two clones of the live SMILE_POS fixture. The
//! bootstrapped fixture is backed up and restored twice (A and B); `order.check_open` +
//! `order.item_post` run on clone B only, through the production executor as `pda_sync`;
//! `dl-parity-oracle` snapshots both clones and the diff shows exactly the rows the two
//! verbs wrote. The untouched source against clone A diffs to zero.
//!
//! Gated on `PDA_SYNC_TEST_SQL`; run with `--test-threads=1` (the `pda_sync` login is
//! server-wide): `scripts/live-sql-host.sh parity_oracle_live`.

mod live_support;

use std::sync::Arc;

use dl_agent_pda_sync::commands::{ConfigSource, SiteCommandExecutor, SqlSiteCommandStore};
use dl_agent_pda_sync::config::SystemClock;
use dl_agent_pda_sync::contracts::WireJson;
use dl_agent_pda_sync::contracts::wire::{
    CommandStatus, OrderCheckOpenPayload, OrderCheckResult, OrderItemPostPayload, SyncCommand,
    check_aggregate, order_aggregate, order_command_types as o,
};
use dl_agent_pda_sync::reporting::Logger;
use dl_agent_pda_sync::util::ctx::Ctx;
use dl_parity_oracle::rules::Rules;
use dl_parity_oracle::{EXIT_DIFFERENT, EXIT_EQUAL, Report, compare, exit_code, report, snapshot};
use dl_tds::Param;
use live_support::orders::{CLERK, Live, command, dec};

const RVC: i32 = 25;

/// Copies of the fixture database, dropped at the end (before the fixture drops its login).
struct Clones {
    admin: dl_tds::Config,
    names: Vec<String>,
}

impl Clones {
    /// Backs `source` up once and restores it as each of `names`, next to its own files.
    fn of(admin: &dl_tds::Config, source: &str, names: &[String]) -> Clones {
        let mut c = dl_tds::Client::connect(admin).unwrap();
        let files = c
            .query(
                "SELECT name, physical_name, type FROM sys.master_files WHERE database_id = DB_ID(@d) ORDER BY file_id",
                &[Param::new("d", source.to_owned())],
            )
            .unwrap();
        let files: Vec<(String, String, u8)> = files
            .rows()
            .iter()
            .map(|r| (r.get(0).unwrap(), r.get(1).unwrap(), r.get(2).unwrap()))
            .collect();
        let first = &files[0].1;
        let cut = first.rfind(['/', '\\']).map_or(0, |i| i + 1);
        let dir = &first[..cut];
        let bak = format!("{dir}{source}_oracle.bak");
        c.batch(&format!(
            "BACKUP DATABASE [{source}] TO DISK = N'{bak}' WITH COPY_ONLY, INIT, FORMAT;"
        ))
        .unwrap();
        let clones = Clones {
            admin: admin.clone(),
            names: names.to_vec(),
        };
        for name in names {
            let moves: Vec<String> = files
                .iter()
                .map(|(logical, _, ty)| {
                    let ext = if *ty == 1 { "ldf" } else { "mdf" };
                    format!("MOVE N'{logical}' TO N'{dir}{name}_{logical}.{ext}'")
                })
                .collect();
            c.batch(&format!(
                "RESTORE DATABASE [{name}] FROM DISK = N'{bak}' WITH {}, RECOVERY;",
                moves.join(", ")
            ))
            .unwrap();
        }
        c.close();
        clones
    }
}

impl Drop for Clones {
    fn drop(&mut self) {
        let Ok(mut c) = dl_tds::Client::connect(&self.admin) else {
            eprintln!("cleanup of the oracle clones failed: no connection");
            return;
        };
        for db in &self.names {
            let sql = format!(
                "IF DB_ID(N'{db}') IS NOT NULL BEGIN ALTER DATABASE [{db}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [{db}]; END;"
            );
            if let Err(e) = c.batch(&sql) {
                eprintln!("cleanup of {db} failed: {e}");
            }
        }
        c.close();
    }
}

/// One delivery on the database `cfg` names, as `pda_sync`.
fn run(cfg: &dl_tds::Config, c: &SyncCommand) -> OrderCheckResult {
    let cfg = cfg.clone();
    let config: ConfigSource = Arc::new(move || Ok(cfg.clone()));
    let r = SiteCommandExecutor::new(
        Arc::new(SqlSiteCommandStore::new(config)),
        SystemClock::shared(),
        &Logger::none(),
    )
    .execute(c, &Ctx::background())
    .unwrap_or_else(|e| panic!("{}: {e}", c.type_));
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

fn snap(admin: &dl_tds::Config, db: &str, dir: &std::path::Path) -> dl_parity_oracle::Snapshot {
    let s = snapshot::take(&admin.clone().with_database(db), None).unwrap();
    snapshot::write(&s, dir).unwrap();
    snapshot::load(dir).unwrap()
}

#[test]
fn diff_of_two_clones_shows_exactly_the_rows_the_verbs_wrote() {
    let Some(t) = Live::start() else { return };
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
