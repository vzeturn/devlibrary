use std::collections::BTreeMap;
use std::path::Path;

use super::*;

#[derive(Default)]
struct Fake {
    iis: bool,
    files: BTreeMap<String, Vec<String>>,
    config: BTreeMap<String, String>,
}

const SITES: &str = "SITE \"Arrival\" (id:2,bindings:http/*:80:checkin.hotel.vn,https/*:443:checkin.hotel.vn,state:Started)\n\
SITE \"Default Web Site\" (id:1,bindings:http/*:80:,state:Stopped)\n\
SITE \"PDA\" (id:3,bindings:http/*:8080:,state:Started)\n";
const APPS: &str = "APP \"Arrival/\" (applicationPool:ArrivalPool)\nAPP \"Default Web Site/\" (applicationPool:DefaultAppPool)\nAPP \"PDA/\" (applicationPool:PdaPool)\n";
const VDIRS: &str = "VDIR \"Arrival/\" (physicalPath:C:\\inetpub\\arrival)\nVDIR \"Default Web Site/\" (physicalPath:%SystemDrive%\\inetpub\\wwwroot)\nVDIR \"PDA/\" (physicalPath:D:\\apps\\pda)\n";

impl IisHost for Fake {
    fn appcmd(&self, what: &str) -> Option<String> {
        self.iis.then(|| {
            match what {
                "site" => SITES,
                "app" => APPS,
                _ => VDIRS,
            }
            .to_string()
        })
    }
    fn file_names(&self, dir: &Path) -> Vec<String> {
        self.files
            .get(&dir.to_string_lossy().to_string())
            .cloned()
            .unwrap_or_default()
    }
    fn web_config(&self, dir: &Path) -> Option<String> {
        self.config.get(&dir.to_string_lossy().to_string()).cloned()
    }
}

#[test]
fn a_machine_without_iis_answers_an_empty_list() {
    let v = answer(&Fake::default());
    assert_eq!(v["iis_present"], false);
    assert_eq!(v["sites"].as_array().map(Vec::len), Some(0));
}

#[test]
fn sites_carry_host_path_pool_state_and_product_signature() {
    let mut f = Fake {
        iis: true,
        ..Fake::default()
    };
    // The survey joins `bin` with the platform separator (`\` on Windows, `/` elsewhere).
    f.files.insert(
        Path::new("C:\\inetpub\\arrival")
            .join("bin")
            .to_string_lossy()
            .into_owned(),
        vec!["MM.Arrival.Web.dll".into(), "Newtonsoft.Json.dll".into()],
    );
    f.config.insert(
        "D:\\apps\\pda".into(),
        "<configuration><assemblies><add assembly=\"MM.PdaOrder.Api\"/></assemblies></configuration>".into(),
    );
    let sites = survey(&f);
    assert_eq!(sites.len(), 3);
    let a = &sites[0];
    assert_eq!(a.name, "Arrival");
    assert_eq!(a.hosts, ["checkin.hotel.vn"]);
    assert_eq!(a.physical_path, "C:\\inetpub\\arrival");
    assert_eq!(a.app_pool, "ArrivalPool");
    assert_eq!(a.state, "Started");
    assert_eq!(a.products, ["checkin"]);
    assert_eq!(sites[1].hosts, ["*"]);
    assert!(sites[1].products.is_empty());
    assert_eq!(sites[2].products, ["pda-order"]);
}

#[test]
fn signatures_map_every_product_prefix() {
    let one = |f: &str| products_of(&[f.to_string()], None);
    assert_eq!(one("MM.Arrival.dll"), ["checkin"]);
    assert_eq!(one("mm.pdaorder.api.dll"), ["pda-order"]);
    assert_eq!(one("MM.PDA.Core.dll"), ["pda-order"]);
    assert_eq!(one("MM.Inventory.dll"), ["inventory"]);
    assert_eq!(one("SmileInventory.exe"), ["inventory"]);
    assert_eq!(one("MM.Membership.Web.dll"), ["membership"]);
    assert!(one("MM.Arrival.txt").is_empty());
    assert!(one("Other.dll").is_empty());
}

#[test]
fn the_answer_never_carries_web_config_values_or_secrets() {
    let secrets = [
        "Server=db01;Password=hunter2",
        "sa-secret-pw",
        "Data Source=PROD",
    ];
    let mut f = Fake {
        iis: true,
        ..Fake::default()
    };
    f.config.insert(
        "C:\\inetpub\\arrival".into(),
        format!(
            "<configuration><connectionStrings><add name=\"x\" connectionString=\"{}\"/></connectionStrings>\
             <appSettings><add key=\"pw\" value=\"{}\"/><add key=\"src\" value=\"{}\"/><add key=\"asm\" value=\"MM.Arrival.Web\"/></appSettings></configuration>",
            secrets[0], secrets[1], secrets[2]
        ),
    );
    let text = answer(&f).to_string();
    for s in secrets {
        assert!(!text.contains(s), "leaked {s}");
    }
    assert!(!text.to_lowercase().contains("connectionstring"));
    assert!(text.contains("checkin"));
}

