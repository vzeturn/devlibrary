//! `SqlPreflightIntegrationTests` and a live `enroll` against a real SQL Server. Gated on
//! `PDA_SYNC_TEST_SQL` (a dl-tds URL of a SQL login that may create databases and
//! logins). The test creates a `pda_sync_test_*` database shaped like SMILE_POS and the
//! server login `pda_sync` (skipped when that login already exists), and drops both.

mod bootstrap_support;
mod support;

use bootstrap_support::FakeCloudProbe;
use dl_agent_pda_sync::bootstrap::admin::{SqlAdminCredential, SqlServerAdmin};
use dl_agent_pda_sync::bootstrap::discovery::LocalSqlDiscovery;
use dl_agent_pda_sync::bootstrap::workflow::{
    EnrollArgs, EnrollParts, EnrollWorkflow, HttpFactory,
};
use dl_agent_pda_sync::bootstrap::{
    AgentLoginProbe, OrderGrantsProbe, STEPS, SchemaFingerprint, SqlAgentLoginProbe,
    SqlBootstrapper, SqlInstance, SqlOrderGrantsProbe, SqlServerInfo, StepKind, check_server,
    read_script,
};
use dl_agent_pda_sync::config::codes;
use dl_agent_pda_sync::config::sql::agent_connection;
use dl_agent_pda_sync::contracts::catalog::SyncCatalog;
use dl_agent_pda_sync::reporting::{Logger, NullRunStages};
use dl_agent_pda_sync::security::names;
use dl_agent_pda_sync::transport::{RequestSigner, SyncHttpClient};
use dl_agent_pda_sync::util::ctx::Ctx;
use std::sync::Arc;
use support::{FakeSyncServer, TestEnv};

fn admin_url() -> Option<String> {
    std::env::var("PDA_SYNC_TEST_SQL")
        .ok()
        .filter(|s| !s.trim().is_empty())
}

/// A throwaway SMILE_POS-shaped database: every catalog table, plus the vendor columns,
/// procedures and function the grant scripts name.
struct Pos {
    admin: dl_tds::Config,
    instance: String,
    database: String,
    created_login: bool,
}

const VENDOR: &str = "CREATE TABLE dbo.TmpInvoice (CheckNo int NOT NULL PRIMARY KEY, NGuest int NULL, NChild int NULL, LastChgCashier int NULL, LastChgTime datetime NULL, TableNo int NULL);
CREATE TABLE dbo.tmpInvoiceInfo (CheckNo int NULL);
CREATE TABLE dbo.checkopenlog (CheckNo int NULL, isOpen bit NULL, CloseTime datetime NULL, LastAction int NULL);
CREATE TABLE dbo.tmpTrn (TrnSeq int NULL, CheckNo int NULL, Rsv2 int NULL, DscRef int NULL);
CREATE TABLE dbo.tmpTrnInfo (CheckNo int NULL, IsDone bit NULL, DoneTime datetime NULL, PToOrder int NULL, POrderTime datetime NULL, OrderQty int NULL, Void bit NULL, TableNo int NULL);
CREATE TABLE dbo.VoidTrn (CheckNo int NULL);
CREATE TABLE dbo.TableReservation (nID int NULL);
CREATE TABLE dbo.Para (ParaName nvarchar(50) NULL, ParaStr nvarchar(200) NULL, RVC int NULL);
CREATE TABLE dbo.GlobPara (ParaName nvarchar(50) NULL, ParaStr nvarchar(200) NULL, RVC int NULL);
CREATE TABLE dbo.MemberPoint (RefNo int NULL);
INSERT dbo.TmpInvoice (CheckNo) VALUES (1);";

const ROUTINES: [&str; 4] = [
    "CREATE PROCEDURE dbo.GetRVCSeqNumber AS RETURN 0;",
    "CREATE PROCEDURE dbo.PostITrn AS RETURN 0;",
    "CREATE PROCEDURE dbo.UpdateTmpInvoice AS RETURN 0;",
    "CREATE FUNCTION dbo.Unicode2TCVN (@s nvarchar(4000)) RETURNS nvarchar(4000) AS BEGIN RETURN @s; END;",
];

