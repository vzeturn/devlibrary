//! The image step of a legacy migration (RT-1930): runs [`image_sync::migrate`] after the cloud commit, reports counts as a
//! site event and as progress (n/N in the heartbeat), and leaves the marker `images_done` only when every reference verified.
//! A run that stopped early is finished by the auto loop; the steps are idempotent.

use std::path::{Path, PathBuf};

use dl_json::Map;

use super::auto::auto_dir;
use super::events::RunEvents;
use super::image_sync::{ImageReport, ImageUploader, migrate};
use super::images::ImageInventory;
use super::progress::{Progress, stage, write};
use crate::contracts::wire::site_event_levels;
use crate::reporting::{Logger, Value};
use crate::util::ctx::Ctx;

/// `<data dir>/legacy-auto/images_done`.
pub fn marker(work_dir: &Path) -> PathBuf {
    auto_dir(work_dir).join("images_done")
}

fn event(events: &RunEvents, r: &ImageReport) {
    let n = |v: usize| i64::try_from(v).unwrap_or(i64::MAX);
    let w = |v: u64| i64::try_from(v).unwrap_or(i64::MAX);
    let mut d = Map::new();
    d.insert("total", w(r.total));
    d.insert("already", w(r.already));
    d.insert("uploaded", w(r.uploaded));
    d.insert("kept_other_image", n(r.kept.len()));
    d.insert("no_menu_item", n(r.no_item.len()));
    d.insert("broken", n(r.broken.len()));
    d.insert("verified_bytes", w(r.verified_bytes));
    d.insert("skipped_other_folders", w(r.skipped.other_folders));
    d.insert("skipped_unsupported", w(r.skipped.unsupported));
    d.insert("skipped_too_large", w(r.skipped.too_large));
    d.insert("skipped_bad_code", w(r.skipped.bad_code));
    d.insert("skipped_duplicate_code", w(r.skipped.duplicate_code));
    events.export(
        site_event_levels::INFO,
        "LEGACY_IMAGES_MIGRATED",
        &format!(
            "{} of {} item images verified in the cloud",
            r.already + r.uploaded,
            r.total
        ),
        d,
    );
}

fn save(work: &Path, p: &Progress, log: &Logger) {
    if let Err(e) = write(work, p) {
        log.warn(
            "The legacy progress file could not be written ({Kind})",
            &[Value::from(format!("{:?}", e.kind()))],
        );
    }
}

/// Runs the image step and records the result. Returns whether every reference verified.
pub fn run(
    uploader: &dyn ImageUploader,
    work: &Path,
    events: &RunEvents,
    log: &Logger,
    inv: &ImageInventory,
    ctx: &Ctx,
) -> bool {
    let mut last = Progress {
        stage: stage::IMAGES.to_owned(),
        state: "running".to_owned(),
        ..Progress::default()
    };
    save(work, &last, log);
    let mut on_progress = |done: u64, total: u64, bytes: u64, bytes_total: u64| {
        last.images_done = done;
        last.images_total = total;
        last.images_bytes_done = bytes;
        last.images_bytes_total = bytes_total;
        save(work, &last, log);
    };
    let result = migrate(uploader, inv, ctx, &mut on_progress);
    match result {
        Ok(r) => {
            event(events, &r);
            let ok = r.complete();
            last.state = if ok { "done" } else { "partial" }.to_owned();
            if !ok {
                last.code = crate::config::codes::LEGACY_IMAGES_FAILED.to_owned();
            }
            save(work, &last, log);
            if ok && let Err(e) = std::fs::write(marker(work), b"verified") {
                log.warn(
                    "The images marker could not be written ({Kind})",
                    &[Value::from(format!("{:?}", e.kind()))],
                );
            }
            ok
        }
        Err(e) => {
            events.failed(&e);
            last.state = "partial".to_owned();
            last.code = e.code.clone();
            save(work, &last, log);
            false
        }
    }
}
