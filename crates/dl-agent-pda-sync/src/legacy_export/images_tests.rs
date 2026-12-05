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
