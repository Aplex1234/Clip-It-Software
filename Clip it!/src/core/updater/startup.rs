//! Cross-launch handoff. A download can only be applied before the controller starts.
use super::*;
use std::os::windows::fs::OpenOptionsExt;
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};

const PENDING: &str = "pending-update.dat";
const ATTEMPT: &str = "startup-attempt.dat";
const FAILURE: &str = "last-failure.txt";
const LOCK: &str = "startup-install.lock";
const STARTUP_HEALTH_ENV: &str = "CLIP_STARTUP_HEALTH";
static SENT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The update helper is still waiting to hear that this version started.
pub fn update_unconfirmed() -> bool {
    std::env::var_os(STARTUP_HEALTH_ENV).is_some_and(|p| !p.is_empty())
        && !SENT.load(std::sync::atomic::Ordering::Acquire)
}

/// Notify a waiting startup-update helper that this process finished initializing
/// and reached a healthy running state so its recovery backup can be cleaned up.
/// Safe to call again: a tray start reports before the window exists, then the window
/// opens after the helper has already cleaned up.
pub fn signal_healthy_startup() {
    if SENT.load(std::sync::atomic::Ordering::Acquire) {
        return;
    }
    let Some(path) = std::env::var_os(STARTUP_HEALTH_ENV).filter(|p| !p.is_empty()) else {
        return;
    };
    let path = PathBuf::from(path);
    let tmp = path.with_extension("tmp");
    let result =
        fs::write(&tmp, version::VERSION).and_then(|_| winutil::replace_file_atomic(&tmp, &path));
    if let Err(err) = result {
        let _ = fs::remove_file(&tmp);
        log::warn!("Couldn't write startup health confirmation: {err}");
        return;
    }
    SENT.store(true, std::sync::atomic::Ordering::Release);
}

#[derive(Serialize, Deserialize)]
struct Receipt {
    info: ReleaseInfo,
    feed: UpdateFeedConfig,
    target: PathBuf,
}

// Protect the expected hash as well as the source and destination. Never execute
// a filename supplied by a loose JSON file in the downloads directory.
fn protect(data: &[u8], seal: bool) -> Result<Vec<u8>> {
    anyhow::ensure!(
        !data.is_empty() && data.len() <= 128 * 1024,
        "Invalid update receipt size"
    );
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    unsafe {
        if seal {
            CryptProtectData(
                &input,
                PCWSTR::null(),
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )?;
        } else {
            CryptUnprotectData(
                &input,
                None,
                None,
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )?;
        }
        anyhow::ensure!(!output.pbData.is_null(), "Empty update receipt");
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(output.pbData.cast())));
        Ok(bytes)
    }
}

fn read_receipt(path: &Path) -> Result<Receipt> {
    anyhow::ensure!(
        fs::metadata(path)?.len() <= 128 * 1024,
        "Invalid update receipt"
    );
    Ok(serde_json::from_slice(&protect(&fs::read(path)?, false)?)?)
}

fn save_receipt(dir: &Path, receipt: &Receipt) -> Result<bool> {
    // Never restart into a loop if this exact package failed. Manual retry stays available.
    if let Ok(previous) = read_receipt(&dir.join(ATTEMPT)) {
        if previous.info.sha256 == receipt.info.sha256 && previous.target == receipt.target {
            return Ok(false);
        }
    }
    let tmp = dir.join("pending-update.tmp");
    fs::write(&tmp, protect(&serde_json::to_vec(receipt)?, true)?)?;
    winutil::replace_file_atomic(&tmp, &dir.join(PENDING))?;
    Ok(true)
}

pub(super) fn remember(info: &ReleaseInfo, feed: &UpdateFeedConfig) -> bool {
    let result = (|| -> Result<bool> {
        let target = std::env::current_exe()?;
        if info.is_installer != is_inno_setup_install() {
            return Ok(false); // Changing installation type requires an explicit manual restart.
        }
        save_receipt(
            &staging_dir(),
            &Receipt {
                info: info.clone(),
                feed: feed.clone(),
                target,
            },
        )
    })();
    result.unwrap_or_else(|e| {
        failure("saving verified download", &info.version, &e.to_string());
        false
    })
}

pub fn failure(stage: &str, target: &str, message: &str) {
    let dir = staging_dir();
    let _ = fs::create_dir_all(&dir);
    let mut detail: String = message
        .split_whitespace()
        .map(|s| if s.contains("://") { "[URL]" } else { s })
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(400)
        .collect();
    if let Ok(user) = std::env::var("USERPROFILE") {
        if !user.is_empty() {
            detail = detail.replace(&user, "%USERPROFILE%");
        }
    }
    let text = format!(
        "{} | v{} -> {} | {} | {}",
        chrono::Local::now().to_rfc3339(),
        version::VERSION,
        target,
        stage,
        detail
    );
    log::warn!("Update failure: {text}");
    let _ = fs::write(dir.join(FAILURE), text);
}

