//! The export stage of a legacy run: the store is read into the bundle folder and the stage reports what it wrote as site
//! events (split from `handler`).

use std::path::Path;

use dl_json::{Map, Value as Json};

use super::bundle::{self, ExportParts};
use super::events::RunEvents;
use super::handler::{LEFTOVER_NAMES, LegacyExportEnv, Prepared, Store, now};
use super::payload::LegacyExportPayload;
use super::sources::{ExportError, LegacyStore, Result, VietQrRead, stages};
use super::sql_source::LegacySqlStoreSource;
use super::sqlite_source::LegacySqliteSource;
use crate::config::codes;
use crate::contracts::legacy::builds;
use crate::contracts::wire::site_event_levels;

pub(super) fn export_bundle(
    env: &LegacyExportEnv,
    p: &LegacyExportPayload,
    prep: &Prepared,
    out: &Path,
    events: &RunEvents,
) -> Result<()> {
    let mut notify = |f: &crate::contracts::legacy::LegacyBundleFile, bytes: u64| {
        let mut d = Map::new();
        d.insert("table", f.table.as_str());
        d.insert("rows", f.rows);
        d.insert("bytes", i64::try_from(bytes).unwrap_or(i64::MAX));
        d.insert("disposition", f.disposition.json_name());
        events.export(
            site_event_levels::INFO,
            "LEGACY_EXPORT_TABLE",
            &format!("{}: {} rows", f.table, f.rows),
            d,
        );
    };
    report_vietqr(events, &prep.vietqr);
    let created = now(&env.clock);

    if p.vietqr_only {
        let database = p.database.clone().unwrap_or_default();
        let m = bundle::export_vietqr_only(
            out,
            &prep.vietqr,
            prep.app_version.clone(),
            &database,
            &env.exporter,
            created,
            &mut notify,
        )?;
        written(events, &m, &prep.maintenance.mode, None);
        return Ok(());
    }

    let sql = prep.sql.clone().ok_or_else(|| {
        ExportError::new(
            stages::EXPORT,
            codes::LEGACY_EXPORT_FAILED,
            "no SQL source for the run",
        )
    })?;
    let store: Box<dyn LegacyStore> = match prep.store {
        Store::FromSql => Box::new(LegacySqlStoreSource::open(sql.clone(), env.zone.clone())?),
        _ => Box::new(LegacySqliteSource::open(&env.pda_db)?),
    };
    let parts = ExportParts {
        store: store.as_ref(),
        sql: sql.as_ref(),
        branding: env.branding.as_ref(),
        vietqr: &prep.vietqr,
        app_version: prep.app_version.clone(),
        maintenance: prep.maintenance.clone(),
        exporter: env.exporter.clone(),
        created_at: created,
    };
    let manifest = bundle::export(out, &parts, &mut notify)?;
    let leftovers = bundle::leftovers(&manifest, store.as_ref());
    if !leftovers.is_empty() {
        let mut d = Map::new();
        d.insert("tables", i64::try_from(leftovers.len()).unwrap_or(i64::MAX));
        d.insert("rows", leftovers.iter().map(|l| l.rows).sum::<i64>());
        let names: Vec<Json> = leftovers
            .iter()
            .take(LEFTOVER_NAMES)
            .map(|l| Json::from(format!("{}:{}", l.table, l.rows)))
            .collect();
        d.insert("names", Json::Array(names));
        events.export(
            site_event_levels::WARN,
            "LEGACY_EXPORT_SQL_LEFTOVERS",
            "SQL Server still holds rows nobody accounted for; they are not in the bundle",
            d,
        );
    }
    written(events, &manifest, &prep.maintenance.mode, store.kind());
    Ok(())
}

fn written(
    events: &RunEvents,
    m: &crate::contracts::legacy::LegacyBundleManifest,
    mode: &str,
    store: Option<String>,
) {
    let mut d = Map::new();
    d.insert("files", i64::try_from(m.files.len()).unwrap_or(i64::MAX));
    d.insert("rows", m.files.iter().map(|f| f.rows).sum::<i64>());
    d.insert(
        "left_out",
        i64::try_from(m.left_out.len()).unwrap_or(i64::MAX),
    );
    d.insert("mode", mode);
    d.insert("database", m.source.sql_database.as_str());
    d.insert(
        "app_version",
        m.source.app_version.clone().unwrap_or_default(),
    );
    d.insert(
        "build_standing",
        format!("{:?}", builds::standing(m.source.app_version.as_deref())).to_lowercase(),
    );
    d.insert(
        "store",
        store.unwrap_or_else(|| builds::PDA_DB_STORE.to_owned()),
    );
    events.export(
        site_event_levels::INFO,
        "LEGACY_EXPORT_WRITTEN",
        &format!("Bundle written: {} files", m.files.len()),
        d,
    );
}

/// What was found of the VietQR account: bank BIN and the masked account number only,
/// never the full number.
fn report_vietqr(events: &RunEvents, vietqr: &VietQrRead) {
    match vietqr {
        VietQrRead::Read(_) => {
            let mut d = Map::new();
            d.insert("bank_bin", vietqr.value("BankBin").unwrap_or_default());
            d.insert("account", vietqr.masked_account());
            events.export(
                site_event_levels::INFO,
                "LEGACY_EXPORT_VIETQR",
                &format!("VietQR account {} read", vietqr.masked_account()),
                d,
            );
        }
        VietQrRead::NotSet => {}
        VietQrRead::Unreadable(problem) => {
            let mut d = Map::new();
            d.insert("problem", problem.as_str());
            events.export(
                site_event_levels::WARN,
                codes::LEGACY_VIETQR_UNREADABLE,
                &format!("VietQR account not read: {problem}"),
                d,
            );
        }
    }
}
