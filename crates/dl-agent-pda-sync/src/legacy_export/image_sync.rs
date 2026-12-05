//! The IIS item images to the cloud (RT-1930, owner 05/12: images are handled completely).
//!
//! Which files: the `ItemImages` folder of the old site (`<item code>.<ext>`, the layout of `POST /api/media/items/{code}`).
//! The other image folders (`ComboImages`, `BillImage`, ...) have no cloud home and are only counted, as are files of a type
//! or size the cloud menu does not take, or a name that is no item code.
//!
//! Steps, each safe to run again (nothing is copied twice):
//! 1. verify every candidate in the cloud; the ones that already match (count, bytes, SHA-256) are done;
//! 2. upload the rest one by one (the cloud never overwrites a different image and says so);
//! 3. verify what was uploaded. Anything that does not match is a broken reference and fails the step.
//!
//! The old files are only read. A site_sync tenant is refused by the cloud: its images come through the live blob sync.

use std::collections::BTreeSet;
use std::path::PathBuf;

use super::images::{ImageEntry, ImageInventory};
use super::sources::Result;
use crate::util::ctx::Ctx;

/// File types the cloud menu stores (the same three as its upload endpoint).
pub const CLOUD_EXTS: &[&str] = &["jpg", "jpeg", "png", "webp"];
/// Largest image the cloud takes.
pub const MAX_BYTES: u64 = 4 * 1024 * 1024;
/// Items per verify call (the cloud's limit).
pub const VERIFY_BATCH: usize = 200;
/// The folder whose files are item images.
pub const ITEM_DIR: &str = "ItemImages";

/// One image to put in the cloud.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageItem {
    /// The item code (file name without extension).
    pub code: String,
    /// SHA-256 of the file.
    pub sha256: String,
    /// Size of the file.
    pub bytes: u64,
    /// Where the file is.
    pub path: PathBuf,
}

/// The cloud's answer to one upload.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PutAnswer {
    /// False: no menu row has this item code.
    pub item_found: bool,
    /// Outlet rows that got the image.
    pub applied: u32,
    /// Outlet rows that already held exactly these bytes.
    pub unchanged: u32,
    /// Outlet rows that hold another image (left as they are).
    pub kept: u32,
}

/// The cloud's answer to a verify batch: item codes only.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VerifyAnswer {
    /// Items asked about.
    pub checked: u32,
    /// Codes with no menu row.
    pub no_item: Vec<String>,
    /// Codes with a menu row but no image.
    pub no_image: Vec<String>,
    /// Codes whose stored bytes differ.
    pub mismatch: Vec<String>,
}

/// The image calls to the cloud; the production one is signed with the agent key, tests fake it.
pub trait ImageUploader: Send + Sync {
    /// Stores one image.
    fn put(&self, item: &ImageItem, ctx: &Ctx) -> Result<PutAnswer>;
    /// Compares what the cloud holds with these items.
    fn verify(&self, items: &[ImageItem], ctx: &Ctx) -> Result<VerifyAnswer>;
}

/// Why a file is not a candidate; counts only.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Skipped {
    /// Files in the other image folders.
    pub other_folders: u64,
    /// Not jpeg, png or webp.
    pub unsupported: u64,
    /// Over [`MAX_BYTES`].
    pub too_large: u64,
    /// A name that is no item code.
    pub bad_code: u64,
    /// A second file for a code already taken.
    pub duplicate_code: u64,
}

/// What a run did; names are item codes, never paths or content.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImageReport {
    /// Candidates.
    pub total: u64,
    /// Total size of the candidates.
    pub total_bytes: u64,
    /// Already in the cloud, identical, before this run.
    pub already: u64,
    /// Uploaded now (applied or already identical).
    pub uploaded: u64,
    /// Codes whose cloud image differs and was kept.
    pub kept: Vec<String>,
    /// Codes with no menu row in the cloud.
    pub no_item: Vec<String>,
    /// Codes that did not read back identical after the upload: the broken references.
    pub broken: Vec<String>,
    /// Bytes verified identical in the cloud.
    pub verified_bytes: u64,
    /// Files that are not candidates.
    pub skipped: Skipped,
}

impl ImageReport {
    /// True when no reference is broken.
    pub fn complete(&self) -> bool {
        self.broken.is_empty()
    }
}

fn code_of(e: &ImageEntry) -> Option<(String, String)> {
    let name = e.rel.rsplit('/').next()?;
    let (stem, ext) = name.rsplit_once('.')?;
    Some((stem.to_owned(), ext.to_ascii_lowercase()))
}

fn is_item_code(c: &str) -> bool {
    !c.is_empty()
        && c.len() <= 64
        && c.chars()
            .all(|ch| ch > ' ' && ch < '\u{7f}' && !matches!(ch, '/' | '\\' | '?' | '#' | '%'))
}

