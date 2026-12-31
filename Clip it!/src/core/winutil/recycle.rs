use super::*;

pub(super) const DRIVE_REMOVABLE: u32 = 2;
pub(super) const DRIVE_FIXED: u32 = 3;
pub(super) const DRIVE_REMOTE: u32 = 4;
pub(super) const DRIVE_CDROM: u32 = 5;
pub(super) const DRIVE_RAMDISK: u32 = 6;

pub(super) const RECYCLE_OPERATION_FLAGS: FILEOPERATION_FLAGS = FILEOPERATION_FLAGS(
    FOFX_RECYCLEONDELETE.0
        | FOF_ALLOWUNDO.0
        | FOFX_ADDUNDORECORD.0
        | FOF_NO_UI.0
        | FOFX_EARLYFAILURE.0,
);

pub(super) const EXPLORER_POLICIES_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer";
pub(super) const BITBUCKET_VOLUME_KEY_PREFIX: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\BitBucket\Volume\";

pub(super) const HRESULT_FILE_NOT_FOUND: HRESULT = HRESULT(0x80070002_u32 as i32);
pub(super) const HRESULT_PATH_NOT_FOUND: HRESULT = HRESULT(0x80070003_u32 as i32);

pub(super) struct ComStaGuard {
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
pub(super) struct RecycleSinkState {
    pub(super) pre_delete_called: AtomicBool,
    pub(super) pre_delete_flags: AtomicU32,
    pub(super) vetoed_permanent_delete: AtomicBool,
    pub(super) post_delete_called: AtomicBool,
    pub(super) post_delete_hr: Mutex<Option<HRESULT>>,
    pub(super) recycled_item_created: AtomicBool,
}

#[implement(IFileOperationProgressSink)]
pub(super) struct RecycleOnlyProgressSink {
    state: Arc<RecycleSinkState>,
}

pub(super) fn should_allow_recycle_delete(dwflags: u32) -> bool {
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

pub(crate) fn read_registry_dword(root: HKEY, subkey: &str, value_name: &str) -> Option<u32> {
    let key_w = to_wide(subkey);
    let val_w = to_wide(value_name);
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            root,
            PCWSTR(key_w.as_ptr()),
            Some(0),
            KEY_QUERY_VALUE,
            &mut hkey,
        )
        .is_err()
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

pub(super) fn normalize_shell_path(path: &Path) -> std::io::Result<PathBuf> {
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

pub(super) fn extract_volume_guid(volume_name: &str) -> Option<&str> {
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

pub(super) fn check_drive_type_recyclable(drive_type: u32) -> std::io::Result<()> {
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

pub(super) fn resolve_recyclable_volume_guid<FMount, FDrive, FVol>(
    lookup_mount: FMount,
    lookup_drive_type: FDrive,
    lookup_volume_name: FVol,
) -> std::io::Result<String>
where
    FMount: FnOnce() -> Option<String>,
    FDrive: FnOnce(&str) -> u32,
    FVol: FnOnce(&str) -> Option<String>,
{
    let mount = lookup_mount().filter(|m| !m.is_empty()).ok_or_else(|| {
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

pub(super) fn check_volume_recycle_policy(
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

pub(super) fn preflight_recycle_bin_check(path: &Path, file_size: u64) -> std::io::Result<()> {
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

pub(super) fn hresult_to_recycle_error(hr: HRESULT) -> std::io::Error {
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
            format!(
                "Windows Recycle Bin operation failed (0x{:08X})",
                hr.0 as u32
            ),
        )
    }
}

pub(super) fn evaluate_recycle_outcome(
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

pub(super) fn recycle_with_ifileoperation(
    abs_path: &Path,
    flags: FILEOPERATION_FLAGS,
) -> std::io::Result<()> {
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
                let cookie =
                    unsafe { op.Advise(&sink) }.map_err(|e| hresult_to_recycle_error(e.code()))?;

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
