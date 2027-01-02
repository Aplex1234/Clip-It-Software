
use super::instance::*;
use super::monitors::*;
use super::process::*;
use super::protected::*;
use super::recycle::*;
use super::startup::*;
use super::windows_list::*;
use super::*;

#[test]
fn file_argument_ignores_flags_and_keeps_unicode() {
    let find = |args: &[&str]| file_argument(args.iter().map(OsString::from));
    assert_eq!(find(&[]), None);
    assert_eq!(find(&["--minimized", "--show-setup", ""]), None);
    let file = r"C:\Mis vídeos\クリップ 🎮.mp4";
    assert_eq!(find(&["--minimized", file]), Some(PathBuf::from(file)));
    assert_eq!(find(&[file, "--minimized"]), Some(PathBuf::from(file)));
    assert!(find(&["clip.mp4"]).unwrap().is_absolute());
}

#[test]
fn second_launch_hands_over_a_file_or_just_shows_the_window() {
    let pipe = format!(r"\\.\pipe\ClipIt-test-{}", std::process::id());
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel();
    serve_pipe(&pipe, Arc::clone(&stop), move |file| tx.send(file).unwrap());
    let send = |file: Option<&Path>| {
        for _ in 0..100 {
            if notify_pipe(&pipe, file) {
                return rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("the pipe never answered");
    };
    assert_eq!(send(None), None);
    let file = PathBuf::from(r"D:\Mis vídeos\クリップ 🎮 100%.mp4");
    assert_eq!(send(Some(&file)), Some(file));
    // Longer than one read.
    let long = PathBuf::from(format!(r"C:\{}.mp4", "ü".repeat(20_000)));
    assert_eq!(send(Some(&long)), Some(long));
    let huge = PathBuf::from("x".repeat(40_000));
    assert_eq!(decode_show(&encode_show(Some(&huge))), None);
    stop.store(true, Ordering::SeqCst);
    notify_pipe(&pipe, None);
}

#[test]
fn malformed_messages_carry_no_file() {
    assert_eq!(decode_show(b"show"), None);
    assert_eq!(decode_show(b"showabc"), None);
    assert_eq!(decode_show(b"C\0:\0"), None);
    assert_eq!(decode_show(b"showC\0\0\0"), None);
}

#[test]
fn open_with_registration_updates_and_leaves_defaults_alone() {
    use windows::Win32::System::Registry::RegDeleteTreeW;
    struct Throwaway(String);
    impl Drop for Throwaway {
        fn drop(&mut self) {
            let key = to_wide(&self.0);
            let _ = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr())) };
        }
    }
    let root = Throwaway(format!(r"Software\ClipItTest-{}", std::process::id()));
    let classes = root.0.as_str();
    let theirs = format!(r"{classes}\.mp4");
    set_user_string(&theirs, "", "Their.Player").unwrap();
    set_user_string(&format!(r"{theirs}\OpenWithProgids"), "Their.Player", "").unwrap();

    let old = Path::new(r"C:\Clip it! Dev\clip-it-dev.exe");
    let new = Path::new(r"C:\Clip it! Dev\clip-it-dev-2.exe");
    assert!(write_open_with(classes, old).unwrap());
    assert!(
        !write_open_with(classes, old).unwrap(),
        "an unchanged app writes nothing"
    );
    assert!(write_open_with(classes, new).unwrap());
    let webm = to_wide(&format!(r"{classes}\.webm"));
    unsafe {
        RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(webm.as_ptr()))
            .ok()
            .unwrap()
    };
    assert!(
        write_open_with(classes, new).unwrap(),
        "a newly supported type is added"
    );
    assert_eq!(
        user_string(&format!(r"{classes}\{OPEN_WITH_ID}\shell\open\command"), "").unwrap(),
        r#""C:\Clip it! Dev\clip-it-dev-2.exe" "%1""#
    );
    for ext in crate::core::clips::media_extensions() {
        assert!(user_string(&format!(r"{classes}\{ext}\OpenWithProgids"), OPEN_WITH_ID).is_some());
        if ext != ".mp4" {
            assert_eq!(
                user_string(&format!(r"{classes}\{ext}"), ""),
                None,
                "no default for {ext}"
            );
        }
    }
    assert_eq!(user_string(&theirs, "").unwrap(), "Their.Player");
    assert!(user_string(&format!(r"{theirs}\OpenWithProgids"), "Their.Player").is_some());

    drop(root);
    assert_eq!(user_string(&theirs, ""), None);
}