/// Every `(table, column)` of a column grant (`ON OBJECT::dbo.Table (A, B)`) in the
/// bootstrap scripts, read from the scripts so a new grant script needs no change here.
fn granted_columns() -> Vec<(String, String)> {
    const MARK: &str = "ON OBJECT::dbo.";
    let mut out = Vec::new();
    for step in STEPS {
        let script = read_script(step.resource_name).expect("every step has its script");
        let mut rest = script;
        while let Some(at) = rest.find(MARK) {
            rest = &rest[at + MARK.len()..];
            let end = rest
                .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            let table = &rest[..end];
            let after = rest[end..].trim_start();
            let Some(list) = after.strip_prefix('(') else {
                continue;
            };
            let Some(close) = list.find(')') else {
                continue;
            };
            for column in list[..close].split(',') {
                out.push((table.to_string(), column.trim().to_string()));
            }
        }
    }
    out
}

impl Pos {
    fn create(url: &str) -> Option<Pos> {
        let admin: dl_tds::Config = url.parse().expect("PDA_SYNC_TEST_SQL is a dl-tds URL");
        let admin = admin.with_database("master");
        let instance = match admin.instance() {
            Some(i) => format!("{}\\{i}", admin.host()),
            None => format!("{},{}", admin.host(), admin.port().unwrap_or(1433)),
        };
        let tag = dl_uuid::Uuid::new_v4().simple().to_string();
        let mut pos = Pos {
            admin,
            instance,
            database: format!("pda_sync_test_{}", &tag[..12]),
            created_login: false,
        };
        let mut c = dl_tds::Client::connect(&pos.admin).unwrap();
        let r = c.query("SELECT SUSER_ID(N'pda_sync')", &[]).unwrap();
        if r.rows()[0].get::<Option<i32>>(0).unwrap().is_some() {
            eprintln!("skipped: the server already has a pda_sync login");
            return None;
        }
        c.batch(&format!("CREATE DATABASE [{}];", pos.database))
            .unwrap();
        c.close();
        pos.created_login = true;
        pos.exec(VENDOR);
        for r in ROUTINES {
            pos.exec(r);
        }
        let mut ddl = String::new();
        for t in SyncCatalog::load().unwrap().classified() {
            let name = t.table.replace(']', "]]");
            ddl.push_str(&format!(
                "IF OBJECT_ID(N'dbo.[{name}]', N'U') IS NULL CREATE TABLE dbo.[{name}] (Id int NULL);\n"
            ));
        }
        pos.exec(&ddl);
        // The stub tables get every column a grant script names: a column grant on a
        // column the table lacks fails the whole setup (error 4615).
        let mut columns = String::new();
        for (table, column) in granted_columns() {
            columns.push_str(&format!(
                "IF OBJECT_ID(N'dbo.[{table}]', N'U') IS NOT NULL AND COL_LENGTH(N'dbo.[{table}]', N'{column}') IS NULL ALTER TABLE dbo.[{table}] ADD [{column}] int NULL;\n"
            ));
        }
        pos.exec(&columns);
        Some(pos)
    }

