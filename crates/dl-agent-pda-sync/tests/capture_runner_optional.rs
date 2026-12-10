//! RT-2119: a schema fault of a table the catalog marks `optional_on_site` (RecipeDtl without
//! `rID`, Awaken 1.4.10/1.4.11) skips only that table: the module stays healthy, the skip is a
//! warning (no error-level problem report, so no new release-gate fingerprint) and the other
//! tables keep capturing. A core table's schema fault still marks `SQL_SCHEMA_MISMATCH`.

mod capture_runner_support;

use std::sync::Arc;
use std::time::Duration;

use capture_runner_support::*;
use dl_agent_pda_sync::capture::{CaptureSource, SqlCaptureRunner};
use dl_agent_pda_sync::config::codes;
use dl_agent_pda_sync::contracts::mapping::RawValue;
use dl_agent_pda_sync::outbox::{BlobEnqueueResult, CaptureStatus};
use dl_agent_pda_sync::reporting::{Level, Logger, LoggerConfig, MemorySink};

fn logged_runner(site: &Arc<FakeVendorSource>) -> (SqlCaptureRunner, Arc<MemorySink>) {
    let sink = Arc::new(MemorySink::default());
    let log = Logger::new(LoggerConfig {
        minimum: Level::Verbose,
        sinks: vec![(sink.clone(), Level::Verbose)],
        ..LoggerConfig::default()
    });
    let s = site.clone();
    let runner = runner_logged(
        Arc::new(move || Ok(s.clone() as Arc<dyn CaptureSource>)),
        one_state(),
        Arc::new(RecordingBlobStore::new(BlobEnqueueResult::Queued)),
        None,
        &log,
    );
    (runner, sink)
}

fn recipe_line(id: i32, code: &str) -> dl_agent_pda_sync::capture::VendorRow {
    row(&[
        ("rID", RawValue::I32(id)),
        ("RecipeCode", RawValue::String(code.into())),
        ("ICode", RawValue::String("I1".into())),
        ("IQty", dec("1.5")),
    ])
}

fn skip_lines(sink: &MemorySink, level: Level) -> Vec<String> {
    sink.messages_at(level)
        .into_iter()
        .filter(|m| m.contains(codes::CAPTURE_TABLE_SKIPPED))
        .collect()
}

#[test]
fn recipe_dtl_without_rid_is_skipped_and_the_module_stays_healthy() {
    let site = site();
    site.add("RecipeDtl", vec![recipe_line(1, "R1")]);
    site.schema_broken.lock().unwrap().push("RecipeDtl".into());
    let queue = Arc::new(MemoryBatchStore::default());
    let (runner, sink) = logged_runner(&site);

    let run = RunningCapture::start(
        &runner,
        queue.clone(),
        Arc::new(FakeRuntimeConfig::new(fast_config())),
    );
    run.until(
        || !skip_lines(&sink, Level::Warning).is_empty(),
        "RecipeDtl skip logged",
    );
    run.until(
        || queue.rows("Invoice").len() == 2 && queue.rows("DefRVCList").len() == 1,
        "the other tables captured",
    );
    // Several passes after the skip: the module never turns degraded.
    for _ in 0..10 {
        assert_eq!(runner.capture_error(), None, "no SQL_SCHEMA_MISMATCH");
        std::thread::sleep(Duration::from_millis(30));
    }
    run.stop();

    assert!(queue.rows("RecipeDtl").is_empty());
    assert!(
        skip_lines(&sink, Level::Warning)
            .iter()
            .all(|m| m.contains("RecipeDtl")),
        "only RecipeDtl is skipped"
    );
    assert!(
        sink.messages_at(Level::Error).is_empty(),
        "no error-level event, so no new error fingerprint: {:?}",
        sink.messages_at(Level::Error)
    );
}

#[test]
fn a_core_table_schema_fault_still_marks_the_module() {
    let site = site();
    site.schema_broken.lock().unwrap().push("DefRVCList".into());
    let queue = Arc::new(MemoryBatchStore::default());
    let (runner, sink) = logged_runner(&site);

    let run = RunningCapture::start(
        &runner,
        queue.clone(),
        Arc::new(FakeRuntimeConfig::new(fast_config())),
    );
    run.until(
        || runner.capture_error().as_deref() == Some(codes::SQL_SCHEMA_MISMATCH),
        "SQL_SCHEMA_MISMATCH for a core table",
    );
    run.until(
        || queue.rows("Invoice").len() == 2,
        "the ledger still captured",
    );
    run.stop();
    assert!(!skip_lines(&sink, Level::Error).is_empty());
}

#[test]
fn recipe_dtl_without_rid_is_captured_on_its_site_columns() {
    // RT-2416: An Lâm (1.4.28) has no RecipeDtl.rID; the scan ordered by [rID] (SQL 207) and
    // the table was skipped every cycle. It is now keyed on the columns the site has.
    let site = site();
    let line = |code: &str, item: &str| {
        row(&[
            ("RecipeCode", RawValue::String(code.into())),
            ("ICode", RawValue::String(item.into())),
            ("IQty", dec("1.5")),
        ])
    };
    site.add("RecipeDtl", vec![line("R1", "I1"), line("R1", "I2")]);
    let queue = Arc::new(MemoryBatchStore::default());
    let (runner, sink) = logged_runner(&site);

    let run = RunningCapture::start(
        &runner,
        queue.clone(),
        Arc::new(FakeRuntimeConfig::new(fast_config())),
    );
    run.until(|| queue.rows("RecipeDtl").len() == 2, "RecipeDtl captured");
    run.stop();
    assert_eq!(keys(&queue.batches(), "RecipeDtl", "ICode"), ["I1", "I2"]);
    assert_eq!(runner.capture_error(), None);
    assert!(
        skip_lines(&sink, Level::Warning).is_empty(),
        "no SQL 207 skip"
    );
    assert!(skip_lines(&sink, Level::Error).is_empty());
}

#[test]
fn recipe_dtl_with_rid_is_captured_as_before() {
    let site = site();
    site.add(
        "RecipeDtl",
        vec![recipe_line(1, "R1"), recipe_line(2, "R2")],
    );
    let queue = Arc::new(MemoryBatchStore::default());
    let (runner, sink) = logged_runner(&site);

    let run = RunningCapture::start(
        &runner,
        queue.clone(),
        Arc::new(FakeRuntimeConfig::new(fast_config())),
    );
    run.until(|| queue.rows("RecipeDtl").len() == 2, "RecipeDtl captured");
    run.stop();
    assert_eq!(keys(&queue.batches(), "RecipeDtl", "rID"), ["1", "2"]);
    assert_eq!(runner.capture_error(), None);
    assert!(skip_lines(&sink, Level::Warning).is_empty());
    assert!(skip_lines(&sink, Level::Error).is_empty());
}
