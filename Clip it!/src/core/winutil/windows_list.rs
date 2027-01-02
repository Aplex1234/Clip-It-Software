use super::*;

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

pub(super) const GAME_FOLDERS: &[&str] = &[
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

pub(super) const NOT_GAME_FOLDERS: &[&str] = &[
    r"\riot client\",
    r"\epic games\launcher\",
    r"\wallpaper_engine\",
    r"\rockstar games\launcher\",
    r"\rockstar games\social club\",
];

pub(super) const NOT_GAME_EXES: &[&str] = &[
    "robloxstudiobeta.exe",
    "robloxstudiolauncherbeta.exe",
    "nvidia overlay.exe",
    "nvsphelper64.exe",
    "gamebar.exe",
    "gamebarpresencewriter.exe",
    "rtss.exe",
    "clip-it.exe",
    "clipit.exe",
    "clip it!.exe",
    "laugh-clipper.exe",
    "chrome.exe",
    "chrome_proxy.exe",
    "chromium.exe",
    "msedge.exe",
    "msedge_proxy.exe",
    "msedgewebview2.exe",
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
    "youtube.exe",
    "t3 code.exe",
    "t3code.exe",
    "t3-code.exe",
    "code.exe",
    "cursor.exe",
    "devenv.exe",
    "powerpnt.exe",
    "winword.exe",
    "excel.exe",
    "outlook.exe",
    "onenote.exe",
    "discord.exe",
    "spotify.exe",
    "slack.exe",
    "teams.exe",
    "ms-teams.exe",
    "vlc.exe",
    "mpv.exe",
    "wmplayer.exe",
    "obs64.exe",
    "obs32.exe",
    "steam.exe",
    "steamwebhelper.exe",
    "riotclientservices.exe",
    "battle.net.exe",
    "eadesktop.exe",
    "upc.exe",
    "galaxyclient.exe",
    "epicwebhelper.exe",
    "unrealeditor.exe",
    "unrealeditor-win64-development.exe",
    "ue4editor.exe",
];

/// Popular standalone / non-Steam games recognized directly by executable name, paired with a clean
/// display name (so e.g. `RobloxPlayerBeta.exe` shows as `"Roblox"` rather than `"Roblox Game Client"`).
pub(super) const KNOWN_GAME_EXES: &[(&str, &str)] = &[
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

pub(super) const NOT_GAME_WORDS: &[&str] = &[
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

pub(super) static APP_MUTEX: Lazy<Mutex<Option<isize>>> = Lazy::new(|| Mutex::new(None));
pub(super) static DESCRIPTIONS: Lazy<Mutex<HashMap<String, String>>> =
    Lazy::new(|| Mutex::new(HashMap::new()));

pub(super) const BENIGN_OVERLAY_EXES: &[&str] = &[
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

pub(super) const BROWSER_EXES: &[&str] = &[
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

pub(super) fn is_cloaked(hwnd: HWND) -> bool {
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
pub(super) fn window_process_info(hwnd: HWND) -> (u32, String) {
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
        if self.minecraft_java {
            "minecraft java"
        } else {
            &self.exe
        }
    }

    pub fn game_name(&self) -> String {
        if self.minecraft_java {
            "Minecraft".into()
        } else {
            game_display_name(&self.path)
        }
    }
}

pub(super) fn minecraft_client(class: &str, title: &str, path: &str) -> bool {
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

pub(super) fn is_minecraft_java(hwnd: HWND, exe: &str, path: &str) -> bool {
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
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONINFORMATION, MB_SETFOREGROUND,
    };
    let (title, text) = (to_wide(title), to_wide(text));
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(text.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_ICONINFORMATION | MB_SETFOREGROUND,
        );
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

/// False when "Animation effects" is off in Windows settings.
pub fn animations_enabled() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };
    let mut on = windows::core::BOOL(1);
    let _ = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut on as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    on.as_bool()
}

/// Snapshot of live Windows processes `(pid -> parent_pid, exe_lower)` used for
/// per-app WASAPI process-tree loopback resolution without double-capturing child processes.
#[derive(Debug, Default, Clone)]
pub struct ProcessSnapshot {
    parents: HashMap<u32, u32>,
    exes: HashMap<u32, String>,
}

impl ProcessSnapshot {
    #[cfg(test)]
    pub(crate) fn from_entries(entries: &[(u32, u32, &str)]) -> Self {
        let mut snap = Self::default();
        for &(pid, parent, exe) in entries {
            snap.parents.insert(pid, parent);
            snap.exes.insert(pid, exe.to_lowercase());
        }
        snap
    }

    pub fn contains_pid(&self, pid: u32) -> bool {
        self.exes.contains_key(&pid)
    }

    pub fn exe_for_pid(&self, pid: u32) -> Option<&str> {
        self.exes.get(&pid).map(String::as_str)
    }

    /// True if `pid` equals `ancestor` or descends from `ancestor` in the live process tree.
    pub fn is_descendant_of(&self, pid: u32, ancestor: u32) -> bool {
        if pid == 0 || ancestor == 0 {
            return false;
        }
        if pid == ancestor {
            return true;
        }
        let mut cur = pid;
        let mut steps = 0usize;
        while let Some(&parent) = self.parents.get(&cur) {
            if parent == 0 || parent == cur || steps >= 64 {
                break;
            }
            if parent == ancestor {
                return true;
            }
            if !self.exes.contains_key(&parent) {
                break;
            }
            cur = parent;
            steps += 1;
        }
        false
    }

    /// Topmost live ancestor PID(s) matching `exe`, excluding `exclude_pid`.
    /// Each returned PID covers its entire matching process tree without double-capturing children.
    pub fn root_pids_for_exe(&self, exe: &str, exclude_pid: u32) -> Vec<u32> {
        let needle = exe.trim().to_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }
        let matching: std::collections::HashSet<u32> = self
            .exes
            .iter()
            .filter(|(&pid, e)| pid != 0 && pid != exclude_pid && e.as_str() == needle)
            .map(|(&pid, _)| pid)
            .collect();
        let mut roots: Vec<u32> = matching
            .iter()
            .copied()
            .filter(|&pid| {
                // Walk upward; if any live ancestor also matches `exe`, `pid` is a child.
                let mut cur = pid;
                let mut steps = 0usize;
                while let Some(&parent) = self.parents.get(&cur) {
                    if parent == 0 || parent == cur || steps >= 64 {
                        break;
                    }
                    if matching.contains(&parent) {
                        return false;
                    }
                    if !self.exes.contains_key(&parent) {
                        break;
                    }
                    cur = parent;
                    steps += 1;
                }
                true
            })
            .collect();
        roots.sort_unstable();
        roots
    }

    /// Walk upward from `pid` through live ancestors and return the highest ancestor matching
    /// `exe` (matching `root_pids_for_exe`, even through an intermediate helper process).
    /// For shared Java runtimes, stay on the exact `pid`.
    pub fn root_ancestor_for_pid(&self, pid: u32, exe: &str) -> u32 {
        let needle = exe.trim().to_lowercase();
        if matches!(needle.as_str(), "javaw.exe" | "java.exe") {
            return pid;
        }
        let mut highest = pid;
        let mut cur = pid;
        let mut steps = 0usize;
        while let Some(&parent) = self.parents.get(&cur) {
            if parent == 0 || parent == cur || steps >= 64 {
                break;
            }
            let Some(parent_exe) = self.exes.get(&parent) else {
                break;
            };
            if parent_exe == &needle {
                highest = parent;
            }
            cur = parent;
            steps += 1;
        }
        highest
    }

    /// Pick the best process-tree root PID to capture for `exe`.
    /// Prefers `preferred_pid`'s tree when alive, then a root whose tree currently owns an
    /// active Windows audio session (lazily queried only when multiple roots exist), then the
    /// lowest/oldest root PID.
    pub fn select_capture_pid_lazy(
        &self,
        exe: &str,
        preferred_pid: Option<u32>,
        active_audio: impl FnOnce() -> std::collections::HashSet<u32>,
        exclude_pid: u32,
    ) -> Option<u32> {
        let needle = exe.trim().to_lowercase();
        if needle.is_empty() {
            return None;
        }
        if let Some(pref) = preferred_pid {
            if pref != 0
                && pref != exclude_pid
                && self.exes.get(&pref).is_some_and(|e| e == &needle)
            {
                return Some(self.root_ancestor_for_pid(pref, &needle));
            }
        }
        let roots = self.root_pids_for_exe(&needle, exclude_pid);
        if roots.len() <= 1 {
            return roots.first().copied();
        }
        let active_audio_pids = active_audio();
        for &root in &roots {
            if active_audio_pids
                .iter()
                .any(|&apid| self.is_descendant_of(apid, root))
            {
                return Some(root);
            }
        }
        roots.first().copied()
    }

    #[cfg(test)]
    pub fn select_capture_pid(
        &self,
        exe: &str,
        preferred_pid: Option<u32>,
        active_audio_pids: &std::collections::HashSet<u32>,
        exclude_pid: u32,
    ) -> Option<u32> {
        self.select_capture_pid_lazy(
            exe,
            preferred_pid,
            || active_audio_pids.clone(),
            exclude_pid,
        )
    }
}

/// Take a fast ToolHelp snapshot of live Windows processes.
pub fn snapshot_processes() -> ProcessSnapshot {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    let mut snap = ProcessSnapshot::default();
    unsafe {
        let Ok(handle) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return snap;
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(handle, &mut entry).is_ok() {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe = String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase();
                if entry.th32ProcessID != 0 && !exe.is_empty() {
                    snap.parents
                        .insert(entry.th32ProcessID, entry.th32ParentProcessID);
                    snap.exes.insert(entry.th32ProcessID, exe);
                }
                if Process32NextW(handle, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(handle);
    }
    snap
}
