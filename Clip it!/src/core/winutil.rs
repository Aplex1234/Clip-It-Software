//! Native Windows utilities via the `windows` crate:
//! single-instance mutex & named pipe IPC, Startup registry entry, foreground game detection,
//! process enumeration, elevation checks, shell reveal/open, monitor enumeration, and DWM titlebar.

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use once_cell::sync::Lazy;
use windows::core::{implement, Error as WinError, Ref, BOOL, HRESULT, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, E_ABORT, E_ACCESSDENIED,
    HANDLE, HWND, LPARAM, POINT, RECT, S_FALSE, S_OK,
};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_CLOAKED};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayDevicesW, DISPLAY_DEVICEW, EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, DEVMODEW,
    ENUM_CURRENT_SETTINGS, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, GetDiskFreeSpaceExW, GetDriveTypeW, GetFileVersionInfoSizeW, GetFileVersionInfoW,
    GetFullPathNameW, GetVolumeNameForVolumeMountPointW, GetVolumePathNameW, MoveFileExW, ReadFile,
    VerQueryValueW, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE, FILE_SHARE_NONE,
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MOVE_FILE_FLAGS, OPEN_EXISTING,
    PIPE_ACCESS_INBOUND,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
    COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetKeyValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE,
    KEY_SET_VALUE, REG_DWORD, REG_SZ, REG_VALUE_TYPE, RRF_RT_REG_SZ,
};
use windows::Win32::System::Threading::{
    AttachThreadInput, CreateMutexW, GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW,
    PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows::Win32::UI::Shell::{
    FileOperation, IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl,
    IShellItem, SHChangeNotify, SHCreateItemFromParsingName, SetCurrentProcessExplicitAppUserModelID,
    SHCNE_ASSOCCHANGED, SHCNF_IDLIST,
    ShellExecuteW, COPYENGINE_E_ACCESSDENIED_READONLY, COPYENGINE_E_ACCESS_DENIED_SRC,
    COPYENGINE_E_SHARING_VIOLATION_SRC, COPYENGINE_E_USER_CANCELLED, FILEOPERATION_FLAGS,
    FOFX_ADDUNDORECORD, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE, FOF_ALLOWUNDO, FOF_NO_UI,
    TSF_DELETE_RECYCLE_IF_POSSIBLE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, EnumChildWindows, EnumWindows,
    GetClassNameW, GetForegroundWindow, GetWindow, GetWindowDisplayAffinity, GetWindowLongW,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic,
    IsWindow, IsWindowVisible, PostMessageW, SetForegroundWindow, SetWindowPos, ShowWindow,
    GWL_EXSTYLE, GW_OWNER, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    SW_HIDE, SW_RESTORE, SW_SHOW, SW_SHOWNORMAL, WDA_EXCLUDEFROMCAPTURE, WDA_MONITOR, WDA_NONE,
    WM_CLOSE, WM_PAINT, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = super::version::APP_NAME;
const LEGACY_RUN_VALUE: &str = "Laugh Clipper";
pub const MUTEX_NAME: &str = if super::version::LOCAL_TEST { "ClipItRunningTest221" } else { "ClipItRunning" };
const PIPE_NAME: &str = if super::version::LOCAL_TEST { r"\\.\pipe\ClipIt-single-instance-test221" } else { r"\\.\pipe\ClipIt-single-instance" };

pub const SYSTEM_EXES: &[&str] = &[
    "explorer.exe",
    "applicationframehost.exe",
    "textinputhost.exe",
    "systemsettings.exe",
    "shellexperiencehost.exe",
    "searchhost.exe",
    "startmenuexperiencehost.exe",
    "lockapp.exe",
];

const GAME_FOLDERS: &[&str] = &[
    r"\steamapps\common\",
    r"\epic games\",
    r"\xboxgames\",
    r"\riot games\",
    r"\ea games\",
    r"\origin games\",
    r"\ubisoft game launcher\games\",
    r"\gog galaxy\games\",
    r"\gog games\",
    r"\rockstar games\",
    r"\amazon games\library\",
    r"\itch\apps\",
    r"\roblox\versions\",
    r"\bloxstrap\versions\",
    r"\fishstrap\versions\",
    r"\windowsapps\robloxcorporation.roblox",
];

const NOT_GAME_FOLDERS: &[&str] = &[
    r"\riot client\",
    r"\epic games\launcher\",
    r"\wallpaper_engine\",
    r"\rockstar games\launcher\",
    r"\rockstar games\social club\",
];

const NOT_GAME_EXES: &[&str] = &[
    "robloxstudiobeta.exe",
    "robloxstudiolauncherbeta.exe",
    "nvidia overlay.exe",
    "nvsphelper64.exe",
    "gamebar.exe",
    "gamebarpresencewriter.exe",
    "rtss.exe",
    "clip-it.exe", "clipit.exe", "clip it!.exe", "laugh-clipper.exe",
    "chrome.exe", "chrome_proxy.exe", "chromium.exe", "msedge.exe",
    "msedge_proxy.exe", "msedgewebview2.exe", "firefox.exe", "brave.exe", "brave_proxy.exe",
    "opera.exe", "opera_gx.exe", "vivaldi.exe", "arc.exe", "zen.exe", "waterfox.exe",
    "librewolf.exe", "floorp.exe", "duckduckgo.exe", "browser.exe", "youtube.exe",
    "t3 code.exe", "t3code.exe", "t3-code.exe", "code.exe", "cursor.exe", "devenv.exe",
    "powerpnt.exe", "winword.exe", "excel.exe", "outlook.exe", "onenote.exe",
    "discord.exe", "spotify.exe", "slack.exe", "teams.exe", "ms-teams.exe",
    "vlc.exe", "mpv.exe", "wmplayer.exe", "obs64.exe", "obs32.exe",
    "steam.exe", "steamwebhelper.exe", "riotclientservices.exe", "battle.net.exe",
    "eadesktop.exe", "upc.exe", "galaxyclient.exe", "epicwebhelper.exe",
    "unrealeditor.exe", "unrealeditor-win64-development.exe", "ue4editor.exe",
];

/// Popular standalone / non-Steam games recognized directly by executable name, paired with a clean
/// display name (so e.g. `RobloxPlayerBeta.exe` shows as `"Roblox"` rather than `"Roblox Game Client"`).
const KNOWN_GAME_EXES: &[(&str, &str)] = &[
    ("robloxplayerbeta.exe", "Roblox"),
    ("cs2.exe", "Counter-Strike 2"),
    ("r5apex.exe", "Apex Legends"),
    ("r5apex_dx12.exe", "Apex Legends"),
    ("rocketleague.exe", "Rocket League"),
    ("dota2.exe", "Dota 2"),
    ("gta5.exe", "Grand Theft Auto V"),
    ("gta5_enhanced.exe", "Grand Theft Auto V"),
    ("eldenring.exe", "Elden Ring"),
    ("rustclient.exe", "Rust"),
    ("minecraft.windows.exe", "Minecraft"),
    ("overwatch.exe", "Overwatch"),
    ("wow.exe", "World of Warcraft"),
    ("wowclassic.exe", "World of Warcraft Classic"),
    ("hearthstone.exe", "Hearthstone"),
    ("diablo iv.exe", "Diablo IV"),
    ("genshinimpact.exe", "Genshin Impact"),
    ("starrail.exe", "Honkai: Star Rail"),
    ("zenlesszonezero.exe", "Zenless Zone Zero"),
    ("escapefromtarkov.exe", "Escape from Tarkov"),
    ("osu!.exe", "osu!"),
    ("runelite.exe", "RuneLite"),
    ("rs2client.exe", "RuneScape"),
    ("worldoftanks.exe", "World of Tanks"),
    ("aces.exe", "War Thunder"),
    ("valorant-win64-shipping.exe", "VALORANT"),
    ("valorant.exe", "VALORANT"),
    ("league of legends.exe", "League of Legends"),
    ("fortniteclient-win64-shipping.exe", "Fortnite"),
];

const NOT_GAME_WORDS: &[&str] = &[
    "launcher",
    "crash",
    "report",
    "helper",
    "setup",
    "unins",
    "redist",
    "installer",
    "updater",
    "anticheat",
];

static APP_MUTEX: Lazy<Mutex<Option<isize>>> = Lazy::new(|| Mutex::new(None));
static DESCRIPTIONS: Lazy<Mutex<HashMap<String, String>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

const BENIGN_OVERLAY_EXES: &[&str] = &[
    "clip-it.exe",
    "clipit.exe",
    "clip it!.exe",
    "laugh-clipper.exe",
    "nvidia overlay.exe",
    "nvsphelper64.exe",
    "nvcontainer.exe",
    "nvidia share.exe",
    "gamebar.exe",
    "gamebarpresencewriter.exe",
    "rtss.exe",
    "rtsshooksloader64.exe",
    "obs64.exe",
    "obs32.exe",
    "discord.exe",
    "discordptb.exe",
    "discordcanary.exe",
    "overwolf.exe",
    "overwolfbrowser.exe",
    "medal.exe",
    "medalencoder.exe",
    "steelseriesgg.exe",
    "steelseriesggclient.exe",
    "outplayed.exe",
    "snippingtool.exe",
    "screenclippinghost.exe",
    "steam.exe",
    "steamwebhelper.exe",
    "gameoverlayui.exe",
];

const BROWSER_EXES: &[&str] = &[
    "msedge.exe",
    "msedge_proxy.exe",
    "msedgewebview2.exe",
    "chrome.exe",
    "chrome_proxy.exe",
    "chromium.exe",
    "firefox.exe",
    "brave.exe",
    "brave_proxy.exe",
    "opera.exe",
    "opera_gx.exe",
    "vivaldi.exe",
    "arc.exe",
    "zen.exe",
    "waterfox.exe",
    "librewolf.exe",
    "floorp.exe",
    "duckduckgo.exe",
    "browser.exe",
    "applicationframehost.exe",
];

pub fn to_wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub fn from_wide_slice(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub fn set_app_id(app_id: &str) {
    let w = to_wide(app_id);
    unsafe {
        let _ = SetCurrentProcessExplicitAppUserModelID(PCWSTR(w.as_ptr()));
    }
}

/// Atomically replace `dst` with `src` using `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`.
pub fn replace_file_atomic(src: &Path, dst: &Path) -> std::io::Result<()> {
    let src_w = to_wide(&src.to_string_lossy());
    let dst_w = to_wide(&dst.to_string_lossy());
    unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))
    }
}

