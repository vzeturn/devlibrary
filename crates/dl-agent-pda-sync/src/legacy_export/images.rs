//! Inventory of the images the old IIS site serves (RT-1930, owner 05/12: images must be handled
//! completely when migrating from the IIS version).
//!
//! Read-only: the agent walks the image folders of the site root and lists each file with its size and
//! SHA-256. Counts and total bytes go to a site event (no names, no content); the full list
//! (relative path, bytes, sha256) is written next to the verified backup as `images.manifest`, so a
//! later copy to the cloud can be checked file by file against it.
//!
//! An ASP.NET Core site (MM-PDA) serves static files from `<site>\wwwroot`, and its upload endpoint writes
//! `wwwroot\ItemImages\<code>.<ext>`; the folders are looked for in the site root and in its `wwwroot` (Awaken, 05/12:
//! 213 photos there, none in the root, so the root-only walk found 0). The images of the legacy SQL schema
//! (`Pda_LegacyItemImage`) are archived by the bundle today: the cloud has no home for them yet.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use dl_json::Map;

use super::backup::sha256_file;
use super::events::RunEvents;
use crate::contracts::wire::site_event_levels;

/// Folders of the site root that hold images (matched without case).
pub const IMAGE_DIRS: &[&str] = &[
    "ItemImages",
    "ComboImages",
    "BillImage",
    "Images",
    "Content",
    "Uploads",
    "Media",
];
/// Image file extensions (without case).
pub const IMAGE_EXTS: &[&str] = &["jpg", "jpeg", "png", "webp", "gif", "svg", "bmp"];
/// Deepest folder level walked below an image folder.
const MAX_DEPTH: usize = 6;

/// One image file found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageEntry {
    /// Path relative to the site root, with `/`.
    pub rel: String,
    /// Where the file is.
    pub path: PathBuf,
    /// Its size.
    pub bytes: u64,
    /// Lowercase hex SHA-256.
    pub sha256: String,
}

/// What the walk found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ImageInventory {
    /// Every readable file, sorted by relative path.
    pub entries: Vec<ImageEntry>,
    /// Image files.
    pub files: u64,
    /// Their total size in bytes.
    pub bytes: u64,
    /// `relative path<TAB>bytes<TAB>sha256` per file, sorted by path.
    pub manifest: String,
    /// Files that could not be read (named in the manifest as `UNREADABLE`).
    pub unreadable: u64,
    /// Readable files per image folder (`wwwroot/ItemImages`, `Images`, ...), sorted by folder: where the photos are.
    pub by_folder: Vec<(String, u64)>,
}

/// The image folder of a relative path: `wwwroot/ItemImages` or `Images`.
fn folder_of(rel: &str) -> String {
    let mut parts = rel.split('/');
    let first = parts.next().unwrap_or("");
    if first.eq_ignore_ascii_case("wwwroot") {
        format!("{first}/{}", parts.next().unwrap_or(""))
    } else {
        first.to_owned()
    }
}

fn is_image(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| IMAGE_EXTS.iter().any(|x| x.eq_ignore_ascii_case(e)))
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for e in read.flatten() {
        let p = e.path();
        if p.is_dir() && depth < MAX_DEPTH {
            walk(&p, depth + 1, out);
        } else if p.is_file() && is_image(&p) {
            out.push(p);
        }
    }
}

/// The site event of an inventory: counts and bytes only.
pub fn report(events: &RunEvents, inv: &ImageInventory) {
    let mut d = Map::new();
    d.insert("files", i64::try_from(inv.files).unwrap_or(i64::MAX));
    d.insert("bytes", i64::try_from(inv.bytes).unwrap_or(i64::MAX));
    d.insert(
        "unreadable",
        i64::try_from(inv.unreadable).unwrap_or(i64::MAX),
    );
    let folders: Vec<String> = inv
        .by_folder
        .iter()
        .map(|(f, n)| format!("{f}={n}"))
        .collect();
    d.insert("folders", folders.join(","));
    events.export(
        site_event_levels::INFO,
        "LEGACY_IMAGES_INVENTORY",
        &format!("{} image files, {} bytes", inv.files, inv.bytes),
        d,
    );
}

/// The image folders directly inside `dir`.
fn image_dirs_in(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(read) = std::fs::read_dir(dir) {
        for e in read.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if e.path().is_dir() && IMAGE_DIRS.iter().any(|d| d.eq_ignore_ascii_case(&name)) {
                walk(&e.path(), 0, out);
            }
        }
    }
}

/// Walks the image folders under `site_root` and under its `wwwroot`; a missing root or folder is an empty inventory.
pub fn inventory(site_root: &Path) -> ImageInventory {
    let mut paths = Vec::new();
    image_dirs_in(site_root, &mut paths);
    if let Ok(read) = std::fs::read_dir(site_root) {
        for e in read.flatten() {
            if e.path().is_dir()
                && e.file_name()
                    .to_string_lossy()
                    .eq_ignore_ascii_case("wwwroot")
            {
                image_dirs_in(&e.path(), &mut paths);
            }
        }
    }
    paths.sort();
    let mut inv = ImageInventory::default();
    for p in paths {
        let rel = p
            .strip_prefix(site_root)
            .unwrap_or(&p)
            .to_string_lossy()
            .replace('\\', "/");
        match (std::fs::metadata(&p), sha256_file(&p)) {
            (Ok(m), Ok(sha)) => {
                inv.files += 1;
                inv.bytes += m.len();
                let folder = folder_of(&rel);
                match inv.by_folder.iter_mut().find(|(f, _)| *f == folder) {
                    Some((_, n)) => *n += 1,
                    None => inv.by_folder.push((folder, 1)),
                }
                let _ = writeln!(inv.manifest, "{rel}\t{}\t{sha}", m.len());
                inv.entries.push(ImageEntry {
                    rel,
                    path: p.clone(),
                    bytes: m.len(),
                    sha256: sha,
                });
            }
            _ => {
                inv.unreadable += 1;
                let _ = writeln!(inv.manifest, "{rel}\t-\tUNREADABLE");
            }
        }
    }
    inv.by_folder.sort();
    inv
}
