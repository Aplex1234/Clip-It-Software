//! Conservative MP4 fast path for the recorder's non-reordered H.264.
//! Read only the movie index. Unfamiliar timelines use the normal exact filters.
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

pub(super) fn word(data: &[u8], pos: usize) -> Option<u32> {
    Some(u32::from_be_bytes(data.get(pos..pos + 4)?.try_into().ok()?))
}

pub(super) fn movie(path: &Path) -> Option<Vec<u8>> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let mut offset = 0u64;
    // Bound both seeks and allocation for untrusted imports. Skip media bytes.
    for _ in 0..64 {
        f.seek(SeekFrom::Start(offset)).ok()?;
        let mut header = [0; 8];
        f.read_exact(&mut header).ok()?;
        let (size, prefix) = match word(&header, 0)? {
            1 => {
                let mut large = [0; 8];
                f.read_exact(&mut large).ok()?;
                (u64::from_be_bytes(large), 16)
            }
            n => (u64::from(n), 8),
        };
        let payload = size.checked_sub(prefix)?;
        offset = offset.checked_add(size)?;
        if offset > len {
            return None;
        }
        if &header[4..] == b"moov" {
            if payload > 8 * 1024 * 1024 {
                return None;
            }
            let mut bytes = vec![0; payload as usize];
            f.read_exact(&mut bytes).ok()?;
            return Some(bytes);
        }
    }
    None
}

pub(super) fn boxes(mut data: &[u8]) -> Option<Vec<(&[u8], &[u8])>> {
    let mut result = Vec::new();
    while !data.is_empty() {
        let n = word(data, 0)? as usize;
        if result.len() >= 256 {
            return None;
        }
        result.push((data.get(4..8)?, data.get(8..n)?));
        data = &data[n..];
    }
    Some(result)
}

pub(super) fn child<'a>(data: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    boxes(data)?
        .into_iter()
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
}

pub(super) fn entries(data: &[u8], width: usize) -> Option<&[u8]> {
    let rows = data.get(8..)?;
    (word(data, 0)? == 0 && rows.len() == width.checked_mul(word(data, 4)? as usize)?)
        .then_some(rows)
}

/// A video end keeps all frames starting before the cut. Seeks and AAC
/// packet copies still require an exact boundary.
fn boundary(times: &[u8], seconds: f64, scale: u32, video_end: bool) -> Option<u64> {
    let ticks = seconds * scale as f64;
    if scale == 0 || !ticks.is_finite() || ticks < 0.0 {
        return None;
    }
    let mut left = if (ticks - ticks.round()).abs() <= 1e-5 {
        ticks.round() as u64
    } else if video_end {
        ticks.ceil() as u64
    } else {
        return None;
    };
    let mut frames = 0;
    for run in entries(times, 8)?.chunks_exact(8) {
        let count = u64::from(word(run, 0)?);
        let delta = u64::from(word(run, 4)?);
        if count == 0 || delta == 0 {
            return None;
        }
        if left <= count * delta {
            return (video_end || left % delta == 0).then_some(frames + left.div_ceil(delta));
        }
        frames += count;
        left -= count * delta;
    }
    // The player reports the longer track's duration, often padded AAC.
    video_end.then_some(frames)
}

#[derive(Debug, PartialEq)]
pub(in crate::core) struct Plan {
    pub video: Selection,
    pub audio: Option<Selection>,
}

#[derive(Debug, PartialEq)]
pub(super) struct Selection {
    pub count: u64,
    // Compare the packet sizes as well as the count to catch shifted seeks.
    // The table is bounded by the movie index; never expand fixed-size runs.
    sizes: Vec<u8>,
}

impl Selection {
    /// Total size of the chosen packets.
    pub(super) fn bytes(&self) -> u64 {
        match word(&self.sizes, 0) {
            Some(same) if self.sizes.len() == 4 => u64::from(same) * self.count,
            _ => self
                .sizes
                .chunks_exact(4)
                .filter_map(|s| word(s, 0))
                .map(u64::from)
                .sum(),
        }
    }
}

