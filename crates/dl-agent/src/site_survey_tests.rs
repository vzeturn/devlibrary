//! Tests of `site.survey` (RT-2172) with a fake machine.

use super::*;

const CONTRACT: &str = include_str!("../../../docs/contracts/rt-verbs.json");

/// The fixture entry of one verb: what the hub delivers and a sample answer.
fn contract(kind: &str) -> (Value, Value) {
    let fx = dl_json::parse(CONTRACT).unwrap();
    let k = &fx["kinds"][kind];
    assert_eq!(k["hub_to_agent"]["kind"].as_str(), Some(kind));
    (k["hub_to_agent"]["args"].clone(), k["agent_result"].clone())
}

fn keys(v: &Value) -> Vec<String> {
    let mut k: Vec<String> = v
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, _)| k.to_string())
        .collect();
    k.sort();
    k
}
use std::collections::BTreeMap;

const SITES: &str = "SITE \"MM-PDA\" (id:2,bindings:http/*:8080:,state:Started)\n";
const APPS: &str = "APP \"MM-PDA/\" (applicationPool:PdaPool)\n";
const VDIRS: &str = "VDIR \"MM-PDA/\" (physicalPath:C:\\inetpub\\pda)\n";

#[derive(Default)]
struct M {
    iis: bool,
    version: Option<&'static str>,
    tables: Option<Vec<String>>,
    instances: Vec<SqlInstance>,
    printers: Option<Vec<Printer>>,
    files: BTreeMap<String, Vec<String>>,
}

impl IisHost for M {
    fn appcmd(&self, what: &str) -> Option<String> {
        if !self.iis {
            return None;
        }
        Some(
            match what {
                "site" => SITES,
                "app" => APPS,
                "vdir" => VDIRS,
                _ => "",
            }
            .to_string(),
        )
    }
    fn file_names(&self, dir: &Path) -> Vec<String> {
        self.files
            .get(&dir.to_string_lossy().into_owned())
            .cloned()
            .unwrap_or_default()
    }
    fn web_config(&self, _: &Path) -> Option<String> {
        Some("<configuration/>".into())
    }
}

impl SurveyHost for M {
    fn file_version(&self, _: &Path) -> Option<String> {
        self.version.map(str::to_string)
    }
    fn pda_tables(&self) -> Option<Vec<String>> {
        self.tables.clone()
    }
    fn sql_instances(&self) -> Vec<SqlInstance> {
        self.instances.clone()
    }
    fn spooler_state(&self) -> Option<String> {
        Some("running".into())
    }
    fn printers(&self) -> Option<Vec<Printer>> {
        self.printers.clone()
    }
}

fn pda_machine(version: &'static str) -> M {
    let dir = Path::new("C:\\inetpub\\pda")
        .join("bin")
        .to_string_lossy()
        .into_owned();
    M {
        iis: true,
        version: Some(version),
        files: BTreeMap::from([(dir, vec!["MM.PDAOrder.dll".to_string()])]),
        ..M::default()
    }
}

fn printer(name: &str, port: &str, monitor: &str, address: &str) -> Printer {
    Printer {
        name: name.into(),
        port: port.into(),
        driver: "Generic".into(),
        shared: false,
        address: address.into(),
        monitor: monitor.into(),
    }
}

#[test]
fn contract_fixture_args_are_empty_and_the_answer_has_the_fixture_keys() {
    let (args, sample) = contract(KIND);
    assert_eq!(args.as_object().map(|o| o.len()), Some(0));
    let v = answer(&pda_machine("2.1.0.0"));
    assert_eq!(keys(&v), keys(&sample));
    for part in ["iis", "pda", "sql", "printers"] {
        assert_eq!(keys(&v[part]), keys(&sample[part]), "{part}");
    }
}

#[test]
fn port_types() {
    let t = |n: &str, p: &str, m: &str, a: &str| port_type(&printer(n, p, m, a));
    assert_eq!(
        t("Kitchen", "IP_10.0.0.5", "Standard TCP/IP Port", "10.0.0.5"),
        "tcp"
    );
    assert_eq!(t("Kitchen", "IP_10.0.0.5", "TCPMON.DLL", ""), "tcp");
    assert_eq!(t("Bar", "USB001", "USB Monitor", ""), "usb");
    assert_eq!(t("Bar", "DOT4_001", "", ""), "usb");
    assert_eq!(t("\\\\SRV\\Till", "\\\\SRV\\Till", "", ""), "share");
    assert_eq!(t("Old", "LPT1:", "", ""), "lpt");
    assert_eq!(t("Old", "COM3:", "", ""), "com");
    assert_eq!(t("PDF", "PORTPROMPT:", "", ""), "virtual");
    assert_eq!(t("X", "WSD-1234", "", ""), "other");
}