/// Atomically move `src` to `dst` without overwriting an existing file.
/// Returns `ErrorKind::AlreadyExists` if `dst` already exists.
pub fn move_file_noclobber(src: &Path, dst: &Path) -> std::io::Result<()> {
    let src_w = to_wide(&src.to_string_lossy());
    let dst_w = to_wide(&dst.to_string_lossy());
    unsafe {
        MoveFileExW(
            PCWSTR(src_w.as_ptr()),
            PCWSTR(dst_w.as_ptr()),
            MOVE_FILE_FLAGS(0),
        )
        .map_err(|e| {
            let code = e.code();
            if code == ERROR_ALREADY_EXISTS.to_hresult() || code == ERROR_FILE_EXISTS.to_hresult() {
                std::io::Error::new(std::io::ErrorKind::AlreadyExists, e.to_string())
            } else {
                std::io::Error::new(std::io::ErrorKind::Other, e.to_string())
            }
        })
    }
}

/// Create the single-instance mutex. Returns `true` if this process is the primary instance,
/// or `false` if another instance already holds the mutex.
pub fn create_mutex(name: &str) -> bool {
    let w = to_wide(name);
    match unsafe { CreateMutexW(None, false, PCWSTR(w.as_ptr())) } {
        Ok(h) => {
            let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
            if already {
                unsafe {
                    let _ = CloseHandle(h);
                }
                false
            } else {
                *APP_MUTEX.lock().unwrap() = Some(h.0 as isize);
                true
            }
        }
        Err(_) => true,
    }
}

pub fn release_mutex() {
    if let Some(raw) = APP_MUTEX.lock().unwrap().take() {
        unsafe {
            let _ = CloseHandle(HANDLE(raw as *mut _));
        }
    }
}

/// The file Windows asked us to open, if any. Everything starting with `--` is one of our flags.
pub fn file_argument(args: impl IntoIterator<Item = OsString>) -> Option<PathBuf> {
    args.into_iter()
        .find(|a| !a.is_empty() && !a.to_string_lossy().starts_with("--"))
        .and_then(|a| std::path::absolute(a).ok())
}

const SHOW: &[u8] = b"show";
/// Windows paths never exceed 32,767 UTF-16 units.
const MAX_MESSAGE: usize = SHOW.len() + 32_767 * 2;

/// `show`, followed by the UTF-16 path of a file to open when there is one.
fn encode_show(file: Option<&Path>) -> Vec<u8> {
    let path = file.into_iter().flat_map(|f| f.as_os_str().encode_wide()).flat_map(u16::to_le_bytes);
    SHOW.iter().copied().chain(path).collect()
}

/// Any program run by this user can write to the pipe. A malformed path only shows the window.
fn decode_show(message: &[u8]) -> Option<PathBuf> {
    let path = message.strip_prefix(SHOW)?;
    if path.is_empty() || path.len() % 2 != 0 || message.len() > MAX_MESSAGE {
        return None;
    }
    let wide: Vec<u16> = path.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    (!wide.contains(&0)).then(|| PathBuf::from(OsString::from_wide(&wide)))
}

/// Try to signal an already-running instance via named pipe. Returns `true` if another
/// instance was reached and notified to show its window, and open `file` if given.
pub fn notify_existing_instance(file: Option<&Path>) -> bool {
    notify_pipe(PIPE_NAME, file)
}

fn notify_pipe(name: &str, file: Option<&Path>) -> bool {
    let w = to_wide(name);
    let handle = unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            FILE_GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    };
    let Ok(h) = handle else {
        return false;
    };
    let msg = encode_show(file);
    let mut written = 0u32;
    let ok = unsafe { WriteFile(h, Some(&msg), Some(&mut written), None).is_ok() };
    unsafe {
        let _ = CloseHandle(h);
    }
    ok
}

/// Start a background named-pipe listener so second launches bring this window to the front.
pub fn start_single_instance_server(
    stop: std::sync::Arc<AtomicBool>,
    on_show: impl Fn(Option<PathBuf>) + Send + 'static,
) {
    serve_pipe(PIPE_NAME, stop, on_show);
}

fn serve_pipe(
    name: &str,
    stop: std::sync::Arc<AtomicBool>,
    on_show: impl Fn(Option<PathBuf>) + Send + 'static,
) {
    let w = to_wide(name);
    std::thread::Builder::new()
        .name("single-instance".to_string())
        .spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let pipe = unsafe {
                    CreateNamedPipeW(
                        PCWSTR(w.as_ptr()),
                        PIPE_ACCESS_INBOUND,
                        PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                        4,
                        64,
                        64,
                        0,
                        None,
                    )
                };
                if pipe.is_invalid() {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    continue;
                }
                let h = pipe;
                // An error here can also mean the sender is already connected, so read either way.
                let _ = unsafe { ConnectNamedPipe(h, None) };
                if stop.load(Ordering::Relaxed) {
                    unsafe {
                        let _ = CloseHandle(h);
                    }
                    break;
                }
                // The sender closes its end after one message.
                let mut message = Vec::new();
                let mut buf = [0u8; 4096];
                while message.len() <= MAX_MESSAGE {
                    let mut read = 0u32;
                    let ok = unsafe { ReadFile(h, Some(&mut buf), Some(&mut read), None).is_ok() };
                    if !ok || read == 0 {
                        break;
                    }
                    message.extend_from_slice(&buf[..read as usize]);
                }
                if !message.is_empty() {
                    on_show(decode_show(&message));
                }
                unsafe {
                    let _ = DisconnectNamedPipe(h);
                }
                unsafe {
                    let _ = CloseHandle(h);
                }
            }
        })
        .ok();
}

/// Poke our own inbound pipe during shutdown using write-only access so `ConnectNamedPipe` exits cleanly.
pub fn stop_single_instance_server() {
    let w = to_wide(PIPE_NAME);
    if let Ok(h) = unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            FILE_GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    } {
        unsafe {
            let _ = CloseHandle(h);
        }
    }
}

// ============================================================================
// Start with Windows (HKCU\...\Run)
// ============================================================================

pub fn launch_command() -> String {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ClipIt.exe"));
    format!("\"{}\" --minimized", exe.display())
}

pub fn startup_enabled() -> bool {
    if super::version::STORE {
        return super::store::startup_enabled();
    }
    let key_w = to_wide(RUN_KEY);
    let val_w = to_wide(RUN_VALUE);
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key_w.as_ptr()),
            Some(0),
            KEY_QUERY_VALUE,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let res = RegQueryValueExW(hkey, PCWSTR(val_w.as_ptr()), None, None, None, None);
        let _ = RegCloseKey(hkey);
        res.is_ok()
    }
}

pub fn set_startup(on: bool) {
    if super::version::PREVIEW || super::version::design_preview() {
        return;
    }
    if super::version::STORE {
        return super::store::set_startup(on);
    }
    let key_w = to_wide(RUN_KEY);
    let val_w = to_wide(RUN_VALUE);
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key_w.as_ptr()),
            Some(0),
            KEY_SET_VALUE,
            &mut hkey,
        )
        .is_err()
        {
            log::warn!("Couldn't open HKCU Run registry key");
            return;
        }
        if on {
            let cmd = to_wide(&launch_command());
            let bytes = std::slice::from_raw_parts(cmd.as_ptr() as *const u8, cmd.len() * 2);
            if RegSetValueExW(hkey, PCWSTR(val_w.as_ptr()), Some(0), REG_SZ, Some(bytes)).is_err() {
                log::warn!("Couldn't write startup registry value");
            }
        } else {
            let _ = RegDeleteValueW(hkey, PCWSTR(val_w.as_ptr()));
        }
        let _ = RegCloseKey(hkey);
    }
}

pub fn migrate_startup() {
    if super::version::PREVIEW { return; }
    let mut had_legacy = false;
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let legacy = PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("Startup")
            .join("Laugh Clipper.vbs");
        if legacy.exists() && std::fs::remove_file(&legacy).is_ok() {
            had_legacy = true;
        }
    }
    // Migrate legacy HKCU\...\Run "Laugh Clipper" entry to "Clip it!"
    let key_w = to_wide(RUN_KEY);
    let legacy_val_w = to_wide(LEGACY_RUN_VALUE);
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key_w.as_ptr()),
            Some(0),
            KEY_QUERY_VALUE | KEY_SET_VALUE,
            &mut hkey,
        )
        .is_ok()
        {
            if RegQueryValueExW(hkey, PCWSTR(legacy_val_w.as_ptr()), None, None, None, None).is_ok()
            {
                let _ = RegDeleteValueW(hkey, PCWSTR(legacy_val_w.as_ptr()));
                had_legacy = true;
            }
            let _ = RegCloseKey(hkey);
        }
    }
    let installed_in_programs = std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().to_lowercase().contains(r"\programs\"))
        .unwrap_or(false);
    if had_legacy || (startup_enabled() && super::version::is_packaged() && installed_in_programs) {
        set_startup(true);
    }
}

// ============================================================================
// "Open with" list (HKCU\Software\Classes)
// ============================================================================

/// installer/ClipIt.iss removes the public one on uninstall.
const OPEN_WITH_ID: &str = if super::version::DEV_BUILD { "ClipIt.Dev.Media" } else { "ClipIt.Media" };

/// Offer the app in Explorer's "Open with" list. This never changes a default app.
/// The Store package lists its file types in its manifest instead.
/// Dev builds move between file names, so the stored command is checked on every start.
pub fn register_open_with() {
    use super::version;
    if cfg!(debug_assertions) || version::LOCAL_TEST || version::PREVIEW || version::STORE || !version::is_packaged() {
        return;
    }
    let Ok(exe) = std::env::current_exe() else { return };
    match write_open_with(r"Software\Classes", &exe) {
        Ok(true) => unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) },
        Ok(false) => (),
        Err(e) => log::warn!("Couldn't add the app to Open with: {e}"),
    }
}

/// Returns `false` when `exe` was already registered under `classes`.
fn write_open_with(classes: &str, exe: &Path) -> windows::core::Result<bool> {
    let exe = exe.display();
    let id = format!(r"{classes}\{OPEN_WITH_ID}");
    let command_key = format!(r"{id}\shell\open\command");
    let command = format!("\"{exe}\" \"%1\"");
    let listed = |ext| user_string(&format!(r"{classes}\{ext}\OpenWithProgids"), OPEN_WITH_ID).is_some();
    // A later version may support more file types under the same command.
    if user_string(&command_key, "").as_deref() == Some(command.as_str())
        && super::clips::media_extensions().all(listed)
    {
        return Ok(false);
    }
    let app = super::version::APP_NAME;
    set_user_string(&id, "", &format!("{app} media"))?;
    set_user_string(&format!(r"{id}\DefaultIcon"), "", &format!("\"{exe}\",0"))?;
    set_user_string(&format!(r"{id}\Application"), "ApplicationName", app)?;
    set_user_string(&format!(r"{id}\Application"), "ApplicationIcon", &format!("\"{exe}\",0"))?;
    for ext in super::clips::media_extensions() {
        set_user_string(&format!(r"{classes}\{ext}\OpenWithProgids"), OPEN_WITH_ID, "")?;
    }
    // Written last, so an interrupted registration runs again next time.
    set_user_string(&command_key, "", &command)?;
    Ok(true)
}

