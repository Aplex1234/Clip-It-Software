use super::*;

// ============================================================================
// Start with Windows (HKCU\...\Run)
// ============================================================================

pub fn launch_command() -> String {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("ClipIt.exe"));
    format!("\"{}\" --minimized", exe.display())
}

pub fn startup_enabled() -> bool {
    if crate::core::version::STORE {
        return crate::core::store::startup_enabled();
    }
    let key_w = to_wide(RUN_KEY);
    let val_w = to_wide(RUN_VALUE);
    // SAFETY: `key_w` and `val_w` are null-terminated UTF-16; `hkey` is always closed before returning.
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
    if crate::core::version::PREVIEW || crate::core::version::design_preview() {
        return;
    }
    if crate::core::version::STORE {
        return crate::core::store::set_startup(on);
    }
    let key_w = to_wide(RUN_KEY);
    let val_w = to_wide(RUN_VALUE);
    // SAFETY: `key_w`, `val_w`, and `cmd` are null-terminated UTF-16; `bytes` covers `cmd`'s exact byte length.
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
    if crate::core::version::PREVIEW {
        return;
    }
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
    // SAFETY: `key_w` and `legacy_val_w` are null-terminated UTF-16; `hkey` is closed when opened.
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
    if had_legacy
        || (startup_enabled() && crate::core::version::is_packaged() && installed_in_programs)
    {
        set_startup(true);
    }
}

// ============================================================================
// "Open with" list (HKCU\Software\Classes)
// ============================================================================

/// installer/ClipIt.iss removes the public one on uninstall.
pub(super) const OPEN_WITH_ID: &str = if crate::core::version::DEV_BUILD {
    "ClipIt.Dev.Media"
} else {
    "ClipIt.Media"
};

/// Offer the app in Explorer's "Open with" list. This never changes a default app.
/// The Store package lists its file types in its manifest instead.
/// Dev builds move between file names, so the stored command is checked on every start.
pub fn register_open_with() {
    use crate::core::version;
    if cfg!(debug_assertions)
        || version::LOCAL_TEST
        || version::PREVIEW
        || version::STORE
        || !version::is_packaged()
    {
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    match write_open_with(r"Software\Classes", &exe) {
        // SAFETY: `SHChangeNotify` with `SHCNE_ASSOCCHANGED` and null pointers is a standard shell broadcast.
        Ok(true) => unsafe { SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None) },
        Ok(false) => (),
        Err(e) => log::warn!("Couldn't add the app to Open with: {e}"),
    }
}

/// Returns `false` when `exe` was already registered under `classes`.
pub(super) fn write_open_with(classes: &str, exe: &Path) -> windows::core::Result<bool> {
    let exe = exe.display();
    let id = format!(r"{classes}\{OPEN_WITH_ID}");
    let command_key = format!(r"{id}\shell\open\command");
    let command = format!("\"{exe}\" \"%1\"");
    let listed =
        |ext| user_string(&format!(r"{classes}\{ext}\OpenWithProgids"), OPEN_WITH_ID).is_some();
    // A later version may support more file types under the same command.
    if user_string(&command_key, "").as_deref() == Some(command.as_str())
        && crate::core::clips::media_extensions().all(listed)
    {
        return Ok(false);
    }
    let app = crate::core::version::APP_NAME;
    set_user_string(&id, "", &format!("{app} media"))?;
    set_user_string(&format!(r"{id}\DefaultIcon"), "", &format!("\"{exe}\",0"))?;
    set_user_string(&format!(r"{id}\Application"), "ApplicationName", app)?;
    set_user_string(
        &format!(r"{id}\Application"),
        "ApplicationIcon",
        &format!("\"{exe}\",0"),
    )?;
    for ext in crate::core::clips::media_extensions() {
        set_user_string(
            &format!(r"{classes}\{ext}\OpenWithProgids"),
            OPEN_WITH_ID,
            "",
        )?;
    }
    // Written last, so an interrupted registration runs again next time.
    set_user_string(&command_key, "", &command)?;
    Ok(true)
}

pub(super) fn set_user_string(key: &str, name: &str, value: &str) -> windows::core::Result<()> {
    let (key, name, value) = (to_wide(key), to_wide(name), to_wide(value));
    // SAFETY: All three strings are null-terminated UTF-16 and `value.len() * 2` is the exact byte size.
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

pub(super) fn user_string(key: &str, name: &str) -> Option<String> {
    let (key, name) = (to_wide(key), to_wide(name));
    let mut buf = vec![0u16; 33_000];
    let mut bytes = (buf.len() * 2) as u32;
    // SAFETY: `key` and `name` are null-terminated UTF-16 and `buf` has capacity `bytes` for `RegGetValueW`.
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