fn note(file: &str, message: &str) {
    let dir = staging_dir();
    let _ = fs::create_dir_all(&dir);
    let _ = fs::write(
        dir.join(file),
        format!("{} | {message}", chrono::Local::now().to_rfc3339()),
    );
}

pub fn record_check(result: &str) {
    note("last-check.txt", result);
}

pub fn record_install(target: &str) {
    note(
        "install-started.txt",
        &format!("v{} -> {target}", version::VERSION),
    );
}

pub fn confirm_install(applied: Option<&str>) {
    let pending = read_note("install-started.txt");
    if let Some((_, transition)) = pending.as_deref().and_then(|s| s.split_once(" | ")) {
        let target = transition.rsplit_once(" -> ").map_or("", |(_, v)| v);
        if parse_version(target) == parse_version(version::VERSION) {
            let _ = fs::remove_file(staging_dir().join("install-started.txt"));
            note("last-success.txt", transition);
            return;
        }
    }
    if let Some(v) = applied.filter(|v| parse_version(v) == parse_version(version::VERSION)) {
        note("last-success.txt", v);
    }
}

pub fn history() -> String {
    let get = |file| read_note(file).unwrap_or_else(|| "none recorded".into());
    format!(
        "  Last check: {}\n  Last confirmed install: {}\n  Last failure: {}",
        get("last-check.txt"),
        get("last-success.txt"),
        get(FAILURE)
    )
}

