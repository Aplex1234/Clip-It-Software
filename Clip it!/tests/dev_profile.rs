#![cfg(all(feature = "dev-build", not(feature = "local-test")))]

use clip_it::core::{clips, config, updater::Updater, version, winutil};
use std::fs;

#[test]
fn dev_uses_installed_library_without_taking_over_updates() {
    let root = tempfile::tempdir().unwrap();
    let profile = root.path().join("Clip it!");
    fs::create_dir(&profile).unwrap();
    std::env::set_var("APPDATA", root.path());
    assert_eq!(version::data_dir(), profile);
    assert_eq!(winutil::MUTEX_NAME, "ClipItRunning");
    assert!(!Updater::supported());

    let folder = root.path().join("Existing clips");
    fs::create_dir(&folder).unwrap();
    let file = folder.join("existing.wav");
    fs::write(&file, b"test").unwrap();
    fs::write(
        profile.join("settings.json"),
        serde_json::json!({"audio_clips_folder": folder, "check_updates": true}).to_string(),
    )
    .unwrap();
    fs::write(
        profile.join("history.json"),
        serde_json::json!([{"file": file, "time": "2026-01-01T00:00:00", "status": "saved", "favorite": true}]).to_string(),
    ).unwrap();
    let (settings, loaded) = config::load();
    assert!(loaded && settings.check_updates);
    assert_eq!(config::audio_clips_folder(&settings), folder);
    let history = clips::load_history();
    assert!(history[0].favorite);
    assert_eq!(history[0].file, file.to_string_lossy());
}
