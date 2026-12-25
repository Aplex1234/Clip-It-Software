//! Discover files independently of the recording history. All filesystem walks
//! and Windows change handles live on one worker, never the render thread.
use super::{
    clips::{is_clip_media_file, is_image, HistoryEntry},
    config::{audio_clips_folder, Settings},
};
use chrono::{DateTime, Local};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    os::windows::{
        ffi::OsStrExt,
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};
use windows::{
    core::PCWSTR,
    Win32::{
        Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
        Storage::FileSystem::*,
        System::Threading::WaitForSingleObject,
    },
};

pub(super) fn file_id(path: &Path) -> Option<String> {
    if path.as_os_str().is_empty() {
        return None;
    }
    let handle = OpenOptions::new().access_mode(0).open(path).ok()?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(HANDLE(handle.as_raw_handle()), &mut info).ok()? };
    if info.nFileIndexHigh == 0 && info.nFileIndexLow == 0 {
        return None;
    }
    Some(format!(
        "{:08x}{:08x}{:08x}",
        info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
    ))
}

// Obtain file IDs in batches. A volume serial plus file index follows a rename
// even when Windows reuses the old path's timestamps. Fall back to individual
// metadata handles on filesystems without directory ID enumeration.
fn directory_ids(dir: &Path) -> HashMap<std::ffi::OsString, String> {
    use std::os::windows::ffi::OsStringExt;
    let mut ids = HashMap::new();
    let Ok(handle) = OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY.0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
        .open(dir)
    else {
        return ids;
    };
    let raw = HANDLE(handle.as_raw_handle());
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    if unsafe { GetFileInformationByHandle(raw, &mut info) }.is_err() {
        return ids;
    }
    let mut buf = vec![0u64; 8192];
    let bytes = std::mem::size_of_val(&buf[..]);
    while unsafe {
        GetFileInformationByHandleEx(
            raw,
            FileIdBothDirectoryInfo,
            buf.as_mut_ptr().cast(),
            bytes as u32,
        )
    }
    .is_ok()
    {
        let mut offset = 0usize;
        loop {
            // Variable-length Windows records. Check bounds before reading each
            // header and UTF-16 name, including the final record of each batch.
            if offset + std::mem::size_of::<FILE_ID_BOTH_DIR_INFO>() > bytes || offset % 8 != 0 {
                return ids;
            }
            let base = unsafe { buf.as_ptr().cast::<u8>().add(offset) };
            let item = unsafe { base.cast::<FILE_ID_BOTH_DIR_INFO>().read_unaligned() };
            let start = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
            let len = item.FileNameLength as usize;
            if len % 2 != 0 || offset + start + len > bytes {
                return ids;
            }
            if item.FileId != 0 && item.FileAttributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0 {
                let name =
                    unsafe { std::slice::from_raw_parts(base.add(start).cast::<u16>(), len / 2) };
                ids.insert(
                    std::ffi::OsString::from_wide(name),
                    format!(
                        "{:08x}{:016x}",
                        info.dwVolumeSerialNumber, item.FileId as u64
                    ),
                );
            }
            if item.NextEntryOffset == 0 {
                break;
            }
            offset += item.NextEntryOffset as usize;
        }
    }
    ids
}

struct Watch(HANDLE);
impl Watch {
    fn new(folder: &Path) -> Option<Self> {
        let path: Vec<_> = folder.as_os_str().encode_wide().chain(Some(0)).collect();
        unsafe {
            FindFirstChangeNotificationW(
                PCWSTR(path.as_ptr()),
                true,
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_DIR_NAME
                    | FILE_NOTIFY_CHANGE_SIZE
                    | FILE_NOTIFY_CHANGE_LAST_WRITE,
            )
            .ok()
            .map(Self)
        }
    }
    fn changed(&self) -> Option<bool> {
        unsafe {
            match WaitForSingleObject(self.0, 0) {
                WAIT_TIMEOUT => Some(false),
                WAIT_OBJECT_0 => FindNextChangeNotification(self.0).ok().map(|_| true),
                _ => None,
            }
        }
    }
}
impl Drop for Watch {
    fn drop(&mut self) {
        unsafe {
            let _ = FindCloseChangeNotification(self.0);
        }
    }
}