fn set_user_string(key: &str, name: &str, value: &str) -> windows::core::Result<()> {
    let (key, name, value) = (to_wide(key), to_wide(name), to_wide(value));
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            REG_SZ.0,
            Some(value.as_ptr().cast()),
            (value.len() * 2) as u32,
        )
        .ok()
    }
}

fn user_string(key: &str, name: &str) -> Option<String> {
    let (key, name) = (to_wide(key), to_wide(name));
    let mut buf = vec![0u16; 33_000];
    let mut bytes = (buf.len() * 2) as u32;
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
        .ok()
        .ok()?;
    }
    Some(from_wide_slice(&buf))
}

// ============================================================================
// Foreground app, running apps, game library detection
// ============================================================================

pub fn process_path(pid: u32) -> String {
    if pid == 0 {
        return String::new();
    }
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return String::new();
        };
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            h,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(h);
        if ok.is_ok() {
            String::from_utf16_lossy(&buf[..len as usize])
        } else {
            String::new()
        }
    }
}

fn is_cloaked(hwnd: HWND) -> bool {
    unsafe {
        let mut cloaked: u32 = 0;
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut _ as *mut _,
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
    }
}

/// Resolve the owning `(pid, exe_path)` for `hwnd`, unwrapping UWP apps hosted inside
/// `ApplicationFrameHost.exe` (such as Microsoft Store Roblox or Minecraft Bedrock) to their
/// real child app process.
fn window_process_info(hwnd: HWND) -> (u32, String) {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return (0, String::new());
        }
        let path = process_path(pid);
        let exe = Path::new(&path)
            .file_name()
            .map(|f| f.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if exe == "applicationframehost.exe" {
            struct ChildCtx {
                host_pid: u32,
                found: Option<(u32, String)>,
            }
            unsafe extern "system" fn child_proc(child: HWND, lparam: LPARAM) -> BOOL {
                let ctx = &mut *(lparam.0 as *mut ChildCtx);
                let mut cpid = 0u32;
                GetWindowThreadProcessId(child, Some(&mut cpid));
                if cpid != 0 && cpid != ctx.host_pid {
                    let cpath = process_path(cpid);
                    if !cpath.is_empty() {
                        ctx.found = Some((cpid, cpath));
                        return BOOL(0);
                    }
                }
                BOOL(1)
            }
            let mut ctx = ChildCtx {
                host_pid: pid,
                found: None,
            };
            let _ = EnumChildWindows(
                Some(hwnd),
                Some(child_proc),
                LPARAM(&mut ctx as *mut ChildCtx as isize),
            );
            if let Some(real) = ctx.found {
                return real;
            }
        }
        (pid, path)
    }
}

#[derive(Debug, Clone)]
pub struct AppWindow {
    pub pid: u32,
    pub path: String,
    pub exe: String,
    pub minecraft_java: bool,
    pub minimized: bool,
    pub monitor: isize,
}

impl AppWindow {
    // Java is a shared runtime. Saving javaw.exe as Minecraft would label every
    // other Java application as a game on subsequent launches.
    pub fn game_key(&self) -> &str {
        if self.minecraft_java { "minecraft java" } else { &self.exe }
    }

    pub fn game_name(&self) -> String {
        if self.minecraft_java { "Minecraft".into() } else { game_display_name(&self.path) }
    }
}

fn minecraft_client(class: &str, title: &str, path: &str) -> bool {
    if !matches!(class, "GLFW30" | "LWJGL") {
        return false;
    }
    let title = title.trim().to_ascii_lowercase();
    if title == "minecraft" || title.starts_with("minecraft*") || title.starts_with("minecraft ") {
        return true;
    }
    // Some modpacks replace the entire title. Only accept a dedicated runtime
    // folder in that case, never a generic system Java installation.
    let path = path.to_ascii_lowercase().replace('/', "\\");
    path.contains(r"\.minecraft\runtime\") || path.contains(r"\curseforge\minecraft\install\java\")
}

fn is_minecraft_java(hwnd: HWND, exe: &str, path: &str) -> bool {
    if !matches!(exe, "javaw.exe" | "java.exe") {
        return false;
    }
    let mut class = [0u16; 64];
    let mut title = [0u16; 96];
    let n = unsafe { GetClassNameW(hwnd, &mut class) } as usize;
    let m = unsafe { GetWindowTextW(hwnd, &mut title) } as usize;
    minecraft_client(
        &String::from_utf16_lossy(&class[..n]),
        &String::from_utf16_lossy(&title[..m]),
        path,
    )
}

pub fn foreground_window() -> Option<AppWindow> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        let (pid, path) = window_process_info(hwnd);
        let exe = Path::new(&path)
            .file_name()?
            .to_string_lossy()
            .to_lowercase();
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST).0 as isize;
        Some(AppWindow {
            pid,
            minecraft_java: is_minecraft_java(hwnd, &exe, &path),
            path,
            exe,
            monitor,
            minimized: false,
        })
    }
}

/// Top-level app windows in front-to-back order. A minimized game still counts
/// for sound profiles, but cannot supply a video label.
pub fn open_windows() -> Vec<AppWindow> {
    struct Ctx {
        me: u32,
        list: Vec<AppWindow>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx);
        if IsWindowVisible(hwnd).as_bool()
            && !is_cloaked(hwnd)
            && GetWindow(hwnd, GW_OWNER)
                .map(|w| w.0.is_null())
                .unwrap_or(true)
            && (GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0) == 0
        {
            let mut r = RECT::default();
            if GetWindowRect(hwnd, &mut r).is_ok() && r.right > r.left && r.bottom > r.top {
                let (pid, path) = window_process_info(hwnd);
                if pid != 0 && pid != ctx.me && !path.is_empty() {
                    let exe = Path::new(&path)
                        .file_name()
                        .map(|f| f.to_string_lossy().to_lowercase())
                        .unwrap_or_default();
                    if !exe.is_empty() && !SYSTEM_EXES.contains(&exe.as_str()) {
                        let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST).0 as isize;
                        ctx.list.push(AppWindow {
                            pid,
                            minecraft_java: is_minecraft_java(hwnd, &exe, &path),
                            path,
                            exe,
                            minimized: IsIconic(hwnd).as_bool(),
                            monitor: mon,
                        });
                    }
                }
            }
        }
        BOOL(1)
    }

    let mut ctx = Ctx {
        me: std::process::id(),
        list: Vec::new(),
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.list
}

/// Use the same identities as automatic detection in the manual game picker.
pub fn running_apps() -> Vec<AppWindow> {
    let mut paths = HashMap::new();
    for w in open_windows() {
        paths.entry(w.game_key().to_owned()).or_insert(w);
    }
    let mut list: Vec<_> = paths.into_values().collect();
    list.sort_by_cached_key(|w| w.game_name().to_lowercase());
    list
}

// ============================================================================
// Protected / Capture-Blocking App Detection
// ============================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtectedReason {
    /// Known DRM streaming app or browser tab (Netflix, Disney+, Prime Video, etc.).
    DrmService,
    /// Window explicitly set WDA_MONITOR or WDA_EXCLUDEFROMCAPTURE.
    DisplayAffinity,
    /// Detected at runtime by DXGI (ProtectedContentMaskedOut or AccessDenied/Unsupported).
    DxgiBlocked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtectedApp {
    pub name: String,
    pub hwnd: isize,
    pub pid: u32,
    pub exe: String,
    pub title: String,
    pub monitor: isize,
    pub reason: ProtectedReason,
}

fn window_title(hwnd: HWND) -> String {
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize).min(512) + 1];
        let written = GetWindowTextW(hwnd, &mut buf);
        if written <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..written as usize])
    }
}

fn strip_browser_title(raw: &str, exe: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|&c| !matches!(c, '\u{200b}' | '\u{200c}' | '\u{200d}' | '\u{feff}'))
        .collect();
    let mut s = cleaned.trim().to_lowercase();

    for suffix in [
        " (incognito)",
        " [inprivate]",
        " - inprivate",
        " (private browsing)",
        " \u{2014} private browsing",
        " - private browsing",
    ] {
        if let Some(prefix) = s.strip_suffix(suffix) {
            s = prefix.trim_end().to_string();
        }
    }

    for suffix in [
        " - microsoft edge",
        " - google chrome",
        " - chromium",
        " \u{2014} mozilla firefox",
        " - mozilla firefox",
        " - brave",
        " - opera gx",
        " - opera",
        " - vivaldi",
        " - arc",
        " - zen browser",
        " - zen",
        " - waterfox",
        " - librewolf",
        " - floorp",
        " - duckduckgo",
    ] {
        if let Some(prefix) = s.strip_suffix(suffix) {
            s = prefix.trim_end().to_string();
            break;
        }
    }

    if exe == "msedge.exe" || exe == "msedge_proxy.exe" {
        // Edge appends e.g. " and 3 more pages - Personal" or " - Profile 1".
        for profile in [" - personal", " - work", " - guest", " - inprivate"] {
            if let Some(prefix) = s.strip_suffix(profile) {
                s = prefix.trim_end().to_string();
                break;
            }
        }
        if let Some(idx) = s.rfind(" - profile ") {
            let tail = &s[idx + " - profile ".len()..];
            if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) {
                s.truncate(idx);
                s = s.trim_end().to_string();
            }
        }
        if let Some(idx) = s.rfind(" and ") {
            let tail = &s[idx + " and ".len()..];
            let digits_len = tail.bytes().take_while(|b| b.is_ascii_digit()).count();
            if digits_len > 0 {
                let rest = &tail[digits_len..];
                if rest.starts_with(" more page") {
                    s.truncate(idx);
                    s = s.trim_end().to_string();
                }
            }
        }
    }

    s
}

fn title_matches_site(clean: &str, site: &str, edge_custom_profile: bool) -> bool {
    if clean == site {
        return true;
    }
    for sep in [" - ", " | ", " \u{2014} ", " \u{2013} ", ": "] {
        if clean.ends_with(&format!("{sep}{site}")) {
            return true;
        }
        // Edge appends custom profile names as "Page - Site - ProfileName - Microsoft Edge".
        if edge_custom_profile {
            let needle = format!("{sep}{site} - ");
            if let Some(pos) = clean.rfind(&needle) {
                let tail = &clean[pos + needle.len()..];
                if !tail.is_empty() && !tail.contains(" - ") && !tail.contains(" | ") {
                    return true;
                }
            }
        }
    }
    false
}

