//! Optional home for the older part of a long replay buffer: one temporary file, reused in blocks.
//! The newest video stays in memory, and any drive problem only means more memory is used.
use super::*;
use crossbeam_channel::{unbounded, Receiver, Sender, TryRecvError};
use std::fs::File;
use std::mem::ManuallyDrop;
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::path::PathBuf;

/// Shorter buffers never touch the drive.
pub(super) const START_SECS: f64 = 60.0;
const RECENT_SECS: f64 = 30.0;
const BLOCK: usize = if cfg!(test) {
    512 * 1024
} else {
    4 * 1024 * 1024
};
const PAGE: usize = 4096;
const KEEP_FREE: u64 = 4 * 1024 * 1024 * 1024;
const NO_BUFFERING: u32 = 0x2000_0000;
const DELETE_ON_CLOSE: u32 = 0x0400_0000;
const NOT_INDEXED: u32 = 0x2000;

/// Local, so it never syncs with a roaming profile or a cloud-backed clips folder.
pub(crate) fn folder() -> Option<PathBuf> {
    let name = crate::core::version::data_dir().file_name()?.to_owned();
    Some(
        directories::BaseDirs::new()?
            .data_local_dir()
            .join(name)
            .join("replay-buffer"),
    )
}

/// Windows deletes the file when it closes. Only a power cut can leave one behind.
pub(crate) fn sweep(folder: &Path) {
    for file in fs::read_dir(folder).into_iter().flatten().flatten() {
        let name = file.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("replay-") && name.ends_with(".tmp") {
            // A file another copy of the app is using can't be deleted.
            let _ = fs::remove_file(file.path());
        }
    }
}

/// Unbuffered drive access needs page-aligned memory.
#[repr(C, align(4096))]
#[derive(Clone)]
struct Page([u8; PAGE]);

fn new_buffer() -> Vec<Page> {
    vec![Page([0; PAGE]); BLOCK / PAGE]
}

fn as_bytes(buffer: &mut [Page]) -> &mut [u8] {
    unsafe {
        std::slice::from_raw_parts_mut(buffer.as_mut_ptr().cast(), std::mem::size_of_val(buffer))
    }
}

#[derive(Debug)]
struct SpillFile {
    file: ManuallyDrop<File>,
    folder: PathBuf,
    /// Slots free to reuse, and how many exist.
    slots: Mutex<(Vec<u64>, u64)>,
}

impl Drop for SpillFile {
    fn drop(&mut self) {
        // Closing also deletes the file, which must never hold up recording.
        let file = unsafe { ManuallyDrop::take(&mut self.file) };
        let _ = std::thread::Builder::new()
            .name("replay-buffer-close".into())
            .spawn(move || drop(file));
    }
}

impl SpillFile {
    fn create(folder: &Path) -> Result<Arc<Self>> {
        fs::create_dir_all(folder)?;
        sweep(folder);
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let name = format!(
            "replay-{}-{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        // Skipping the Windows file cache keeps the video from simply moving to other memory.
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .share_mode(0)
            .attributes(NOT_INDEXED)
            .custom_flags(NO_BUFFERING | DELETE_ON_CLOSE)
            .open(folder.join(name))?;
        Ok(Arc::new(Self {
            file: ManuallyDrop::new(file),
            folder: folder.to_owned(),
            slots: Mutex::default(),
        }))
    }

    fn store(self: &Arc<Self>, batch: &[Arc<Vec<u8>>], buffer: &mut [Page]) -> Result<Arc<Block>> {
        let free = self.slots.lock().0.pop();
        let slot = match free {
            Some(slot) => slot,
            None => {
                anyhow::ensure!(
                    winutil::disk_free_space_bytes(&self.folder).is_none_or(|n| n > KEEP_FREE),
                    "less than 4 GB free"
                );
                let mut slots = self.slots.lock();
                slots.1 += 1;
                slots.1 - 1
            }
        };
        let bytes = as_bytes(buffer);
        let mut len = 0;
        for data in batch {
            bytes[len..len + data.len()].copy_from_slice(data);
            len += data.len();
        }
        // Dropping the block frees its slot, on a failed write too.
        let block = Arc::new(Block {
            file: Arc::clone(self),
            slot,
            len: len.next_multiple_of(PAGE),
        });
        let written = self.file.seek_write(&bytes[..block.len], block.at())?;
        anyhow::ensure!(written == block.len, "the drive is full");
        Ok(block)
    }
}

/// Part of the file. It can't be reused while the buffer or a clip being saved still needs it.
#[derive(Debug)]
pub(super) struct Block {
    file: Arc<SpillFile>,
    slot: u64,
    len: usize,
}

impl Block {
    fn at(&self) -> u64 {
        self.slot * BLOCK as u64
    }
}

impl Drop for Block {
    fn drop(&mut self) {
        self.file.slots.lock().0.push(self.slot);
    }
}

/// Encoded bytes, shared with clips being saved while recording continues.
#[derive(Debug, Clone)]
pub(super) enum PacketData {
    Ram(Arc<Vec<u8>>),
    Drive {
        block: Arc<Block>,
        offset: u32,
        len: u32,
    },
}

impl From<Vec<u8>> for PacketData {
    fn from(data: Vec<u8>) -> Self {
        Self::Ram(Arc::new(data))
    }
}

impl PacketData {
    pub fn len(&self) -> usize {
        match self {
            Self::Ram(data) => data.len(),
            Self::Drive { len, .. } => *len as usize,
        }
    }