pub(super) fn normalized(path: &str) -> String {
    path.trim_start_matches(r"\\?\")
        .replace('/', "\\")
        .to_lowercase()
}

struct Media {
    path: String,
    id: Option<String>,
    modified: SystemTime,
}

// Cloud placeholders are reparse points too. Only skip directories whose
// reparse tag redirects the name (e.g. junctions) to avoid escaping the tree.
fn redirected_directory(path: &Path) -> bool {
    let Ok(dir) = OpenOptions::new()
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

fn discover(folder: &Path) -> Vec<Media> {
    let mut dirs = vec![folder.to_path_buf()];
    let mut found = Vec::new();
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut ids = None;
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_symlink() {
                continue;
            }
            let path = entry.path();
            if meta.is_dir() {
                if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0
                    || !redirected_directory(&path)
                {
                    dirs.push(path);
                }
                continue;
            }
            if !meta.is_file() || meta.len() == 0 || !(is_clip_media_file(&path) || is_image(&path))
            {
                continue;
            }
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            if stem.starts_with('.') && stem.ends_with(".tmp") {
                continue;
            }
            found.push(Media {
                id: ids
                    .get_or_insert_with(|| directory_ids(&dir))
                    .remove(&entry.file_name())
                    .or_else(|| file_id(&path)),
                path: path.to_string_lossy().into_owned(),
                modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            });
        }
    }
    found
}

fn reconcile(folder: &Path, history: &[HistoryEntry]) -> Option<Vec<HistoryEntry>> {
    let files = discover(folder);
    let mut by_path = HashMap::new();
    let mut by_id = HashMap::new();
    for (i, entry) in history.iter().enumerate() {
        if !entry.is_kept() || entry.file.is_empty() {
            continue;
        }
        by_path.insert(normalized(&entry.file), i);
        if let Some(id) = &entry.file_id {
            by_id.insert(id, i);
        }
    }
    let mut changed = None;
    let mut additions = vec![];
    let mut claimed = HashSet::new();
    // Prefer exact paths for hard links. A copy with a different ID is a new clip.
    let mut unmatched = vec![];
    for file in files {
        let existing = by_path.get(&normalized(&file.path)).copied();
        if let Some(i) = existing {
            let old = &history[i];
            if old.file_id.is_none() || file.id.is_none() || old.file_id == file.id {
                claimed.insert(i);
                if old.file != file.path || old.file_id.is_none() && file.id.is_some() {
                    let e = &mut changed.get_or_insert_with(|| history.to_vec())[i];
                    e.file = file.path;
                    if file.id.is_some() {
                        e.file_id = file.id;
                    }
                }
                continue;
            }
        }
        unmatched.push((file, existing));
    }
    let mut displaced = HashSet::new();
    let mut remaining = vec![];
    for (file, existing) in unmatched {
        if let Some(&i) = file.id.as_ref().and_then(|id| by_id.get(id)) {
            if claimed.insert(i) {
                if let Some(j) = existing {
                    displaced.insert(j);
                }
                if history[i].file == file.path {
                    continue;
                }
                let e = &mut changed.get_or_insert_with(|| history.to_vec())[i];
                let old_name = Path::new(&e.file).file_stem().and_then(|s| s.to_str());
                if Path::new(&file.path).file_stem() != Path::new(&e.file).file_stem()
                    && !e.is_imported()
                    && (e.title.is_empty() || Some(e.title.as_str()) == old_name)
                {
                    e.title = Path::new(&file.path)
                        .file_stem()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                }
                e.file = file.path;
                continue;
            }
        }
        remaining.push((file, existing));
    }
    for (file, existing) in remaining {
        // A replacement at an existing path must not duplicate the card or
        // inherit the previous recording's automatic deletion deadline.
        if let Some(i) = existing {
            displaced.insert(i);
        }
        additions.push(HistoryEntry {
            title: String::new(),
            file: file.path,
            file_id: file.id,
            time: DateTime::<Local>::from(file.modified)
                .format("%Y-%m-%dT%H:%M:%S")
                .to_string(),
            status: "imported".into(),
            source: "Imported".into(),
            sound: String::new(),
            game: String::new(),
            why: String::new(),
            score: 0.0,
            length: 0,
            auto: false,
            favorite: false,
            cleanup: None,
            runtime_id: 0,
        });
    }
    // Wait until the whole batch is matched: two names may have been swapped.
    // Drop only superseded cards, never files or unrelated missing entries.
    if displaced.iter().any(|i| !claimed.contains(i)) {
        let mut i = 0;
        changed.get_or_insert_with(|| history.to_vec()).retain(|_| {
            let keep = !displaced.contains(&i) || claimed.contains(&i);
            i += 1;
            keep
        });
    }
    if !additions.is_empty() {
        let entries = changed.get_or_insert_with(|| history.to_vec());
        entries.extend(additions);
        entries.sort_by(|a, b| a.time.cmp(&b.time));
    }
    changed
}