pub(crate) fn detect_drm_service(exe: &str, path: &str, title: &str) -> Option<&'static str> {
    let exe_l = exe.to_ascii_lowercase();
    let path_l = path.to_ascii_lowercase().replace('/', "\\");

    if exe_l == "netflix.exe" || path_l.contains(r"\windowsapps\4df9e0f8.netflix") {
        return Some("Netflix");
    }
    if exe_l == "primevideo.exe" || path_l.contains(r"\windowsapps\amazonvideo.primevideo") {
        return Some("Prime Video");
    }
    if exe_l == "disneyplus.exe" || path_l.contains(r"\windowsapps\disney.37853fc22b2ce") {
        return Some("Disney+");
    }
    if exe_l == "appletv.exe" || path_l.contains(r"\windowsapps\appleinc.appletvwin") {
        return Some("Apple TV");
    }
    if exe_l == "hulu.exe" || path_l.contains(r"\windowsapps\hulullc.huluplus") {
        return Some("Hulu");
    }
    if exe_l == "video.ui.exe" || path_l.contains(r"\windowsapps\microsoft.zunevideo") {
        return Some("Movies & TV");
    }
    if exe_l.starts_with("powerdvd") {
        return Some("PowerDVD");
    }

    if !BROWSER_EXES.contains(&exe_l.as_str()) {
        return None;
    }

    let clean = strip_browser_title(title, &exe_l);
    if clean.is_empty() {
        return None;
    }
    let edge_profile = exe_l == "msedge.exe" || exe_l == "msedge_proxy.exe";

    if title_matches_site(&clean, "netflix", edge_profile)
        || clean.starts_with("netflix - watch ")
        || clean.starts_with("netflix | ")
    {
        return Some("Netflix");
    }
    if title_matches_site(&clean, "disney+", edge_profile) || clean.starts_with("disney+ | ") {
        return Some("Disney+");
    }
    if title_matches_site(&clean, "prime video", edge_profile)
        || title_matches_site(&clean, "amazon prime video", edge_profile)
        || clean.starts_with("prime video:")
        || clean.starts_with("prime video | ")
    {
        return Some("Prime Video");
    }
    if title_matches_site(&clean, "hulu", edge_profile)
        || clean.starts_with("hulu | ")
        || clean.starts_with("hulu - watch ")
    {
        return Some("Hulu");
    }
    if title_matches_site(&clean, "apple tv+", edge_profile)
        || title_matches_site(&clean, "apple tv", edge_profile)
        || clean.starts_with("apple tv+ | ")
    {
        return Some("Apple TV");
    }
    if title_matches_site(&clean, "peacock", edge_profile)
        || title_matches_site(&clean, "peacock tv", edge_profile)
    {
        return Some("Peacock");
    }
    if title_matches_site(&clean, "paramount+", edge_profile) || clean.starts_with("paramount+ | ") {
        return Some("Paramount+");
    }
    if title_matches_site(&clean, "hbo max", edge_profile) || clean.starts_with("max | ") {
        return Some("Max");
    }
    if title_matches_site(&clean, "crunchyroll", edge_profile)
        || clean.starts_with("crunchyroll - watch ")
    {
        return Some("Crunchyroll");
    }

    None
}

fn is_benign_overlay_exe(exe: &str) -> bool {
    let exe_l = exe.to_ascii_lowercase();
    BENIGN_OVERLAY_EXES.contains(&exe_l.as_str()) || SYSTEM_EXES.contains(&exe_l.as_str())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn classify_protected_window(
    exe: &str,
    path: &str,
    title: &str,
    affinity: u32,
    ex_style: u32,
    width: i32,
    height: i32,
    monitor: isize,
    target_monitor: Option<isize>,
) -> Option<(String, ProtectedReason)> {
    // 1. Known DRM streaming apps and browser tabs affect GPU/HDCP pipelines across monitors.
    if let Some(service) = detect_drm_service(exe, path, title) {
        return Some((service.to_string(), ProtectedReason::DrmService));
    }

    if affinity == WDA_NONE.0 {
        return None;
    }

    let exe_l = exe.to_ascii_lowercase();
    if SYSTEM_EXES.contains(&exe_l.as_str()) {
        return None;
    }

    // A window that blocks capture only blanks itself, so other displays still record normally.
    let on_target = target_monitor.is_none_or(|m| m == monitor);

    // 2. WDA_MONITOR explicitly forces black-box capture blocking (never used by benign overlays).
    if affinity == WDA_MONITOR.0 && on_target {
        let name = friendly_app_name(path, &exe_l, title);
        return Some((name, ProtectedReason::DisplayAffinity));
    }

    // 3. WDA_EXCLUDEFROMCAPTURE on a substantial app window on the captured display.
    let is_tool_or_overlay =
        (ex_style & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0)) != 0 || is_benign_overlay_exe(&exe_l);
    if affinity == WDA_EXCLUDEFROMCAPTURE.0
        && !is_tool_or_overlay
        && on_target
        && width >= 200
        && height >= 150
    {
        let name = friendly_app_name(path, &exe_l, title);
        return Some((name, ProtectedReason::DisplayAffinity));
    }

    None
}

fn friendly_app_name(path: &str, exe: &str, title: &str) -> String {
    if let Some(service) = detect_drm_service(exe, path, title) {
        return service.to_string();
    }
    if !path.is_empty() {
        let desc = game_display_name(path);
        if !desc.is_empty() && !desc.eq_ignore_ascii_case("applicationframehost") {
            return desc;
        }
    }
    let trimmed = title.trim();
    if !trimmed.is_empty() {
        return trimmed.chars().take(48).collect();
    }
    Path::new(exe)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Another app".to_string())
}

/// Returns `true` if Windows is currently on the lock screen or secure desktop (e.g. UAC),
/// where DXGI temporarily denies access without any user app being at fault.
pub fn desktop_is_locked() -> bool {
    match foreground_window() {
        None => true,
        Some(fg) => fg.exe == "lockapp.exe",
    }
}

/// True when `cover` hides everything of `window` that would show on `screen`.
fn fully_covered(window: RECT, cover: RECT, screen: RECT) -> bool {
    let left = window.left.max(screen.left);
    let top = window.top.max(screen.top);
    let right = window.right.min(screen.right);
    let bottom = window.bottom.min(screen.bottom);
    left < right
        && top < bottom
        && cover.left <= left
        && cover.top <= top
        && cover.right >= right
        && cover.bottom >= bottom
}

/// Scans visible, non-minimized top-level windows for an app that prevents screen recording
/// (known DRM streaming apps/tabs or windows with display-affinity capture protection).
pub fn find_protected_app(target_monitor: Option<isize>) -> Option<ProtectedApp> {
    struct Ctx {
        me: u32,
        target_monitor: Option<isize>,
        foreground: HWND,
        /// Area of the foreground window once the front-to-back walk has passed it.
        cover: Option<RECT>,
        found: Option<ProtectedApp>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut Ctx);
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() || is_cloaked(hwnd) {
            return BOOL(1);
        }
        if !GetWindow(hwnd, GW_OWNER)
            .map(|w| w.0.is_null())
            .unwrap_or(true)
        {
            return BOOL(1);
        }
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r).is_err() || r.right <= r.left || r.bottom <= r.top {
            return BOOL(1);
        }

        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        // A streaming tab left open behind a full-screen game shows nothing and
        // cannot interfere, so it must not stop the game from being recorded.
        if let Some(cover) = ctx.cover {
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hmon, &mut info).as_bool()
                && fully_covered(r, cover, info.rcMonitor)
            {
                return BOOL(1);
            }
        }
        if hwnd == ctx.foreground && ex_style & (WS_EX_LAYERED.0 | WS_EX_TRANSPARENT.0) == 0 {
            ctx.cover = Some(r);
        }

        let (pid, path) = window_process_info(hwnd);
        if pid == 0 || pid == ctx.me {
            return BOOL(1);
        }
        let exe = Path::new(&path)
            .file_name()
            .map(|f| f.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        if exe.is_empty() {
            return BOOL(1);
        }

        let mut affinity = 0u32;
        let _ = GetWindowDisplayAffinity(hwnd, &mut affinity);
        let title = window_title(hwnd);
        let monitor = hmon.0 as isize;
        let width = r.right - r.left;
        let height = r.bottom - r.top;

        if let Some((name, reason)) = classify_protected_window(
            &exe,
            &path,
            &title,
            affinity,
            ex_style,
            width,
            height,
            monitor,
            ctx.target_monitor,
        ) {
            ctx.found = Some(ProtectedApp {
                name,
                hwnd: hwnd.0 as isize,
                pid,
                exe,
                title,
                monitor,
                reason,
            });
            return BOOL(0);
        }
        BOOL(1)
    }

    let mut ctx = Ctx {
        me: std::process::id(),
        target_monitor,
        foreground: unsafe { GetForegroundWindow() },
        cover: None,
        found: None,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.found
}

pub fn is_library_game(path: &str) -> bool {
    let p = path.to_lowercase().replace('/', "\\");
    let exe = Path::new(&p)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let stem = Path::new(&p)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    if exe.is_empty()
        || NOT_GAME_EXES.contains(&exe.as_str())
        || NOT_GAME_FOLDERS.iter().any(|f| p.contains(f))
        || NOT_GAME_WORDS.iter().any(|w| stem.contains(w))
    {
        return false;
    }
    if KNOWN_GAME_EXES.iter().any(|(k, _)| *k == exe) {
        return true;
    }
    GAME_FOLDERS.iter().any(|f| p.contains(f))
}

/// Friendly display name for a detected game executable (uses known overrides such as
/// `"Roblox"` for `RobloxPlayerBeta.exe`, falling back to the PE FileDescription).
pub fn game_display_name(path: &str) -> String {
    let p = path.to_lowercase().replace('/', "\\");
    let exe = Path::new(&p)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Some((_, name)) = KNOWN_GAME_EXES.iter().find(|(k, _)| *k == exe) {
        return (*name).to_string();
    }
    if p.contains(r"\windowsapps\robloxcorporation.roblox") {
        return "Roblox".to_string();
    }
    exe_description(path)
}

