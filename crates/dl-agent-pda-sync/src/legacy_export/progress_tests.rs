use super::progress::{Progress, metrics, stage, write};

fn data_dir() -> std::path::PathBuf {
    let d = std::env::temp_dir()
        .join("pda-legacy-progress-unit")
        .join(dl_uuid::Uuid::new_v4().simple().to_string());
    std::fs::create_dir_all(d.join("legacy-export")).unwrap();
    d
}

#[test]
fn the_progress_file_becomes_heartbeat_metrics_with_image_n_of_n() {
    let d = data_dir();
    let p = Progress {
        stage: stage::IMAGES.into(),
        state: "running".into(),
        images_done: 40,
        images_total: 120,
        images_bytes_done: 4000,
        images_bytes_total: 12000,
        ..Progress::default()
    };
    write(&d.join("legacy-export"), &p).unwrap();
    let m: std::collections::BTreeMap<String, String> = metrics(&d)
        .into_iter()
        .map(|(k, v)| (k, v.to_string()))
        .collect();
    assert_eq!(m["legacy_stage"], "\"images\"");
    assert_eq!(m["legacy_state"], "\"running\"");
    assert_eq!(
        (
            m["legacy_images_done"].as_str(),
            m["legacy_images_total"].as_str()
        ),
        ("40", "120")
    );
    assert_eq!(m["legacy_images_bytes_total"], "12000");
}

#[test]
fn no_migration_means_no_metrics_and_a_broken_file_is_an_error_metric_not_zeros() {
    let d = data_dir();
    assert!(metrics(&d).is_empty());
    std::fs::create_dir_all(d.join("legacy-auto")).unwrap();
    std::fs::write(d.join("legacy-auto").join("progress.json"), b"{not json").unwrap();
    let m = metrics(&d);
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].0, "legacy_progress_error");
}
