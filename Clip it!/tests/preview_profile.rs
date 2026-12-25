#![cfg(feature = "preview-build")]
use clip_it::core::{config, updater::Updater, version, winutil};

#[test]
fn preview_keeps_real_data_and_public_updates_out() {
    let root = tempfile::tempdir().unwrap();
    std::env::set_var("APPDATA", root.path());
    let preview = root.path().join("Clip it! Preview");
    assert_eq!(version::data_dir(), preview);
    assert_eq!(version::APP_ID, "ClipIt.Preview");
    assert_eq!(winutil::MUTEX_NAME, "ClipItRunning");
    assert!(!Updater::supported());
    assert_eq!(config::default_audio_clips_folder(), preview.join("Clips"));
    std::fs::write(root.path().join("laugh_clipper_settings.json"), "{}").unwrap();
    assert!(!config::load_in(&preview).1);
}
