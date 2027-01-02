use super::bridge::AppBridge;
use crate::core::{
    clips::HistoryEntry, config, controller::Controller, edit, screenshot, subtitles, version,
    winutil,
};
use crossbeam_channel::{Receiver, Sender};
use eframe::egui;
use parking_lot::Mutex;
use serde_json::Value;
use std::{
    collections::VecDeque,
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, OnceLock, Weak,
    },
    time::{Duration, SystemTime},
};
use wry::{
    http::{Request, Response},
    WebView, WebViewBuilder,
};

static NEXT_EXPORT_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_SUSPEND_TOKEN: AtomicU64 = AtomicU64::new(1);

pub const SUSPEND_ACK_TIMEOUT: Duration = Duration::from_millis(600);

const MAX_FILMSTRIP_ENTRIES: usize = 8;
const MAX_FILMSTRIP_BYTES: usize = 1024 * 1024;
const MAX_SINGLE_FILMSTRIP_BYTES: usize = 256 * 1024;
// Drafts can carry multiple copies of a long clip's subtitle track.
const MAX_DRAFT_BYTES: usize = 2 * 1024 * 1024;
// Undo snapshots can include subtitles as well as up to 16 captions and 16 covers.
const MAX_HISTORY_BYTES: usize = 4 * 1024 * 1024;

pub enum Action {
    Stay,
    Close,
    StayInEditor,
    Delete,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SuspendPoll {
    Waiting,
    Acked { stayed: bool },
    Close,
    Delete,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RestoreFailure {
    Missing,
    Replaced,
    WebViewFailed(String),
}

pub(super) struct ExportResult {
    export_id: u64,
    success: bool,
    pub message: String,
    /// The Library entry after its original was replaced.
    replaced: Option<HistoryEntry>,
}

#[derive(serde::Deserialize)]
struct SaveMode {
    #[serde(default)]
    replace: bool,
}

/// Put a finished edit where the original was. The original goes to the Recycle Bin first, and
/// the edited file always survives under its own name if any step fails.
fn replace_original(
    ctrl: &Mutex<Controller>,
    id: u64,
    opened: &ClipIdentity,
    edited: &HistoryEntry,
    recycle: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<(HistoryEntry, bool), &'static str> {
    let original = ctrl
        .lock()
        .replaceable_clip(id)
        .ok_or("The original isn't available to replace.")?;
    let path = PathBuf::from(&original.file);
    if !ClipIdentity::from_path(&path).is_ok_and(|now| opened.matches(&now)) {
        return Err("The original changed while saving.");
    }
    recycle(&path).map_err(|err| {
        log::warn!("Couldn't recycle a replaced clip: {err}");
        "Couldn't move the original to the Recycle Bin."
    })?;
    let made = Path::new(&edited.file);
    let mut dest = path.with_extension(made.extension().unwrap_or_default());
    if let Err(err) = winutil::move_file_noclobber(made, &dest) {
        log::warn!("Replaced clip keeps its edited file name: {err}");
        dest = made.to_path_buf();
    }
    Ok(ctrl.lock().register_replacement(original, edited, &dest))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipIdentity {
    /// Volume serial + 64-bit file index (same format as `HistoryEntry::file_id`).
    pub file_id: Option<String>,
    pub size: u64,
    pub modified: Option<SystemTime>,
}

fn file_id_from_file(file: &File) -> Option<String> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION},
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info).ok()? };
    if info.nFileIndexHigh == 0 && info.nFileIndexLow == 0 {
        return None;
    }
    Some(format!(
        "{:08x}{:08x}{:08x}",
        info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
    ))
}

impl ClipIdentity {
    pub fn from_file(file: &File) -> std::io::Result<Self> {
        let meta = file.metadata()?;
        Ok(Self {
            file_id: file_id_from_file(file),
            size: meta.len(),
            modified: meta.modified().ok(),
        })
    }

    pub fn from_path(path: &Path) -> std::io::Result<Self> {
        if path.as_os_str().is_empty() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "empty clip path",
            ));
        }
        let file = File::open(path)?;
        Self::from_file(&file)
    }

    pub fn matches(&self, other: &Self) -> bool {
        if self.size != other.size {
            return false;
        }
        match (&self.file_id, &other.file_id) {
            (Some(a), Some(b)) => {
                if a != b {
                    return false;
                }
                match (self.modified, other.modified) {
                    (Some(ma), Some(mb)) => ma == mb,
                    _ => true,
                }
            }
            (None, None) => match (self.modified, other.modified) {
                (Some(ma), Some(mb)) => ma == mb,
                _ => false,
            },
            _ => false,
        }
    }
}

pub(super) fn same_path(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        let s = s.trim();
        let s = s.strip_prefix(r"\\?\").unwrap_or(s);
        s.replace('/', "\\")
    };
    norm(a).eq_ignore_ascii_case(&norm(b))
}

fn is_redirected_dir(path: &Path) -> bool {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows::Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::{
            FileAttributeTagInfo, GetFileInformationByHandleEx, FILE_ATTRIBUTE_TAG_INFO,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        },
    };
    let Ok(dir) = std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0 | FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
    else {
        return true;
    };
    let mut tag = FILE_ATTRIBUTE_TAG_INFO::default();
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(dir.as_raw_handle()),
            FileAttributeTagInfo,
            (&mut tag as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
            std::mem::size_of_val(&tag) as u32,
        )
        .is_err()
            || tag.ReparseTag & 0x2000_0000 != 0
    }
}

fn find_file_by_identity_in_dir(
    dir: &Path,
    identity: &ClipIdentity,
    recursive: bool,
    max_depth: u8,
) -> Option<PathBuf> {
    use std::os::windows::fs::MetadataExt;
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

    let mut stack = vec![(dir.to_path_buf(), 0u8)];
    while let Some((current, depth)) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                if recursive
                    && depth < max_depth
                    && ((meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0) == 0
                        || !is_redirected_dir(&path))
                {
                    stack.push((path, depth + 1));
                }
                continue;
            }
            if !meta.is_file() || meta.len() != identity.size {
                continue;
            }
            if let Ok(found) = ClipIdentity::from_path(&path) {
                if identity.matches(&found) {
                    return Some(path);
                }
            }
        }
    }
    None
}

/// Resolve the current path and Library metadata for a suspended editor, following the
/// exact file identity across renames/moves and rejecting replacement files.
/// Returns `(resolved_entry, path_changed)`.
pub fn resolve_suspended_entry(
    entry: &HistoryEntry,
    identity: &ClipIdentity,
    history: &[HistoryEntry],
    clips_folder: Option<&Path>,
) -> Result<(HistoryEntry, bool), RestoreFailure> {
    let by_file_id = identity.file_id.as_ref().and_then(|fid| {
        history
            .iter()
            .find(|e| {
                e.runtime_id == entry.runtime_id && e.file_id.as_deref() == Some(fid.as_str())
            })
            .or_else(|| {
                history
                    .iter()
                    .find(|e| e.is_kept() && e.file_id.as_deref() == Some(fid.as_str()))
            })
    });
    let by_runtime_id = history.iter().find(|e| {
        e.runtime_id == entry.runtime_id
            && match (&identity.file_id, &e.file_id) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            }
    });

    let mut saw_mismatch = false;
    let mut checked_paths: Vec<String> = Vec::new();
    let mut probe = |path: &str, latest: Option<&HistoryEntry>| -> Option<HistoryEntry> {
        if path.is_empty() || checked_paths.iter().any(|p| same_path(p, path)) {
            return None;
        }
        checked_paths.push(path.to_string());
        match ClipIdentity::from_path(Path::new(path)) {
            Ok(found) if identity.matches(&found) => {
                let mut resolved = match latest {
                    Some(h) => h.clone(),
                    None => {
                        let mut e = entry.clone();
                        if let Some(meta_src) = by_file_id.or(by_runtime_id) {
                            e.title = meta_src.title.clone();
                            e.favorite = meta_src.favorite;
                        }
                        e
                    }
                };
                resolved.file = path.to_string();
                resolved.file_id = found.file_id.or(resolved.file_id);
                Some(resolved)
            }
            Ok(_) => {
                if same_path(path, &entry.file) {
                    saw_mismatch = true;
                }
                None
            }
            Err(_) => None,
        }
    };

    if let Some(h) = by_file_id {
        if let Some(resolved) = probe(&h.file, Some(h)) {
            let path_changed = !same_path(&resolved.file, &entry.file);
            return Ok((resolved, path_changed));
        }
    }
    if let Some(h) = by_runtime_id {
        if let Some(resolved) = probe(&h.file, Some(h)) {
            let path_changed = !same_path(&resolved.file, &entry.file);
            return Ok((resolved, path_changed));
        }
    }
    if let Some(resolved) = probe(&entry.file, None) {
        return Ok((resolved, false));
    }

    // Follow same OS file identity on rename/move even before FolderSync runs.
    if identity.file_id.is_some() {
        let parent = Path::new(&entry.file)
            .parent()
            .filter(|p| !p.as_os_str().is_empty());
        let located = parent
            .and_then(|dir| find_file_by_identity_in_dir(dir, identity, false, 0))
            .or_else(|| {
                clips_folder
                    .filter(|dir| dir.is_dir())
                    .and_then(|dir| find_file_by_identity_in_dir(dir, identity, true, 4))
            });
        if let Some(found_path) = located {
            let found_str = found_path.to_string_lossy().into_owned();
            let hist_match = by_file_id
                .or_else(|| {
                    history.iter().find(|e| {
                        e.is_kept()
                            && same_path(&e.file, &found_str)
                            && (e.file_id.is_none() || e.file_id == identity.file_id)
                    })
                })
                .or(by_runtime_id);
            let mut resolved = hist_match.cloned().unwrap_or_else(|| entry.clone());
            resolved.file = found_str;
            resolved.file_id = identity.file_id.clone().or(resolved.file_id);
            return Ok((resolved, true));
        }
    }

    if saw_mismatch {
        Err(RestoreFailure::Replaced)
    } else {
        Err(RestoreFailure::Missing)
    }
}

#[derive(Clone, Debug, Eq)]
struct FileStamp {
    path: String,
    file_id: Option<String>,
    size: u64,
    modified: Option<SystemTime>,
}

impl PartialEq for FileStamp {
    fn eq(&self, other: &Self) -> bool {
        if self.size != other.size || self.modified != other.modified {
            return false;
        }
        match (&self.file_id, &other.file_id) {
            (Some(a), Some(b)) => a == b,
            (None, None) => self.path == other.path,
            _ => false,
        }
    }
}