    pub fn on_drive(&self) -> bool {
        matches!(self, Self::Drive { .. })
    }

    #[cfg(test)]
    pub fn shares(&self, other: &Self) -> bool {
        matches!((self, other), (Self::Ram(a), Self::Ram(b)) if Arc::ptr_eq(a, b))
    }
}

/// Reads packets in order, one whole block at a time.
#[derive(Default)]
pub(super) struct Reader {
    block: Option<Arc<Block>>,
    buffer: Vec<Page>,
}

impl Reader {
    pub fn read<'a>(&'a mut self, data: &'a PacketData) -> Result<&'a [u8]> {
        let (block, offset, len) = match data {
            PacketData::Ram(data) => return Ok(data),
            PacketData::Drive { block, offset, len } => (block, *offset as usize, *len as usize),
        };
        if self.buffer.is_empty() {
            self.buffer = new_buffer();
        }
        let bytes = as_bytes(&mut self.buffer);
        if !self.block.as_ref().is_some_and(|b| Arc::ptr_eq(b, block)) {
            self.block = None;
            let read = block
                .file
                .file
                .seek_read(&mut bytes[..block.len], block.at())
                .context("Couldn't read the replay buffer from the drive")?;
            anyhow::ensure!(
                read == block.len,
                "The replay buffer on the drive is incomplete"
            );
            self.block = Some(Arc::clone(block));
        }
        Ok(&bytes[offset..offset + len])
    }
}

type Batch = Vec<Arc<Vec<u8>>>;

pub(super) struct Spill {
    batches: Sender<Batch>,
    stored: Receiver<Result<Arc<Block>>>,
    /// The first packet number and data being written now.
    writing: Option<(u64, Batch)>,
    /// Everything before this packet number has been handled.
    next_seq: u64,
}

impl Spill {
    fn start(folder: PathBuf) -> Result<Self> {
        let (batches, work) = unbounded::<Batch>();
        let (done, stored) = unbounded();
        std::thread::Builder::new()
            .name("replay-buffer".into())
            .spawn(move || {
                let mut open: Option<(Arc<SpillFile>, Vec<Page>)> = None;
                while let Ok(batch) = work.recv() {
                    let result = match &mut open {
                        Some((file, buffer)) => file.store(&batch, buffer),
                        None => SpillFile::create(&folder).and_then(|file| {
                            let (file, buffer) = open.insert((file, new_buffer()));
                            file.store(&batch, buffer)
                        }),
                    };
                    drop(batch);
                    let failed = result.is_err();
                    if done.send(result).is_err() || failed {
                        break;
                    }
                }
            })?;
        Ok(Self {
            batches,
            stored,
            writing: None,
            next_seq: 0,
        })
    }
}

impl VideoRingBuffer {
    /// Moves older video to the drive. Recording never waits for it: one block is written at a
    /// time, and whatever the drive hasn't taken yet stays in memory.
    pub(super) fn spill_older(&mut self, keep_secs: f64, new_gop: bool) {
        if self.spill_folder.is_none() || keep_secs <= START_SECS + VIDEO_BUFFER_MARGIN {
            // Video already on the drive stays readable until it leaves the buffer.
            self.spill = None;
            return;
        }
        let finished = match &self.spill {
            Some(spill) if spill.writing.is_some() => match spill.stored.try_recv() {
                Ok(result) => Some(result),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => Some(Err(anyhow!("the writer stopped"))),
            },
            _ => None,
        };
        match finished {
            Some(Ok(block)) => self.finish_spill(block),
            Some(Err(e)) => return self.stop_spill(e),
            None if !new_gop => return,
            None => {}
        }
        if self.spill_failed {
            return;
        }
        let (Some(folder), Some(newest)) =
            (&self.spill_folder, self.packets.back().map(|p| p.pts_secs))
        else {
            return;
        };
        if self.spill.is_none() {
            if self
                .packets
                .front()
                .is_none_or(|p| newest - p.pts_secs <= START_SECS)
            {
                return;
            }
            match Spill::start(folder.clone()) {
                Ok(spill) => self.spill = Some(spill),
                Err(e) => return self.stop_spill(e),
            }
        }
        let spill = self.spill.as_mut().unwrap();
        let mut first = spill.next_seq.max(self.head_seq);
        let (mut batch, mut size, mut full) = (Vec::new(), 0, false);
        for packet in self.packets.iter().skip((first - self.head_seq) as usize) {
            if newest - packet.pts_secs < RECENT_SECS {
                break;
            }
            // A frame too big for a block, or one already on the drive, stays where it is.
            let data = match &packet.data {
                PacketData::Ram(data) if data.len() <= BLOCK => data,
                _ if batch.is_empty() => {
                    first += 1;
                    continue;
                }
                _ => {
                    full = true;
                    break;
                }
            };
            if size + data.len() > BLOCK {
                full = true;
                break;
            }
            size += data.len();
            batch.push(Arc::clone(data));
        }
        spill.next_seq = first;
        if full {
            spill.next_seq += batch.len() as u64;
            // A writer that stopped is noticed on the next frame.
            let _ = spill.batches.send(batch.clone());
            spill.writing = Some((first, batch));
        }
    }

