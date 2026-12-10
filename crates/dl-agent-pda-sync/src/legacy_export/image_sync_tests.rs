use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Mutex;

use super::image_sync::{ImageItem, ImageUploader, PutAnswer, VerifyAnswer, candidates, migrate};
use super::images::inventory;
use super::sources::Result;
use crate::util::ctx::Ctx;

fn site() -> PathBuf {
    let p = std::env::temp_dir()
        .join("pda-legacy-imgsync-unit")
        .join(dl_uuid::Uuid::new_v4().simple().to_string());
    std::fs::create_dir_all(p.join("ItemImages")).unwrap();
    p
}

fn put(root: &std::path::Path, rel: &str, bytes: &[u8]) {
    let f = root.join(rel);
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    std::fs::write(f, bytes).unwrap();
}

/// A cloud in memory: the menu rows it knows and the image each holds.
#[derive(Default)]
struct Cloud {
    menu: Mutex<BTreeSet<String>>,
    images: Mutex<BTreeMap<String, (String, u64)>>,
    puts: Mutex<Vec<String>>,
    /// Stores the wrong bytes for these codes (a broken reference).
    corrupt: Mutex<BTreeSet<String>>,
}

impl Cloud {
    fn with(items: &[&str]) -> Cloud {
        let c = Cloud::default();
        *c.menu.lock().unwrap() = items.iter().map(|s| (*s).to_owned()).collect();
        c
    }
}

impl ImageUploader for Cloud {
    fn put(&self, i: &ImageItem, _ctx: &Ctx) -> Result<PutAnswer> {
        self.puts.lock().unwrap().push(i.code.clone());
        if !self.menu.lock().unwrap().contains(&i.code) {
            return Ok(PutAnswer::default());
        }
        let mut images = self.images.lock().unwrap();
        match images.get(&i.code) {
            Some((sha, _)) if *sha == i.sha256 => Ok(PutAnswer {
                item_found: true,
                unchanged: 1,
                ..PutAnswer::default()
            }),
            Some(_) => Ok(PutAnswer {
                item_found: true,
                kept: 1,
                ..PutAnswer::default()
            }),
            None => {
                let sha = if self.corrupt.lock().unwrap().contains(&i.code) {
                    "0".repeat(64)
                } else {
                    i.sha256.clone()
                };
                images.insert(i.code.clone(), (sha, i.bytes));
                Ok(PutAnswer {
                    item_found: true,
                    applied: 1,
                    ..PutAnswer::default()
                })
            }
        }
    }

    fn verify(&self, items: &[ImageItem], _ctx: &Ctx) -> Result<VerifyAnswer> {
        let menu = self.menu.lock().unwrap();
        let images = self.images.lock().unwrap();
        let mut a = VerifyAnswer {
            checked: items.len() as u32,
            ..VerifyAnswer::default()
        };
        for i in items {
            if !menu.contains(&i.code) {
                a.no_item.push(i.code.clone());
            } else {
                match images.get(&i.code) {
                    None => a.no_image.push(i.code.clone()),
                    Some((sha, b)) if *sha != i.sha256 || *b != i.bytes => {
                        a.mismatch.push(i.code.clone())
                    }
                    Some(_) => {}
                }
            }
        }
        Ok(a)
    }
}

fn run(root: &std::path::Path, cloud: &Cloud) -> (super::image_sync::ImageReport, Vec<(u64, u64)>) {
    let inv = inventory(root);
    let mut ticks = Vec::new();
    let r = migrate(cloud, &inv, &Ctx::background(), &mut |d, t, _, _| {
        ticks.push((d, t))
    })
    .unwrap();
    (r, ticks)
}