#[test]
fn parsers() {
    let reg = "\nHKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Microsoft SQL Server\\Instance Names\\SQL\n    SQLEXPRESS    REG_SZ    MSSQL10_50.SQLEXPRESS\n    MSSQLSERVER    REG_SZ    MSSQL11.MSSQLSERVER\n";
    assert_eq!(parse_instances(reg), ["SQLEXPRESS", "MSSQLSERVER"]);
    assert_eq!(
        parse_service_state("STATE              : 4  RUNNING"),
        "running"
    );
    assert_eq!(
        parse_service_state("STATE              : 1  STOPPED"),
        "stopped"
    );
    assert_eq!(parse_service_state("FAILED 1060"), "unknown");
    assert_eq!(major("1.4.2.0"), Some(1));
    assert_eq!(major("2.0"), Some(2));
    assert_eq!(major("x"), None);
    let one = r#"{"Name":"K","PortName":"IP_1","DriverName":"D","Shared":true,"PrinterHostAddress":"10.0.0.2","PortMonitor":"TCPMON.DLL"}"#;
    let list = parse_printers(one).unwrap();
    assert_eq!(list.len(), 1);
    assert!(list[0].shared);
    assert_eq!(parse_printers(&format!("[{one},{one}]")).unwrap().len(), 2);
    assert!(parse_printers("not json").is_none());
}

#[test]
fn a_1x_pda_is_flagged_by_its_file_version() {
    let m = pda_machine("1.9.3.0");
    let v = answer(&m);
    assert_eq!(v["pda"]["apps"][0]["version"].as_str(), Some("1.9.3.0"));
    assert_eq!(
        v["pda"]["apps"][0]["file"].as_str(),
        Some("MM.PDAOrder.dll")
    );
    assert_eq!(v["pda"]["legacy_1x"].as_bool(), Some(true));
    assert_eq!(v["pda"]["legacy_reason"].as_str(), Some("file_version"));
}

#[test]
fn pda_tables_flag_legacy_even_when_the_version_is_2x() {
    let mut m = pda_machine("2.1.0.0");
    m.tables = Some(vec!["Pda_Order".into(), "Pda_Setting".into()]);
    let v = answer(&m);
    assert_eq!(v["pda"]["legacy_1x"].as_bool(), Some(true));
    assert_eq!(v["pda"]["legacy_reason"].as_str(), Some("pda_tables"));
    assert_eq!(v["pda"]["pda_tables_present"].as_bool(), Some(true));
}

#[test]
fn a_2x_pda_without_pda_tables_is_not_legacy_and_unreachable_sql_is_unknown() {
    let mut m = pda_machine("2.1.0.0");
    m.tables = Some(Vec::new());
    let v = answer(&m);
    assert_eq!(v["pda"]["legacy_1x"].as_bool(), Some(false));
    assert_eq!(v["pda"]["pda_tables_present"].as_bool(), Some(false));
    m.tables = None;
    let v = answer(&m);
    assert!(v["pda"]["pda_tables_present"].is_null());
    assert!(v["pda"]["pda_tables"].is_null());
}

#[test]
fn iis_and_sql_on_one_host() {
    let mut m = pda_machine("2.1.0.0");
    m.instances = vec![SqlInstance {
        name: "SQLEXPRESS".into(),
        state: "running".into(),
    }];
    let v = answer(&m);
    assert_eq!(v["sql"]["shares_host_with_iis"].as_bool(), Some(true));
    assert_eq!(
        v["sql"]["instances"][0]["name"].as_str(),
        Some("SQLEXPRESS")
    );
    assert_eq!(v["iis"]["sites"][0]["name"].as_str(), Some("MM-PDA"));
    m.iis = false;
    let v = answer(&m);
    assert_eq!(v["sql"]["shares_host_with_iis"].as_bool(), Some(false));
    assert_eq!(v["iis"]["iis_present"].as_bool(), Some(false));
}

#[test]
fn printers_carry_their_port_type() {
    let mut m = pda_machine("2.1.0.0");
    m.printers = Some(vec![
        printer("Kitchen", "IP_10.0.0.5", "TCPMON.DLL", "10.0.0.5"),
        printer("Bar", "USB001", "USBMON.DLL", ""),
    ]);
    let v = answer(&m);
    assert_eq!(v["printers"]["spooler"].as_str(), Some("running"));
    assert_eq!(v["printers"]["list"][0]["port_type"].as_str(), Some("tcp"));
    assert_eq!(v["printers"]["list"][1]["port_type"].as_str(), Some("usb"));
    assert!(
        v["printers"]["list"][0]["address"].is_null(),
        "no address field in the answer"
    );
    m.printers = None;
    assert!(answer(&m)["printers"]["list"].is_null());
}

#[test]
fn the_pda_table_query_is_one_read_only_select() {
    let up = PDA_TABLES_SQL.to_uppercase();
    assert!(up.starts_with("SELECT NAME FROM SYS.TABLES"));
    assert!(!up.contains(';') && !up.contains("DELETE") && !up.contains("UPDATE"));
}