fn read_note(file: &str) -> Option<String> {
    let mut text = String::new();
    File::open(staging_dir().join(file))
        .ok()?
        .take(2048)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

fn locked(path: &Path) -> bool {
    File::options()
        .read(true)
        .share_mode(0)
        .open(path)
        .is_err_and(|e| e.raw_os_error() == Some(32))
}

pub fn installing() -> bool {
    version::is_packaged() && locked(&staging_dir().join(LOCK))
}

pub(crate) fn forget_pending(version: &str) {
    let path = staging_dir().join(PENDING);
    if read_receipt(&path).is_ok_and(|r| r.info.version == version) {
        let _ = fs::remove_file(path);
    }
}

pub fn apply_if_ready(hidden: bool) -> bool {
    if version::is_portable() {
        return false;
    }
    let dir = staging_dir();
    let pending = dir.join(PENDING);
    if !pending.is_file() || !version::is_packaged() || !Updater::supported() {
        return false;
    }
    let result = (|| -> Result<bool> {
        let receipt = read_receipt(&pending)?;
        let info = &receipt.info;
        let target = std::env::current_exe()?;
        if target != receipt.target {
            return Ok(false);
        }
        if parse_version(&info.version) <= parse_version(version::VERSION) {
            let _ = fs::remove_file(&pending);
            return Ok(false);
        }
        let feed = version::update_feed_config();
        anyhow::ensure!(feed == receipt.feed, "Update source changed");
        anyhow::ensure!(
            is_inno_setup_install() == info.is_installer,
            "Installation type changed"
        );
        validate_asset_url(&info.url, &feed)?;
        if let Some(newer) = replacement_for(&feed, &info.version, info.is_installer, false) {
            // The normal startup check downloads the latest in the background.
            log::info!(
                "Skipping v{} at startup in favor of v{}",
                info.version,
                newer.version
            );
            forget_pending(&info.version);
            return Ok(false);
        }
        let package = download_dest(info);
        verify_download_with_policy(
            &package,
            info,
            feed.required_signer_thumbprint(),
            current_exe_authenticode(),
        )?;
        anyhow::ensure!(
            parse_version(&read_pe_version_strings(&package)?.file_version)
                == parse_version(&info.version),
            "Package version differs from release version"
        );
        winutil::replace_file_atomic(&pending, &dir.join(ATTEMPT))?;
        let status = dir.join(LAST_APPLY_RESULT_FILE);
        let launch = if info.is_installer {
            start_installer(&dir, &package, &target, info, hidden, std::process::id())
        } else {
            let args: &[&str] = if hidden { &["--minimized"] } else { &[] };
            spawn_standalone_swap_script_for_target(
                std::process::id(),
                &package,
                &target,
                &info.sha256,
                &info.version,
                &status,
                &dir,
                args,
            )
            .map(|_| ())
        };
        if let Err(e) = launch {
            failure("starting installation", &info.version, &e.to_string());
            return Ok(false);
        }
        record_install(&info.version);
        log::info!("Handing off startup update to v{}", info.version);
        Ok(true)
    })();
    result.unwrap_or_else(|e| {
        let target = read_receipt(&pending)
            .ok()
            .map(|r| r.info.version)
            .unwrap_or_default();
        failure("startup verification", &target, &e.to_string());
        let _ = fs::remove_file(pending);
        false
    })
}

pub(super) fn start_installer(
    dir: &Path,
    package: &Path,
    target: &Path,
    info: &ReleaseInfo,
    hidden: bool,
    pid: u32,
) -> Result<()> {
    start_installer_with_timeouts(dir, package, target, info, hidden, pid, None, None)
}

#[allow(clippy::too_many_arguments)]
fn start_installer_with_timeouts(
    dir: &Path,
    package: &Path,
    target: &Path,
    info: &ReleaseInfo,
    hidden: bool,
    pid: u32,
    health_timeout_ms: Option<u64>,
    stable_ms: Option<u64>,
) -> Result<()> {
    let lock = dir.join(LOCK);
    let mut cmd = winutil::powershell();
    cmd.env("CLIP_PARENT", pid.to_string())
        .env("CLIP_SETUP", package)
        .env("CLIP_TARGET", target)
        .env("CLIP_SHA", &info.sha256)
        .env("CLIP_VERSION", &info.version)
        .env("CLIP_RESULT", dir.join(LAST_APPLY_RESULT_FILE))
        .env("CLIP_LOCK", &lock)
        .env("CLIP_MINIMIZED", if hidden { "1" } else { "0" });
    if let Some(ms) = health_timeout_ms {
        cmd.env("CLIP_HEALTH_TIMEOUT_MS", ms.to_string());
    }
    if let Some(ms) = stable_ms {
        cmd.env("CLIP_STABLE_MS", ms.to_string());
    }
    let mut helper = cmd
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            include_str!("startup.ps1"),
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()?;
    // Do not exit until the helper owns the handoff. A blocked PowerShell launch
    // must leave the original process free to continue into normal recording.
    for _ in 0..200 {
        if let Some(status) = helper.try_wait()? {
            anyhow::bail!("Installer helper stopped before handoff ({status})");
        }
        if locked(&lock) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    let _ = helper.kill();
    anyhow::bail!("Installer helper did not start in time")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Receipt {
        Receipt {
            info: ReleaseInfo {
                version: "99.1.0".into(),
                asset_name: "ClipIt-Setup-99.1.0.exe".into(),
                url: "https://github.com/example/releases/setup.exe".into(),
                size: 1234,
                page: String::new(),
                sha256: "a".repeat(64),
                is_installer: true,
                manual: false,
            },
            target: PathBuf::from(r"C:\Temp\Clip it!\clip-it.exe"),
            feed: UpdateFeedConfig::GitHubReleases {
                repo: "example/releases".into(),
                required_signer_thumbprint: None,
            },
        }
    }

    #[test]
    fn receipt_survives_restart_rejects_tampering_and_prevents_retry_loops() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let mut receipt = sample();
        assert!(save_receipt(dir, &receipt).unwrap());
        let path = dir.join(PENDING);
        let restored = read_receipt(&path).unwrap();
        assert_eq!(restored.info.sha256, receipt.info.sha256);
        assert_eq!(restored.feed, receipt.feed);
        assert_eq!(restored.target, receipt.target);
        let mut edited = fs::read(&path).unwrap();
        *edited.last_mut().unwrap() ^= 1;
        fs::write(&path, edited).unwrap();
        assert!(read_receipt(&path).is_err());
        fs::write(&path, serde_json::to_vec(&receipt).unwrap()).unwrap();
        assert!(read_receipt(&path).is_err());
        assert!(save_receipt(dir, &receipt).unwrap());
        winutil::replace_file_atomic(&path, &dir.join(ATTEMPT)).unwrap();
        assert!(!save_receipt(dir, &receipt).unwrap());
        assert!(!path.exists());
        receipt.info.sha256 = "b".repeat(64);
        assert!(save_receipt(dir, &receipt).unwrap());
    }

    #[test]
    fn installer_failure_restores_application_and_model_before_relaunch() {
        use super::super::tests::{compile_fixture_exe, wait_for_file};
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let target = compile_fixture_exe(
            dir,
            "old",
            r#"
            fn main() { std::fs::write("restarted.txt", "ok").unwrap(); }
        "#,
        );
        let hash = compute_sha256(&target).unwrap();
        let model = dir.join("models").join("fixture");
        fs::create_dir(dir.join("models")).unwrap();
        fs::write(&model, "original").unwrap();
        let setup = compile_fixture_exe(
            dir,
            "failed_setup",
            r#"
            fn main() {
                let dir = std::env::current_exe().unwrap().parent().unwrap().to_owned();
                std::fs::write(dir.join("old.exe"), "bad update").unwrap();
                std::fs::write(dir.join("models").join("fixture"), "broken").unwrap();
                std::process::exit(2);
            }
        "#,
        );
        let mut info = sample().info;
        info.sha256 = compute_sha256(&setup).unwrap();
        let mut parent = Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", "Start-Sleep -Seconds 3"])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        start_installer(dir, &setup, &target, &info, false, parent.id()).unwrap();
        parent.wait().unwrap();
        assert!(wait_for_file(
            &dir.join("restarted.txt"),
            Duration::from_secs(15)
        ));
        assert_eq!(compute_sha256(&target).unwrap(), hash);
        assert_eq!(fs::read_to_string(model).unwrap(), "original");
        let result: UpdateApplyResult =
            serde_json::from_slice(&fs::read(dir.join(LAST_APPLY_RESULT_FILE)).unwrap()).unwrap();
        assert_eq!(result.status, "rolled_back");
    }

    #[test]
    fn helper_rechecks_package_and_relaunches_old_app_minimized_on_failure() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let target = super::super::tests::compile_fixture_exe(
            dir,
            "old",
            r#"
            fn main() {
                std::fs::write("started.txt", std::env::args().nth(1).unwrap_or_default()).unwrap();
            }
        "#,
        );
        let setup = dir.join("invalid package.exe");
        fs::write(&setup, "not an installer").unwrap();
        let mut parent = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "Start-Sleep -Seconds 10",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        let started = start_installer(dir, &setup, &target, &sample().info, true, parent.id());
        let guarded = locked(&dir.join(LOCK));
        let _ = parent.kill();
        let _ = parent.wait();
        started.unwrap();
        assert!(guarded);
        let marker = dir.join("started.txt");
        assert!(super::super::tests::wait_for_file(
            &marker,
            Duration::from_secs(10)
        ));
        assert_eq!(fs::read_to_string(marker).unwrap(), "--minimized");
        assert!(!locked(&dir.join(LOCK)));
        let result: UpdateApplyResult =
            serde_json::from_slice(&fs::read(dir.join(LAST_APPLY_RESULT_FILE)).unwrap()).unwrap();
        assert_eq!(result.status, "install_failed");
        assert!(result.message.contains("checksum"));
    }

    #[test]
    fn hung_new_version_without_health_confirmation_is_terminated_and_rolled_back() {
        use super::super::tests::{compile_fixture_exe, wait_for_file};
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let app_dir = dir.join("app");
        fs::create_dir(&app_dir).unwrap();
        let target = compile_fixture_exe(
            &app_dir,
            "old",
            r#"
            fn main() {
                if std::env::args().nth(1).as_deref() == Some("--check-package") { return; }
                std::fs::write("restarted_old.txt", "ok").unwrap();
            }
        "#,
        );
        let old_hash = compute_sha256(&target).unwrap();
        let hung_new = compile_fixture_exe(
            dir,
            "hung_new",
            r#"
            fn main() {
                if std::env::args().nth(1).as_deref() == Some("--check-package") { return; }
                // Hang without writing CLIP_STARTUP_HEALTH.
                std::thread::sleep(std::time::Duration::from_secs(60));
            }
        "#,
        );
        let setup_src = format!(
            r#"fn main() {{ std::fs::copy({:?}, {:?}).unwrap(); }}"#,
            hung_new.to_string_lossy(),
            target.to_string_lossy()
        );
        let setup = compile_fixture_exe(dir, "install_hung", &setup_src);
        let mut info = sample().info;
        info.version = "0.0.0".into();
        info.sha256 = compute_sha256(&setup).unwrap();
        let mut parent = Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", "Start-Sleep -Milliseconds 400"])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        start_installer_with_timeouts(
            dir,
            &setup,
            &target,
            &info,
            false,
            parent.id(),
            Some(2000),
            Some(300),
        )
        .unwrap();
        parent.wait().unwrap();
        assert!(wait_for_file(
            &app_dir.join("restarted_old.txt"),
            Duration::from_secs(20)
        ));
        assert_eq!(compute_sha256(&target).unwrap(), old_hash);
        let result: UpdateApplyResult =
            serde_json::from_slice(&fs::read(dir.join(LAST_APPLY_RESULT_FILE)).unwrap()).unwrap();
        assert_eq!(result.status, "rolled_back");
        assert!(result.message.contains("starting up"));
    }

    #[test]
    fn silent_early_exit_without_health_confirmation_rolls_back() {
        use super::super::tests::{compile_fixture_exe, wait_for_file};
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let app_dir = dir.join("app");
        fs::create_dir(&app_dir).unwrap();
        let target = compile_fixture_exe(
            &app_dir,
            "old",
            r#"
            fn main() {
                if std::env::args().nth(1).as_deref() == Some("--check-package") { return; }
                std::fs::write("restarted_old.txt", "ok").unwrap();
            }
        "#,
        );
        let old_hash = compute_sha256(&target).unwrap();
        let silent_exit = compile_fixture_exe(
            dir,
            "silent_exit",
            r#"
            fn main() {
                // Exits with code 0 without ever writing CLIP_STARTUP_HEALTH.
            }
        "#,
        );
        let setup_src = format!(
            r#"fn main() {{ std::fs::copy({:?}, {:?}).unwrap(); }}"#,
            silent_exit.to_string_lossy(),
            target.to_string_lossy()
        );
        let setup = compile_fixture_exe(dir, "install_silent", &setup_src);
        let mut info = sample().info;
        info.version = "0.0.0".into();
        info.sha256 = compute_sha256(&setup).unwrap();
        let mut parent = Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", "Start-Sleep -Milliseconds 400"])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        start_installer_with_timeouts(
            dir,
            &setup,
            &target,
            &info,
            false,
            parent.id(),
            Some(5000),
            Some(300),
        )
        .unwrap();
        parent.wait().unwrap();
        assert!(wait_for_file(
            &app_dir.join("restarted_old.txt"),
            Duration::from_secs(20)
        ));
        assert_eq!(compute_sha256(&target).unwrap(), old_hash);
        let result: UpdateApplyResult =
            serde_json::from_slice(&fs::read(dir.join(LAST_APPLY_RESULT_FILE)).unwrap()).unwrap();
        assert_eq!(result.status, "rolled_back");
        assert!(result.message.contains("confirming startup"));
    }

    #[test]
    fn healthy_new_version_confirms_startup_and_cleans_up_backup() {
        use super::super::tests::{compile_fixture_exe, wait_for_file};
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let app_dir = dir.join("app");
        fs::create_dir(&app_dir).unwrap();
        let target = compile_fixture_exe(
            &app_dir,
            "old",
            r#"
            fn main() { std::fs::write("old_ran.txt", "no").unwrap(); }
        "#,
        );
        let healthy_new = compile_fixture_exe(
            dir,
            "healthy_new",
            r#"
            fn main() {
                if std::env::args().nth(1).as_deref() == Some("--check-package") { return; }
                if let Some(p) = std::env::var_os("CLIP_STARTUP_HEALTH") {
                    std::fs::write(p, "0.0.0").unwrap();
                }
                std::fs::write("new_started.txt", "ok").unwrap();
                std::thread::sleep(std::time::Duration::from_secs(2));
            }
        "#,
        );
        let new_hash = compute_sha256(&healthy_new).unwrap();
        let setup_src = format!(
            r#"fn main() {{ std::fs::copy({:?}, {:?}).unwrap(); }}"#,
            healthy_new.to_string_lossy(),
            target.to_string_lossy()
        );
        let setup = compile_fixture_exe(dir, "install_healthy", &setup_src);
        let mut info = sample().info;
        info.version = "0.0.0".into();
        info.sha256 = compute_sha256(&setup).unwrap();
        let mut parent = Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", "Start-Sleep -Milliseconds 400"])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        start_installer_with_timeouts(
            dir,
            &setup,
            &target,
            &info,
            false,
            parent.id(),
            Some(5000),
            Some(300),
        )
        .unwrap();
        parent.wait().unwrap();
        assert!(wait_for_file(
            &app_dir.join("new_started.txt"),
            Duration::from_secs(20)
        ));
        // Wait for the helper to finish cleanup after stability check.
        let has_recovery = || {
            fs::read_dir(dir).unwrap().any(|e| {
                e.unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("recovery-")
            })
        };
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < deadline && (setup.exists() || has_recovery()) {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(compute_sha256(&target).unwrap(), new_hash);
        assert!(!app_dir.join("old_ran.txt").exists());
        assert!(
            !setup.exists(),
            "installer should be deleted after confirmed startup"
        );
        assert!(
            !has_recovery(),
            "recovery backup should be deleted after confirmed startup"
        );
    }
}