pub fn exe_description(path: &str) -> String {
    if let Some(cached) = DESCRIPTIONS.lock().unwrap().get(path) {
        return cached.clone();
    }
    let mut name = Path::new(path)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string());

    if !path.is_empty() {
        let wpath = to_wide(path);
        unsafe {
            let mut dummy = 0u32;
            let size = GetFileVersionInfoSizeW(PCWSTR(wpath.as_ptr()), Some(&mut dummy));
            if size > 0 {
                let mut data = vec![0u8; size as usize];
                if GetFileVersionInfoW(
                    PCWSTR(wpath.as_ptr()),
                    Some(0),
                    size,
                    data.as_mut_ptr() as *mut _,
                )
                .is_ok()
                {
                    let mut langs = Vec::new();
                    let trans_key = to_wide(r"\VarFileInfo\Translation");
                    let mut ptr: *mut std::ffi::c_void = std::ptr::null_mut();
                    let mut len = 0u32;
                    if VerQueryValueW(
                        data.as_ptr() as *const _,
                        PCWSTR(trans_key.as_ptr()),
                        &mut ptr,
                        &mut len,
                    )
                    .as_bool()
                        && !ptr.is_null()
                        && len >= 4
                    {
                        let pair = std::slice::from_raw_parts(ptr as *const u16, 2);
                        langs.push(format!("{:04x}{:04x}", pair[0], pair[1]));
                    }
                    langs.push("040904b0".to_string());
                    langs.push("040904e4".to_string());
                    for lang in langs {
                        let key = to_wide(&format!(r"\StringFileInfo\{}\FileDescription", lang));
                        let mut vptr: *mut std::ffi::c_void = std::ptr::null_mut();
                        let mut vlen = 0u32;
                        if VerQueryValueW(
                            data.as_ptr() as *const _,
                            PCWSTR(key.as_ptr()),
                            &mut vptr,
                            &mut vlen,
                        )
                        .as_bool()
                            && !vptr.is_null()
                            && vlen > 1
                        {
                            let slice =
                                std::slice::from_raw_parts(vptr as *const u16, vlen as usize);
                            let desc = from_wide_slice(slice).trim().to_string();
                            if !desc.is_empty() {
                                name = desc;
                                break;
                            }
                        }
                    }
                }
            }
        }
    }

    DESCRIPTIONS
        .lock()
        .unwrap()
        .insert(path.to_string(), name.clone());
    name
}

/// Open a video, sound or picture in the default app. Anything else is refused,
/// because Windows would run a program or script instead.
pub fn open_file(path: &str) -> bool {
    let file = Path::new(path);
    let media = super::clips::is_clip_media_file(file) || super::clips::is_image(file);
    if !media || !file.is_file() {
        log::warn!("Didn't open a file that isn't a clip or screenshot");
        return false;
    }
    shell_open(path)
}

/// Open a folder in File Explorer.
pub fn open_folder(path: &Path) -> bool {
    // The trailing slash stops Windows from picking `Clips.exe` over a folder named `Clips`.
    path.is_dir() && shell_open(&path.join("").to_string_lossy())
}

pub(crate) fn shell_open(path: &str) -> bool {
    let w = to_wide(path);
    let verb = to_wide("open");
    let result = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    result.0 as isize > 32
}

/// The Windows folder, so its programs are started by full path and never found by name.
fn windows_dir() -> PathBuf {
    let mut buf = [0u16; 260];
    let len = unsafe { windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW(Some(&mut buf)) } as usize;
    if len == 0 || len >= buf.len() {
        return PathBuf::from(r"C:\Windows");
    }
    PathBuf::from(String::from_utf16_lossy(&buf[..len]))
}

pub(crate) fn powershell() -> Command {
    let mut cmd = Command::new(windows_dir().join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
    cmd.env_remove("PSModulePath");
    cmd
}

pub fn reveal(path: &str) {
    let _ = Command::new(windows_dir().join("explorer.exe"))
        .arg("/select,")
        .arg(Path::new(path))
        .spawn();
}

#[derive(Debug, Clone)]
pub struct MonitorRect {
    pub handle: isize,
    pub index: usize,
    pub primary: bool,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub work_left: i32,
    pub work_top: i32,
    pub work_right: i32,
    pub work_bottom: i32,
    pub refresh_hz: u32,
}

/// Current refresh rate of a display (`\\.\DISPLAY1`, null-terminated). 60 when unknown.
pub fn display_refresh_hz(device: &[u16]) -> u32 {
    if !device.contains(&0) {
        return 60;
    }
    let mut mode = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    let ok = unsafe { EnumDisplaySettingsW(PCWSTR(device.as_ptr()), ENUM_CURRENT_SETTINGS, &mut mode) };
    // 0 and 1 mean "hardware default".
    if ok.as_bool() && mode.dmDisplayFrequency > 1 {
        mode.dmDisplayFrequency
    } else {
        60
    }
}

impl MonitorRect {
    pub fn display_id(&self) -> String {
        if self.handle == 0 { return String::new(); }
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        let mut device = DISPLAY_DEVICEW { cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
        unsafe {
            if !GetMonitorInfoW(HMONITOR(self.handle as _), &mut info.monitorInfo).as_bool() { return String::new(); }
            // EDD_GET_DEVICE_INTERFACE_NAME returns a device path, not a desktop slot.
            if EnumDisplayDevicesW(PCWSTR(info.szDevice.as_ptr()), 0, &mut device, 1).as_bool() && device.DeviceID[0] != 0 {
                return from_wide_slice(&device.DeviceID);
            }
        }
        from_wide_slice(&info.szDevice)
    }

    /// Display 1 is always Windows' main display and follows it. An `id` pins one physical display.
    pub fn matches_capture(&self, index: usize, id: &str) -> bool {
        self.handle != 0 && if id.is_empty() { self.index == index } else { self.display_id() == id }
    }

    pub fn display_label(&self) -> String {
        if self.primary {
            format!("{} · Main", self.index)
        } else {
            format!("{}", self.index)
        }
    }
}

/// All connected displays sorted primary-first, then by x, then y (matching `sorted_screens()`).
pub fn enumerate_monitors() -> Vec<MonitorRect> {
    unsafe extern "system" fn proc(
        hmon: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        let out = &mut *(lparam.0 as *mut Vec<MonitorRect>);
        let mut ex = MONITORINFOEXW::default();
        ex.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(hmon, &mut ex as *mut MONITORINFOEXW as *mut MONITORINFO).as_bool() {
            let mi = ex.monitorInfo;
            out.push(MonitorRect {
                handle: hmon.0 as isize,
                index: 0,
                primary: (mi.dwFlags & 1) != 0, // MONITORINFOF_PRIMARY
                left: mi.rcMonitor.left,
                top: mi.rcMonitor.top,
                right: mi.rcMonitor.right,
                bottom: mi.rcMonitor.bottom,
                work_left: mi.rcWork.left,
                work_top: mi.rcWork.top,
                work_right: mi.rcWork.right,
                work_bottom: mi.rcWork.bottom,
                refresh_hz: display_refresh_hz(&ex.szDevice),
            });
        }
        BOOL(1)
    }

    let mut list = Vec::<MonitorRect>::new();
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(proc), LPARAM(&mut list as *mut _ as isize));
    }
    list.sort_by_key(|m| (!m.primary, m.left, m.top));
    for (i, m) in list.iter_mut().enumerate() {
        m.index = i + 1;
    }
    if list.is_empty() {
        list.push(MonitorRect {
            handle: 0,
            index: 1,
            primary: true,
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
            work_left: 0,
            work_top: 0,
            work_right: 1920,
            work_bottom: 1040,
            refresh_hz: 60,
        });
    }
    list
}

/// Handle of the current main display, without enumerating the others.
pub fn main_monitor() -> isize {
    unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) }.0 as isize
}

/// Refresh rate of the 1-based display `index` from `enumerate_monitors`, 60 when unknown.
#[cfg(test)]
pub fn monitor_refresh_hz(index: usize) -> u32 {
    enumerate_monitors()
        .get(index.saturating_sub(1))
        .map_or(60, |m| m.refresh_hz)
}

pub fn style_dark_titlebar(hwnd: HWND, dark: bool) {
    unsafe {
        let val: i32 = if dark { 1 } else { 0 };
        let _ = DwmSetWindowAttribute(
            hwnd,
            windows::Win32::Graphics::Dwm::DWMWINDOWATTRIBUTE(20),
            &val as *const _ as *const _,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

/// A plain message with an OK button, for before the app has a window of its own.
pub fn show_message(title: &str, text: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_SETFOREGROUND};
    let (title, text) = (to_wide(title), to_wide(text));
    unsafe {
        MessageBoxW(None, PCWSTR(text.as_ptr()), PCWSTR(title.as_ptr()), MB_ICONINFORMATION | MB_SETFOREGROUND);
    }
}

/// Locate this process's main application window (`HWND`) by exact title, even when hidden.
pub fn find_own_main_window(title: &str) -> Option<HWND> {
    struct Search {
        pid: u32,
        target_title: String,
        found: Option<HWND>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let s = &mut *(lparam.0 as *mut Search);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == s.pid {
            let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            if (ex & WS_EX_TOOLWINDOW.0) == 0 {
                let len = GetWindowTextLengthW(hwnd);
                if len > 0 {
                    let mut buf = vec![0u16; (len + 1) as usize];
                    let n = GetWindowTextW(hwnd, &mut buf);
                    let text = String::from_utf16_lossy(&buf[..n as usize]);
                    if text == s.target_title {
                        s.found = Some(hwnd);
                        return BOOL(0);
                    }
                }
            }
        }
        BOOL(1)
    }

    let mut search = Search {
        pid: std::process::id(),
        target_title: title.to_string(),
        found: None,
    };
    unsafe {
        let _ = EnumWindows(Some(enum_proc), LPARAM(&mut search as *mut Search as isize));
    }
    search.found
}

/// Immediately un-hide, restore (if minimized), and bring the main window to the foreground.
/// Safe to call from any thread (including the system tray thread) while the window is hidden.
pub fn show_and_focus_window(raw_hwnd: isize) {
    if raw_hwnd == 0 {
        return;
    }
    let hwnd = HWND(raw_hwnd as *mut _);
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return;
        }
        let _ = AllowSetForegroundWindow(std::process::id());
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }

        // Briefly attach to foreground thread input so SetForegroundWindow succeeds reliably
        // even when triggered from the system tray overflow popup.
        let fg = GetForegroundWindow();
        let fg_tid = if !fg.0.is_null() {
            GetWindowThreadProcessId(fg, None)
        } else {
            0
        };
        let cur_tid = GetCurrentThreadId();
        let attached =
            fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, true).as_bool();

        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_NOTOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);

        if attached {
            let _ = AttachThreadInput(cur_tid, fg_tid, false);
        }
    }
}

/// Ensure the main window owns Win32 keyboard focus whenever it is the active
/// foreground window and no child view (such as the embedded WebView2 player)
/// should hold focus.
///
/// Closing an out-of-process WebView2 child window can leave `GetForegroundWindow()`
/// pointing at the main window while `GetFocus()` becomes `NULL`, and `winit` does
/// not call `SetFocus` on `WM_LBUTTONDOWN` or `ViewportCommand::Focus` when the
/// window is already foreground. Without Win32 keyboard focus, Windows delivers
/// normal typing as `WM_SYSKEYDOWN`/`WM_SYSCHAR` (with `KF_ALTDOWN == 0`), which
/// rings the Windows error beep (`MessageBeep`) on every character typed.
pub fn restore_keyboard_focus_if_foreground(raw_hwnd: isize) -> bool {
    if raw_hwnd == 0 {
        return false;
    }
    let hwnd = HWND(raw_hwnd as *mut _);
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool()
            || !IsWindowVisible(hwnd).as_bool()
            || IsIconic(hwnd).as_bool()
        {
            return false;
        }
        if GetForegroundWindow() != hwnd {
            return false;
        }
        if GetFocus() == hwnd {
            return false;
        }
        let _ = SetFocus(Some(hwnd));
        GetFocus() == hwnd
    }
}