struct Request {
    folder: PathBuf,
    revision: u64,
    history: Arc<Vec<HistoryEntry>>,
    force: bool,
}

pub(crate) struct Update {
    pub entries: Vec<HistoryEntry>,
    pub invalidate: Vec<String>,
}

impl Update {
    fn prepare(entries: Vec<HistoryEntry>, old: &[HistoryEntry]) -> Self {
        let paths: HashMap<_, _> = old
            .iter()
            .filter(|e| e.is_kept())
            .map(|e| (&e.file, &e.file_id))
            .collect();
        let invalidate = entries
            .iter()
            .filter(|e| paths.get(&e.file).is_some_and(|id| **id != e.file_id))
            .map(|e| e.file.clone())
            .collect();
        Self {
            entries,
            invalidate,
        }
    }
}

struct Scan {
    root: PathBuf,
    revision: u64,
    entries: Option<Update>,
}

pub(crate) struct FolderSync {
    tx: crossbeam_channel::Sender<Request>,
    rx: crossbeam_channel::Receiver<Option<Scan>>,
    pending: bool,
    last: Option<Instant>,
    custom: String,
}

impl Default for FolderSync {
    fn default() -> Self {
        let (tx, jobs) = crossbeam_channel::bounded::<Request>(1);
        let (done, rx) = crossbeam_channel::bounded(1);
        std::thread::Builder::new()
            .name("library-folder".into())
            .spawn(move || {
                let mut watch: Option<Watch> = None;
                let mut root = PathBuf::new();
                let mut last_scan = Instant::now();
                loop {
                    // Give up the directory handle when the window is hidden or
                    // another page is open, then reconcile once on return.
                    let job = match jobs.recv_timeout(Duration::from_secs(10)) {
                        Ok(job) => job,
                        Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                        Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                            watch = None;
                            root.clear();
                            let Ok(job) = jobs.recv() else {
                                break;
                            };
                            job
                        }
                    };
                    let rescan = job.force
                        || job.folder != root
                        || last_scan.elapsed() >= Duration::from_secs(300);
                    let dirty = if rescan {
                        None
                    } else {
                        match &watch {
                            Some(w) => w.changed(),
                            None if last_scan.elapsed() < Duration::from_secs(15) => Some(false),
                            None => None,
                        }
                    };
                    let result = if dirty == Some(false) {
                        None
                    } else {
                        if dirty.is_none() {
                            root = job.folder;
                            watch = Watch::new(&root);
                        }
                        last_scan = Instant::now();
                        Some(Scan {
                            root: root.clone(),
                            revision: job.revision,
                            entries: reconcile(&root, &job.history)
                                .map(|entries| Update::prepare(entries, &job.history)),
                        })
                    };
                    if done.send(result).is_err() {
                        break;
                    }
                }
            })
            .ok();
        Self {
            tx,
            rx,
            pending: false,
            last: None,
            custom: String::new(),
        }
    }
}