fn valid_filmstrip_data_url(data: &str) -> bool {
    const PREFIX: &str = "data:image/jpeg;base64,";
    if data.len() <= PREFIX.len() || data.len() > MAX_SINGLE_FILMSTRIP_BYTES {
        return false;
    }
    let Some(payload) = data.strip_prefix(PREFIX) else {
        return false;
    };
    payload
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

#[derive(Default)]
struct FilmstripCache {
    entries: VecDeque<(FileStamp, String)>,
    total_bytes: usize,
}

impl FilmstripCache {
    fn get(&mut self, stamp: &FileStamp) -> Option<String> {
        let pos = self.entries.iter().position(|(key, _)| key == stamp)?;
        let entry = self.entries.remove(pos)?;
        let value = entry.1.clone();
        self.entries.push_back(entry);
        Some(value)
    }

    fn put(&mut self, stamp: FileStamp, data: String) {
        if !valid_filmstrip_data_url(&data) {
            return;
        }
        if let Some(pos) = self.entries.iter().position(|(key, _)| key == &stamp) {
            if let Some((_, old)) = self.entries.remove(pos) {
                self.total_bytes = self.total_bytes.saturating_sub(old.len());
            }
        }
        let len = data.len();
        while !self.entries.is_empty()
            && (self.entries.len() >= MAX_FILMSTRIP_ENTRIES
                || self.total_bytes + len > MAX_FILMSTRIP_BYTES)
        {
            if let Some((_, old)) = self.entries.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(old.len());
            }
        }
        self.total_bytes += len;
        self.entries.push_back((stamp, data));
    }
}

fn filmstrip_cache() -> &'static Mutex<FilmstripCache> {
    static CACHE: OnceLock<Mutex<FilmstripCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(FilmstripCache::default()))
}

#[derive(Default)]
struct SuspendSignal {
    token: u64,
    cancel_timer: Option<Sender<()>>,
}

impl SuspendSignal {
    fn arm(&mut self, token: u64, cancel_timer: Sender<()>) {
        self.token = token;
        self.cancel_timer = Some(cancel_timer);
    }

    fn ack_matches(&mut self, token: u64) -> bool {
        if self.token != 0 && self.token == token {
            self.token = 0;
            self.cancel_timer = None;
            true
        } else {
            false
        }
    }

    fn on_timeout(&mut self, token: u64) -> bool {
        if self.token != 0 && self.token == token {
            self.cancel_timer = None;
            true
        } else {
            false
        }
    }

    fn cancel(&mut self) {
        self.token = 0;
        self.cancel_timer = None;
    }
}

fn spawn_suspend_timeout_with(
    signal: Arc<Mutex<SuspendSignal>>,
    token: u64,
    cancel_rx: Receiver<()>,
    timeout: Duration,
    on_timeout: impl FnOnce() + Send + 'static,
) {
    let _ = std::thread::Builder::new()
        .name("editor-suspend-timeout".into())
        .spawn(move || {
            if !matches!(
                cancel_rx.recv_timeout(timeout),
                Err(crossbeam_channel::RecvTimeoutError::Timeout)
            ) {
                return;
            }
            if signal.lock().on_timeout(token) {
                on_timeout();
            }
        });
}

fn edit_without_overlays(edit: Option<&Value>) -> Option<Value> {
    let mut val = edit?.clone();
    if let Some(obj) = val.as_object_mut() {
        obj.remove("subtitles");
        obj.remove("overlays");
    }
    Some(val)
}

fn apply_export_result_to_draft(draft: &mut Option<Value>, dirty: &mut bool, success: bool) {
    if let Some(Value::Object(ref mut obj)) = draft {
        if success {
            if let Some(exported) = obj.get("exporting").cloned().filter(|v| !v.is_null()) {
                obj.insert("savedEdit".into(), exported);
            }
        }
        obj.insert("exporting".into(), Value::Null);
        let is_dirty =
            edit_without_overlays(obj.get("edit")) != edit_without_overlays(obj.get("savedEdit"));
        obj.insert("dirty".into(), Value::Bool(is_dirty));
        *dirty = is_dirty;
    }
}

#[derive(Clone, Debug)]
pub struct SuspendedEditor {
    pub entry: HistoryEntry,
    pub identity: ClipIdentity,
    pub full: bool,
    draft: Option<Value>,
    history: Option<Value>,
    playback_time: Option<f64>,
    peaks: Option<Vec<f32>>,
    dirty: bool,
    confirm_leave: Option<bool>,
    pub(super) pending_leave: bool,
    export_id: Option<u64>,
    pending_notice: Option<String>,
    pub restore_error: Option<RestoreFailure>,
}

impl SuspendedEditor {
    /// Clean suspended editors with no pending export or leave confirmation can
    /// close immediately on Quit/Restart without recreating WebView2.
    pub fn can_exit_without_confirm(&self) -> bool {
        !self.dirty
            && self.confirm_leave.is_none()
            && !self.pending_leave
            && self.export_id.is_none()
    }

    /// Retain the suspended session on restore failure whenever the user has
    /// unsaved edits, a pending leave confirmation, or an active export.
    pub fn has_unsaved_work(&self) -> bool {
        self.dirty || self.confirm_leave.is_some() || self.export_id.is_some()
    }

    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn has_active_export(&self) -> bool {
        self.export_id.is_some()
    }

    pub fn pending_notice(&self) -> Option<&str> {
        self.pending_notice.as_deref()
    }

    pub fn take_pending_notice(&mut self) -> Option<String> {
        self.pending_notice.take()
    }

    /// Apply any background export that completed while this editor was suspended.
    pub fn reconcile_export_result(&mut self, bridge: &AppBridge) -> bool {
        let Some(export_id) = self.export_id else {
            return false;
        };
        let mut completed = bridge.exports_done.lock();
        let result = completed
            .iter()
            .position(|r| r.export_id == export_id)
            .and_then(|i| completed.remove(i));
        drop(completed);
        let Some(result) = result else {
            return false;
        };
        if let Some(entry) = result.replaced {
            self.show_replacement(entry, result.message);
            return true;
        }
        self.apply_completed_export(result.success, result.message);
        true
    }

    /// The clip being edited no longer exists, so start fresh on the version that took its place.
    fn show_replacement(&mut self, entry: HistoryEntry, message: String) {
        if let Ok(identity) = ClipIdentity::from_path(Path::new(&entry.file)) {
            self.identity = identity;
        }
        self.entry = entry;
        self.export_id = None;
        self.pending_notice = Some(message);
        (self.draft, self.history, self.peaks) = (None, None, None);
        (self.playback_time, self.confirm_leave, self.restore_error) = (None, None, None);
        self.dirty = false;
    }

    fn apply_completed_export(&mut self, success: bool, message: String) {
        self.export_id = None;
        self.pending_notice = Some(message);
        apply_export_result_to_draft(&mut self.draft, &mut self.dirty, success);
    }
}

pub struct Player {
    view: Option<WebView>,
    media: Arc<Media>,
    parent_hwnd: isize,
    pub entry: HistoryEntry,
    rx: Receiver<String>,
    tx: Sender<String>,
    suspend_signal: Arc<Mutex<SuspendSignal>>,
    bounds: [i32; 4],
    pub full: bool,
    start_editing: bool,
    in_editor: bool,
    loaded: bool,
    pending_leave_request: bool,
    active_export: Option<u64>,
    draft: Option<Value>,
    history: Option<Value>,
    playback_time: Option<f64>,
    peaks: Option<Vec<f32>>,
    dirty: bool,
    confirm_leave: Option<bool>,
    pending_notice: Option<String>,
    suspend_stayed: bool,
    save_failed_during_suspend: bool,
    /// Set once the open clip was replaced. The window then reopens on the new version.
    replaced: Option<HistoryEntry>,
    sub_cancel: Option<Arc<AtomicBool>>,
    sub_gen_id: u64,
    subtitles_enabled: bool,
    hidden_saved_subtitles: Option<subtitles::SubtitleTrack>,
    last_saved_edit: Option<edit::ClipEditDraft>,
    pending_edit_save: Option<(edit::ClipEditDraft, std::time::Instant)>,
    copying_clip: bool,
}

impl Player {
    fn flush_pending_edit_save(&mut self) {
        let Some((draft, _)) = self.pending_edit_save.take() else {
            return;
        };
        if self.replaced.is_some() {
            return;
        }
        if self.last_saved_edit.as_ref() == Some(&draft) {
            return;
        }
        if draft.is_empty() && self.last_saved_edit.as_ref().is_none_or(|d| d.is_empty()) {
            self.last_saved_edit = Some(draft);
            return;
        }
        if let Err(err) = edit::save_clip_edit(Path::new(&self.entry.file), &draft) {
            log::warn!("Could not auto-save clip edits: {err:#}");
            return;
        }
        self.last_saved_edit = Some(draft);
    }

    fn queue_edit_save(&mut self, mut draft: edit::ClipEditDraft) {
        if !self.subtitles_enabled {
            draft.subtitles = self.hidden_saved_subtitles.clone().unwrap_or_default();
        }
        if self.last_saved_edit.as_ref() == Some(&draft) {
            self.pending_edit_save = None;
            return;
        }
        if draft.is_empty() && self.last_saved_edit.as_ref().is_none_or(|d| d.is_empty()) {
            self.pending_edit_save = None;
            return;
        }
        self.pending_edit_save = Some((draft, std::time::Instant::now()));
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.flush_pending_edit_save();
        if self.replaced.is_none()
            && self
                .last_saved_edit
                .as_ref()
                .is_some_and(|d| d.has_active_edits(self.subtitles_enabled))
        {
            edit::prewarm_share_file(PathBuf::from(&self.entry.file), self.subtitles_enabled);
        }
        if let Some(cancel) = self.sub_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.suspend_signal.lock().cancel();
        // Tear down the embedded WebView2 before restoring focus so its child window
        // cannot clear Win32 keyboard focus after `SetFocus` runs.
        drop(self.view.take());
        winutil::restore_keyboard_focus_if_foreground(self.parent_hwnd);
    }
}

// Playback and the editor filmstrip can seek independently. Keep the seek and
// read together, and keep the file's lifetime tied to this preview.
struct Media {
    file: Mutex<File>,
    size: u64,
    stamp: FileStamp,
    identity: ClipIdentity,
    mime: &'static str,
}

impl Media {
    fn open(path: &Path) -> std::io::Result<Self> {
        let file = File::open(path)?;
        let identity = ClipIdentity::from_file(&file)?;
        let size = identity.size;
        let stamp = FileStamp {
            path: path.to_string_lossy().into_owned(),
            file_id: identity.file_id.clone(),
            size,
            modified: identity.modified,
        };
        let extension = path.extension().unwrap_or_default().to_string_lossy();
        let mime = match extension.to_ascii_lowercase().as_str() {
            "wav" => "audio/wav",
            "m4a" => "audio/mp4",
            "flac" => "audio/flac",
            "mp3" => "audio/mpeg",
            "ogg" | "opus" => "audio/ogg",
            "webm" => "video/webm",
            "mkv" => "video/x-matroska",
            _ => "video/mp4",
        };
        Ok(Self {
            file: Mutex::new(file),
            size,
            stamp,
            identity,
            mime,
        })
    }
}

