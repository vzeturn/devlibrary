use std::path::PathBuf;

use super::images::inventory;

fn tmp() -> PathBuf {
    let p = std::env::temp_dir()
        .join("pda-legacy-images-unit")
        .join(dl_uuid::Uuid::new_v4().simple().to_string());
    std::fs::create_dir_all(&p).unwrap();
    p
}

#[test]
fn the_image_folders_are_listed_with_size_and_hash_and_everything_else_is_ignored() {
    let t = tmp();
    std::fs::create_dir_all(t.join("ItemImages").join("sub")).unwrap();
    std::fs::create_dir_all(t.join("bin")).unwrap();
    std::fs::write(t.join("ItemImages").join("A1.JPG"), b"abc").unwrap();
    std::fs::write(t.join("ItemImages").join("sub").join("b.png"), b"de").unwrap();
    std::fs::write(t.join("ItemImages").join("notes.txt"), b"x").unwrap();
    std::fs::write(t.join("bin").join("x.png"), b"zz").unwrap();
    let i = inventory(&t);
    assert_eq!((i.files, i.bytes, i.unreadable), (2, 5, 0));
    let lines: Vec<&str> = i.manifest.lines().collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].starts_with("ItemImages/A1.JPG\t3\t"));
    assert!(lines[0].ends_with("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"));
    assert!(lines[1].starts_with("ItemImages/sub/b.png\t2\t"));
}

#[test]
fn a_missing_root_is_an_empty_inventory() {
    let i = inventory(&std::env::temp_dir().join("pda-no-such-site-root"));
    assert_eq!((i.files, i.bytes), (0, 0));
}

#[test]
fn an_aspnet_core_site_keeps_its_images_under_wwwroot() {
    // RT-1930 Awaken 05/12: the item photos of MM-PDA are in <site>\wwwroot\ItemImages, not <site>\ItemImages.
    let t = tmp();
    std::fs::create_dir_all(t.join("wwwroot").join("ItemImages")).unwrap();
    std::fs::create_dir_all(t.join("wwwroot").join("css")).unwrap();
    std::fs::write(t.join("wwwroot").join("ItemImages").join("A1.jpg"), b"abc").unwrap();
    std::fs::write(t.join("wwwroot").join("css").join("logo.png"), b"zz").unwrap();
    let i = inventory(&t);
    assert_eq!((i.files, i.bytes, i.unreadable), (1, 3, 0));
    assert!(i.manifest.starts_with("wwwroot/ItemImages/A1.jpg\t3\t"));
}

#[test]
fn the_wwwroot_folder_is_matched_without_case_and_a_site_root_that_is_wwwroot_itself_still_works() {
    let t = tmp();
    std::fs::create_dir_all(t.join("WWWRoot").join("itemimages")).unwrap();
    std::fs::write(t.join("WWWRoot").join("itemimages").join("B2.png"), b"de").unwrap();
    assert_eq!(inventory(&t).files, 1);
    assert_eq!(inventory(&t.join("WWWRoot")).files, 1);
}

#[test]
fn the_counts_say_which_folder_holds_the_files() {
    let t = tmp();
    std::fs::create_dir_all(t.join("wwwroot").join("ItemImages")).unwrap();
    std::fs::create_dir_all(t.join("Images")).unwrap();
    std::fs::write(t.join("wwwroot").join("ItemImages").join("A1.jpg"), b"abc").unwrap();
    std::fs::write(t.join("wwwroot").join("ItemImages").join("A2.jpg"), b"abc").unwrap();
    std::fs::write(t.join("Images").join("x.png"), b"de").unwrap();
    let i = inventory(&t);
    assert_eq!(
        i.by_folder,
        vec![
            ("Images".to_owned(), 1),
            ("wwwroot/ItemImages".to_owned(), 2)
        ]
    );
}