#[test]
fn products_are_found_in_a_web_config_only_as_whole_assembly_names() {
    assert_eq!(
        products_of(
            &[],
            Some("<add assembly=\"MM.Membership.Web, Version=1\"/>")
        ),
        ["membership"]
    );
    assert!(products_of(&[], Some("value=\"xmm.arrival\"")).is_empty());
}

#[test]
fn a_path_with_parentheses_keeps_its_path_and_product() {
    struct X;
    impl IisHost for X {
        fn appcmd(&self, w: &str) -> Option<String> {
            Some(
                match w {
                    "site" => "SITE \"S\" (id:1,bindings:http/*:80:h.vn,state:Started)",
                    "app" => "APP \"S/\" (applicationPool:P)",
                    _ => "VDIR \"S/\" (physicalPath:C:\\Program Files (x86)\\app)",
                }
                .into(),
            )
        }
        fn file_names(&self, d: &Path) -> Vec<String> {
            if d.to_string_lossy().ends_with("app") {
                vec!["MM.Inventory.dll".into()]
            } else {
                vec![]
            }
        }
        fn web_config(&self, _: &Path) -> Option<String> {
            None
        }
    }
    let s = survey(&X);
    assert_eq!(s[0].physical_path, "C:\\Program Files (x86)\\app");
    assert_eq!(s[0].products, ["inventory"]);
}

#[test]
fn the_database_name_comes_from_a_connection_string_and_nothing_else() {
    let cfg = r#"<connectionStrings><add name="x" connectionString="Server=10.0.0.5;Initial Catalog=PDA_Wyndham;User Id=sa;Password=Secr3t!" /></connectionStrings>"#;
    assert_eq!(database_of(cfg).as_deref(), Some("PDA_Wyndham"));
    assert_eq!(
        database_of("connectionString='Data Source=.;Database=Arrival;Integrated Security=true'")
            .as_deref(),
        Some("Arrival")
    );
    assert_eq!(database_of("<add key=\"Password\" value=\"x\"/>"), None);
}

#[test]
fn a_checkin_folder_name_marks_a_site_and_old_signatures_match() {
    assert!(checkin_path("D:\\web\\OnlineCheckin"));
    assert!(!checkin_path("D:\\web\\checkinx"));
    let files = vec!["SmileCheckin.dll".to_string()];
    assert_eq!(products_of(&files, None), ["checkin"]);
    assert_eq!(
        products_of(&["MM.CheckIn.Core.dll".to_string()], None),
        ["checkin"]
    );
}

#[test]
fn the_answer_walks_sub_applications_and_names_database_log_and_agent() {
    struct H;
    impl IisHost for H {
        fn appcmd(&self, what: &str) -> Option<String> {
            Some(
                match what {
                    "site" => "SITE \"S\" (id:7,bindings:http/*:80:a.vn,state:Started)",
                    "app" => "APP \"S/\" (applicationPool:P1)\nAPP \"S/api\" (applicationPool:P2)",
                    _ => {
                        "VDIR \"S/\" (physicalPath:C:\\r)\nVDIR \"S/api\" (physicalPath:C:\\r\\api)"
                    }
                }
                .to_string(),
            )
        }
        fn file_names(&self, dir: &Path) -> Vec<String> {
            if dir.to_string_lossy() == "C:\\r\\api" {
                vec!["MM.PdaOrder.Api.dll".into()]
            } else {
                vec![]
            }
        }
        fn web_config(&self, dir: &Path) -> Option<String> {
            (dir.to_string_lossy() == "C:\\r\\api")
                .then(|| "Initial Catalog=Db1;Password=zz".to_string())
        }
        fn newest_log(&self, id: &str) -> Option<String> {
            (id == "7").then(|| "2026-11-30".into())
        }
        fn database_mb(&self, d: &str) -> Option<u64> {
            (d == "Db1").then_some(512)
        }
        fn legacy_checkin_agent(&self) -> Option<String> {
            Some("service running".into())
        }
    }
    let v = answer(&H);
    let s = &v["sites"][0];
    assert_eq!(s["last_log"], "2026-11-30");
    assert_eq!(s["apps"].as_array().map(Vec::len), Some(2));
    assert_eq!(s["apps"][1]["path"], "/api");
    assert_eq!(s["apps"][1]["database"], "Db1");
    assert_eq!(s["apps"][1]["database_mb"], 512);
    assert_eq!(s["products"][0], "pda-order");
    assert_eq!(v["legacy_checkin_agent"], "service running");
    assert!(
        !v.to_string().contains("zz"),
        "no credential leaves the machine"
    );
}