    fn finish_spill(&mut self, block: Arc<Block>) {
        let Some((first, batch)) = self.spill.as_mut().and_then(|s| s.writing.take()) else {
            return;
        };
        let mut offset = 0;
        for (seq, data) in (first..).zip(batch) {
            let len = data.len() as u32;
            // Old video can leave the buffer while it is being written.
            let packet = seq
                .checked_sub(self.head_seq)
                .and_then(|i| self.packets.get_mut(i as usize));
            if let Some(packet) =
                packet.filter(|p| matches!(&p.data, PacketData::Ram(d) if Arc::ptr_eq(d, &data)))
            {
                packet.data = PacketData::Drive {
                    block: Arc::clone(&block),
                    offset,
                    len,
                };
                self.drive_bytes += len as usize;
            }
            offset += len;
        }
    }

    fn stop_spill(&mut self, error: anyhow::Error) {
        log::warn!("Replay buffer is staying in memory: {error:#}");
        self.spill = None;
        self.spill_failed = true;
    }

    pub(super) fn reset_spill(&mut self) {
        self.spill = None;
        self.spill_failed = false;
        self.drive_bytes = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEEP: f64 = 360.0 + VIDEO_BUFFER_MARGIN;

    fn noise(seed: u64, len: usize) -> Vec<u8> {
        let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                x as u8
            })
            .collect()
    }

    fn ring(folder: &Path) -> (VideoRingBuffer, u64) {
        let mut ring = VideoRingBuffer {
            spill_folder: Some(folder.to_owned()),
            ..Default::default()
        };
        let gen = ring.start_stream(VideoCodec::H264, 1280, 720, 4, 8_000_000, vec![], vec![]);
        (ring, gen)
    }

    /// Waits for the drive after each second, so tests don't depend on its speed.
    fn record(ring: &mut VideoRingBuffer, gen: u64, seconds: Range<u64>, size: usize, keep: f64) {
        for second in seconds {
            for quarter in 0..4 {
                ring.push(
                    EncodedPacket {
                        pts_secs: second as f64 + quarter as f64 * 0.25,
                        duration_secs: 0.25,
                        is_keyframe: quarter == 0,
                        gen,
                        data: noise(
                            second * 4 + quarter,
                            size + (second * 4 + quarter) as usize % 97,
                        )
                        .into(),
                    },
                    keep,
                );
            }
            while ring.spill.as_ref().is_some_and(|s| s.writing.is_some()) {
                std::thread::sleep(Duration::from_millis(1));
                ring.spill_older(keep, false);
            }
        }
    }