#[test]
fn uninstaller_removes_every_open_with_entry() {
    let script = include_str!("../../../installer/ClipIt.iss");
    assert!(script.contains(r#"Subkey: "Software\Classes\ClipIt.Media"; Flags: uninsdeletekey"#));
    for ext in crate::core::clips::media_extensions() {
        let line = format!(
            r#"Subkey: "Software\Classes\{ext}\OpenWithProgids"; ValueName: "ClipIt.Media"; Flags: uninsdeletevalue"#
        );
        assert!(script.contains(&line), "{ext} is left behind");
    }
}

#[test]
fn minecraft_java_client_windows() {
    let java = r"C:\Java\bin\javaw.exe";
    let forge =
        r"C:\Users\Player\curseforge\minecraft\Install\java\java-runtime-gamma\bin\javaw.exe";
    assert!(minecraft_client(
        "GLFW30",
        "Minecraft* Forge 1.20.1 - Singleplayer",
        forge
    ));
    assert!(minecraft_client(
        "GLFW30",
        "Minecraft 1.21.4 - Multiplayer",
        java
    ));
    assert!(minecraft_client("LWJGL", "Minecraft 1.8.9", java));
    assert!(minecraft_client("GLFW30", "Custom pack", forge));
    assert!(!minecraft_client("GLFW30", "Another game", java));
    assert!(!minecraft_client("SunAwtFrame", "Minecraft server", forge));
    assert!(!minecraft_client(
        "Chrome_WidgetWin_1",
        "Minecraft Launcher",
        java
    ));
}

#[test]
fn test_is_library_game() {
    assert!(is_library_game(
        r"C:\Program Files (x86)\Steam\steamapps\common\Rocket League\Binaries\Win64\RocketLeague.exe"
    ));
    assert!(is_library_game(
        r"C:\Users\Player\AppData\Local\Roblox\Versions\version-abc123\RobloxPlayerBeta.exe"
    ));
    assert!(is_library_game(
        r"C:\Users\Player\AppData\Local\Bloxstrap\Versions\version-abc123\RobloxPlayerBeta.exe"
    ));
    assert!(is_library_game(
        r"C:\Program Files\WindowsApps\ROBLOXCORPORATION.ROBLOX_2.600.0.0_x64__55nm5eh3cm0pr\Windows10Universal.exe"
    ));
    assert!(is_library_game(
        r"C:\Program Files\WindowsApps\Microsoft.MinecraftUWP_1.21\Minecraft.Windows.exe"
    ));
    assert!(!is_library_game(
        r"C:\Users\Player\AppData\Local\Roblox\Versions\version-abc123\RobloxCrashHandler.exe"
    ));
    assert!(!is_library_game(
        r"C:\Users\Player\AppData\Local\Roblox\Versions\version-abc123\RobloxPlayerLauncher.exe"
    ));
    assert!(!is_library_game(
        r"C:\Users\Player\AppData\Local\Roblox\Versions\version-abc123\RobloxStudioBeta.exe"
    ));
    assert!(!is_library_game(
        r"C:\Program Files (x86)\Steam\steamapps\common\Rocket League\CrashReportClient.exe"
    ));
    assert!(!is_library_game(
        r"C:\Program Files\Epic Games\Launcher\Portal\Binaries\Win64\EpicGamesLauncher.exe"
    ));
    assert!(!is_library_game(r"C:\Windows\System32\notepad.exe"));
    assert!(!is_library_game(
        r"C:\Steam\steamapps\common\Test\NVIDIA Overlay.exe"
    ));
}

#[test]
fn test_game_display_name() {
    assert_eq!(
        game_display_name(
            r"C:\Users\Player\AppData\Local\Roblox\Versions\version-abc123\RobloxPlayerBeta.exe"
        ),
        "Roblox"
    );
    assert_eq!(
        game_display_name(
            r"C:\Program Files\WindowsApps\ROBLOXCORPORATION.ROBLOX_2.600.0.0_x64__55nm5eh3cm0pr\Windows10Universal.exe"
        ),
        "Roblox"
    );
    assert_eq!(
        game_display_name(
            r"C:\Program Files\Epic Games\Fortnite\FortniteGame\Binaries\Win64\FortniteClient-Win64-Shipping.exe"
        ),
        "Fortnite"
    );
}

#[test]
fn test_enumerate_monitors_returns_at_least_one() {
    let mons = enumerate_monitors();
    assert!(!mons.is_empty());
    assert_eq!(mons[0].index, 1);
}

#[test]
fn test_restore_keyboard_focus_ignores_null_hwnd() {
    assert!(!restore_keyboard_focus_if_foreground(0));
}

#[test]
fn test_progress_sink_vetoes_permanent_delete_and_keeps_file_intact() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("veto-permanent-delete.wav");
    let payload = b"must stay intact when permanent delete is attempted";
    std::fs::write(&file, payload).unwrap();

    // Omit FOFX_RECYCLEONDELETE / FOF_ALLOWUNDO so Windows IFileOperation attempts a
    // permanent delete and invokes PreDeleteItem without TSF_DELETE_RECYCLE_IF_POSSIBLE.
    let permanent_flags = FILEOPERATION_FLAGS(FOF_NO_UI.0 | FOFX_EARLYFAILURE.0);
    let err = recycle_with_ifileoperation(&file, permanent_flags)
        .expect_err("permanent delete without TSF_DELETE_RECYCLE_IF_POSSIBLE must be vetoed");
    assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
    assert!(file.is_file(), "vetoed file must remain on disk");
    assert_eq!(std::fs::read(&file).unwrap(), payload);
}

#[test]
fn test_move_to_recycle_bin_recycles_temp_file_even_from_mta_thread() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("recycle-from-mta.wav");
    std::fs::write(&file, b"recyclable test clip").unwrap();
    let file_for_thread = file.clone();

    std::thread::spawn(move || {
        let hr = unsafe { CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
        let res = move_to_recycle_bin(&file_for_thread);
        if hr == S_OK || hr == S_FALSE {
            unsafe {
                CoUninitialize();
            }
        }
        res
    })
    .join()
    .unwrap()
    .expect("recycling a normal temp file from an MTA caller must succeed");

    assert!(
        !file.exists(),
        "recycled file should leave its original path"
    );
}

#[test]
fn test_move_to_recycle_bin_fails_safely_when_file_is_locked() {
    use std::os::windows::fs::OpenOptionsExt;

    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("locked-clip.wav");
    let payload = b"locked clip bytes";
    std::fs::write(&file, payload).unwrap();

    let _lock = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&file)
        .unwrap();

    let err = move_to_recycle_bin(&file).expect_err("locked file must fail safely");
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    drop(_lock);
    assert!(file.is_file());
    assert_eq!(std::fs::read(&file).unwrap(), payload);
}