#[test]
fn only_item_images_of_a_cloud_type_and_size_with_an_item_code_name_are_candidates() {
    let root = site();
    put(&root, "ItemImages/PHO.jpg", b"\xFF\xD8\xFFa");
    put(&root, "ItemImages/COLA.PNG", b"b");
    put(&root, "ItemImages/old.gif", b"c");
    put(&root, "ItemImages/sub/TEA.webp", b"d");
    put(&root, "ItemImages/has space.jpg", b"e");
    put(&root, "ItemImages/PHO.png", b"f");
    put(&root, "ComboImages/C1.jpg", b"g");
    put(&root, "BillImage/logo.png", b"h");
    let (items, s) = candidates(&inventory(&root));
    let codes: Vec<&str> = items.iter().map(|i| i.code.as_str()).collect();
    assert_eq!(codes, ["COLA", "PHO", "TEA"]);
    assert_eq!(
        (
            s.other_folders,
            s.unsupported,
            s.bad_code,
            s.duplicate_code,
            s.too_large
        ),
        (2, 1, 1, 1, 0)
    );
}

#[test]
fn a_first_run_uploads_verifies_and_reports_n_of_n() {
    let root = site();
    put(&root, "ItemImages/A.jpg", b"aaaa");
    put(&root, "ItemImages/B.jpg", b"bbbbbb");
    let cloud = Cloud::with(&["A", "B"]);
    let (r, ticks) = run(&root, &cloud);
    assert_eq!(
        (
            r.total,
            r.already,
            r.uploaded,
            r.total_bytes,
            r.verified_bytes
        ),
        (2, 0, 2, 10, 10)
    );
    assert!(r.complete() && r.kept.is_empty() && r.no_item.is_empty());
    assert_eq!(ticks, [(1, 2), (2, 2)]);
}

#[test]
fn a_second_run_copies_nothing_and_a_new_file_copies_only_itself() {
    let root = site();
    put(&root, "ItemImages/A.jpg", b"aaaa");
    let cloud = Cloud::with(&["A", "B"]);
    run(&root, &cloud);
    assert_eq!(cloud.puts.lock().unwrap().len(), 1);

    let (again, _) = run(&root, &cloud);
    assert_eq!((again.already, again.uploaded), (1, 0));
    assert_eq!(
        cloud.puts.lock().unwrap().len(),
        1,
        "no upload for an image the cloud already holds"
    );

    put(&root, "ItemImages/B.jpg", b"bb");
    let (third, _) = run(&root, &cloud);
    assert_eq!((third.already, third.uploaded), (1, 1));
    assert_eq!(*cloud.puts.lock().unwrap(), ["A", "B"]);
}

#[test]
fn a_changed_file_is_kept_apart_not_overwritten_and_an_unknown_item_is_listed() {
    let root = site();
    put(&root, "ItemImages/A.jpg", b"aaaa");
    put(&root, "ItemImages/GHOST.jpg", b"gg");
    let cloud = Cloud::with(&["A"]);
    run(&root, &cloud);
    put(&root, "ItemImages/A.jpg", b"changed!");
    let (r, _) = run(&root, &cloud);
    assert_eq!(r.kept, ["A"]);
    assert_eq!(r.no_item, ["GHOST"]);
    assert!(
        r.complete(),
        "kept and unknown items are listed, they are not broken references"
    );
}

#[test]
fn an_image_that_reads_back_different_is_a_broken_reference() {
    let root = site();
    put(&root, "ItemImages/A.jpg", b"aaaa");
    put(&root, "ItemImages/B.jpg", b"bbbb");
    let cloud = Cloud::with(&["A", "B"]);
    cloud.corrupt.lock().unwrap().insert("B".into());
    let (r, _) = run(&root, &cloud);
    assert_eq!(r.broken, ["B"]);
    assert!(!r.complete());
    assert_eq!(r.uploaded, 1);
}

#[test]
fn a_site_without_images_reports_nothing_to_do() {
    let (r, ticks) = run(&site(), &Cloud::with(&[]));
    assert_eq!((r.total, r.uploaded), (0, 0));
    assert!(r.complete() && ticks.is_empty());
}

#[test]
fn item_photos_under_wwwroot_are_candidates_like_the_ones_beside_it() {
    let root = site();
    put(&root, "wwwroot/ItemImages/W1.jpg", b"one");
    put(&root, "wwwroot/css/logo.png", b"nope");
    let (items, skipped) = candidates(&inventory(&root));
    assert_eq!(
        items.iter().map(|i| i.code.as_str()).collect::<Vec<_>>(),
        vec!["W1"]
    );
    assert_eq!(skipped.other_folders, 0);
}