/// Returns true when the given top-level window is currently the Win32 foreground window.
/// Returns true if `raw_hwnd == 0` (e.g. headless/unit tests without a native HWND).
pub fn is_foreground_window(raw_hwnd: isize) -> bool {
    if raw_hwnd == 0 {
        return true;
    }
    let hwnd = HWND(raw_hwnd as *mut _);
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool()
            || !IsWindowVisible(hwnd).as_bool()
            || IsIconic(hwnd).as_bool()
        {
            return false;
        }
        GetForegroundWindow() == hwnd
    }
}

/// Immediately hide a window to the system tray.
pub fn hide_window(raw_hwnd: isize) {
    if raw_hwnd == 0 {
        return;
    }
    let hwnd = HWND(raw_hwnd as *mut _);
    unsafe {
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
    }
}

/// Post `WM_CLOSE` directly to the main window (delivered even if hidden).
pub fn post_close_window(raw_hwnd: isize) {
    if raw_hwnd == 0 {
        return;
    }
    let hwnd = HWND(raw_hwnd as *mut _);
    unsafe {
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = PostMessageW(
                Some(hwnd),
                WM_CLOSE,
                windows::Win32::Foundation::WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

/// Post `WM_PAINT` directly into the window's message queue (delivered even while hidden via
/// `SW_HIDE`, allowing `winit`/`eframe` to process any pending `RedrawRequested` and drop out of
/// `ControlFlow::Poll` back to `ControlFlow::Wait`).
pub fn post_paint_window(raw_hwnd: isize) {
    if raw_hwnd == 0 {
        return;
    }
    let hwnd = HWND(raw_hwnd as *mut _);
    unsafe {
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = PostMessageW(
                Some(hwnd),
                WM_PAINT,
                windows::Win32::Foundation::WPARAM(0),
                LPARAM(0),
            );
        }
    }
}

/// Sleep, but wake within 50 ms once `stop` is set.
pub fn sleep_interruptible(stop: &std::sync::atomic::AtomicBool, dur: std::time::Duration) {
    let end = std::time::Instant::now() + dur;
    while !stop.load(std::sync::atomic::Ordering::Acquire) {
        let now = std::time::Instant::now();
        if now >= end {
            break;
        }
        std::thread::sleep((end - now).min(std::time::Duration::from_millis(50)));
    }
}

/// What creating the window does for the whole process. Without a window, Windows would report
/// scaled screen sizes to capture and game detection.
pub fn set_dpi_aware() {
    use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
    if let Err(e) = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) } {
        log::warn!("Couldn't follow display scaling: {e}");
    }
}

/// Ask Windows to trim unused resident pages from the process working set
/// (called when hiding to the system tray or unloading heavy AI models).
pub fn trim_working_set() {
    #[link(name = "kernel32")]
    extern "system" {
        fn SetProcessWorkingSetSize(
            hprocess: *mut std::ffi::c_void,
            dwminimumworkingsetsize: usize,
            dwmaximumworkingsetsize: usize,
        ) -> i32;
    }
    unsafe {
        let h = windows::Win32::System::Threading::GetCurrentProcess();
        let _ = SetProcessWorkingSetSize(h.0, usize::MAX, usize::MAX);
    }
}

/// Current process resident working set in megabytes (queried on demand for diagnostics).
pub fn process_memory_mb() -> Option<f64> {
    #[repr(C)]
    #[derive(Default)]
    struct ProcessMemoryCounters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn K32GetProcessMemoryInfo(
            process: *mut std::ffi::c_void,
            ppsmemcounters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }
    let mut pmc = ProcessMemoryCounters {
        cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
        ..Default::default()
    };
    let ok = unsafe {
        let h = windows::Win32::System::Threading::GetCurrentProcess();
        K32GetProcessMemoryInfo(h.0, &mut pmc, pmc.cb) != 0
    };
    ok.then_some(pmc.working_set_size as f64 / (1024.0 * 1024.0))
}

const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_REMOTE: u32 = 4;
const DRIVE_CDROM: u32 = 5;
const DRIVE_RAMDISK: u32 = 6;

const RECYCLE_OPERATION_FLAGS: FILEOPERATION_FLAGS = FILEOPERATION_FLAGS(
    FOFX_RECYCLEONDELETE.0
        | FOF_ALLOWUNDO.0
        | FOFX_ADDUNDORECORD.0
        | FOF_NO_UI.0
        | FOFX_EARLYFAILURE.0,
);

const EXPLORER_POLICIES_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer";
const BITBUCKET_VOLUME_KEY_PREFIX: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume\";

const HRESULT_FILE_NOT_FOUND: HRESULT = HRESULT(0x80070002_u32 as i32);
const HRESULT_PATH_NOT_FOUND: HRESULT = HRESULT(0x80070003_u32 as i32);

struct ComStaGuard {
    uninitialize: bool,
}

impl ComStaGuard {
    fn new() -> std::io::Result<Self> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self { uninitialize: true })
        } else {
            Err(std::io::Error::new(
                std::io::ErrorKind::Other,
                format!("COM STA initialization failed (0x{:08X})", hr.0 as u32),
            ))
        }
    }
}

impl Drop for ComStaGuard {
    fn drop(&mut self) {
        if self.uninitialize {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

#[derive(Default)]
struct RecycleSinkState {
    pre_delete_called: AtomicBool,
    pre_delete_flags: AtomicU32,
    vetoed_permanent_delete: AtomicBool,
    post_delete_called: AtomicBool,
    post_delete_hr: Mutex<Option<HRESULT>>,
    recycled_item_created: AtomicBool,
}

#[implement(IFileOperationProgressSink)]
struct RecycleOnlyProgressSink {
    state: Arc<RecycleSinkState>,
}

fn should_allow_recycle_delete(dwflags: u32) -> bool {
    (dwflags & (TSF_DELETE_RECYCLE_IF_POSSIBLE.0 as u32)) != 0
}

impl IFileOperationProgressSink_Impl for RecycleOnlyProgressSink_Impl {
    fn StartOperations(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn FinishOperations(&self, _hrresult: HRESULT) -> windows::core::Result<()> {
        Ok(())
    }

    fn PreRenameItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn PostRenameItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
        _hrrename: HRESULT,
        _psinewlycreated: Ref<'_, IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn PreMoveItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn PostMoveItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
        _hrmove: HRESULT,
        _psinewlycreated: Ref<'_, IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn PreCopyItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn PostCopyItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
        _hrcopy: HRESULT,
        _psinewlycreated: Ref<'_, IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn PreDeleteItem(
        &self,
        dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
    ) -> windows::core::Result<()> {
        self.state.pre_delete_called.store(true, Ordering::SeqCst);
        self.state.pre_delete_flags.store(dwflags, Ordering::SeqCst);
        if !should_allow_recycle_delete(dwflags) {
            self.state
                .vetoed_permanent_delete
                .store(true, Ordering::SeqCst);
            return Err(WinError::from(E_ABORT));
        }
        Ok(())
    }

    fn PostDeleteItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<'_, IShellItem>,
        hrdelete: HRESULT,
        psinewlycreated: Ref<'_, IShellItem>,
    ) -> windows::core::Result<()> {
        self.state.post_delete_called.store(true, Ordering::SeqCst);
        *self.state.post_delete_hr.lock().unwrap() = Some(hrdelete);
        self.state
            .recycled_item_created
            .store(!psinewlycreated.is_null(), Ordering::SeqCst);
        Ok(())
    }

    fn PreNewItem(
        &self,
        _dwflags: u32,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn PostNewItem(
        &self,
        _dwflags: u32,
        _psidestinationfolder: Ref<'_, IShellItem>,
        _psznewname: &PCWSTR,
        _psztemplatename: &PCWSTR,
        _dwfileattributes: u32,
        _hrnew: HRESULT,
        _psinewitem: Ref<'_, IShellItem>,
    ) -> windows::core::Result<()> {
        Ok(())
    }

    fn UpdateProgress(&self, _iworktotal: u32, _iworksofar: u32) -> windows::core::Result<()> {
        Ok(())
    }

    fn ResetTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn PauseTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn ResumeTimer(&self) -> windows::core::Result<()> {
        Ok(())
    }
}

pub(super) fn read_registry_dword(root: HKEY, subkey: &str, value_name: &str) -> Option<u32> {
    let key_w = to_wide(subkey);
    let val_w = to_wide(value_name);
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(root, PCWSTR(key_w.as_ptr()), Some(0), KEY_QUERY_VALUE, &mut hkey).is_err()
        {
            return None;
        }
        let mut reg_type = REG_VALUE_TYPE::default();
        let mut data = 0u32;
        let mut size = std::mem::size_of::<u32>() as u32;
        let res = RegQueryValueExW(
            hkey,
            PCWSTR(val_w.as_ptr()),
            None,
            Some(&mut reg_type),
            Some(&mut data as *mut u32 as *mut u8),
            Some(&mut size),
        );
        let _ = RegCloseKey(hkey);
        if res.is_ok() && reg_type == REG_DWORD && size == std::mem::size_of::<u32>() as u32 {
            Some(data)
        } else {
            None
        }
    }
}

fn normalize_shell_path(path: &Path) -> std::io::Result<PathBuf> {
    if path.as_os_str().is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "clip path is empty",
        ));
    }
    if path.as_os_str().encode_wide().any(|u| u == 0) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "clip path contains an embedded NUL character",
        ));
    }
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let raw = abs.to_string_lossy();
    let cleaned = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(local) = raw.strip_prefix(r"\\?\") {
        local.to_string()
    } else {
        raw.into_owned()
    }
    .replace('/', "\\");

    let input_w = to_wide(&cleaned);
    let needed = unsafe { GetFullPathNameW(PCWSTR(input_w.as_ptr()), None, None) };
    if needed == 0 {
        return Ok(PathBuf::from(cleaned));
    }
    let mut buf = vec![0u16; needed as usize + 1];
    let written = unsafe { GetFullPathNameW(PCWSTR(input_w.as_ptr()), Some(&mut buf), None) };
    if written == 0 || (written as usize) >= buf.len() {
        return Ok(PathBuf::from(cleaned));
    }
    Ok(PathBuf::from(OsString::from_wide(&buf[..written as usize])))
}