impl Plan {
    /// Whether `copy` holds exactly the planned packets. FFmpeg drops the optional two-byte
    /// temporal delimiter from AV1 frames, as MP4 requires. Every other size must be identical.
    pub(super) fn copied_to(&self, copy: &Plan, av1: bool) -> bool {
        let (from, to) = (&self.video, &copy.video);
        let same = from.sizes == to.sizes || av1 && from.sizes.len() == to.sizes.len()
            && from.sizes.chunks_exact(4).zip(to.sizes.chunks_exact(4)).all(|(a, b)| {
                matches!((word(a, 0), word(b, 0)), (Some(a), Some(b)) if a == b || a.checked_sub(2) == Some(b))
            });
        same && from.count == to.count && self.audio == copy.audio
    }
}

pub(super) fn timescale(header: &[u8]) -> Option<u32> {
    let scale = word(
        header,
        match header.first()? {
            0 => 12,
            1 => 20,
            _ => return None,
        },
    )?;
    (scale != 0).then_some(scale)
}

pub(super) fn covers_track(
    times: &[u8],
    scale: u32,
    segment: u32,
    movie_scale: u32,
) -> Option<bool> {
    let ticks = entries(times, 8)?
        .chunks_exact(8)
        .try_fold(0u64, |sum, run| {
            sum.checked_add(u64::from(word(run, 0)?) * u64::from(word(run, 4)?))
        })?;
    Some(u128::from(segment) * u128::from(scale) >= u128::from(ticks) * u128::from(movie_scale))
}

pub(in crate::core) fn plan(
    path: &Path,
    start: f64,
    end: f64,
    copy_audio: bool,
    output: bool,
) -> Option<Plan> {
    let data = movie(path)?;
    let video = samples(&data, b"vide", start, end, output)?;
    let audio = if copy_audio {
        samples(&data, b"soun", start, end, output)
    } else {
        None
    };
    Some(Plan { video, audio })
}

fn samples(data: &[u8], kind: &[u8; 4], start: f64, end: f64, output: bool) -> Option<Selection> {
    let mut count = None;
    for (name, track) in boxes(data)? {
        if name == b"mvex" {
            return None;
        }
        if name != b"trak" {
            continue;
        }
        let media = child(track, b"mdia")?;
        if child(media, b"hdlr")?.get(8..12)? != kind {
            continue;
        }
        if count.is_some() {
            return None;
        }
        let scale = timescale(child(media, b"mdhd")?)?;
        let table = child(child(media, b"minf")?, b"stbl")?;
        let times = child(table, b"stts")?;
        if let Some(edits) = child(track, b"edts") {
            let list = entries(child(edits, b"elst")?, 12)?;
            let movie_scale = timescale(child(data, b"mvhd")?)?;
            if list.len() != 12
                || word(list, 4)? != 0
                || word(list, 8)? != 65536
                || !covers_track(times, scale, word(list, 0)?, movie_scale)?
            {
                return None;
            }
        }
        if child(table, b"cslg").is_some() {
            return None;
        }
        if let Some(offsets) = child(table, b"ctts") {
            // Some Windows muxers emit a zero-offset table even without B frames.
            if entries(offsets, 8)?
                .chunks_exact(8)
                .any(|run| word(run, 4) != Some(0))
            {
                return None;
            }
        }
        let first = boundary(times, start, scale, false)?;
        let last = boundary(times, end, scale, kind == b"vide")?;
        let sizes = child(table, b"stsz")?;
        let total = u64::from(word(sizes, 8)?);
        if last <= first || last > total || (output && last != total) {
            return None;
        }
        // An absent sync table means every frame is a sync sample.
        if kind == b"vide" {
            if let Some(sync) = child(table, b"stss") {
                if !entries(sync, 4)?
                    .chunks_exact(4)
                    .any(|s| word(s, 0).map(u64::from) == Some(first + 1))
                {
                    return None;
                }
            }
        }
        let selected = if word(sizes, 4)? == 0 {
            let rows = sizes.get(12..)?;
            if rows.len() as u64 != total * 4 {
                return None;
            }
            rows.get(first as usize * 4..last as usize * 4)?
        } else {
            sizes.get(4..8)?
        };
        count = Some(Selection {
            count: last - first,
            sizes: selected.to_vec(),
        });
    }
    count
}