#[test]
fn only_clips_and_folders_are_opened() {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "run.exe",
        "run.bat",
        "page.html",
        "clip.mp4.lnk",
        "noextension",
    ] {
        let file = dir.path().join(name);
        std::fs::write(&file, b"").unwrap();
        assert!(!open_file(&file.to_string_lossy()), "{name}");
        assert!(!open_folder(&file), "{name}");
    }
    assert!(!open_file(&dir.path().to_string_lossy()));
    assert!(!open_file(
        &dir.path().join("missing.mp4").to_string_lossy()
    ));
}

#[test]
fn a_restart_names_the_copy_to_wait_for() {
    let from = |args: &[&str]| restarted_from(args.iter().map(OsString::from));
    assert_eq!(from(&["--minimized", "--restarted=4120"]), Some(4120));
    assert_eq!(from(&["--restarted=x"]), None);
    assert_eq!(from(&["C:\\clip.mp4"]), None);
    assert!(file_argument([OsString::from("--restarted=4120")]).is_none());
}

#[test]
fn system_files_are_mapped_in_full() {
    let path = r"C:\Windows\Fonts\segoeui.ttf";
    if let Ok(copy) = std::fs::read(path) {
        assert_eq!(map_system_file(path), Some(copy.as_slice()));
    }
    assert!(map_system_file(r"C:\Windows\Fonts\no such font.ttf").is_none());
}