impl FolderSync {
    pub fn retry(&mut self) {
        self.last = None;
    }

    // Some(None) means the folder changed but the history did not (e.g. a file returned).
    pub fn poll(
        &mut self,
        settings: &Settings,
        revision: u64,
        history: &Arc<Vec<HistoryEntry>>,
    ) -> Option<Option<Update>> {
        if self.custom != settings.audio_clips_folder {
            self.custom.clone_from(&settings.audio_clips_folder);
            self.retry();
        }
        if let Ok(result) = self.rx.try_recv() {
            self.pending = false;
            if let Some(scan) = result {
                if scan.root == audio_clips_folder(settings) && scan.revision == revision {
                    return Some(scan.entries);
                }
                self.retry();
            }
        }
        if !self.pending
            && self
                .last
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(2))
        {
            self.pending = self
                .tx
                .try_send(Request {
                    folder: audio_clips_folder(settings),
                    revision,
                    history: history.clone(),
                    force: self.last.is_none(),
                })
                .is_ok();
            self.last = Some(Instant::now());
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn folder_recovers_untracked_media_and_follows_renames_after_restart() {
        let tmp = tempdir().unwrap();
        let root = tmp.path();
        let game = root.join("Game");
        fs::create_dir(&game).unwrap();
        for name in [
            "one.MP4",
            "two.mkv",
            "three.webm",
            "four.mov",
            "five.wav",
            "six.flac",
            "seven.m4a",
            "eight.png",
            "nine.jpeg",
            "ten.jpg",
            "eleven.mp3",
            "twelve.ogg",
            "thirteen.opus",
            ".capture.1-2.tmp.mp4",
            "notes.txt",
        ] {
            fs::write(game.join(name), b"media").unwrap();
        }
        fs::write(root.join("empty.mp4"), b"").unwrap();
        let mut entries = reconcile(root, &[]).unwrap();
        assert_eq!(entries.len(), 13);
        assert!(entries
            .iter()
            .all(|e| e.is_imported() && e.cleanup.is_none() && e.file_id.is_some()));
        assert!(reconcile(root, &entries).is_none());
        let item = entries
            .iter_mut()
            .find(|e| e.file.ends_with("one.MP4"))
            .unwrap();
        item.favorite = true;
        item.title = "My highlight".into();
        item.source = "Edited copy".into();
        item.status = "saved".into();
        let saved = serde_json::to_vec(&entries).unwrap();
        let history: Vec<HistoryEntry> = serde_json::from_slice(&saved).unwrap();
        fs::rename(game.join("one.MP4"), root.join("renamed.mp4")).unwrap();
        fs::rename(game.join("two.mkv"), root.join("other.mkv")).unwrap();
        let updated = reconcile(root, &history).unwrap();
        assert_eq!(updated.len(), 13);
        let moved = updated.iter().find(|e| e.favorite).unwrap();
        assert!(moved.is_edited() && moved.file.ends_with("renamed.mp4"));
        assert_eq!(moved.display_title(), "My highlight");
        assert!(moved
            .search_text(Local::now().date_naive())
            .contains("renamed.mp4"));
        assert!(updated.iter().any(|e| e.display_title() == "other"));
        assert!(reconcile(root, &updated).is_none());
        fs::copy(root.join("other.mkv"), root.join("copy.mkv")).unwrap();
        assert_eq!(reconcile(root, &updated).unwrap().len(), 14);
    }

    #[test]
    fn swapped_files_keep_identity_and_replacements_have_no_cleanup() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let a = root.join("a.wav");
        let b = root.join("b.wav");
        let tmp = root.join("tmp.wav");
        fs::write(&a, b"first").unwrap();
        std::thread::sleep(Duration::from_millis(20));
        fs::write(&b, b"second").unwrap();
        let entries = reconcile(root, &[]).unwrap();
        let original = file_id(&a).unwrap();
        fs::rename(&a, &tmp).unwrap();
        fs::rename(&b, &a).unwrap();
        fs::rename(&tmp, &b).unwrap();
        let mut swapped = reconcile(root, &entries).unwrap();
        assert_eq!(swapped.len(), 2);
        let e = swapped
            .iter_mut()
            .find(|e| e.file_id.as_ref() == Some(&original))
            .unwrap();
        assert_eq!(Path::new(&e.file), b);
        e.status = "saved".into();
        e.cleanup = super::super::clips::CleanupStamp::new(&e.file, 1);
        std::thread::sleep(Duration::from_millis(20));
        fs::write(&tmp, b"new").unwrap();
        fs::rename(&tmp, &b).unwrap();
        let replaced = reconcile(root, &swapped).unwrap();
        assert_eq!(replaced.len(), 2);
        assert!(replaced.iter().all(|e| e.cleanup.is_none()));
    }