    fn exec(&self, sql: &str) {
        let mut c =
            dl_tds::Client::connect(&self.admin.clone().with_database(&self.database)).unwrap();
        c.batch(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
        c.close();
    }

    fn sa(&self) -> SqlAdminCredential {
        SqlAdminCredential::sql(self.admin.user(), self.admin.password())
    }
}

/// A throwaway `SMILE_FO` in which `pda_sync` holds the full read and write roles; never made
/// over (or dropped instead of) a database the server already has.
struct ScratchFo(dl_tds::Config);

impl ScratchFo {
    fn create(pos: &Pos) -> Option<ScratchFo> {
        let mut c = dl_tds::Client::connect(&pos.admin).unwrap();
        let r = c.query("SELECT DB_ID(N'SMILE_FO')", &[]).unwrap();
        if r.rows()[0].get::<Option<i16>>(0).unwrap().is_some() {
            eprintln!("skipped: the server already has a SMILE_FO database");
            return None;
        }
        c.batch("CREATE DATABASE [SMILE_FO];").unwrap();
        c.close();
        let fo = ScratchFo(pos.admin.clone());
        let mut c = dl_tds::Client::connect(&pos.admin.clone().with_database("SMILE_FO")).unwrap();
        c.batch("CREATE USER [pda_sync] FOR LOGIN [pda_sync]; ALTER ROLE db_datareader ADD MEMBER [pda_sync]; ALTER ROLE db_datawriter ADD MEMBER [pda_sync];")
            .unwrap();
        c.close();
        Some(fo)
    }
}

impl Drop for ScratchFo {
    fn drop(&mut self) {
        if let Ok(mut c) = dl_tds::Client::connect(&self.0) {
            let _ = c.batch("ALTER DATABASE [SMILE_FO] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [SMILE_FO];");
            c.close();
        }
    }
}

impl Drop for Pos {
    fn drop(&mut self) {
        if let Ok(mut c) = dl_tds::Client::connect(&self.admin) {
            let mut sql = format!(
                "IF DB_ID(N'{db}') IS NOT NULL BEGIN ALTER DATABASE [{db}] SET SINGLE_USER WITH ROLLBACK IMMEDIATE; DROP DATABASE [{db}]; END;",
                db = self.database
            );
            if self.created_login {
                sql.push_str("\nIF SUSER_ID(N'pda_sync') IS NOT NULL DROP LOGIN [pda_sync];");
            }
            let _ = c.batch(&sql);
            c.close();
        }
    }
}

#[test]
fn a_live_enroll_bootstraps_a_real_server_and_the_preflight_reads_it() {
    let Some(url) = admin_url() else {
        eprintln!("skipped: PDA_SYNC_TEST_SQL is not set");
        return;
    };
    let Some(pos) = Pos::create(&url) else { return };
    let instance = SqlInstance::new(pos.instance.clone(), "argument");
    let ctx = Ctx::background();
    let env = TestEnv::new();
    let server = FakeSyncServer::start(env.time.clone());

    // A wrong password is a login verify failure that says the code was not used.
    let wrong = format!("Pwrong{}", dl_uuid::Uuid::new_v4().simple());
    let e = SqlAgentLoginProbe
        .verify(&instance, &pos.database, &wrong, &ctx)
        .unwrap_err();
    assert_eq!(e.code(), Some(codes::SQL_LOGIN_VERIFY_FAILED));
    assert!(e.to_string().contains("18456"), "{e}");
    assert!(e.to_string().contains("The enrollment code was not used."));

    // The setup identity lists, reads the tables and the server.
    let admin = Arc::new(SqlServerAdmin::new(pos.sa()).with_test_sql_encrypt());
    use dl_agent_pda_sync::bootstrap::SqlAdmin;
    assert!(
        admin
            .list_databases(&instance, &ctx)
            .unwrap()
            .contains(&pos.database)
    );
    assert!(
        admin
            .list_tables(&instance, &pos.database, &ctx)
            .unwrap()
            .contains("TmpInvoice")
    );
    let info: SqlServerInfo = admin.server_info(&instance, &ctx).unwrap();
    // Any supported server (the live runs use the 2017 and 2022 containers).
    assert!(
        info.major() >= dl_agent_pda_sync::bootstrap::preflight::MIN_MAJOR,
        "{info}"
    );
    assert!(!info.edition.trim().is_empty() && !info.product_level.trim().is_empty());
    assert!(
        !info.integrated_security_only,
        "the container accepts SQL logins"
    );
    assert!(check_server(&instance, &info).is_empty());

    // A refused administrator login names --sql-admin-user.
    let refused = SqlServerAdmin::new(SqlAdminCredential::sql(pos.admin.user(), &wrong));
    let e = refused.list_databases(&instance, &ctx).unwrap_err();
    assert_eq!(e.code(), Some(codes::SQL_LOGIN_FAILED));
    assert!(e.to_string().contains("--sql-admin-user"), "{e}");

    // The real enroll: bootstrap, sign-in as pda_sync, redeem.
    let bootstrapper = Arc::new(SqlBootstrapper::new(
        Arc::new(LocalSqlDiscovery::new(&Logger::none())),
        admin.clone(),
        SchemaFingerprint::new(SyncCatalog::load().unwrap(), 0.85),
        env.secrets.clone(),
        &env.log,
    ));
    let (time, retry, log) = (env.time.clone(), env.retry.clone(), env.log.clone());
    let http: HttpFactory = Arc::new(move |base, key| {
        SyncHttpClient::new(
            base,
            std::time::Duration::from_secs(30),
            Some(RequestSigner::new(key, time.clone())),
            retry.clone(),
            &log,
        )
    });
    let workflow = EnrollWorkflow::new(EnrollParts {
        paths: env.paths.clone(),
        secrets: env.secrets.clone(),
        bootstrapper: bootstrapper.clone(),
        login_probe: Arc::new(SqlAgentLoginProbe),
        cloud_probe: Arc::new(FakeCloudProbe::default()),
        http,
        log: env.log.clone(),
        clock: env.time.clone(),
        service_recovery: Arc::new(|_| {}),
    });
    let args = EnrollArgs {
        code: Some("CODE-1234".into()),
        url: Some(server.base.clone()),
        dry_run: false,
        sql_instance: Some(pos.instance.clone()),
        database: Some(pos.database.clone()),
    };
    let r = workflow
        .run(&args, "TEST-PC", "1.0.0-test", &NullRunStages, &ctx)
        .unwrap_or_else(|e| panic!("{e}"));
    let sql = r.sql.unwrap();
    assert_eq!(sql.database, pos.database);
    assert!(
        sql.steps.iter().all(|s| s.executed || s.skipped),
        "{:?}",
        sql.steps
    );
    assert_eq!(server.with(|s| s.valid_code.clone()), "USED");
    assert!(r.identity.is_some());

    // The runtime login reads the server version and the order grants are in place.
    let pw = String::from_utf8(env.secrets.load(names::SQL_PASSWORD).unwrap().unwrap()).unwrap();
    let mut c =
        dl_tds::Client::connect(&agent_connection(&pos.instance, &pos.database, &pw)).unwrap();
    let runtime = SqlServerInfo::read(&mut c).unwrap();
    c.close();
    assert_eq!(runtime, info);
    assert!(
        SqlOrderGrantsProbe
            .missing(&pos.instance, &pos.database, &pw, &ctx)
            .unwrap()
            .is_empty()
    );

    // A second bootstrap (the grants verb) finds everything in place and keeps the password.
    let again = bootstrapper
        .run(false, Some(&pos.instance), Some(&pos.database), &ctx)
        .unwrap();
    assert!(again.steps.iter().all(|s| s.skipped), "{:?}", again.steps);
    assert_eq!(
        String::from_utf8(env.secrets.load(names::SQL_PASSWORD).unwrap().unwrap()).unwrap(),
        pw
    );

    // RT-3230: a store enrolled before script 180 granted InvoiceCxl holds only the two
    // columns of script 090, so Cancel bill (which also writes PaymentInfo) is refused.
    pos.exec(
        "IF COL_LENGTH(N'dbo.InvoiceCxl', N'PaymentInfo') IS NULL ALTER TABLE dbo.InvoiceCxl ADD PaymentInfo nvarchar(50) NULL;
         REVOKE UPDATE ON OBJECT::dbo.InvoiceCxl FROM [pda_sync];
         GRANT UPDATE ON OBJECT::dbo.InvoiceCxl (PaymentMode, CloseBy) TO [pda_sync];",
    );
    let cancel_refused = || {
        let mut c =
            dl_tds::Client::connect(&agent_connection(&pos.instance, &pos.database, &pw)).unwrap();
        let r = c.batch("UPDATE dbo.InvoiceCxl SET PaymentMode = NULL, PaymentInfo = '', CloseBy = NULL WHERE 1 = 0;");
        c.close();
        r.is_err()
    };
    let missing = || {
        SqlOrderGrantsProbe
            .missing(&pos.instance, &pos.database, &pw, &ctx)
            .unwrap()
    };
    assert!(cancel_refused());
    assert_eq!(missing(), ["UPDATE dbo.InvoiceCxl(PaymentInfo)"]);
    // What the service's self-repair runs: the bootstrap applies script 180 again.
    bootstrapper
        .run(false, Some(&pos.instance), Some(&pos.database), &ctx)
        .unwrap();
    assert!(!cancel_refused());
    assert!(missing().is_empty(), "{:?}", missing());

    // RT-2017: script 270 also narrows SMILE_FO, and its check must see what is left there.
    if let Some(fo) = ScratchFo::create(&pos) {
        use dl_agent_pda_sync::bootstrap::SqlAdmin as _;
        let step = STEPS
            .iter()
            .find(|s| s.kind == StepKind::NarrowFullRw)
            .unwrap();
        let narrowed = || admin.exists(&instance, &pos.database, step, &ctx).unwrap();
        assert!(!narrowed(), "SMILE_FO still gives the read and write roles");
        let script = read_script("Sql.270_narrow_full_rw.sql").unwrap();
        admin
            .execute(&instance, &pos.database, script, &ctx)
            .unwrap();
        assert!(narrowed());
        drop(fo);
    }

    // The login check reads both agent tables: without one it names it.
    pos.exec("DROP TABLE dbo.Pda_SyncCommandLog;");
    let e = SqlAgentLoginProbe
        .verify(&instance, &pos.database, &pw, &ctx)
        .unwrap_err();
    assert_eq!(e.code(), Some(codes::SQL_LOGIN_VERIFY_FAILED));
    assert!(
        e.to_string().contains("Pda_SyncCommandLog") && e.to_string().contains("208"),
        "{e}"
    );

    // A probe that cannot sign in is the escaped SQL failure grants reports.
    let e = SqlOrderGrantsProbe
        .missing(&pos.instance, &pos.database, &wrong, &ctx)
        .unwrap_err();
    assert_eq!(e.sql().map(|f| f.number()), Some(18456));
}