    fn check(packets: &[EncodedPacket], size: usize) {
        let mut reader = Reader::default();
        for p in packets {
            let n = (p.pts_secs * 4.).round() as u64;
            assert!(
                reader.read(&p.data).unwrap() == noise(n, size + n as usize % 97),
                "packet {n}"
            );
        }
    }

    fn files(folder: &Path) -> usize {
        fs::read_dir(folder).map_or(0, |d| d.count())
    }

    fn wait_until_empty(folder: &Path) {
        let since = Instant::now();
        while files(folder) > 0 {
            assert!(
                since.elapsed() < Duration::from_secs(5),
                "the buffer file must delete itself"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn older_video_moves_to_the_drive_and_reads_back_exactly() {
        let dir = tempfile::tempdir().unwrap();
        let (mut ring, gen) = ring(dir.path());
        record(&mut ring, gen, 0..60, 25_000, KEEP);
        assert_eq!(
            (ring.drive_bytes, files(dir.path())),
            (0, 0),
            "the first minute stays in memory"
        );
        record(&mut ring, gen, 60..120, 25_000, KEEP);
        assert_eq!(files(dir.path()), 1);
        let in_ram = ring.total_bytes - ring.drive_bytes;
        assert!(
            (30 * 100_000..30 * 100_000 + BLOCK + 200_000).contains(&in_ram),
            "{in_ram}"
        );
        assert!(ring
            .packets
            .iter()
            .rev()
            .take(119)
            .all(|p| !p.data.on_drive()));
        let on_drive: usize = ring
            .packets
            .iter()
            .filter(|p| p.data.on_drive())
            .map(|p| p.data.len())
            .sum();
        assert_eq!(on_drive, ring.drive_bytes);
        let (_, all) = ring.snapshot_window(0., 120.).unwrap();
        assert_eq!(all.len(), 480);
        check(&all, 25_000);
        drop(all);
        ring.clear();
        assert_eq!(ring.drive_bytes, 0);
        wait_until_empty(dir.path());
    }

    #[test]
    fn a_clip_being_saved_survives_reuse_and_clearing() {
        let dir = tempfile::tempdir().unwrap();
        let (mut ring, gen) = ring(dir.path());
        let keep = 70. + VIDEO_BUFFER_MARGIN;
        record(&mut ring, gen, 0..75, 25_000, keep);
        let (_, clip) = ring.snapshot_window(3., 75.).unwrap();
        assert!(clip[0].data.on_drive());
        // Long enough to overwrite every block the clip doesn't hold.
        record(&mut ring, gen, 75..400, 25_000, keep);
        check(&clip, 25_000);
        check(&ring.snapshot_window(330., 400.).unwrap().1, 25_000);
        let size = ring
            .packets
            .iter()
            .find_map(|p| match &p.data {
                PacketData::Drive { block, .. } => Some(block.file.slots.lock().1),
                _ => None,
            })
            .unwrap();
        assert!(size < 30, "blocks are reused: {size}");
        ring.start_stream(VideoCodec::H264, 1280, 720, 4, 8_000_000, vec![], vec![]);
        check(&clip, 25_000);
        assert_eq!(files(dir.path()), 1);
        drop(clip);
        wait_until_empty(dir.path());
    }

    #[test]
    fn short_buffers_and_the_switch_being_off_never_touch_the_drive() {
        let dir = tempfile::tempdir().unwrap();
        let (mut ring, gen) = ring(dir.path());
        // A waiting clip can hold more than a minute even when the buffer is short.
        ring.retain_since = Some(0.);
        record(&mut ring, gen, 0..150, 5_000, 60. + VIDEO_BUFFER_MARGIN);
        assert!(ring.spill.is_none() && files(dir.path()) == 0);
        ring.spill_folder = None;
        record(&mut ring, gen, 150..300, 5_000, KEEP);
        assert!(ring.spill.is_none() && files(dir.path()) == 0);
    }

    #[test]
    fn turning_it_off_or_shortening_the_buffer_closes_the_file() {
        for shorten in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let (mut ring, gen) = ring(dir.path());
            record(&mut ring, gen, 0..100, 25_000, KEEP);
            assert!(ring.drive_bytes > 0);
            let keep = if shorten {
                60. + VIDEO_BUFFER_MARGIN
            } else {
                KEEP
            };
            if !shorten {
                ring.spill_folder = None;
            }
            record(&mut ring, gen, 100..101, 25_000, keep);
            assert!(ring.spill.is_none());
            check(&ring.snapshot_window(45., 101.).unwrap().1, 25_000);
            record(&mut ring, gen, 101..200, 25_000, 60. + VIDEO_BUFFER_MARGIN);
            assert_eq!(ring.drive_bytes, 0);
            wait_until_empty(dir.path());
            // Back on: picks up where it left off, in a new file.
            ring.spill_folder = Some(dir.path().to_owned());
            record(&mut ring, gen, 200..260, 25_000, KEEP);
            assert!(ring.drive_bytes > 0);
            check(&ring.snapshot_window(140., 260.).unwrap().1, 25_000);
        }
    }

    #[test]
    fn a_drive_problem_keeps_everything_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let blocked = dir.path().join("not-a-folder");
        fs::write(&blocked, b"x").unwrap();
        let (mut ring, gen) = ring(&blocked);
        record(&mut ring, gen, 0..120, 25_000, KEEP);
        assert!(ring.spill_failed && ring.spill.is_none() && ring.drive_bytes == 0);
        check(&ring.snapshot_window(0., 120.).unwrap().1, 25_000);
        ring.clear();
        assert!(!ring.spill_failed, "a new recording tries again");
    }

    #[test]
    fn a_drive_that_fails_later_keeps_what_it_already_has() {
        let dir = tempfile::tempdir().unwrap();
        let (mut ring, gen) = ring(dir.path());
        record(&mut ring, gen, 0..100, 25_000, KEEP);
        let stored = ring.drive_bytes;
        assert!(stored > 0);
        ring.stop_spill(anyhow!("test"));
        record(&mut ring, gen, 100..160, 25_000, KEEP);
        assert_eq!(ring.drive_bytes, stored);
        check(&ring.snapshot_window(0., 160.).unwrap().1, 25_000);
    }

    #[test]
    fn a_slow_drive_never_holds_up_recording() {
        let dir = tempfile::tempdir().unwrap();
        let (mut ring, gen) = ring(dir.path());
        record(&mut ring, gen, 0..60, 25_000, KEEP);
        // A writer that never answers.
        let (batches, _work) = unbounded();
        let (_done, stored) = unbounded();
        ring.spill = Some(Spill {
            batches,
            stored,
            writing: Some((0, vec![])),
            next_seq: 0,
        });
        for second in 60..200 {
            ring.push(
                EncodedPacket {
                    pts_secs: second as f64,
                    duration_secs: 1.,
                    is_keyframe: true,
                    gen,
                    data: noise(second * 4, 1000).into(),
                },
                KEEP,
            );
        }
        assert!(ring.drive_bytes == 0 && !ring.spill_failed);
        assert_eq!(ring.packets.len(), 380);
    }

    #[test]
    fn frames_bigger_than_a_block_stay_in_memory() {
        let dir = tempfile::tempdir().unwrap();
        let (mut ring, gen) = ring(dir.path());
        for second in 0..120u64 {
            let size = if second == 20 { BLOCK + 1 } else { 125_000 };
            ring.push(
                EncodedPacket {
                    pts_secs: second as f64,
                    duration_secs: 1.,
                    is_keyframe: true,
                    gen,
                    data: noise(second, size).into(),
                },
                KEEP,
            );
            while ring.spill.as_ref().is_some_and(|s| s.writing.is_some()) {
                std::thread::sleep(Duration::from_millis(1));
                ring.spill_older(KEEP, false);
            }
        }
        assert!(
            !ring.packets[20].data.on_drive()
                && ring.packets[19].data.on_drive()
                && ring.packets[21].data.on_drive()
        );
        let mut reader = Reader::default();
        for (i, p) in ring.packets.iter().enumerate() {
            assert!(reader.read(&p.data).unwrap() == noise(i as u64, p.data.len()));
        }
    }

    #[test]
    fn only_old_buffer_files_are_swept() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["replay-1-0.tmp", "notes.tmp", "replay-1.mp4"] {
            fs::write(dir.path().join(name), b"x").unwrap();
        }
        let open = SpillFile::create(dir.path()).unwrap();
        sweep(dir.path());
        assert_eq!(
            files(dir.path()),
            3,
            "the old one is gone, the open one is still in use"
        );
        drop(open);
        let since = Instant::now();
        while files(dir.path()) != 2 {
            assert!(since.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}