fn serve(media: &Media, req: Request<Vec<u8>>) -> anyhow::Result<Response<Vec<u8>>> {
    let res = Response::builder().header("Cache-Control", "no-store");
    if req.uri().path() == "/" {
        return Ok(res.header("Content-Type","text/html; charset=utf-8")
 .header("Content-Security-Policy","default-src 'none'; media-src 'self'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; font-src 'self'; connect-src 'self'")
 .body(include_str!("player.html").as_bytes().to_vec())?);
    }
    let font: Option<&[u8]> = match req.uri().path() {
        "/brand-600.ttf" => Some(include_bytes!(
            "../../assets/onboarding/Manrope-SemiBold.ttf"
        )),
        "/brand-800.ttf" => Some(include_bytes!(
            "../../assets/onboarding/Manrope-ExtraBold.ttf"
        )),
        _ => None,
    };
    if let Some(font) = font {
        return Ok(res.header("Content-Type", "font/ttf").body(font.to_vec())?);
    }
    if req.uri().path() != "/media" {
        return Ok(res.status(404).body(vec![])?);
    }
    let size = media.size;
    let range = req
        .headers()
        .get("range")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("bytes="))
        .and_then(|s| s.split_once('-'));
    let (start, end) = range.unwrap_or(("0", ""));
    let start: u64 = start.parse()?;
    if start >= size {
        return Ok(res
            .status(416)
            .header("Content-Range", format!("bytes */{size}"))
            .body(vec![])?);
    }
    let end = end
        .parse::<u64>()
        .unwrap_or(size - 1)
        .min(size - 1)
        .min(start + 2 * 1024 * 1024 - 1);
    anyhow::ensure!(end >= start);
    let mut res = res
        .header("Content-Type", media.mime)
        .header("Accept-Ranges", "bytes")
        .header("Content-Length", end - start + 1);
    if range.is_some() || end + 1 < size {
        res = res
            .status(206)
            .header("Content-Range", format!("bytes {start}-{end}/{size}"))
    }
    let data = if req.method() == "HEAD" {
        Vec::new()
    } else {
        let mut data = vec![0; (end - start + 1) as usize];
        let mut f = media.file.lock();
        f.seek(SeekFrom::Start(start))?;
        f.read_exact(&mut data)?;
        data
    };
    Ok(res.body(data)?)
}
/// Save a frame the player drew. The page already added any text and covers.
fn save_frame(
    png: Vec<u8>,
    game: String,
    bridge: &AppBridge,
    reply: Sender<String>,
    ctx: egui::Context,
) {
    let ctrl = bridge.ctrl.clone();
    let failed = reply.clone();
    let started = bridge.start_export(move || {
        let settings = ctrl.lock().settings_arc();
        let message = match screenshot::save_frame(&settings, &png) {
            Ok(path) if ctrl.lock().register_frame(&path, game) => "",
            Ok(_) => "Frame saved, but the Library couldn't be updated yet.",
            Err(err) => {
                log::warn!("Saving a frame failed: {err:#}");
                "Couldn't save this frame. Check the clips folder."
            }
        };
        let _ = reply.send(format!("frame:{message}"));
        ctx.request_repaint();
    });
    if let Err(message) = started {
        let _ = failed.send(format!("frame:{message}"));
    }
}

impl Player {
    fn build_webview_with_media(
        frame: &eframe::Frame,
        media: Arc<Media>,
        game: String,
        ctx: &egui::Context,
        bridge: &Arc<AppBridge>,
    ) -> anyhow::Result<(
        WebView,
        isize,
        Sender<String>,
        Receiver<String>,
        Arc<Mutex<SuspendSignal>>,
    )> {
        let parent_hwnd = bridge.ensure_hwnd();
        let bridge_weak = Arc::downgrade(bridge);
        let (tx, rx) = crossbeam_channel::unbounded();
        let send = tx.clone();
        let wake = ctx.clone();
        let suspend_signal = Arc::new(Mutex::new(SuspendSignal::default()));
        let suspend_signal_ipc = Arc::clone(&suspend_signal);
        // A delayed WebView callback must not keep the clip open after close.
        let source = Arc::downgrade(&media);
        let frames = (Arc::downgrade(bridge), tx.clone(), ctx.clone());
        let drops = Arc::downgrade(bridge);
        let mut web = wry::WebContext::new(Some(version::data_dir().join("Player")));
        let view = WebViewBuilder::new_with_web_context(&mut web)
            .with_background_color(if super::theme::light() {
                (250, 250, 250, 255)
            } else {
                (13, 13, 16, 255)
            })
            .with_autoplay(true)
            .with_devtools(false)
            // The player covers the window, so it has to pass on files dropped over it.
            .with_drag_drop_handler(move |event| {
                if let (wry::DragDropEvent::Drop { paths, .. }, Some(bridge)) =
                    (event, drops.upgrade())
                {
                    bridge.open_files(paths);
                }
                true
            })
            .with_custom_protocol("clip".into(), move |_, req| {
                if req.uri().path() == "/frame" && req.method() == "POST" {
                    let (bridge, tx, ctx) = &frames;
                    if let Some(bridge) = bridge.upgrade() {
                        save_frame(
                            req.into_body(),
                            game.clone(),
                            &bridge,
                            tx.clone(),
                            ctx.clone(),
                        );
                    }
                    return Response::builder()
                        .status(204)
                        .body(Vec::new().into())
                        .unwrap();
                }
                let Some(media) = source.upgrade() else {
                    return Response::builder()
                        .status(410)
                        .body(Vec::new().into())
                        .unwrap();
                };
                serve(&media, req)
                    .unwrap_or_else(|_| Response::builder().status(500).body(vec![]).unwrap())
                    .map(Into::into)
            })
            .with_navigation_handler(|url| {
                matches!(
                    url.as_str(),
                    "http://clip.localhost/"
                        | "clip://localhost/"
                        | "clip://localhost"
                        | "about:blank"
                )
            })
            .with_ipc_handler(move |req| {
                let msg = req.into_body();
                if matches!(msg.as_str(), "editing" | "viewing") {
                    if let Some(bridge) = bridge_weak.upgrade() {
                        bridge.set_editing(msg == "editing");
                    }
                }
                let wake_hidden = msg
                    .strip_prefix("suspend_ack:")
                    .and_then(|s| s.parse::<u64>().ok())
                    .is_some_and(|tok| suspend_signal_ipc.lock().ack_matches(tok));
                let _ = send.send(msg);
                wake.request_repaint();
                if wake_hidden {
                    if let Some(bridge) = bridge_weak.upgrade() {
                        if !bridge.is_visible() && !bridge.is_quitting() {
                            let hwnd = bridge.ensure_hwnd();
                            if hwnd != 0 {
                                winutil::post_paint_window(hwnd);
                            }
                        }
                    }
                }
            })
            .with_url("clip://localhost/")
            .build_as_child(frame)?;
        Ok((view, parent_hwnd, tx, rx, suspend_signal))
    }

    pub fn new(
        frame: &eframe::Frame,
        mut entry: HistoryEntry,
        ctx: &egui::Context,
        bridge: &Arc<AppBridge>,
        start_editing: bool,
        start_time: Option<f64>,
    ) -> anyhow::Result<Self> {
        let media = Arc::new(Media::open(Path::new(&entry.file))?);
        entry.file_id = media.identity.file_id.clone().or(entry.file_id);
        let (view, parent_hwnd, tx, rx, suspend_signal) = Self::build_webview_with_media(
            frame,
            Arc::clone(&media),
            entry.game.clone(),
            ctx,
            bridge,
        )?;
        Ok(Self {
            view: Some(view),
            media,
            parent_hwnd,
            entry,
            tx,
            rx,
            suspend_signal,
            bounds: [0; 4],
            full: false,
            start_editing,
            in_editor: start_editing && edit::ffmpeg_path().is_some(),
            loaded: false,
            pending_leave_request: false,
            active_export: None,
            draft: None,
            history: None,
            playback_time: start_time.filter(|t| t.is_finite() && *t >= 0.0),
            peaks: None,
            dirty: false,
            confirm_leave: None,
            pending_notice: None,
            suspend_stayed: false,
            save_failed_during_suspend: false,
            replaced: None,
            sub_cancel: None,
            sub_gen_id: 0,
            subtitles_enabled: false,
            hidden_saved_subtitles: None,
            last_saved_edit: None,
            pending_edit_save: None,
            copying_clip: false,
        })
    }