#[test]
fn windows_programs_are_started_by_full_path() {
    assert!(Path::new(powershell().get_program()).is_file());
    assert!(windows_dir().join("explorer.exe").is_file());
}

/// Cancelling ends every child of the process, including one another test is waiting for.
static CHILD_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn a_stuck_child_is_ended_after_the_limit() {
    let _turn = CHILD_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let run = |script: &str, secs| {
        run_child_within(
            powershell().args(["-NoProfile", "-Command", script]),
            std::time::Duration::from_secs(secs),
        )
    };
    let started = std::time::Instant::now();
    assert_eq!(
        run("Start-Sleep 60", 1).unwrap_err().kind(),
        std::io::ErrorKind::TimedOut
    );
    assert!(started.elapsed() < std::time::Duration::from_secs(15));
    // More output than a pipe holds must not block the process.
    let out = run("[Console]::Out.Write('x' * 300000)", 60).unwrap();
    assert!(out.status.success());
    assert_eq!(out.stdout.len(), 300_000);
}

#[test]
fn cancelling_children_ends_a_stuck_process_and_blocks_new_ones() {
    let _turn = CHILD_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let waiting = std::thread::spawn(|| {
        let started = std::time::Instant::now();
        let out = run_child(std::process::Command::new("ping").args(["-n", "60", "127.0.0.1"]));
        (started.elapsed(), out.unwrap().status.success())
    });
    std::thread::sleep(std::time::Duration::from_millis(700));
    cancel_children();
    let (took, success) = waiting.join().unwrap();
    assert!(
        !success && took < std::time::Duration::from_secs(10),
        "{took:?}"
    );
    assert!(run_child(&mut std::process::Command::new("hostname")).is_err());
    allow_children();
    let out = run_child(&mut std::process::Command::new("hostname")).unwrap();
    assert!(out.status.success() && !out.stdout.is_empty());
}

#[test]
fn test_move_to_recycle_bin_rejects_missing_empty_and_directory_paths() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("does-not-exist.wav");
    let err_missing = move_to_recycle_bin(&missing).unwrap_err();
    assert_eq!(err_missing.kind(), std::io::ErrorKind::NotFound);

    let err_empty = move_to_recycle_bin(Path::new("")).unwrap_err();
    assert_eq!(err_empty.kind(), std::io::ErrorKind::InvalidInput);

    let sub = dir.path().join("folder");
    std::fs::create_dir(&sub).unwrap();
    let err_dir = move_to_recycle_bin(&sub).unwrap_err();
    assert_eq!(err_dir.kind(), std::io::ErrorKind::InvalidInput);
    assert!(sub.is_dir(), "directory must remain untouched");

    let real = dir.path().join("embedded-nul-target.wav");
    std::fs::write(&real, b"keep intact").unwrap();
    let mut with_nul = real.as_os_str().to_os_string();
    with_nul.push("\0ignored");
    let err_nul = move_to_recycle_bin(Path::new(&with_nul)).unwrap_err();
    assert_eq!(err_nul.kind(), std::io::ErrorKind::InvalidInput);
    assert!(
        real.is_file(),
        "embedded NUL must not truncate and recycle real file"
    );
}