    #[test]
    fn reused_name_has_one_card_and_move_preserves_title() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        let a = root.join("a.mp4");
        let b = root.join("b.mp4");
        fs::write(&a, b"first").unwrap();
        fs::write(&b, b"second").unwrap();
        let mut history = reconcile(root, &[]).unwrap();
        for item in &mut history {
            item.status = "saved".into();
            item.favorite = Path::new(&item.file) == a;
        }
        fs::create_dir(root.join("game")).unwrap();
        let moved = root.join("game/b.mp4");
        fs::rename(&b, &moved).unwrap();
        let after_move = reconcile(root, &history).unwrap();
        assert!(after_move.iter().all(|e| e.title.is_empty()));
        fs::remove_file(&a).unwrap();
        fs::rename(moved, &a).unwrap();
        let after = reconcile(root, &after_move).unwrap();
        assert_eq!(after.len(), 1);
        assert!(!after[0].favorite);
        assert_eq!(after[0].file_id, file_id(&a));
        assert!(reconcile(root, &after).is_none());
    }

    #[test]
    fn idle_watch_and_nested_folder_changes() {
        let dir = tempdir().unwrap();
        let sub = dir.path().join("Game");
        fs::create_dir(&sub).unwrap();
        let watch = Watch::new(dir.path()).unwrap();
        let start = Instant::now();
        for _ in 0..1000 {
            assert_eq!(watch.changed(), Some(false));
        }
        println!("1000 idle watch checks: {:?}", start.elapsed());
        fs::write(sub.join("old.wav"), b"audio").unwrap();
        assert_eq!(watch.changed(), Some(true));
        fs::rename(sub.join("old.wav"), sub.join("new.wav")).unwrap();
        assert_eq!(watch.changed(), Some(true));
    }

    #[test]
    #[ignore = "local performance measurement"]
    fn folder_benchmark() {
        let dir = tempdir().unwrap();
        for i in 0..1000 {
            fs::write(dir.path().join(format!("clip-{i}.wav")), b"audio").unwrap();
        }
        let start = Instant::now();
        let entries = reconcile(dir.path(), &[]).unwrap();
        let first = start.elapsed();
        assert_eq!(entries.len(), 1000);
        let start = Instant::now();
        assert!(reconcile(dir.path(), &entries).is_none());
        let unchanged = start.elapsed();
        fs::rename(
            dir.path().join("clip-42.wav"),
            dir.path().join("renamed.wav"),
        )
        .unwrap();
        let start = Instant::now();
        let new = reconcile(dir.path(), &entries).unwrap();
        println!(
            "1000 files: first {first:?}, unchanged {unchanged:?}, one rename {:?}",
            start.elapsed()
        );
        assert_eq!(new.len(), 1000);
    }
}