/// The files that become cloud images, and the counts of those that do not.
pub fn candidates(inv: &ImageInventory) -> (Vec<ImageItem>, Skipped) {
    let mut skipped = Skipped::default();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for e in &inv.entries {
        let mut dirs = e.rel.split('/');
        let mut first = dirs.next();
        if first.is_some_and(|d| d.eq_ignore_ascii_case("wwwroot")) {
            first = dirs.next();
        }
        let in_item_dir = first.is_some_and(|d| d.eq_ignore_ascii_case(ITEM_DIR));
        if !in_item_dir {
            skipped.other_folders += 1;
            continue;
        }
        let Some((code, ext)) = code_of(e) else {
            skipped.bad_code += 1;
            continue;
        };
        if !CLOUD_EXTS.contains(&ext.as_str()) {
            skipped.unsupported += 1;
        } else if e.bytes > MAX_BYTES || e.bytes == 0 {
            skipped.too_large += 1;
        } else if !is_item_code(&code) {
            skipped.bad_code += 1;
        } else if !seen.insert(code.clone()) {
            skipped.duplicate_code += 1;
        } else {
            out.push(ImageItem {
                code,
                sha256: e.sha256.clone(),
                bytes: e.bytes,
                path: e.path.clone(),
            });
        }
    }
    (out, skipped)
}

/// Runs the three steps for the images of `inv`. `on_progress(done, total, bytes_done, bytes_total)` is called after each
/// handled image. A transport or cloud failure stops with an error (the next run continues where this one stopped);
/// broken references are in the report ([`ImageReport::complete`]), not an error here.
pub fn migrate(
    up: &dyn ImageUploader,
    inv: &ImageInventory,
    ctx: &Ctx,
    on_progress: &mut dyn FnMut(u64, u64, u64, u64),
) -> Result<ImageReport> {
    let (items, skipped) = candidates(inv);
    let mut r = ImageReport {
        total: items.len() as u64,
        total_bytes: items.iter().map(|i| i.bytes).sum(),
        skipped,
        ..ImageReport::default()
    };
    let (mut done, mut done_bytes) = (0u64, 0u64);
    let mut tick = |n: u64, b: u64, r: &ImageReport, f: &mut dyn FnMut(u64, u64, u64, u64)| {
        done += n;
        done_bytes += b;
        f(done, r.total, done_bytes, r.total_bytes);
    };

    // 1. what the cloud already holds, identical
    let mut todo: Vec<&ImageItem> = Vec::new();
    for batch in items.chunks(VERIFY_BATCH) {
        let a = up.verify(batch, ctx)?;
        let bad: BTreeSet<&str> = a
            .no_item
            .iter()
            .chain(&a.no_image)
            .chain(&a.mismatch)
            .map(String::as_str)
            .collect();
        for i in batch {
            if bad.contains(i.code.as_str()) {
                todo.push(i);
            } else {
                r.already += 1;
                r.verified_bytes += i.bytes;
                tick(1, i.bytes, &r, on_progress);
            }
        }
    }

    // 2. the rest
    let mut uploaded: Vec<&ImageItem> = Vec::new();
    for i in todo {
        let a = up.put(i, ctx)?;
        if !a.item_found {
            r.no_item.push(i.code.clone());
        } else if a.applied == 0 && a.unchanged == 0 {
            r.kept.push(i.code.clone());
        } else {
            uploaded.push(i);
        }
        tick(1, i.bytes, &r, on_progress);
    }

    // 3. read back what was uploaded
    for batch in uploaded.chunks(VERIFY_BATCH) {
        let owned: Vec<ImageItem> = batch.iter().map(|i| (*i).clone()).collect();
        let a = up.verify(&owned, ctx)?;
        let bad: BTreeSet<&str> = a
            .no_item
            .iter()
            .chain(&a.no_image)
            .chain(&a.mismatch)
            .map(String::as_str)
            .collect();
        for i in batch {
            if bad.contains(i.code.as_str()) {
                r.broken.push(i.code.clone());
            } else {
                r.uploaded += 1;
                r.verified_bytes += i.bytes;
            }
        }
    }
    Ok(r)
}

/// An uploader that refuses: for a setup that has no cloud image endpoint (tests).
pub struct NoImageUploader;

fn not_configured() -> super::sources::ExportError {
    super::sources::ExportError::new(
        super::sources::stages::COMMIT,
        crate::config::codes::LEGACY_IMAGES_FAILED,
        "no image uploader is configured",
    )
}

impl ImageUploader for NoImageUploader {
    fn put(&self, _item: &ImageItem, _ctx: &Ctx) -> Result<PutAnswer> {
        Err(not_configured())
    }
    fn verify(&self, _items: &[ImageItem], _ctx: &Ctx) -> Result<VerifyAnswer> {
        Err(not_configured())
    }
}
