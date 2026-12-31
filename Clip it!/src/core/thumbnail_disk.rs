//! Disposable, lossless local previews. A cache failure never prevents decoding.
use super::video_recorder::VideoThumbnail;
use parking_lot::Mutex;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::SystemTime,
};

const BUDGET: u64 = 512 * 1024 * 1024;
const MAX_FRAME: usize = 32 * 1024 * 1024;
const HEADER: usize = 36;

pub(super) struct DiskCache {
    root: PathBuf,
    remaining: Mutex<u64>,
}

pub(super) struct Entry {
    file: PathBuf,
    stamp: [u8; 24],
}

impl DiskCache {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            remaining: Mutex::new(0),
        }
    }

    fn file(&self, path: &Path, tier: usize) -> PathBuf {
        let id = Sha256::digest(path.as_os_str().as_encoded_bytes());
        self.root.join(format!("{id:x}-{tier}-v2.rgba"))
    }

    pub fn remove(&self, path: &Path, tier: usize) {
        let _ = fs::remove_file(self.file(path, tier));
    }

    pub fn entry(&self, path: &Path, tier: usize) -> Option<Entry> {
        let meta = path.metadata().ok()?;
        if !meta.is_file() {
            return None;
        }
        let time = meta
            .modified()
            .ok()?
            .duration_since(SystemTime::UNIX_EPOCH)
            .ok()?;
        let mut stamp = [0; 24];
        stamp[..8].copy_from_slice(&meta.len().to_le_bytes());
        stamp[8..].copy_from_slice(&time.as_nanos().to_le_bytes());
        Some(Entry {
            file: self.file(path, tier),
            stamp,
        })
    }

    // Amortize directory scans. When full, make room for a batch of new previews.
    fn reserve(&self, bytes: u64) -> Option<()> {
        let mut remaining = self.remaining.lock();
        if *remaining < bytes {
            fs::create_dir_all(&self.root).ok()?;
            let mut files = vec![];
            let mut used = 0;
            for item in fs::read_dir(&self.root).ok()?.flatten() {
                let path = item.path();
                if path.extension().is_none_or(|ext| ext != "rgba") {
                    continue;
                }
                let Ok(meta) = item.metadata() else { continue };
                if !meta.is_file() {
                    continue;
                }
                used += meta.len();
                files.push((meta.modified().ok(), path, meta.len()));
            }
            if used + bytes > BUDGET {
                files.sort_unstable();
                for (_, path, len) in files {
                    if fs::remove_file(path).is_ok() {
                        used -= len;
                    }
                    if used <= BUDGET * 7 / 8 {
                        break;
                    }
                }
            }
            *remaining = BUDGET.saturating_sub(used);
        }
        *remaining = remaining.checked_sub(bytes)?;
        Some(())
    }

    pub fn prepare(
        &self,
        entry: &Entry,
        thumb: &VideoThumbnail,
    ) -> Option<tempfile::NamedTempFile> {
        if thumb.rgba.len() > MAX_FRAME {
            return None;
        }
        self.reserve((HEADER + thumb.rgba.len()) as u64)?;
        let mut file = tempfile::NamedTempFile::new_in(&self.root).ok()?;
        file.write_all(&entry.stamp).ok()?;
        file.write_all(&(thumb.width as u32).to_le_bytes()).ok()?;
        file.write_all(&(thumb.height as u32).to_le_bytes()).ok()?;
        file.write_all(&crc32fast::hash(&thumb.rgba).to_le_bytes())
            .ok()?;
        file.write_all(&thumb.rgba).ok()?;
        Some(file)
    }
}

impl Entry {
    pub fn publish(&self, temp: tempfile::NamedTempFile) {
        let _ = temp.persist(&self.file);
    }

    pub fn read(&self) -> Option<VideoThumbnail> {
        let mut file = fs::File::options()
            .read(true)
            .write(true)
            .open(&self.file)
            .ok()?;
        let mut header = [0; HEADER];
        file.read_exact(&mut header).ok()?;
        if header[..24] != self.stamp {
            return None;
        }
        let width = u32::from_le_bytes(header[24..28].try_into().ok()?) as usize;
        let height = u32::from_le_bytes(header[28..32].try_into().ok()?) as usize;
        let len = width.checked_mul(height)?.checked_mul(4)?;
        if len == 0 || len > MAX_FRAME || file.metadata().ok()?.len() != (HEADER + len) as u64 {
            return None;
        }
        let mut rgba = vec![0; len];
        file.read_exact(&mut rgba).ok()?;
        if header[32..] != crc32fast::hash(&rgba).to_le_bytes() {
            return None;
        }
        let _ = file.set_modified(SystemTime::now());
        Some(VideoThumbnail {
            width,
            height,
            rgba,
        })
    }
}