fn extract_volume_guid(volume_name: &str) -> Option<&str> {
    let start = volume_name.find('{')?;
    let end = volume_name[start..].find('}')?;
    let guid = &volume_name[start..=start + end];
    let inner = &guid[1..guid.len() - 1];
    let mut parts = inner.split('-');
    let valid = [8, 4, 4, 4, 12].into_iter().all(|len| {
        parts
            .next()
            .is_some_and(|p| p.len() == len && p.bytes().all(|b| b.is_ascii_hexdigit()))
    }) && parts.next().is_none();
    valid.then_some(guid)
}

fn check_drive_type_recyclable(drive_type: u32) -> std::io::Result<()> {
    match drive_type {
        DRIVE_REMOTE => Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "network drives do not support the Windows Recycle Bin (file kept intact)",
        )),
        DRIVE_REMOVABLE | DRIVE_CDROM | DRIVE_RAMDISK => Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "this drive does not support the Windows Recycle Bin (file kept intact)",
        )),
        DRIVE_FIXED => Ok(()),
        _ => Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "could not verify that this drive supports the Windows Recycle Bin (file kept intact)",
        )),
    }
}

fn resolve_recyclable_volume_guid<FMount, FDrive, FVol>(
    lookup_mount: FMount,
    lookup_drive_type: FDrive,
    lookup_volume_name: FVol,
) -> std::io::Result<String>
where
    FMount: FnOnce() -> Option<String>,
    FDrive: FnOnce(&str) -> u32,
    FVol: FnOnce(&str) -> Option<String>,
{
    let mount = lookup_mount()
        .filter(|m| !m.is_empty())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "could not verify volume mount point for the Windows Recycle Bin (file kept intact)",
            )
        })?;
    check_drive_type_recyclable(lookup_drive_type(&mount))?;
    let vol_name = lookup_volume_name(&mount).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "could not verify volume identity for the Windows Recycle Bin (file kept intact)",
        )
    })?;
    let guid = extract_volume_guid(&vol_name).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "could not parse volume GUID for the Windows Recycle Bin (file kept intact)",
        )
    })?;
    Ok(guid.to_string())
}

fn check_volume_recycle_policy(
    nuke_on_delete: Option<u32>,
    max_capacity_mb: Option<u32>,
    file_size: u64,
) -> std::io::Result<()> {
    if nuke_on_delete.is_some_and(|v| v != 0) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "the Recycle Bin is disabled for this drive (file kept intact)",
        ));
    }
    if let Some(max_mb) = max_capacity_mb {
        let max_bytes = u64::from(max_mb).saturating_mul(1024 * 1024);
        if max_mb == 0 || file_size > max_bytes {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "this file is larger than the Recycle Bin limit for this drive (file kept intact)",
            ));
        }
    }
    Ok(())
}

fn preflight_recycle_bin_check(path: &Path, file_size: u64) -> std::io::Result<()> {
    if read_registry_dword(HKEY_CURRENT_USER, EXPLORER_POLICIES_KEY, "NoRecycleFiles")
        .is_some_and(|v| v != 0)
        || read_registry_dword(HKEY_LOCAL_MACHINE, EXPLORER_POLICIES_KEY, "NoRecycleFiles")
            .is_some_and(|v| v != 0)
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "the Windows Recycle Bin is disabled by system policy (file kept intact)",
        ));
    }

    let path_str = path.to_string_lossy();
    if path_str.starts_with(r"\\") {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "network locations do not support the Windows Recycle Bin (file kept intact)",
        ));
    }

    let path_w = to_wide(&path_str);
    let guid = resolve_recyclable_volume_guid(
        || {
            let mut mount_buf = vec![0u16; path_w.len().max(260) + 16];
            unsafe { GetVolumePathNameW(PCWSTR(path_w.as_ptr()), &mut mount_buf).is_ok() }
                .then(|| from_wide_slice(&mount_buf))
        },
        |mount| {
            let mount_w = to_wide(mount);
            unsafe { GetDriveTypeW(PCWSTR(mount_w.as_ptr())) }
        },
        |mount| {
            let mount_w = to_wide(mount);
            let mut vol_buf = [0u16; 128];
            unsafe {
                GetVolumeNameForVolumeMountPointW(PCWSTR(mount_w.as_ptr()), &mut vol_buf).is_ok()
            }
            .then(|| from_wide_slice(&vol_buf))
        },
    )?;

    let key = format!("{BITBUCKET_VOLUME_KEY_PREFIX}{guid}");
    let nuke = read_registry_dword(HKEY_CURRENT_USER, &key, "NukeOnDelete");
    let max_cap = read_registry_dword(HKEY_CURRENT_USER, &key, "MaxCapacity");
    check_volume_recycle_policy(nuke, max_cap, file_size)
}

fn hresult_to_recycle_error(hr: HRESULT) -> std::io::Error {
    if hr == COPYENGINE_E_SHARING_VIOLATION_SRC {
        std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "the file is open in another app",
        )
    } else if hr == COPYENGINE_E_ACCESS_DENIED_SRC
        || hr == COPYENGINE_E_ACCESSDENIED_READONLY
        || hr == E_ACCESSDENIED
    {
        std::io::Error::new(std::io::ErrorKind::PermissionDenied, "permission denied")
    } else if hr == COPYENGINE_E_USER_CANCELLED || hr == E_ABORT {
        std::io::Error::new(
            std::io::ErrorKind::Interrupted,
            "moving the file to the Recycle Bin was cancelled",
        )
    } else if hr == HRESULT_FILE_NOT_FOUND || hr == HRESULT_PATH_NOT_FOUND {
        std::io::Error::new(std::io::ErrorKind::NotFound, "file was not found")
    } else {
        std::io::Error::new(
            std::io::ErrorKind::Other,
            format!("Windows Recycle Bin operation failed (0x{:08X})", hr.0 as u32),
        )
    }
}

fn evaluate_recycle_outcome(
    state: &RecycleSinkState,
    perform_err: Option<HRESULT>,
    aborted: Result<bool, HRESULT>,
    still_exists: bool,
) -> std::io::Result<()> {
    if state.vetoed_permanent_delete.load(Ordering::SeqCst) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Windows could not move this file to the Recycle Bin, so it was kept intact",
        ));
    }
    if let Some(hr) = *state.post_delete_hr.lock().unwrap() {
        if hr.is_err() {
            return Err(hresult_to_recycle_error(hr));
        }
    }
    if let Some(hr) = perform_err {
        return Err(hresult_to_recycle_error(hr));
    }
    match aborted {
        Ok(true) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "moving the file to the Recycle Bin was aborted",
            ));
        }
        Err(hr) => return Err(hresult_to_recycle_error(hr)),
        Ok(false) => {}
    }
    if !state.pre_delete_called.load(Ordering::SeqCst)
        || !state.post_delete_called.load(Ordering::SeqCst)
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Other,
            "Windows did not complete the Recycle Bin operation",
        ));
    }
    if !state.recycled_item_created.load(Ordering::SeqCst) {
        log::error!("IFileOperation finished deleting an item without a Recycle Bin item handle");
        return Err(std::io::Error::new(
            std::io::ErrorKind::Other,
            "Windows did not confirm the file was moved to the Recycle Bin",
        ));
    }
    if still_exists {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Other,
            "file is still on disk after the Recycle Bin operation",
        ));
    }
    Ok(())
}

fn recycle_with_ifileoperation(abs_path: &Path, flags: FILEOPERATION_FLAGS) -> std::io::Result<()> {
    let abs_owned = abs_path.to_path_buf();
    let handle = std::thread::Builder::new()
        .name("clip-recycle".to_string())
        .spawn(move || {
            let _com = ComStaGuard::new()?;
            let state = Arc::new(RecycleSinkState::default());

            let (perform_err, aborted) = {
                let wide = to_wide(&abs_owned.to_string_lossy());
                let item: IShellItem =
                    unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None) }
                        .map_err(|e| hresult_to_recycle_error(e.code()))?;
                let op: IFileOperation =
                    unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_ALL) }
                        .map_err(|e| hresult_to_recycle_error(e.code()))?;
                unsafe { op.SetOperationFlags(flags) }
                    .map_err(|e| hresult_to_recycle_error(e.code()))?;

                let sink: IFileOperationProgressSink = RecycleOnlyProgressSink {
                    state: Arc::clone(&state),
                }
                .into();
                let cookie = unsafe { op.Advise(&sink) }
                    .map_err(|e| hresult_to_recycle_error(e.code()))?;

                let delete_res = unsafe { op.DeleteItem(&item, None) };
                if let Err(e) = delete_res {
                    unsafe {
                        let _ = op.Unadvise(cookie);
                    }
                    return Err(hresult_to_recycle_error(e.code()));
                }

                let perform_res = unsafe { op.PerformOperations() };
                let aborted = unsafe { op.GetAnyOperationsAborted() }
                    .map(|b| b.as_bool())
                    .map_err(|e| e.code());
                unsafe {
                    let _ = op.Unadvise(cookie);
                }

                (perform_res.err().map(|e| e.code()), aborted)
            };

            let still_exists = std::fs::symlink_metadata(&abs_owned).is_ok();
            evaluate_recycle_outcome(&state, perform_err, aborted, still_exists)
        })
        .map_err(|e| {
            std::io::Error::new(
                std::io::ErrorKind::Other,
                format!("couldn't start Recycle Bin worker thread: {e}"),
            )
        })?;

    handle.join().map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::Other,
            "Recycle Bin worker thread terminated unexpectedly",
        )
    })?
}

static CHILDREN_CANCELLED: AtomicBool = AtomicBool::new(false);

/// Holds FFmpeg processes. Windows ends them when Clip it! closes or crashes, so none is left behind.
fn child_job() -> Option<HANDLE> {
    use windows::Win32::System::JobObjects::*;
    static JOB: once_cell::sync::Lazy<Option<isize>> = once_cell::sync::Lazy::new(|| unsafe {
        let job = CreateJobObjectW(None, PCWSTR::null()).ok()?;
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let size = std::mem::size_of_val(&limits) as u32;
        let set = SetInformationJobObject(job, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size);
        if set.is_err() {
            let _ = CloseHandle(job);
            return None;
        }
        Some(job.0 as isize)
    });
    JOB.map(|raw| HANDLE(raw as *mut _))
}

/// False when "Animation effects" is off in Windows settings.
pub fn animations_enabled() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};
    let mut on = windows::core::BOOL(1);
    let _ = unsafe {
        SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0))
    };
    on.as_bool()
}

/// `Command::output`, but the process can be stopped by `cancel_children`.
pub fn run_child(cmd: &mut std::process::Command) -> std::io::Result<std::process::Output> {
    spawn_child(cmd)?.wait_with_output()
}