#[test]
fn test_preflight_policy_and_drive_type_rules() {
    assert!(check_drive_type_recyclable(DRIVE_FIXED).is_ok());
    for unsupported_drive in [
        0,
        1,
        DRIVE_REMOTE,
        DRIVE_REMOVABLE,
        DRIVE_CDROM,
        DRIVE_RAMDISK,
    ] {
        assert_eq!(
            check_drive_type_recyclable(unsupported_drive)
                .unwrap_err()
                .kind(),
            std::io::ErrorKind::Unsupported
        );
    }

    assert!(check_volume_recycle_policy(None, None, 1024).is_ok());
    assert!(check_volume_recycle_policy(Some(0), Some(10), 5 * 1024 * 1024).is_ok());
    assert_eq!(
        check_volume_recycle_policy(Some(1), Some(100), 1024)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::Unsupported
    );
    assert_eq!(
        check_volume_recycle_policy(Some(0), Some(0), 1)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::Unsupported
    );
    assert_eq!(
        check_volume_recycle_policy(Some(0), Some(10), 11 * 1024 * 1024)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::Unsupported
    );

    assert_eq!(
        preflight_recycle_bin_check(Path::new(r"\\server\share\clip.mp4"), 1024)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::Unsupported
    );
    assert_eq!(
        extract_volume_guid(r"\\?\Volume{1769afbc-da11-4d6e-85db-8f15884be368}\"),
        Some("{1769afbc-da11-4d6e-85db-8f15884be368}")
    );
    assert_eq!(extract_volume_guid(r"\\?\Volume{}\"), None);
    assert_eq!(extract_volume_guid(r"\\?\Volume{not-a-guid}\"), None);
    assert_eq!(extract_volume_guid(r"C:\"), None);

    // Fail closed when mount lookup, volume name lookup, or GUID parsing fails.
    assert_eq!(
        resolve_recyclable_volume_guid(
            || None,
            |_| DRIVE_FIXED,
            |_| Some(r"\\?\Volume{1769afbc-da11-4d6e-85db-8f15884be368}\".to_string()),
        )
        .unwrap_err()
        .kind(),
        std::io::ErrorKind::Unsupported
    );
    assert_eq!(
        resolve_recyclable_volume_guid(
            || Some(String::new()),
            |_| DRIVE_FIXED,
            |_| Some(r"\\?\Volume{1769afbc-da11-4d6e-85db-8f15884be368}\".to_string()),
        )
        .unwrap_err()
        .kind(),
        std::io::ErrorKind::Unsupported
    );
    assert_eq!(
        resolve_recyclable_volume_guid(|| Some(r"C:\".to_string()), |_| DRIVE_FIXED, |_| None)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::Unsupported
    );
    assert_eq!(
        resolve_recyclable_volume_guid(
            || Some(r"C:\".to_string()),
            |_| DRIVE_FIXED,
            |_| Some(r"\\?\Volume{invalid}\".to_string()),
        )
        .unwrap_err()
        .kind(),
        std::io::ErrorKind::Unsupported
    );
    assert_eq!(
        resolve_recyclable_volume_guid(
            || Some(r"C:\".to_string()),
            |_| DRIVE_FIXED,
            |_| Some(r"\\?\Volume{1769afbc-da11-4d6e-85db-8f15884be368}\".to_string()),
        )
        .unwrap(),
        "{1769afbc-da11-4d6e-85db-8f15884be368}"
    );
}

#[test]
fn test_evaluate_recycle_outcome_fail_closed_cases() {
    assert!(!should_allow_recycle_delete(0));
    assert!(should_allow_recycle_delete(
        TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32
    ));

    let ok_state = RecycleSinkState::default();
    ok_state.pre_delete_called.store(true, Ordering::SeqCst);
    ok_state.post_delete_called.store(true, Ordering::SeqCst);
    *ok_state.post_delete_hr.lock().unwrap() = Some(S_OK);
    ok_state.recycled_item_created.store(true, Ordering::SeqCst);
    assert!(evaluate_recycle_outcome(&ok_state, None, Ok(false), false).is_ok());
    assert!(evaluate_recycle_outcome(&ok_state, None, Ok(false), true).is_err());

    // GetAnyOperationsAborted failure must fail closed even when sink state looks green.
    let aborted_query_err =
        evaluate_recycle_outcome(&ok_state, None, Err(HRESULT(0x80004005_u32 as i32)), false)
            .unwrap_err();
    assert_eq!(aborted_query_err.kind(), std::io::ErrorKind::Other);

    // Missing Recycle Bin item handle must fail closed even if HRESULT was S_OK.
    ok_state
        .recycled_item_created
        .store(false, Ordering::SeqCst);
    assert!(evaluate_recycle_outcome(&ok_state, None, Ok(false), false).is_err());

    // Vetoed permanent delete always surfaces Unsupported.
    let vetoed = RecycleSinkState::default();
    vetoed.pre_delete_called.store(true, Ordering::SeqCst);
    vetoed.vetoed_permanent_delete.store(true, Ordering::SeqCst);
    assert_eq!(
        evaluate_recycle_outcome(&vetoed, Some(E_ABORT), Ok(true), true)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::Unsupported
    );

    // Per-item sharing violation surfaces PermissionDenied.
    let locked = RecycleSinkState::default();
    locked.pre_delete_called.store(true, Ordering::SeqCst);
    locked.post_delete_called.store(true, Ordering::SeqCst);
    *locked.post_delete_hr.lock().unwrap() = Some(COPYENGINE_E_SHARING_VIOLATION_SRC);
    assert_eq!(
        evaluate_recycle_outcome(&locked, None, Ok(true), true)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::PermissionDenied
    );
}

#[test]
fn detects_drm_streaming_apps_and_browser_tabs_without_false_positives() {
    assert_eq!(
        detect_drm_service(
            "chrome.exe",
            r"C:\Chrome\chrome.exe",
            "Netflix - Google Chrome"
        ),
        Some("Netflix")
    );
    assert_eq!(
        detect_drm_service(
            "msedge.exe",
            r"C:\Edge\msedge.exe",
            "Stranger Things - Netflix and 4 more pages - Personal - Microsoft\u{200b} Edge"
        ),
        Some("Netflix")
    );
    assert_eq!(
        detect_drm_service(
            "msedge.exe",
            r"C:\Edge\msedge.exe",
            "Home - Netflix - Profile 2 - Microsoft\u{200b} Edge"
        ),
        Some("Netflix")
    );
    assert_eq!(
        detect_drm_service(
            "msedge.exe",
            r"C:\Edge\msedge.exe",
            "Home - Netflix - Sam - Microsoft\u{200b} Edge"
        ),
        Some("Netflix")
    );
    assert_eq!(
        detect_drm_service("msedge_proxy.exe", r"C:\Edge\msedge_proxy.exe", "Netflix"),
        Some("Netflix")
    );
    assert_eq!(
        detect_drm_service(
            "wwahost.exe",
            r"C:\Program Files\WindowsApps\4DF9E0F8.Netflix_7.0.0.0\WWAHost.exe",
            "Netflix"
        ),
        Some("Netflix")
    );
    assert_eq!(
        detect_drm_service(
            "firefox.exe",
            r"C:\Firefox\firefox.exe",
            "Watch The Boys | Prime Video \u{2014} Mozilla Firefox"
        ),
        Some("Prime Video")
    );
    assert_eq!(
        detect_drm_service(
            "brave.exe",
            r"C:\Brave\brave.exe",
            "Disney+ | Stream Movies & Shows - Brave"
        ),
        Some("Disney+")
    );
    assert_eq!(
        detect_drm_service(
            "chrome.exe",
            r"C:\Chrome\chrome.exe",
            "Hulu - Watch TV and Movies - Google Chrome"
        ),
        Some("Hulu")
    );

    // Non-DRM pages that merely mention Netflix or Max must never trigger.
    assert_eq!(
        detect_drm_service(
            "chrome.exe",
            r"C:\Chrome\chrome.exe",
            "Why I cancelled Netflix - YouTube - Google Chrome"
        ),
        None
    );
    assert_eq!(
        detect_drm_service(
            "msedge.exe",
            r"C:\Edge\msedge.exe",
            "Netflix is down : r/netflix - Personal - Microsoft\u{200b} Edge"
        ),
        None
    );
    assert_eq!(
        detect_drm_service(
            "chrome.exe",
            r"C:\Chrome\chrome.exe",
            "Chat with Max - Slack - Google Chrome"
        ),
        None
    );
    assert_eq!(
        detect_drm_service(
            "cs2.exe",
            r"C:\Steam\steamapps\common\Counter-Strike Global Offensive\cs2.exe",
            "Counter-Strike 2"
        ),
        None
    );
}

#[test]
fn only_windows_fully_hidden_by_the_foreground_are_ignored() {
    let rect = |left, top, right, bottom| RECT {
        left,
        top,
        right,
        bottom,
    };
    let screen = rect(0, 0, 1920, 1080);
    let game = screen;
    // A maximized browser spills a few pixels past the screen edges.
    assert!(fully_covered(rect(-8, -8, 1928, 1048), game, screen));
    assert!(fully_covered(rect(100, 100, 900, 700), game, screen));
    // A windowed game leaves part of the browser on screen.
    assert!(!fully_covered(
        rect(-8, -8, 1928, 1048),
        rect(200, 200, 1480, 920),
        screen
    ));
    // A browser on the second display is not behind the game.
    assert!(!fully_covered(
        rect(1920, 0, 3840, 1080),
        game,
        rect(1920, 0, 3840, 1080)
    ));
}

#[test]
fn classifies_display_affinity_and_ignores_benign_overlays() {
    let none: &[String] = &[];
    // WDA_MONITOR blocks on the recorded display only.
    let secret_player = |monitor| {
        classify_protected_window(
            "secretplayer.exe",
            r"C:\Apps\secretplayer.exe",
            "Secret Player",
            WDA_MONITOR.0,
            0,
            800,
            600,
            monitor,
            Some(1),
            none,
        )
    };
    assert!(secret_player(2).is_none());
    let (name, reason) = secret_player(1).unwrap();
    assert_eq!(reason, ProtectedReason::DisplayAffinity);
    assert!(!name.is_empty());

    // WDA_EXCLUDEFROMCAPTURE on a normal app window blocks on the target monitor only.
    assert!(classify_protected_window(
        "bitwarden.exe",
        r"C:\Apps\bitwarden.exe",
        "Bitwarden",
        WDA_EXCLUDEFROMCAPTURE.0,
        0,
        900,
        650,
        1,
        Some(1),
        none,
    )
    .is_some());
    assert!(classify_protected_window(
        "bitwarden.exe",
        r"C:\Apps\bitwarden.exe",
        "Bitwarden",
        WDA_EXCLUDEFROMCAPTURE.0,
        0,
        900,
        650,
        2,
        Some(1),
        none,
    )
    .is_none());

    // Benign overlays and tool windows with WDA_EXCLUDEFROMCAPTURE never block.
    assert!(classify_protected_window(
        "nvidia overlay.exe",
        r"C:\NVIDIA\nvidia overlay.exe",
        "NVIDIA Overlay",
        WDA_EXCLUDEFROMCAPTURE.0,
        0,
        1920,
        1080,
        1,
        Some(1),
        none,
    )
    .is_none());
    assert!(classify_protected_window(
        "customapp.exe",
        r"C:\Apps\customapp.exe",
        "Floating Pill",
        WDA_EXCLUDEFROMCAPTURE.0,
        WS_EX_TOOLWINDOW.0,
        400,
        200,
        1,
        Some(1),
        none,
    )
    .is_none());

    // Small, tool, or no-activate secondary windows with WDA_MONITOR do not pause recording.
    assert!(classify_protected_window(
        "valorant-win64-shipping.exe",
        r"C:\Riot Games\VALORANT\live\ShooterGame\Binaries\Win64\VALORANT-Win64-Shipping.exe",
        "",
        WDA_MONITOR.0,
        0,
        100,
        100,
        1,
        Some(1),
        none,
    )
    .is_none());
    assert!(classify_protected_window(
        "valorant-win64-shipping.exe",
        r"C:\Riot Games\VALORANT\live\ShooterGame\Binaries\Win64\VALORANT-Win64-Shipping.exe",
        "Helper",
        WDA_MONITOR.0,
        WS_EX_TOOLWINDOW.0,
        800,
        600,
        1,
        Some(1),
        none,
    )
    .is_none());
    assert!(classify_protected_window(
        "valorant-win64-shipping.exe",
        r"C:\Riot Games\VALORANT\live\ShooterGame\Binaries\Win64\VALORANT-Win64-Shipping.exe",
        "Overlay",
        WDA_MONITOR.0,
        WS_EX_NOACTIVATE.0,
        800,
        600,
        1,
        Some(1),
        none,
    )
    .is_none());
    // Fullscreen click-through overlay surfaces (WS_EX_TRANSPARENT) do not pause recording.
    for affinity in [WDA_MONITOR.0, WDA_EXCLUDEFROMCAPTURE.0] {
        assert!(classify_protected_window(
            "valorant-win64-shipping.exe",
            r"C:\Riot Games\VALORANT\live\ShooterGame\Binaries\Win64\VALORANT-Win64-Shipping.exe",
            "Overlay",
            affinity,
            WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0,
            1920,
            1080,
            1,
            Some(1),
            none,
        )
        .is_none());
    }

    // User-ignored apps skip DisplayAffinity checks, but DRM streaming services still block.
    let ignored = vec![
        "valorant-win64-shipping.exe".to_string(),
        "chrome.exe".to_string(),
    ];
    assert!(classify_protected_window(
        "valorant-win64-shipping.exe",
        r"C:\Riot Games\VALORANT\live\ShooterGame\Binaries\Win64\VALORANT-Win64-Shipping.exe",
        "VALORANT",
        WDA_MONITOR.0,
        0,
        1920,
        1080,
        1,
        Some(1),
        &ignored,
    )
    .is_none());
    assert!(classify_protected_window(
        "valorant-win64-shipping.exe",
        r"C:\Riot Games\VALORANT\live\ShooterGame\Binaries\Win64\VALORANT-Win64-Shipping.exe",
        "VALORANT",
        WDA_EXCLUDEFROMCAPTURE.0,
        0,
        1920,
        1080,
        1,
        Some(1),
        &ignored,
    )
    .is_none());
    assert_eq!(
        classify_protected_window(
            "chrome.exe",
            r"C:\Chrome\chrome.exe",
            "Stranger Things - Netflix - Google Chrome",
            WDA_NONE.0,
            0,
            1920,
            1080,
            1,
            Some(1),
            &ignored,
        ),
        Some(("Netflix".to_string(), ProtectedReason::DrmService))
    );
}

#[test]
fn process_snapshot_resolves_roots_prefers_audio_and_keeps_java_pid() {
    let snap = ProcessSnapshot::from_entries(&[
        (10, 4, "explorer.exe"),
        // Multi-process Electron app (Discord): root 100 -> renderer 101 -> audio utility 102
        (100, 10, "Discord.exe"),
        (101, 100, "Discord.exe"),
        (102, 101, "Discord.exe"),
        // Two independent Chrome roots: 200 (silent) and 300 (child 301 playing audio)
        (200, 10, "chrome.exe"),
        (201, 200, "chrome.exe"),
        (300, 10, "chrome.exe"),
        (301, 300, "chrome.exe"),
        // Minecraft Java spawned by another Java launcher
        (400, 10, "javaw.exe"),
        (500, 400, "javaw.exe"),
        // Same exe spawned across an intermediate helper wrapper
        (600, 10, "game.exe"),
        (601, 600, "helper.exe"),
        (602, 601, "game.exe"),
        // Synthetic parent cycle must never hang
        (900, 901, "loop.exe"),
        (901, 900, "loop.exe"),
    ]);

    assert_eq!(snap.root_pids_for_exe("discord.exe", 9999), vec![100]);
    assert_eq!(snap.root_pids_for_exe("game.exe", 9999), vec![600]);
    assert!(snap.is_descendant_of(102, 100));
    assert!(!snap.is_descendant_of(100, 102));

    let audio: std::collections::HashSet<u32> = [301].into_iter().collect();
    assert_eq!(
        snap.select_capture_pid("chrome.exe", None, &audio, 9999),
        Some(300)
    );
    assert_eq!(
        snap.select_capture_pid("discord.exe", Some(102), &audio, 9999),
        Some(100)
    );
    assert_eq!(
        snap.select_capture_pid("game.exe", Some(602), &audio, 9999),
        Some(600)
    );
    // Shared Java runtime keeps the exact window PID rather than climbing to a launcher JVM.
    assert_eq!(
        snap.select_capture_pid("javaw.exe", Some(500), &audio, 9999),
        Some(500)
    );
    assert!(!snap.is_descendant_of(900, 10));
    assert!(snap.root_pids_for_exe("loop.exe", 9999).is_empty());
}
