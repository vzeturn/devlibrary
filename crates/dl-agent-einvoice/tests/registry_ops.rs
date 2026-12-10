//! The einvoice ops of `ops-registry.json` (`module_ops`, profile `azolo-einvoice`) are what the
//! code registers (RT-2055 R2), the statement texts are the pinned ones, and the names follow
//! the registry's closed lists. Refresh the registry on purpose:
//! `DL_DUMP_MODULE_OPS=/tmp/einvoice-ops.json cargo test -p dl-agent-einvoice --test registry_ops`
//! then `node scripts/ops-registry/merge-module-ops.mjs /tmp/einvoice-ops.json`.

use std::path::Path;

use dl_agent_einvoice::sql::{registry_op_names, registry_ops_json};
use dl_json::Value;

const REGISTRY: &str = include_str!("../../dl-agent-pms/assets/ops-registry.json");

fn registry() -> Value {
    dl_json::parse(REGISTRY).expect("ops-registry.json parses")
}

fn generated() -> Value {
    dl_json::parse(&registry_ops_json()).expect("the generated ops are JSON")
}

fn ops_of(v: &Value) -> Vec<Value> {
    v.as_array().expect("an array").clone()
}

/// The einvoice ops (other modules register theirs in the same `module_ops`).
fn mine(reg: &Value) -> Vec<Value> {
    ops_of(&reg["module_ops"])
        .into_iter()
        .filter(|o| o["module"].as_str() == Some("einvoice"))
        .collect()
}

#[test]
fn dump_for_the_registry_merge() {
    if let Ok(path) = std::env::var("DL_DUMP_MODULE_OPS") {
        std::fs::write(path, registry_ops_json()).expect("write the dump");
    }
}

#[test]
fn the_registry_lists_exactly_the_ops_the_code_registers() {
    let want = ops_of(&generated());
    let have = mine(&registry());
    assert_eq!(
        have.len(),
        want.len(),
        "module_ops is stale: run the dump and merge steps in this file's header"
    );
    for (h, w) in have.iter().zip(&want) {
        assert_eq!(h, w, "{} differs from the code", w["name"]);
    }
    assert_eq!(want.len(), 32, "30 statement ops and 2 provisioning ops");
}

#[test]
fn the_azolo_einvoice_profile_lists_every_einvoice_op() {
    let reg = registry();
    let p = &reg["profiles"]["azolo-einvoice"];
    assert_eq!(p["module"].as_str(), Some("einvoice"));
    let listed: Vec<String> = p["ops"]
        .as_array()
        .expect("ops")
        .iter()
        .map(|n| n.as_str().expect("a name").to_owned())
        .collect();
    assert_eq!(listed, registry_op_names());
}

#[test]
fn names_use_the_closed_lists_and_the_family_is_the_database() {
    let reg = registry();
    let list = |v: &Value| -> Vec<String> {
        v.as_array()
            .expect("array")
            .iter()
            .map(|x| x.as_str().expect("str").to_owned())
            .collect()
    };
    let verbs = list(&reg["verbs"]);
    for op in ops_of(&reg["module_ops"]) {
        let name = op["name"].as_str().unwrap();
        let family = op["family"].as_str().unwrap();
        let area = op["area"].as_str().unwrap();
        let verb = op["verb"].as_str().unwrap();
        assert!(
            list(&reg["areas"][family]).iter().any(|a| a == area),
            "{name}: area {area} is not a {family} area"
        );
        assert!(verbs.iter().any(|v| v == verb), "{name}: verb {verb}");
        let db = match family {
            "fo" => "SMILE_FO",
            "pos" => "SMILE_POS",
            _ => "SMILE_BO",
        };
        assert_eq!(op["target_db"].as_str(), Some(db), "{name}");
        assert_eq!(
            format!("{family}.{area}.{verb}.{}", op["sub"].as_str().unwrap()),
            name
        );
    }
}

fn pins() -> Vec<(String, String, String)> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../dl-agent-ops/pins/einvoice.tsv");
    std::fs::read_to_string(path)
        .expect("the einvoice pin file")
        .lines()
        .filter_map(|l| {
            let c: Vec<&str> = l.split('\t').collect();
            (c.len() == 4).then(|| (c[0].to_owned(), c[1].to_owned(), c[2].to_owned()))
        })
        .collect()
}