// Check the video track, not the movie duration: audio may outlast a stalled encoder.
pub(super) fn complete_video(path: &Path, expected: f64) -> bool {
    let Some(data) = movie(path) else {
        return false;
    };
    let Some(tracks) = boxes(&data) else {
        return false;
    };
    tracks.into_iter().any(|(name, track)| {
        if name != b"trak" {
            return false;
        }
        let Some(media) = child(track, b"mdia") else {
            return false;
        };
        if child(media, b"hdlr").and_then(|h| h.get(8..12)) != Some(b"vide") {
            return false;
        }
        let Some(header) = child(media, b"mdhd") else {
            return false;
        };
        let (Some(scale), Some(duration)) = (word(header, 12), word(header, 16)) else {
            return false;
        };
        header.first() == Some(&0)
            && scale > 0
            && (duration as f64 / scale as f64 - expected).abs() <= 0.2
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_boxes_fail_closed() {
        for n in [0u32, 1, 4, 7, 9, u32::MAX] {
            let mut header = n.to_be_bytes().to_vec();
            header.extend_from_slice(b"test");
            assert!(boxes(&header).is_none());
        }
        let file = tempfile::NamedTempFile::new().unwrap();
        for n in [0u32, 1, 7, 8, 9, u32::MAX] {
            let mut bytes = n.to_be_bytes().to_vec();
            bytes.extend_from_slice(b"moov");
            std::fs::write(file.path(), bytes).unwrap();
            assert_eq!(plan(file.path(), 0., 1., false, false), None);
        }
    }

    #[test]
    fn copies_may_only_lose_av1_delimiters() {
        let plan = |sizes: [u32; 2]| Plan {
            video: Selection {
                count: 2,
                sizes: sizes.into_iter().flat_map(u32::to_be_bytes).collect(),
            },
            audio: None,
        };
        let source = plan([500, 90]);
        assert!(
            source.copied_to(&plan([500, 90]), false) && source.copied_to(&plan([500, 90]), true)
        );
        assert!(
            source.copied_to(&plan([498, 88]), true) && !source.copied_to(&plan([498, 88]), false)
        );
        for sizes in [[499, 90], [500, 92], [90, 500]] {
            assert!(!source.copied_to(&plan(sizes), true));
        }
    }

    #[test]
    fn variable_frame_times_require_exact_boundaries() {
        let stts: Vec<_> = [0u32, 2, 30, 1000, 60, 500]
            .into_iter()
            .flat_map(u32::to_be_bytes)
            .collect();
        for (at, n) in [(0., 0), (0.5, 15), (1., 30), (1.5, 60), (2., 90)] {
            assert_eq!(boundary(&stts, at, 30000, false), Some(n));
        }
        for at in [0.001, 0.99999, 1.001, 2.1] {
            assert_eq!(boundary(&stts, at, 30000, false), None);
        }
        assert_eq!(boundary(&stts[..23], 0.5, 30000, false), None);
        assert_eq!(boundary(&stts, 1.001, 30000, true), Some(31));
        assert_eq!(boundary(&stts, 2.021, 30000, true), Some(90));
        assert_eq!(covers_track(&stts, 30000, 1999, 1000), Some(false));
        assert_eq!(covers_track(&stts, 30000, 2000, 1000), Some(true));
        assert_eq!(boundary(&stts, f64::NAN, 30000, true), None);
    }
}