    pub fn restore(
        frame: &eframe::Frame,
        mut suspended: SuspendedEditor,
        ctx: &egui::Context,
        bridge: &Arc<AppBridge>,
    ) -> Result<Self, (RestoreFailure, SuspendedEditor)> {
        let media = match Media::open(Path::new(&suspended.entry.file)) {
            Ok(media) => Arc::new(media),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err((RestoreFailure::Missing, suspended));
            }
            Err(err) => {
                return Err((
                    RestoreFailure::WebViewFailed(format!("Couldn't open clip file: {err}")),
                    suspended,
                ));
            }
        };
        if !suspended.identity.matches(&media.identity) {
            return Err((RestoreFailure::Replaced, suspended));
        }
        let (view, parent_hwnd, tx, rx, suspend_signal) = match Self::build_webview_with_media(
            frame,
            Arc::clone(&media),
            suspended.entry.game.clone(),
            ctx,
            bridge,
        ) {
            Ok(built) => built,
            Err(err) => {
                return Err((RestoreFailure::WebViewFailed(err.to_string()), suspended));
            }
        };
        suspended.entry.file_id = media.identity.file_id.clone().or(suspended.entry.file_id);
        Ok(Self {
            view: Some(view),
            media,
            parent_hwnd,
            entry: suspended.entry,
            tx,
            rx,
            suspend_signal,
            bounds: [0; 4],
            full: suspended.full,
            start_editing: true,
            in_editor: true,
            loaded: false,
            pending_leave_request: suspended.pending_leave,
            active_export: suspended.export_id,
            draft: suspended.draft,
            history: suspended.history,
            playback_time: suspended.playback_time,
            peaks: suspended.peaks,
            dirty: suspended.dirty,
            confirm_leave: suspended.confirm_leave,
            pending_notice: suspended.pending_notice,
            suspend_stayed: false,
            save_failed_during_suspend: false,
            replaced: None,
            sub_cancel: None,
            sub_gen_id: 0,
            subtitles_enabled: false,
            hidden_saved_subtitles: None,
            last_saved_edit: None,
            pending_edit_save: None,
            copying_clip: false,
        })
    }

    pub fn was_replaced(&self) -> bool {
        self.replaced.is_some()
    }

    pub fn take_replacement(&mut self) -> Option<(HistoryEntry, String)> {
        Some((
            self.replaced.take()?,
            self.pending_notice.take().unwrap_or_default(),
        ))
    }

    /// Show a message once the page has loaded.
    pub fn set_notice(&mut self, message: String) {
        self.pending_notice = Some(message);
    }

    fn view(&self) -> &WebView {
        self.view.as_ref().expect("player webview is alive")
    }

    pub fn is_editing(&self) -> bool {
        self.in_editor
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded
    }

    pub fn fit(&mut self, r: egui::Rect, scale: f32) {
        let b = [r.left(), r.top(), r.width(), r.height()].map(|x| (x * scale).round() as i32);
        if self.bounds != b {
            self.bounds = b;
            let _ = self.view().set_bounds(wry::Rect {
                position: wry::dpi::PhysicalPosition::new(b[0], b[1]).into(),
                size: wry::dpi::PhysicalSize::new(b[2].max(1) as u32, b[3].max(1) as u32).into(),
            });
        }
    }

    pub fn request_leave(&mut self) -> bool {
        if self.loaded {
            self.view().evaluate_script("requestLeave(true)").is_ok()
        } else {
            self.pending_leave_request = true;
            true
        }
    }

    pub fn pause(&self) {
        if let Some(view) = self.view.as_ref() {
            let _ = view.evaluate_script("document.querySelector('video')?.pause()");
        }
    }

    /// Initiate an ordered suspend handshake with WebView2: JS pauses playback,
    /// flushes position/history/draft, and posts `suspend_ack:<token>` last in FIFO order.
    pub fn begin_suspend(&mut self, ctx: &egui::Context, bridge: &Arc<AppBridge>) -> Option<u64> {
        self.suspend_stayed = false;
        self.save_failed_during_suspend = false;
        let token = NEXT_SUSPEND_TOKEN.fetch_add(1, Ordering::Relaxed);
        let (cancel_tx, cancel_rx) = crossbeam_channel::bounded::<()>(0);
        self.suspend_signal.lock().arm(token, cancel_tx);
        if self.view.as_ref().is_none_or(|v| {
            v.evaluate_script(&format!("prepareSuspend({token})"))
                .is_err()
        }) {
            self.suspend_signal.lock().cancel();
            self.pause();
            return None;
        }
        let ctx_wake = ctx.clone();
        let bridge_weak: Weak<AppBridge> = Arc::downgrade(bridge);
        spawn_suspend_timeout_with(
            Arc::clone(&self.suspend_signal),
            token,
            cancel_rx,
            SUSPEND_ACK_TIMEOUT,
            move || {
                if let Some(bridge) = bridge_weak.upgrade() {
                    if bridge.is_quitting() {
                        return;
                    }
                    ctx_wake.request_repaint();
                    if !bridge.is_visible() {
                        let hwnd = bridge.ensure_hwnd();
                        if hwnd != 0 {
                            winutil::post_paint_window(hwnd);
                        }
                    }
                }
            },
        );
        Some(token)
    }

    pub fn cancel_suspend(&mut self, resume_view: bool) -> bool {
        self.suspend_signal.lock().cancel();
        let stayed = std::mem::take(&mut self.suspend_stayed);
        let save_failed = std::mem::take(&mut self.save_failed_during_suspend);
        if resume_view {
            if let Some(view) = self.view.as_ref() {
                if save_failed {
                    if let Some(msg) = self.pending_notice.take() {
                        let _ =
                            view.evaluate_script(&format!("message({})", serde_json::json!(msg)));
                    }
                    let _ = view.evaluate_script("saving(false)");
                }
                let _ = view.evaluate_script("resumeSuspend()");
            }
        }
        stayed
    }

    pub(super) fn notify(&self, text: &str) {
        let _ = self
            .view()
            .evaluate_script(&format!("message({})", serde_json::json!(text)));
    }

    fn clear_confirm_leave(&mut self) {
        self.confirm_leave = None;
        if let Some(Value::Object(ref mut obj)) = self.draft {
            obj.insert("confirmLeave".into(), Value::Null);
        }
    }

    fn handle_state_msg(&mut self, msg: &str, live_view: bool) -> bool {
        match msg {
            "editing" => {
                self.in_editor = true;
                true
            }
            "viewing" => {
                self.flush_pending_edit_save();
                if self.replaced.is_none()
                    && self
                        .last_saved_edit
                        .as_ref()
                        .is_some_and(|d| d.has_active_edits(self.subtitles_enabled))
                {
                    edit::prewarm_share_file(
                        PathBuf::from(&self.entry.file),
                        self.subtitles_enabled,
                    );
                }
                self.in_editor = false;
                self.draft = None;
                self.history = None;
                self.dirty = false;
                self.confirm_leave = None;
                self.pending_notice = None;
                self.save_failed_during_suspend = false;
                true
            }
            "flush_subtitles" | "flush_edits" => {
                self.flush_pending_edit_save();
                true
            }
            _ if msg.starts_with("draft:") => {
                let payload = &msg[6..];
                if payload.len() <= MAX_DRAFT_BYTES {
                    if let Ok(val) = serde_json::from_str::<Value>(payload) {
                        if val.is_object() {
                            self.dirty = val.get("dirty").and_then(Value::as_bool).unwrap_or(true);
                            self.confirm_leave = val.get("confirmLeave").and_then(Value::as_bool);
                            if let Some(t) = val
                                .get("time")
                                .and_then(Value::as_f64)
                                .filter(|t| t.is_finite() && *t >= 0.0)
                            {
                                self.playback_time = Some(t);
                            }
                            if self.in_editor {
                                if let Some(edit_val) = val.get("edit") {
                                    if let Ok(draft) = serde_json::from_value::<edit::ClipEditDraft>(
                                        edit_val.clone(),
                                    ) {
                                        self.queue_edit_save(draft);
                                    }
                                }
                            }
                            self.draft = Some(val);
                            if live_view || !self.save_failed_during_suspend {
                                self.pending_notice = None;
                            }
                        }
                    }
                }
                true
            }
            _ if msg.starts_with("history:") => {
                let payload = &msg[8..];
                if payload.len() <= MAX_HISTORY_BYTES {
                    if let Ok(val) = serde_json::from_str::<Value>(payload) {
                        if val.is_object() {
                            self.history = Some(val);
                        }
                    }
                }
                true
            }
            _ if msg.starts_with("pos:") => {
                if let Ok(t) = msg[4..].parse::<f64>() {
                    if t.is_finite() && t >= 0.0 {
                        self.playback_time = Some(t);
                    }
                }
                true
            }
            _ if msg.starts_with("filmstrip:") => {
                filmstrip_cache()
                    .lock()
                    .put(self.media.stamp.clone(), msg[10..].to_string());
                true
            }
            _ => false,
        }
    }

    fn apply_save_failure(&mut self, msg: &str, live_view: bool) {
        if live_view {
            self.notify(msg);
            let _ = self.view().evaluate_script("saving(false)");
        } else {
            if let Some(Value::Object(ref mut obj)) = self.draft {
                obj.insert("exporting".into(), Value::Null);
            }
            self.save_failed_during_suspend = true;
            self.pending_notice = Some(msg.to_string());
        }
    }

    fn start_save(
        &mut self,
        payload: &str,
        ctx: &egui::Context,
        bridge: &AppBridge,
        live_view: bool,
    ) {
        let Ok(mut settings) = serde_json::from_str::<edit::Edit>(payload) else {
            self.apply_save_failure("Check the edit settings.", live_view);
            return;
        };
        let export_id = NEXT_EXPORT_ID.fetch_add(1, Ordering::Relaxed);
        self.active_export = Some(export_id);
        let source = self.entry.clone();
        let replace = source.in_library()
            && serde_json::from_str::<SaveMode>(payload).is_ok_and(|mode| mode.replace);
        let subs_enabled = self.subtitles_enabled;
        // Overlays (subtitles, text, blur/color boxes) stay editable inside Clip it! on both
        // Replace original and Save copy instead of being baked into Library clips, EXCEPT
        // when saving with a size target (e.g. Fit for Discord), where overlays are baked
        // directly so the finished clip stays under the file-size cap on Copy/Share.
        let bake_for_size_limit = settings.max_mb > 0;
        let carried_draft = if bake_for_size_limit {
            if !subs_enabled {
                settings.subtitles = Default::default();
            }
            edit::ClipEditDraft::default()
        } else {
            let payload_draft =
                serde_json::from_str::<edit::ClipEditDraft>(payload).unwrap_or_default();
            let remapped_overlays = settings
                .remap_overlays_for_output(&payload_draft.overlays)
                .ok()
                .unwrap_or_default();
            let remapped_subtitles = if subs_enabled {
                settings
                    .remap_subtitles_for_output()
                    .ok()
                    .unwrap_or_default()
            } else if let Some(ref hidden) = self.hidden_saved_subtitles {
                settings.subtitles = hidden.clone();
                settings
                    .remap_subtitles_for_output()
                    .ok()
                    .unwrap_or_default()
            } else {
                Default::default()
            };
            settings.overlays = Default::default();
            settings.subtitles = Default::default();
            edit::ClipEditDraft {
                overlays: remapped_overlays,
                subtitles: remapped_subtitles,
            }
        };
        let opened = self.media.identity.clone();
        let replaced_files = bridge.replaced_files.clone();
        let ctrl = bridge.ctrl.clone();
        // Edits of a file from elsewhere on the PC belong with the other clips.
        let folder =
            (!source.in_library()).then(|| config::audio_clips_folder(&ctrl.lock().settings_arc()));
        let ctx = ctx.clone();
        let results = bridge.exports_done.clone();
        if let Err(message) = bridge.start_export(move || {
            let id = source.runtime_id;
            let source_file = source.file.clone();
            let mut replaced = None;
            let result = match folder {
                Some(folder) => edit::export_into(source, settings, &folder),
                None => edit::export(source, settings),
            };
            let success = result.is_ok();
            let result = match result {
                Ok(entry) => {
                    let path = entry.file.clone();
                    let swap = replace.then(|| {
                        replace_original(&ctrl, id, &opened, &entry, winutil::move_to_recycle_bin)
                    });
                    if let Some(Ok((new, saved))) = swap {
                        edit::delete_clip_edit(Path::new(&source_file));
                        if !carried_draft.is_empty() {
                            if let Err(err) =
                                edit::save_clip_edit(Path::new(&new.file), &carried_draft)
                            {
                                log::warn!(
                                    "Could not preserve editable overlays on replaced clip: {err:#}"
                                );
                            } else if carried_draft.has_active_edits(subs_enabled) {
                                edit::prewarm_share_file(PathBuf::from(&new.file), subs_enabled);
                            }
                        } else {
                            edit::delete_clip_edit(Path::new(&new.file));
                        }
                        replaced_files.lock().push(new.file.clone());
                        replaced = Some(new);
                        if saved {
                            "Replaced the original. The old version is in the Recycle Bin."
                                .to_string()
                        } else {
                            "Replaced the original, but could not update Library.".to_string()
                        }
                    } else if let Some(Err(reason)) = swap {
                        if !carried_draft.is_empty() {
                            let _ = edit::save_clip_edit(Path::new(&entry.file), &carried_draft);
                            if carried_draft.has_active_edits(subs_enabled) {
                                edit::prewarm_share_file(PathBuf::from(&entry.file), subs_enabled);
                            }
                        }
                        ctrl.lock().register_edit(entry);
                        format!("{reason} Your edit was saved as a new copy instead.")
                    } else {
                        if !carried_draft.is_empty() {
                            let _ = edit::save_clip_edit(Path::new(&entry.file), &carried_draft);
                            if carried_draft.has_active_edits(subs_enabled) {
                                edit::prewarm_share_file(PathBuf::from(&entry.file), subs_enabled);
                            }
                        }
                        if ctrl.lock().register_edit(entry) {
                            "Saved a new copy in Library.".to_string()
                        } else {
                            format!("Saved to {path}, but could not update Library.")
                        }
                    }
                }
                Err(err) => format!("Export failed: {err}"),
            };
            results.lock().push_back(ExportResult {
                export_id,
                success,
                message: result,
                replaced,
            });
            ctx.request_repaint();
        }) {
            self.active_export = None;
            self.apply_save_failure(message, live_view);
        }
    }

    fn start_subtitle_generation(
        &mut self,
        payload: &str,
        ctx: &egui::Context,
        bridge: &AppBridge,
    ) {
        #[derive(serde::Deserialize)]
        struct Req {
            ranges: Vec<[f64; 2]>,
            #[serde(default)]
            engine: Option<String>,
        }
        let Ok(req) = serde_json::from_str::<Req>(payload) else {
            self.notify("Could not start subtitle generation.");
            return;
        };
        if let Some(prev) = self.sub_cancel.take() {
            prev.store(true, Ordering::Relaxed);
        }
        self.sub_gen_id = self.sub_gen_id.wrapping_add(1);
        let gen_id = self.sub_gen_id;
        let cancel = Arc::new(AtomicBool::new(false));
        self.sub_cancel = Some(Arc::clone(&cancel));

        let settings = bridge.ctrl.lock().snapshot_settings();
        let default_engine = subtitles::SubtitleEngine::from_settings(&settings);
        let engine = match req.engine.as_deref() {
            Some("regular")
                if subtitles::is_engine_installed(subtitles::SubtitleEngine::Parakeet) =>
            {
                subtitles::SubtitleEngine::Parakeet
            }
            Some("lite")
                if subtitles::is_engine_installed(subtitles::SubtitleEngine::TinyAsr) =>
            {
                subtitles::SubtitleEngine::TinyAsr
            }
            Some("cohere")
                if settings.subtitles_cohere_lab
                    && subtitles::is_engine_installed(subtitles::SubtitleEngine::CohereNano) =>
            {
                subtitles::SubtitleEngine::CohereNano
            }
            _ => default_engine,
        };
        let file = PathBuf::from(&self.entry.file);
        let tx = self.tx.clone();
        let ctx = ctx.clone();

        std::thread::spawn(move || {
            let mut on_progress = |p: subtitles::Progress| {
                let msg = serde_json::json!({
                    "id": gen_id,
                    "stage": p.stage,
                    "message": p.message,
                    "fraction": p.fraction,
                });
                let _ = tx.send(format!("sub_prog:{msg}"));
                ctx.request_repaint();
            };
            let result = subtitles::generate_for_ranges_with_engine(
                &file,
                &req.ranges,
                engine,
                &cancel,
                &mut on_progress,
            );
            let cancelled = cancel.load(Ordering::Relaxed);
            let done = match result {
                Ok(cues) => serde_json::json!({
                    "id": gen_id,
                    "ok": true,
                    "cues": cues,
                    "engine": engine.key(),
                    "modelReady": subtitles::is_engine_installed(engine),
                    "cancelled": false,
                }),
                Err(err) => {
                    if !cancelled {
                        log::warn!("Subtitle generation failed: {err:#}");
                    }
                    serde_json::json!({
                        "id": gen_id,
                        "ok": false,
                        "cancelled": cancelled,
                        "engine": engine.key(),
                        "modelReady": subtitles::is_engine_installed(engine),
                        "error": if cancelled { String::new() } else { format!("{err}") },
                    })
                }
            };
            let _ = tx.send(format!("sub_done:{done}"));
            ctx.request_repaint();
        });
    }

    fn export_srt(&self, payload: &str, ctx: &egui::Context) {
        #[derive(serde::Deserialize)]
        struct Req {
            track: subtitles::SubtitleTrack,
            ranges: Vec<[f64; 2]>,
            speed: f64,
        }
        let Ok(req) = serde_json::from_str::<Req>(payload) else {
            self.notify("Could not prepare .srt subtitles.");
            return;
        };
        let srt = subtitles::to_srt(&req.track, &req.ranges, req.speed);
        if srt.trim().is_empty() {
            self.notify("No subtitles inside the kept clip range.");
            return;
        }
        let src = PathBuf::from(&self.entry.file);
        let default_dir = src.parent().map(Path::to_path_buf);
        let default_name = format!(
            "{}.srt",
            src.file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("subtitles")
        );
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut dialog = rfd::FileDialog::new()
                .add_filter("SubRip Subtitles", &["srt"])
                .set_file_name(&default_name);
            if let Some(dir) = default_dir {
                dialog = dialog.set_directory(dir);
            }
            if let Some(dest) = dialog.save_file() {
                let note = match std::fs::write(&dest, srt.as_bytes()) {
                    Ok(()) => format!(
                        "Saved subtitles to {}.",
                        dest.file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("subtitles.srt")
                    ),
                    Err(e) => format!("Could not save .srt file: {e}"),
                };
                let _ = tx.send(format!("sub_srt_done:{note}"));
                ctx.request_repaint();
            }
        });
    }

    fn deliver_export_result(&mut self, bridge: &AppBridge) {
        let Some(export_id) = self.active_export else {
            return;
        };
        let mut completed = bridge.exports_done.lock();
        let result = completed
            .iter()
            .position(|r| r.export_id == export_id)
            .and_then(|i| completed.remove(i));
        drop(completed);
        if let Some(result) = result {
            self.active_export = None;
            self.pending_notice = Some(result.message.clone());
            if result.replaced.is_some() {
                self.replaced = result.replaced;
                return;
            }
            apply_export_result_to_draft(&mut self.draft, &mut self.dirty, result.success);
            self.notify(&result.message);
            let _ = self
                .view()
                .evaluate_script(&format!("saving(false,{})", result.success));
        }
    }

    fn drain_suspend_messages(
        &mut self,
        expected_token: Option<u64>,
        mut on_save: impl FnMut(&mut Self, &str),
        mut on_favorite: impl FnMut(&mut Self),
        mut on_full: impl FnMut(bool),
        mut on_load_error_clear_editing: impl FnMut(),
    ) -> SuspendPoll {
        while let Ok(msg) = self.rx.try_recv() {
            if let Some(tok_str) = msg.strip_prefix("suspend_ack:") {
                if expected_token.is_some() && tok_str.parse::<u64>().ok() == expected_token {
                    let stayed = std::mem::take(&mut self.suspend_stayed);
                    return SuspendPoll::Acked { stayed };
                }
                continue;
            }
            if self.handle_state_msg(&msg, false) {
                continue;
            }
            match msg.as_str() {
                "loaded" => {
                    self.loaded = true;
                }
                _ if msg.starts_with("peaks:") => {
                    if let Ok(values) = serde_json::from_str::<Vec<f32>>(&msg[6..]) {
                        self.peaks = Some(values);
                    }
                }
                "stay" => {
                    self.clear_confirm_leave();
                    self.suspend_stayed = true;
                }
                "close" => return SuspendPoll::Close,
                "delete" if self.active_export.is_none() => return SuspendPoll::Delete,
                "favorite" => on_favorite(self),
                "full" => {
                    self.full = !self.full;
                    on_full(self.full);
                }
                "load_error" => {
                    self.loaded = true;
                    if self.draft.is_none() {
                        self.in_editor = false;
                        on_load_error_clear_editing();
                    }
                }
                _ if msg.starts_with("save:") && self.active_export.is_none() => {
                    on_save(self, &msg[5..]);
                }
                _ => {}
            }
        }
        SuspendPoll::Waiting
    }

    /// Drain already-queued IPC messages on hide before deciding whether to drop
    /// immediately (viewer / unloaded) or enter the ordered suspend handshake.
    pub fn drain_for_suspend(&mut self, ctx: &egui::Context, bridge: &AppBridge) -> Action {
        self.suspend_stayed = false;
        self.save_failed_during_suspend = false;
        let poll = self.drain_suspend_messages(
            None,
            |this, payload| this.start_save(payload, ctx, bridge, false),
            |this| {
                if let Ok(value) = bridge.ctrl.lock().toggle_favorite(this.entry.runtime_id) {
                    this.entry.favorite = value;
                }
            },
            |full| ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(full)),
            || bridge.set_editing(false),
        );
        match poll {
            SuspendPoll::Close => Action::Close,
            SuspendPoll::Delete => Action::Delete,
            SuspendPoll::Waiting | SuspendPoll::Acked { .. } => {
                if std::mem::take(&mut self.suspend_stayed) {
                    Action::StayInEditor
                } else {
                    Action::Stay
                }
            }
        }
    }

    /// Drain IPC messages in FIFO order until the matching `suspend_ack:<token>` arrives.
    pub fn poll_suspend(
        &mut self,
        expected_token: u64,
        ctx: &egui::Context,
        bridge: &AppBridge,
    ) -> SuspendPoll {
        self.drain_suspend_messages(
            Some(expected_token),
            |this, payload| this.start_save(payload, ctx, bridge, false),
            |this| {
                if let Ok(value) = bridge.ctrl.lock().toggle_favorite(this.entry.runtime_id) {
                    this.entry.favorite = value;
                }
            },
            |full| ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(full)),
            || bridge.set_editing(false),
        )
    }

    /// Preserve lightweight editor state and drop the WebView2 instance.
    pub fn into_suspended(mut self, pending_leave: bool) -> SuspendedEditor {
        self.flush_pending_edit_save();
        self.suspend_signal.lock().cancel();
        if self.active_export.is_none() {
            if let Some(Value::Object(ref mut obj)) = self.draft {
                obj.insert("exporting".into(), Value::Null);
                if self.pending_notice.is_some() {
                    obj.insert("notice".into(), Value::String(String::new()));
                }
            }
        }
        let mut suspended = SuspendedEditor {
            entry: self.entry.clone(),
            identity: self.media.identity.clone(),
            full: self.full,
            draft: self.draft.take(),
            history: self.history.take(),
            playback_time: self.playback_time,
            peaks: self.peaks.take(),
            dirty: self.dirty,
            confirm_leave: self.confirm_leave,
            pending_leave: pending_leave || self.pending_leave_request,
            export_id: self.active_export,
            pending_notice: self.pending_notice.take(),
            restore_error: None,
        };
        if let Some(entry) = self.replaced.take() {
            let message = suspended.pending_notice.take().unwrap_or_default();
            suspended.show_replacement(entry, message);
        }
        drop(self);
        suspended
    }

    pub fn tick(&mut self, ctx: &egui::Context, bridge: &AppBridge) -> Action {
        let ctrl = &bridge.ctrl;
        while let Ok(msg) = self.rx.try_recv() {
            if self.handle_state_msg(&msg, true) {
                continue;
            }
            match msg.as_str() {
                "ready" => {
                    let name = self.entry.display_title();
                    let settings = ctrl.lock().settings_arc();
                    let filmstrip = filmstrip_cache().lock().get(&self.media.stamp);
                    self.subtitles_enabled = settings.subtitles_lab;
                    let loaded_draft = edit::load_clip_edit(Path::new(&self.entry.file));
                    self.hidden_saved_subtitles = if !settings.subtitles_lab {
                        loaded_draft
                            .as_ref()
                            .filter(|d| d.has_subtitles())
                            .map(|d| d.subtitles.clone())
                    } else {
                        None
                    };
                    if self.last_saved_edit.is_none() {
                        self.last_saved_edit = Some(loaded_draft.clone().unwrap_or_default());
                    }
                    // If Subtitles Labs was turned on while the editor was suspended, hydrate any
                    // saved subtitles into the restored draft so the next edit cannot erase them.
                    if settings.subtitles_lab {
                        if let (Some(disk), Some(Value::Object(ref mut draft_obj))) =
                            (loaded_draft.as_ref().filter(|d| d.has_subtitles()), &mut self.draft)
                        {
                            if let Some(Value::Object(ref mut edit_obj)) = draft_obj.get_mut("edit")
                            {
                                let empty_in_restore = edit_obj
                                    .get("subtitles")
                                    .and_then(|s| s.get("cues"))
                                    .and_then(Value::as_array)
                                    .is_none_or(|cues| cues.is_empty());
                                if empty_in_restore {
                                    if let Ok(sub_val) = serde_json::to_value(&disk.subtitles) {
                                        edit_obj.insert("subtitles".into(), sub_val);
                                    }
                                }
                            }
                        }
                    }
                    let saved_edit_for_ui = loaded_draft.map(|mut d| {
                        if !settings.subtitles_lab {
                            d.subtitles = subtitles::SubtitleTrack::default();
                        }
                        d
                    });
                    let active_sub_engine = subtitles::SubtitleEngine::from_settings(&settings);
                    let data = serde_json::json!({
                        "undo": crate::core::hotkey::parse_hotkey(&settings.editor_undo),
                        "redo": crate::core::hotkey::parse_hotkey(&settings.editor_redo),
                        "title": name,
                        "light": super::theme::light(),
                        "format": Path::new(&self.entry.file).extension().unwrap_or_default().to_string_lossy().to_ascii_uppercase(),
                        "startEditing": self.start_editing,
                        "favorite": self.entry.favorite,
                        "confirmReplace": settings.confirm_delete,
                        "outside": !self.entry.in_library(),
                        "audio": edit::is_audio(Path::new(&self.entry.file)),
                        "date": crate::core::clips::format_when(&self.entry.time),
                        "editingError": edit::ffmpeg_path().is_none().then_some(edit::MISSING_FFMPEG),
                        "fullscreen": self.full,
                        "busy": self.active_export.is_some(),
                        "pendingLeave": self.pending_leave_request,
                        "pendingNotice": self.pending_notice,
                        "restore": self.draft,
                        "restoreHistory": self.history,
                        "restoreTime": self.playback_time,
                        "filmstrip": filmstrip,
                        "subtitlesEnabled": settings.subtitles_lab,
                        "savedEdit": saved_edit_for_ui,
                        "subEngine": active_sub_engine.key(),
                        "subCohereLab": settings.subtitles_cohere_lab,
                        "subModels": {
                            "regular": {
                                "ready": subtitles::is_engine_installed(subtitles::SubtitleEngine::Parakeet),
                                "mb": subtitles::PARAKEET_DOWNLOAD_MB,
                            },
                            "lite": {
                                "ready": subtitles::is_engine_installed(subtitles::SubtitleEngine::TinyAsr),
                                "mb": subtitles::TINYASR_DOWNLOAD_MB,
                            },
                            "cohere": {
                                "ready": subtitles::is_engine_installed(subtitles::SubtitleEngine::CohereNano),
                                "mb": subtitles::COHERE_NANO_DOWNLOAD_MB,
                            },
                        },
                        "subModelReady": subtitles::is_engine_installed(active_sub_engine),
                        "subModelMb": active_sub_engine.download_mb(),
                    });
                    let _ = self.view().evaluate_script(&format!("init({data})"));
                }
                "loaded" => {
                    self.loaded = true;
                    // Deliver any export that finished while suspended before evaluating leave.
                    self.deliver_export_result(bridge);
                    if self.pending_leave_request {
                        self.pending_leave_request = false;
                        let _ = self.view().evaluate_script("requestLeave(true)");
                    }
                }
                "load_error" => {
                    self.loaded = true;
                    self.deliver_export_result(bridge);
                    if self.draft.is_none() {
                        self.in_editor = false;
                        bridge.set_editing(false);
                    }
                    if self.pending_leave_request {
                        self.pending_leave_request = false;
                        if self.draft.is_none() {
                            return Action::Close;
                        }
                        let _ = self.view().evaluate_script("requestLeave(true)");
                    }
                }
                "wave" => {
                    if let Some(values) = &self.peaks {
                        let _ = self
                            .view()
                            .evaluate_script(&format!("waveform({})", serde_json::json!(values)));
                    } else {
                        let file = self.entry.file.clone();
                        let tx = self.tx.clone();
                        let ctx = ctx.clone();
                        std::thread::spawn(move || {
                            match edit::waveform(&file) {
                                Ok(values) => {
                                    let _ = tx.send(format!("peaks:{}", serde_json::json!(values)));
                                    ctx.request_repaint();
                                }
                                // The page draws the waveform when it arrives and works without one.
                                Err(err) => log::warn!("Couldn't draw the waveform: {err}"),
                            }
                        });
                    }
                }
                _ if msg.starts_with("peaks:") => {
                    if let Ok(values) = serde_json::from_str::<Vec<f32>>(&msg[6..]) {
                        self.peaks = Some(values.clone());
                        let _ = self
                            .view()
                            .evaluate_script(&format!("waveform({})", serde_json::json!(values)));
                    }
                }
                "stay" => {
                    self.clear_confirm_leave();
                    return Action::StayInEditor;
                }
                "close" => return Action::Close,
                "delete" if self.active_export.is_none() => return Action::Delete,
                "open" => {
                    if !winutil::open_file(&self.entry.file) {
                        self.notify("Couldn't open this file.")
                    }
                }
                "copy_clip" => {
                    self.flush_pending_edit_save();
                    if self.copying_clip {
                        continue;
                    }
                    let path = PathBuf::from(&self.entry.file);
                    let subs_on = self.subtitles_enabled;
                    if let Some(ready) = edit::cached_share_file(&path, subs_on) {
                        let note = match screenshot::copy_file(&ready) {
                            Ok(()) => "Clip copied to clipboard.",
                            Err(_) => "Couldn't copy the clip. Try again.",
                        };
                        self.notify(note);
                    } else if !path.is_file() {
                        self.notify("Couldn't find the clip.");
                    } else {
                        self.copying_clip = true;
                        self.notify("Preparing clip with edits…");
                        let tx = self.tx.clone();
                        let ctx = ctx.clone();
                        let exports_done = bridge.exports_done.clone();
                        if let Err(err_msg) = bridge.start_export(move || {
                            let msg = match edit::prepare_share_file(&path, subs_on) {
                                Ok(out) => match screenshot::copy_file(&out) {
                                    Ok(()) => "Clip copied to clipboard.".to_string(),
                                    Err(_) => "Couldn't copy the clip. Try again.".to_string(),
                                },
                                Err(err) => format!("Couldn't prepare clip: {err}"),
                            };
                            if tx.send(format!("copy_done:{msg}")).is_err() {
                                exports_done.lock().push_back(ExportResult {
                                    export_id: 0,
                                    success: true,
                                    message: msg,
                                    replaced: None,
                                });
                            }
                            ctx.request_repaint();
                        }) {
                            self.copying_clip = false;
                            self.notify(err_msg);
                        }
                    }
                }
                _ if msg.starts_with("copy_done:") => {
                    self.copying_clip = false;
                    self.notify(&msg[10..]);
                }
                "folder" => winutil::reveal(&self.entry.file),
                "favorite" => match ctrl.lock().toggle_favorite(self.entry.runtime_id) {
                    Ok(value) => {
                        self.entry.favorite = value;
                        let _ = self.view().evaluate_script(&format!("favorite({value})"));
                    }
                    Err(e) => self.notify(&e),
                },
                "full" => {
                    self.full = !self.full;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.full));
                    let _ = self
                        .view()
                        .evaluate_script(&format!("fullscreen({})", self.full));
                }
                _ if msg.starts_with("frame:") => {
                    let _ = self
                        .view()
                        .evaluate_script(&format!("frameSaved({})", serde_json::json!(&msg[6..])));
                }
                _ if msg.starts_with("save:") && self.active_export.is_none() => {
                    self.start_save(&msg[5..], ctx, bridge, true);
                }
                _ if msg.starts_with("sub_model:") => {
                    let choice = &msg[10..];
                    ctrl.lock().mutate_settings(|s| match choice {
                        "lite" => {
                            s.subtitles_lite_model = true;
                            s.subtitles_cohere_model = false;
                        }
                        "cohere" => {
                            s.subtitles_cohere_lab = true;
                            s.subtitles_cohere_model = true;
                            s.subtitles_lite_model = false;
                        }
                        _ => {
                            s.subtitles_lite_model = false;
                            s.subtitles_cohere_model = false;
                        }
                    });
                }
                _ if msg.starts_with("sub_gen:") => {
                    self.start_subtitle_generation(&msg[8..], ctx, bridge);
                }
                "sub_cancel" => {
                    if let Some(cancel) = self.sub_cancel.take() {
                        cancel.store(true, Ordering::Relaxed);
                    }
                }
                _ if msg.starts_with("sub_prog:") => {
                    if let Ok(val) = serde_json::from_str::<Value>(&msg[9..]) {
                        if val.get("id").and_then(Value::as_u64) == Some(self.sub_gen_id) {
                            let _ = self.view().evaluate_script(&format!("subProgress({val})"));
                        }
                    }
                }
                _ if msg.starts_with("sub_done:") => {
                    if let Ok(val) = serde_json::from_str::<Value>(&msg[9..]) {
                        if val.get("id").and_then(Value::as_u64) == Some(self.sub_gen_id) {
                            self.sub_cancel = None;
                            let _ = self.view().evaluate_script(&format!("subDone({val})"));
                        }
                    }
                }
                _ if msg.starts_with("sub_srt:") => {
                    self.export_srt(&msg[8..], ctx);
                }
                _ if msg.starts_with("sub_srt_done:") => {
                    self.notify(&msg[13..]);
                }
                _ => {}
            }
        }
        if self.loaded {
            self.deliver_export_result(bridge);
        }
        if let Some((_, queued_at)) = self.pending_edit_save {
            if queued_at.elapsed() >= Duration::from_millis(400) {
                self.flush_pending_edit_save();
            } else {
                ctx.request_repaint_after(Duration::from_millis(120));
            }
        }
        Action::Stay
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(method: &str, range: &str) -> Request<Vec<u8>> {
        request_uri("/media", method, range)
    }

    fn request_uri(uri: &str, method: &str, range: &str) -> Request<Vec<u8>> {
        Request::builder()
            .uri(uri)
            .method(method)
            .header("Range", range)
            .body(Vec::new())
            .unwrap()
    }

    #[test]
    fn playback_and_filmstrip_share_one_file_until_close() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mp4");
        let bytes: Vec<u8> = (0..2 * 1024 * 1024 + 17).map(|i| (i % 251) as u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        let media = Arc::new(Media::open(&path).unwrap());
        let weak = Arc::downgrade(&media);
        let exclusive = || File::options().read(true).share_mode(0).open(&path);
        assert!(exclusive().is_err());
        let response = serve(&media, request("GET", "bytes=0-")).unwrap();
        assert_eq!(response.status(), 206);
        assert_eq!(response.body().len(), 2 * 1024 * 1024);
        assert_eq!(response.headers()["Content-Type"], "video/mp4");
        std::thread::scope(|scope| {
            for (worker, start) in [2 * 1024 * 1024, 37, 8192, 0].into_iter().enumerate() {
                let file = &media;
                let expected = &bytes[start..start + 17];
                scope.spawn(move || {
                    let uri = format!("/media?thumb={worker}");
                    let range = format!("bytes={start}-{}", start + 16);
                    let response = serve(file, request_uri(&uri, "GET", &range)).unwrap();
                    assert_eq!(response.body(), expected);
                });
            }
        });
        drop(media);
        assert!(weak.upgrade().is_none());
        assert!(exclusive().is_ok());
    }

    #[test]
    fn audio_head_and_end_of_file_ranges() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.WAV");
        std::fs::write(&path, b"abcde").unwrap();
        let media = Media::open(&path).unwrap();
        let head = serve(&media, request("HEAD", "bytes=1-3")).unwrap();
        assert_eq!(head.headers()["Content-Type"], "audio/wav");
        assert_eq!(head.headers()["Content-Length"], "3");
        assert!(head.body().is_empty());
        let tail = serve(&media, request("GET", "bytes=3-99")).unwrap();
        assert_eq!(tail.headers()["Content-Range"], "bytes 3-4/5");
        assert_eq!(tail.body(), b"de");
        let past = serve(&media, request("GET", "bytes=5-")).unwrap();
        assert_eq!(past.status(), 416);
        assert_eq!(past.headers()["Content-Range"], "bytes */5");
    }

    #[test]
    fn filmstrip_cache_validates_entries_respects_stamp_and_bounds_lru() {
        let mut cache = FilmstripCache::default();
        let stamp = |name: &str, size: u64| FileStamp {
            path: name.to_string(),
            file_id: None,
            size,
            modified: None,
        };
        let valid = "data:image/jpeg;base64,/9j/4AAQSkZJRg==".to_string();

        // Reject invalid prefix, bad characters, or oversized payloads.
        cache.put(stamp("bad1.mp4", 10), "data:image/png;base64,AAAA".into());
        cache.put(
            stamp("bad2.mp4", 10),
            "data:image/jpeg;base64,not valid!".into(),
        );
        cache.put(
            stamp("big.mp4", 10),
            format!(
                "data:image/jpeg;base64,{}",
                "A".repeat(MAX_SINGLE_FILMSTRIP_BYTES)
            ),
        );
        assert!(cache.entries.is_empty());

        // Cache hit updates LRU order; different file size misses.
        cache.put(stamp("a.mp4", 100), valid.clone());
        assert_eq!(
            cache.get(&stamp("a.mp4", 100)).as_deref(),
            Some(valid.as_str())
        );
        assert!(cache.get(&stamp("a.mp4", 101)).is_none());

        // Evicts least-recently-used entries past MAX_FILMSTRIP_ENTRIES.
        for i in 0..MAX_FILMSTRIP_ENTRIES {
            cache.put(stamp(&format!("clip_{i}.mp4"), 100), valid.clone());
        }
        assert_eq!(cache.entries.len(), MAX_FILMSTRIP_ENTRIES);
        assert!(cache.get(&stamp("a.mp4", 100)).is_none());
        assert!(cache.get(&stamp("clip_0.mp4", 100)).is_some());
    }

    fn test_entry(file: &Path, runtime_id: u64) -> HistoryEntry {
        let mut entry: HistoryEntry = serde_json::from_value(serde_json::json!({
            "time": "2026-12-15T12:00:00",
            "status": "saved",
            "file": file.to_string_lossy()
        }))
        .unwrap();
        entry.runtime_id = runtime_id;
        entry
    }

    fn headless_editor(path: &Path) -> (Player, Sender<String>) {
        let media = Arc::new(Media::open(path).unwrap());
        let mut entry = test_entry(path, 1);
        entry.file_id = media.identity.file_id.clone();
        let (tx, rx) = crossbeam_channel::unbounded();
        let player = Player {
            view: None,
            media,
            parent_hwnd: 0,
            entry,
            tx: tx.clone(),
            rx,
            suspend_signal: Arc::new(Mutex::new(SuspendSignal::default())),
            bounds: [0; 4],
            full: false,
            start_editing: true,
            in_editor: true,
            loaded: true,
            pending_leave_request: false,
            active_export: None,
            draft: None,
            history: None,
            playback_time: None,
            peaks: None,
            dirty: false,
            confirm_leave: None,
            pending_notice: None,
            suspend_stayed: false,
            save_failed_during_suspend: false,
            replaced: None,
            sub_cancel: None,
            sub_gen_id: 0,
            subtitles_enabled: false,
            hidden_saved_subtitles: None,
            last_saved_edit: None,
            pending_edit_save: None,
            copying_clip: false,
        };
        (player, tx)
    }

    #[test]
    fn suspended_editor_exit_gate_protects_dirty_confirm_and_active_exports() {
        let entry = test_entry(Path::new("clip.mp4"), 1);
        let identity = ClipIdentity {
            file_id: Some("000000010000000000000002".into()),
            size: 128,
            modified: None,
        };
        let base = SuspendedEditor {
            entry,
            identity,
            full: false,
            draft: Some(serde_json::json!({
                "edit": {"start": 1.0},
                "savedEdit": {"start": 0.0},
                "exporting": {"start": 1.0},
                "dirty": true
            })),
            history: None,
            playback_time: Some(4.5),
            peaks: None,
            dirty: false,
            confirm_leave: None,
            pending_leave: false,
            export_id: None,
            pending_notice: None,
            restore_error: None,
        };
        assert!(base.can_exit_without_confirm());
        assert!(!base.has_unsaved_work());
        assert!(!(SuspendedEditor {
            dirty: true,
            ..base.clone()
        })
        .can_exit_without_confirm());
        assert!((SuspendedEditor {
            dirty: true,
            ..base.clone()
        })
        .has_unsaved_work());
        assert!(!(SuspendedEditor {
            confirm_leave: Some(false),
            ..base.clone()
        })
        .can_exit_without_confirm());
        assert!(!(SuspendedEditor {
            pending_leave: true,
            ..base.clone()
        })
        .can_exit_without_confirm());
        let mut exporting = SuspendedEditor {
            dirty: true,
            export_id: Some(7),
            ..base
        };
        assert!(!exporting.can_exit_without_confirm());
        assert!(exporting.has_unsaved_work());
        // Completing the matching export clears dirty and unlocks clean exit.
        exporting.apply_completed_export(true, "Saved a new copy in Library.".into());
        assert!(exporting.can_exit_without_confirm());
        assert!(!exporting.has_unsaved_work());
        assert_eq!(
            exporting.pending_notice(),
            Some("Saved a new copy in Library.")
        );
    }

    #[test]
    fn replacing_swaps_the_file_and_keeps_both_when_it_cannot() {
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("clip.mp4");
        let made = dir.path().join("clip - edited 1.mp4");
        std::fs::write(&clip, b"original").unwrap();
        std::fs::write(&made, b"new").unwrap();
        // The player keeps the original open during the swap.
        let media = Media::open(&clip).unwrap();
        let ctrl = Mutex::new(Controller::new(config::Settings {
            running: false,
            ..Default::default()
        }));
        let original = test_entry(&clip, 77);
        let edited = test_entry(&made, 77);
        ctrl.lock().history = vec![original.clone()];
        let swap = |recycle: &dyn Fn(&Path) -> std::io::Result<()>, opened: &ClipIdentity| {
            replace_original(&ctrl, 77, opened, &edited, recycle)
        };

        assert!(swap(
            &|_| Err(std::io::ErrorKind::PermissionDenied.into()),
            &media.identity
        )
        .is_err());
        let changed = ClipIdentity {
            size: 1,
            ..media.identity.clone()
        };
        assert!(swap(&|_| panic!("a changed file must stay"), &changed).is_err());
        assert_eq!(std::fs::read(&clip).unwrap(), b"original");
        assert_eq!(std::fs::read(&made).unwrap(), b"new");

        let (entry, _) = swap(&winutil::move_to_recycle_bin, &media.identity).unwrap();
        assert_eq!(std::fs::read(&clip).unwrap(), b"new");
        assert!(!made.exists() && same_path(&entry.file, &clip.to_string_lossy()));
        assert_eq!((entry.runtime_id, ctrl.lock().history.len()), (77, 1));

        // A hidden editor moves to the new version instead of reporting the old one missing.
        let (mut player, _tx) = headless_editor(&clip);
        player.active_export = Some(3);
        player.draft = Some(serde_json::json!({"edit": {}}));
        let mut suspended = player.into_suspended(false);
        suspended.show_replacement(entry, "Replaced".into());
        assert!(suspended.can_exit_without_confirm() && suspended.draft.is_none());
        assert!(resolve_suspended_entry(
            &suspended.entry,
            &suspended.identity,
            &ctrl.lock().history,
            None
        )
        .is_ok());
    }

    #[test]
    fn ordered_suspend_handshake_flushes_queued_save_draft_history_pos_and_ignores_stale_ack() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mp4");
        std::fs::write(&path, b"video bytes").unwrap();
        let (mut player, tx) = headless_editor(&path);

        // Stale ack from an earlier hide/restore cycle must not complete token 2.
        tx.send("suspend_ack:1".into()).unwrap();
        tx.send("stay".into()).unwrap();
        let poll = player.drain_suspend_messages(Some(2), |_, _| {}, |_| {}, |_| {}, || {});
        assert_eq!(poll, SuspendPoll::Waiting);

        // Queued save, pos, history, and final draft arrive before matching ack 2.
        tx.send(r#"save:{"start":1.0,"end":4.0}"#.into()).unwrap();
        tx.send("pos:2.75".into()).unwrap();
        tx.send(
            r#"history:{"past":[{"edit":{"start":0}}],"future":[],"current":{"edit":{"start":1}}}"#
                .into(),
        )
        .unwrap();
        tx.send(r#"draft:{"edit":{"start":1},"savedEdit":{"start":0},"dirty":true,"time":2.75,"exporting":{"start":1},"notice":"Saving…"}"#.into()).unwrap();
        tx.send("suspend_ack:2".into()).unwrap();

        let mut saves = Vec::new();
        let poll = player.drain_suspend_messages(
            Some(2),
            |this, payload| {
                saves.push(payload.to_string());
                this.active_export = Some(42);
            },
            |_| {},
            |_| {},
            || {},
        );
        assert_eq!(poll, SuspendPoll::Acked { stayed: true });
        assert_eq!(saves, [r#"{"start":1.0,"end":4.0}"#]);

        let suspended = player.into_suspended(false);
        assert!(suspended.is_dirty());
        assert_eq!(suspended.export_id, Some(42));
        assert_eq!(suspended.playback_time, Some(2.75));
        assert!(suspended.history.is_some());
        assert!(suspended.draft.is_some());
        assert!(suspended.identity.file_id.is_some());
    }

    #[test]
    fn failed_save_during_suspend_preserves_error_notice_across_following_draft() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clip.mp4");
        std::fs::write(&path, b"video bytes").unwrap();
        let (mut player, tx) = headless_editor(&path);

        tx.send(r#"save:{"bad":true}"#.into()).unwrap();
        tx.send(r#"draft:{"edit":{"start":1},"savedEdit":{"start":0},"dirty":true,"exporting":{"start":1},"notice":"Saving a new copy…"}"#.into()).unwrap();
        tx.send("suspend_ack:9".into()).unwrap();

        let poll = player.drain_suspend_messages(
            Some(9),
            |this, _| this.apply_save_failure("Export blocked.", false),
            |_| {},
            |_| {},
            || {},
        );
        assert_eq!(poll, SuspendPoll::Acked { stayed: false });
        let suspended = player.into_suspended(false);
        assert_eq!(suspended.export_id, None);
        assert_eq!(suspended.pending_notice(), Some("Export blocked."));
        assert_eq!(
            suspended.draft.as_ref().and_then(|d| d.get("exporting")),
            Some(&Value::Null)
        );
    }

    #[test]
    fn suspend_signal_cancels_timeout_on_ack_and_fires_once_on_missing_ack() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        // Matching ack cancels timer without firing timeout.
        let signal = Arc::new(Mutex::new(SuspendSignal::default()));
        let (cancel_tx, cancel_rx) = crossbeam_channel::bounded(0);
        signal.lock().arm(5, cancel_tx);
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_bg = Arc::clone(&hits);
        spawn_suspend_timeout_with(
            Arc::clone(&signal),
            5,
            cancel_rx,
            Duration::from_millis(200),
            move || {
                hits_bg.fetch_add(1, Ordering::SeqCst);
            },
        );
        assert!(!signal.lock().ack_matches(4));
        assert!(signal.lock().ack_matches(5));
        assert!(!signal.lock().ack_matches(5));
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(hits.load(Ordering::SeqCst), 0);

        // Missing ack fires one-shot timeout once, and a late ack while still hidden still matches.
        let (cancel_tx, cancel_rx) = crossbeam_channel::bounded(0);
        let (done_tx, done_rx) = crossbeam_channel::bounded(1);
        signal.lock().arm(6, cancel_tx);
        let hits2 = Arc::new(AtomicUsize::new(0));
        let hits2_bg = Arc::clone(&hits2);
        spawn_suspend_timeout_with(
            Arc::clone(&signal),
            6,
            cancel_rx,
            Duration::from_millis(20),
            move || {
                hits2_bg.fetch_add(1, Ordering::SeqCst);
                let _ = done_tx.send(());
            },
        );
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(hits2.load(Ordering::SeqCst), 1);
        assert!(signal.lock().ack_matches(6));
    }

    #[test]
    fn resolve_suspended_entry_follows_rename_rejects_replacement_and_recovers_after_return() {
        let dir = tempfile::tempdir().unwrap();
        let clips = dir.path().join("clips");
        let sub = clips.join("Game");
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let original = sub.join("clip_a.mp4");
        std::fs::write(&original, b"original clip content 12345").unwrap();
        let identity = ClipIdentity::from_path(&original).unwrap();
        assert!(identity.file_id.is_some());

        let mut entry = test_entry(&original, 10);
        entry.file_id = identity.file_id.clone();
        let mut hist_entry = entry.clone();
        hist_entry.title = "Updated Title".into();
        hist_entry.favorite = true;

        // 1. Unchanged file syncs updated title/favorite.
        let (resolved, changed) = resolve_suspended_entry(
            &entry,
            &identity,
            std::slice::from_ref(&hist_entry),
            Some(&clips),
        )
        .unwrap();
        assert!(!changed);
        assert_eq!(resolved.title, "Updated Title");
        assert!(resolved.favorite);

        // 2. Rename on disk before FolderSync runs + place a DIFFERENT replacement at the old path.
        let renamed = sub.join("clip_renamed.mp4");
        std::fs::rename(&original, &renamed).unwrap();
        std::fs::write(&original, b"WRONG REPLACEMENT FILE XXXX").unwrap();
        let (resolved, changed) = resolve_suspended_entry(
            &entry,
            &identity,
            std::slice::from_ref(&hist_entry),
            Some(&clips),
        )
        .unwrap();
        assert!(changed);
        assert_eq!(Path::new(&resolved.file), renamed);

        // 3. Move original outside clips folder while replacement remains at original path -> Replaced!
        let moved_out = outside.join("away.mp4");
        std::fs::rename(&renamed, &moved_out).unwrap();
        assert_eq!(
            resolve_suspended_entry(
                &entry,
                &identity,
                std::slice::from_ref(&hist_entry),
                Some(&clips)
            )
            .unwrap_err(),
            RestoreFailure::Replaced
        );

        // 4. Remove replacement too -> Missing!
        std::fs::remove_file(&original).unwrap();
        assert_eq!(
            resolve_suspended_entry(
                &entry,
                &identity,
                std::slice::from_ref(&hist_entry),
                Some(&clips)
            )
            .unwrap_err(),
            RestoreFailure::Missing
        );

        // 5. Return original into a different subfolder under clips -> Retry follows identity!
        let returned = clips.join("Returned.mp4");
        std::fs::rename(&moved_out, &returned).unwrap();
        let (resolved, changed) = resolve_suspended_entry(
            &entry,
            &identity,
            std::slice::from_ref(&hist_entry),
            Some(&clips),
        )
        .unwrap();
        assert!(changed);
        assert_eq!(Path::new(&resolved.file), returned);
    }

    #[test]
    fn clip_edit_draft_autosave_preserves_hidden_subtitles_and_numeric_equality() {
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("sample.mp4");
        std::fs::write(&clip, b"video bytes").unwrap();

        let (mut player, _tx) = headless_editor(&clip);
        player.last_saved_edit = Some(edit::ClipEditDraft::default());

        // An untouched draft never queues a redundant save/delete.
        player.subtitles_enabled = false;
        let empty_draft = r##"draft:{"dirty":false,"edit":{"duration":10,"start":0,"end":10,"volume":1,"fade_in":0,"fade_out":0,"speed":1,"height":0,"max_mb":0,"exact":false,"overlays":{"covers":[],"texts":[]},"subtitles":{"cues":[],"style":0,"accent":"#ffe135","color":"#ffffff","y":0.84,"scale":1,"all_caps":false,"hide_punctuation":false},"crop":null}}"##;
        assert!(player.handle_state_msg(empty_draft, true));
        assert!(player.pending_edit_save.is_none());

        // With Labs disabled, editing text/blur overlays preserves previously saved subtitles.
        let mut hidden = subtitles::SubtitleTrack::default();
        hidden.cues.push(subtitles::SubtitleCue {
            start: 0.2,
            end: 1.0,
            words: vec![subtitles::SubtitleWord {
                text: "Kept".into(),
                start: 0.2,
                end: 1.0,
            }],
        });
        player.hidden_saved_subtitles = Some(hidden.clone());
        let cover_draft = r##"draft:{"dirty":false,"edit":{"overlays":{"covers":[{"rect":[0.1,0.1,0.3,0.3],"color":"#000000","blur":true,"from":0,"to":5}],"texts":[]},"subtitles":{"cues":[],"style":0,"accent":"#ffe135","color":"#ffffff","y":0.84,"scale":1,"all_caps":false,"hide_punctuation":false}}}"##;
        assert!(player.handle_state_msg(cover_draft, true));
        let queued = player.pending_edit_save.as_ref().unwrap().0.clone();
        assert_eq!(queued.subtitles, hidden);
        assert_eq!(queued.overlays.covers.len(), 1);

        // Prevent Drop from touching the real app data dir in this unit test.
        player.pending_edit_save = None;
    }

    #[test]
    fn failed_edit_autosave_does_not_mark_draft_saved() {
        let dir = tempfile::tempdir().unwrap();
        let clip = dir.path().join("sample.mp4");
        std::fs::write(&clip, b"video bytes").unwrap();

        let (mut player, _tx) = headless_editor(&clip);
        player.subtitles_enabled = true;

        // Invalid subtitle color makes save_clip_edit return Err without touching disk.
        let mut invalid = edit::ClipEditDraft::default();
        invalid.subtitles.cues.push(subtitles::SubtitleCue {
            start: 0.0,
            end: 1.0,
            words: vec![subtitles::SubtitleWord {
                text: "Hello".into(),
                start: 0.0,
                end: 1.0,
            }],
        });
        invalid.subtitles.color = "not-a-hex-color".into();

        player.queue_edit_save(invalid.clone());
        player.flush_pending_edit_save();

        // Pending save was consumed (no retry loop), but last_saved_edit stays None
        // so a future retry or edit can still persist it.
        assert!(player.pending_edit_save.is_none());
        assert!(player.last_saved_edit.is_none());
        player.queue_edit_save(invalid);
        assert!(player.pending_edit_save.is_some());
        player.pending_edit_save = None;
    }
}