/// Every statement the ops run is a pinned text, or built from pinned parts; every
/// provisioning script is a pinned file.
#[test]
fn every_registered_text_is_a_pinned_text() {
    let pins = pins();
    let lit = |sha: &str| pins.iter().any(|(k, _, s)| k == "lit" && s == sha);
    let file = |sha: &str| pins.iter().any(|(k, _, s)| k == "file" && s == sha);
    let sha = |s: &str| dl_agent_ops::sha256_hex(s.as_bytes());
    // The two pieces the split select call is built from.
    let base = "EXEC {sp} @Limit = @Limit, @CollectFrom = @CollectFrom";
    let tail = ", @Mode = @Mode, @ChangedFrom = @ChangedFrom, @After = @After";
    let split = sha(&format!("{base}{tail}"));
    assert!(
        lit(&sha(base)) && lit(&sha(tail)),
        "the select call is built from pinned parts"
    );
    let mut statements = 0;
    let mut scripts = 0;
    for op in mine(&registry()) {
        for call in op["calls"].as_array().unwrap() {
            if let Some(s) = call["stmt"].as_str() {
                statements += 1;
                let h = call["sha256"].as_str().unwrap();
                // Short `EXEC {sp}` calls are too short for the pin scanner and are pinned by
                // the exact text below.
                let known = lit(h) || h == split || h == sha("EXEC {sp}");
                assert!(known, "{s}: its text is not a pinned text");
            } else {
                for sc in call["provision"]["scripts"].as_array().unwrap() {
                    scripts += 1;
                    assert!(
                        file(sc["sha256"].as_str().unwrap()),
                        "{}: not a pinned file",
                        sc["id"]
                    );
                }
            }
        }
    }
    assert_eq!(statements, 32, "30 ops, two of them with two variants");
    assert_eq!(scripts, 22, "11 scripts x 2 databases");
}

/// The texts the module sent before the fold, written out: the registry renders to the
/// same bytes for a default and for a site-named procedure.
#[test]
fn rendered_texts_equal_what_the_module_formatted_before() {
    use dl_agent_einvoice::sql::__registry_text as text;
    let sp = "dbo.Site_Select";
    assert_eq!(
        text("fo.folio.list.pendingInvoices", Some("legacy"), Some(sp)),
        format!("EXEC {sp} @Limit = @Limit, @CollectFrom = @CollectFrom")
    );
    assert_eq!(
        text("pos.check.list.pendingInvoices", Some("split"), Some(sp)),
        format!(
            "EXEC {sp} @Limit = @Limit, @CollectFrom = @CollectFrom, @Mode = @Mode, @ChangedFrom = @ChangedFrom, @After = @After"
        )
    );
    assert_eq!(
        text("fo.folio.get.invoiceSource", None, Some("sp_FetchFO")),
        "EXEC sp_FetchFO @ID = @ID"
    );
    assert_eq!(
        text("pos.check.get.invoiceSource", None, Some("sp_FetchPOS")),
        "EXEC sp_FetchPOS @ID = @ID"
    );
    assert_eq!(
        text(
            "fo.folio.mark.invoiceCollected",
            None,
            Some("sp_MarkCollected")
        ),
        "EXEC sp_MarkCollected @Source = @Source, @ID = @ID, @Ok = @Ok, @Message = @Message"
    );
    assert_eq!(
        text(
            "pos.check.apply.invoiceWriteback",
            None,
            Some("sp_ApplyInvoiceWriteback")
        ),
        "EXEC sp_ApplyInvoiceWriteback @BillID = @p1, @BillType = @p2, @InvoiceNumber = @p3, @KyHieu = @p4, @MaCQT = @p5, @IssuedAt = @p6"
    );
    assert_eq!(
        text(
            "fo.transaction.list.invoiceTypes",
            None,
            Some("sp_ListTrnTypes")
        ),
        "EXEC sp_ListTrnTypes"
    );
    assert_eq!(
        text("fo.hotel.get.invoiceSchema", None, Some("sp_ProbeFOSchema")),
        "EXEC sp_ProbeFOSchema"
    );
    assert_eq!(
        text("fo.hotel.get.selectProcParams", None, None),
        "SELECT COUNT(*) FROM sys.parameters WHERE object_id = OBJECT_ID(@sp) AND name = '@Mode'"
    );
    assert_eq!(
        text("pos.outlet.get.procExists", None, None),
        "SELECT CAST(CASE WHEN OBJECT_ID(@Name, 'P') IS NULL THEN 0 ELSE 1 END AS bit)"
    );
    assert_eq!(
        text("fo.hotel.get.procDefinition", None, None),
        "SELECT m.definition FROM sys.sql_modules m WHERE m.object_id = OBJECT_ID(@name)"
    );
}