/// `run_child`, but the process is ended if it takes longer than `limit`.
pub fn run_child_within(
    cmd: &mut std::process::Command,
    limit: std::time::Duration,
) -> std::io::Result<std::process::Output> {
    fn drain(mut pipe: impl std::io::Read + Send + 'static) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut data = Vec::new();
            let _ = pipe.read_to_end(&mut data);
            data
        })
    }
    let mut child = spawn_child(cmd)?;
    let stdout = child.stdout.take().map(drain);
    let stderr = child.stderr.take().map(drain);
    let started = std::time::Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() >= limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "took too long"));
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    let read = |t: Option<std::thread::JoinHandle<Vec<u8>>>| t.and_then(|t| t.join().ok()).unwrap_or_default();
    Ok(std::process::Output { status, stdout: read(stdout), stderr: read(stderr) })
}

fn spawn_child(cmd: &mut std::process::Command) -> std::io::Result<std::process::Child> {
    use std::process::Stdio;
    let cancelled = || std::io::Error::new(std::io::ErrorKind::Interrupted, "Clip it! is closing");
    if CHILDREN_CANCELLED.load(Ordering::Acquire) {
        return Err(cancelled());
    }
    let child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    if let Some(job) = child_job() {
        use std::os::windows::io::AsRawHandle;
        let process = HANDLE(child.as_raw_handle());
        let _ = unsafe { windows::Win32::System::JobObjects::AssignProcessToJobObject(job, process) };
    }
    // Closing may have begun between the first check and joining the job.
    if CHILDREN_CANCELLED.load(Ordering::Acquire) {
        cancel_children();
    }
    Ok(child)
}

/// Stop every running export. Used only when the user chooses to close without waiting.
pub fn cancel_children() {
    CHILDREN_CANCELLED.store(true, Ordering::Release);
    if let Some(job) = child_job() {
        let _ = unsafe { windows::Win32::System::JobObjects::TerminateJobObject(job, 1) };
    }
}

/// Closing was called off, so exports may run again.
pub fn allow_children() {
    CHILDREN_CANCELLED.store(false, Ordering::Release);
}

/// A file from the Windows folder, shared with other programs instead of copied into memory.
/// It stays open until the app closes, so use this only for a few files that are always needed.
pub fn map_system_file(path: &str) -> Option<&'static [u8]> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::System::Memory::{CreateFileMappingW, MapViewOfFile, FILE_MAP_READ, PAGE_READONLY};
    let file = std::fs::File::open(path).ok()?;
    let len = usize::try_from(file.metadata().ok()?.len()).ok().filter(|&n| n > 0)?;
    unsafe {
        let mapping = CreateFileMappingW(HANDLE(file.as_raw_handle()), None, PAGE_READONLY, 0, 0, None).ok()?;
        let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, len);
        let _ = CloseHandle(mapping);
        // The view keeps the file open and unchanged after both handles are closed.
        (!view.Value.is_null()).then(|| std::slice::from_raw_parts(view.Value.cast::<u8>(), len))
    }
}

const RESTARTED: &str = "--restarted=";

/// Start the app again. The new copy waits for this one to end first.
pub fn start_again() -> std::io::Result<()> {
    std::process::Command::new(std::env::current_exe()?)
        .arg(format!("{RESTARTED}{}", std::process::id()))
        .spawn()
        .map(drop)
}

fn restarted_from(args: impl IntoIterator<Item = OsString>) -> Option<u32> {
    args.into_iter().find_map(|a| a.to_str()?.strip_prefix(RESTARTED)?.parse().ok())
}

/// After `start_again`: let the old copy finish closing. True when this start is a restart.
pub fn wait_for_previous_copy() -> bool {
    use windows::Win32::System::Threading::{WaitForSingleObject, PROCESS_SYNCHRONIZE};
    let Some(pid) = restarted_from(std::env::args_os().skip(1)) else { return false };
    unsafe {
        if let Ok(old) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(old, 15_000);
            let _ = CloseHandle(old);
        }
    }
    true
}

/// Last resort when a normal exit is stuck.
pub fn end_process() -> ! {
    log::logger().flush();
    unsafe {
        let _ = windows::Win32::System::Threading::TerminateProcess(
            windows::Win32::System::Threading::GetCurrentProcess(), 0);
    }
    std::process::exit(0)
}

/// Move `path` to the Windows Recycle Bin.
///
/// Uses `IFileOperation` (`FOFX_RECYCLEONDELETE`) on a dedicated STA thread with an
/// `IFileOperationProgressSink` that vetoes any deletion lacking `TSF_DELETE_RECYCLE_IF_POSSIBLE`
/// and verifies a Recycle Bin destination item was created. Never falls back to permanent deletion.
pub fn move_to_recycle_bin(path: &Path) -> std::io::Result<()> {
    let abs = normalize_shell_path(path)?;
    let meta = std::fs::metadata(&abs)?;
    if !meta.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "only clip files can be moved to the Recycle Bin",
        ));
    }
    preflight_recycle_bin_check(&abs, meta.len())?;
    recycle_with_ifileoperation(&abs, RECYCLE_OPERATION_FLAGS)
}

/// Free disk space available to the current user on the volume containing `path`.
/// Walks up ancestors if `path` does not exist yet.
pub fn disk_free_space_bytes(path: &Path) -> Option<u64> {
    let mut probe = Some(path);
    let existing = loop {
        match probe {
            Some(p) if p.exists() => break p,
            Some(p) => probe = p.parent(),
            None => return None,
        }
    };
    let wide = to_wide(&existing.to_string_lossy());
    let mut free_avail: u64 = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(wide.as_ptr()),
            Some(&mut free_avail),
            None,
            None,
        )
        .is_ok()
    };
    ok.then_some(free_avail)
}

#[cfg(test)]
mod tests {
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
        assert!(!write_open_with(classes, old).unwrap(), "an unchanged app writes nothing");
        assert!(write_open_with(classes, new).unwrap());
        let webm = to_wide(&format!(r"{classes}\.webm"));
        unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(webm.as_ptr())).ok().unwrap() };
        assert!(write_open_with(classes, new).unwrap(), "a newly supported type is added");
        assert_eq!(
            user_string(&format!(r"{classes}\{OPEN_WITH_ID}\shell\open\command"), "").unwrap(),
            r#""C:\Clip it! Dev\clip-it-dev-2.exe" "%1""#
        );
        for ext in crate::core::clips::media_extensions() {
            assert!(user_string(&format!(r"{classes}\{ext}\OpenWithProgids"), OPEN_WITH_ID).is_some());
            if ext != ".mp4" {
                assert_eq!(user_string(&format!(r"{classes}\{ext}"), ""), None, "no default for {ext}");
            }
        }
        assert_eq!(user_string(&theirs, "").unwrap(), "Their.Player");
        assert!(user_string(&format!(r"{theirs}\OpenWithProgids"), "Their.Player").is_some());

        drop(root);
        assert_eq!(user_string(&theirs, ""), None);
    }

    #[test]
    fn uninstaller_removes_every_open_with_entry() {
        let script = include_str!("../../installer/ClipIt.iss");
        assert!(script.contains(r#"Subkey: "Software\Classes\ClipIt.Media"; Flags: uninsdeletekey"#));
        for ext in crate::core::clips::media_extensions() {
            let line = format!(r#"Subkey: "Software\Classes\{ext}\OpenWithProgids"; ValueName: "ClipIt.Media"; Flags: uninsdeletevalue"#);
            assert!(script.contains(&line), "{ext} is left behind");
        }
    }

    #[test]
    fn minecraft_java_client_windows() {
        let java = r"C:\Java\bin\javaw.exe";
        let forge = r"C:\Users\Player\curseforge\minecraft\Install\java\java-runtime-gamma\bin\javaw.exe";
        assert!(minecraft_client("GLFW30", "Minecraft* Forge 1.20.1 - Singleplayer", forge));
        assert!(minecraft_client("GLFW30", "Minecraft 1.21.4 - Multiplayer", java));
        assert!(minecraft_client("LWJGL", "Minecraft 1.8.9", java));
        assert!(minecraft_client("GLFW30", "Custom pack", forge));
        assert!(!minecraft_client("GLFW30", "Another game", java));
        assert!(!minecraft_client("SunAwtFrame", "Minecraft server", forge));
        assert!(!minecraft_client("Chrome_WidgetWin_1", "Minecraft Launcher", java));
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
            let hr = unsafe {
                CoInitializeEx(
                    None,
                    windows::Win32::System::Com::COINIT_MULTITHREADED,
                )
            };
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

        assert!(!file.exists(), "recycled file should leave its original path");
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
        for name in ["run.exe", "run.bat", "page.html", "clip.mp4.lnk", "noextension"] {
            let file = dir.path().join(name);
            std::fs::write(&file, b"").unwrap();
            assert!(!open_file(&file.to_string_lossy()), "{name}");
            assert!(!open_folder(&file), "{name}");
        }
        assert!(!open_file(&dir.path().to_string_lossy()));
        assert!(!open_file(&dir.path().join("missing.mp4").to_string_lossy()));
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
            run_child_within(powershell().args(["-NoProfile", "-Command", script]), std::time::Duration::from_secs(secs))
        };
        let started = std::time::Instant::now();
        assert_eq!(run("Start-Sleep 60", 1).unwrap_err().kind(), std::io::ErrorKind::TimedOut);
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
        assert!(!success && took < std::time::Duration::from_secs(10), "{took:?}");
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
        assert!(real.is_file(), "embedded NUL must not truncate and recycle real file");
    }

    #[test]
    fn test_preflight_policy_and_drive_type_rules() {
        assert!(check_drive_type_recyclable(DRIVE_FIXED).is_ok());
        for unsupported_drive in [0, 1, DRIVE_REMOTE, DRIVE_REMOVABLE, DRIVE_CDROM, DRIVE_RAMDISK] {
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
        ok_state.recycled_item_created.store(false, Ordering::SeqCst);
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
            detect_drm_service("chrome.exe", r"C:\Chrome\chrome.exe", "Netflix - Google Chrome"),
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
            detect_drm_service("chrome.exe", r"C:\Chrome\chrome.exe", "Hulu - Watch TV and Movies - Google Chrome"),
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
        let rect = |left, top, right, bottom| RECT { left, top, right, bottom };
        let screen = rect(0, 0, 1920, 1080);
        let game = screen;
        // A maximized browser spills a few pixels past the screen edges.
        assert!(fully_covered(rect(-8, -8, 1928, 1048), game, screen));
        assert!(fully_covered(rect(100, 100, 900, 700), game, screen));
        // A windowed game leaves part of the browser on screen.
        assert!(!fully_covered(rect(-8, -8, 1928, 1048), rect(200, 200, 1480, 920), screen));
        // A browser on the second display is not behind the game.
        assert!(!fully_covered(rect(1920, 0, 3840, 1080), game, rect(1920, 0, 3840, 1080)));
    }

    #[test]
    fn classifies_display_affinity_and_ignores_benign_overlays() {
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
        )
        .is_none());
    }
}
