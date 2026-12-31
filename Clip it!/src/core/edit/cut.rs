//! Near-instant trims and cuts for long clips: copy the kept frames as they are and write a new
//! MP4 index. A kept part has to begin on a keyframe, so a cut can move by up to `MAX_SHIFT`.
//! Anything unfamiliar returns `None`, and the usual exact export runs instead.
use super::trim::{boxes, child, covers_track, entries, movie, timescale, word};
use std::{
    fs::File,
    io::{self, BufWriter, Read, Seek, SeekFrom, Write},
    path::Path,
};

/// Shorter results export quickly enough to stay exact.
pub(super) const MIN_KEPT: f64 = 30.0;
/// The recorder makes a keyframe every second, so the nearest is about half a second away.
const MAX_SHIFT: f64 = 0.6;

struct Track<'a> {
    body: &'a [u8],
    scale: u32,
    /// Start of every sample, then the end of the last one.
    times: Vec<u64>,
    sizes: Vec<u32>,
    offsets: Vec<u64>,
    /// Zero-based samples that can be decoded on their own. `None` means all of them.
    sync: Option<Vec<usize>>,
    /// Encoder delay hidden by an edit list.
    skip: u64,
}

fn words(data: &[u8]) -> impl Iterator<Item = u32> + '_ {
    data.chunks_exact(4)
        .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

impl<'a> Track<'a> {
    fn read(body: &'a [u8], video: bool, movie_scale: u32) -> Option<Self> {
        let media = child(body, b"mdia")?;
        let scale = timescale(child(media, b"mdhd")?)?;
        let table = child(child(media, b"minf")?, b"stbl")?;
        let size_table = child(table, b"stsz")?;
        let (fixed, count) = (word(size_table, 4)?, word(size_table, 8)? as usize);
        let sizes: Vec<u32> = if fixed == 0 {
            words(size_table.get(12..)?).collect()
        } else {
            return None;
        };
        if count == 0 || sizes.len() != count {
            return None;
        }
        let mut times = Vec::with_capacity(count + 1);
        let mut at = 0u64;
        for run in entries(child(table, b"stts")?, 8)?.chunks_exact(8) {
            let (n, delta) = (word(run, 0)? as usize, word(run, 4)?);
            if n > count - times.len() || delta == 0 {
                return None;
            }
            times.extend((0..n as u64).map(|i| at + i * u64::from(delta)));
            at += n as u64 * u64::from(delta);
        }
        if times.len() != count {
            return None;
        }
        times.push(at);
        // Frames shown in a different order than they are stored can't be cut this way.
        if child(table, b"cslg").is_some() {
            return None;
        }
        if let Some(shifts) = child(table, b"ctts") {
            if entries(shifts, 8)?
                .chunks_exact(8)
                .any(|run| word(run, 4) != Some(0))
            {
                return None;
            }
        }
        let mut skip = 0;
        if let Some(edits) = child(body, b"edts") {
            let list = entries(child(edits, b"elst")?, 12)?;
            skip = word(list, 4)?;
            if list.len() != 12
                || word(list, 8)? != 65536
                || skip > i32::MAX as u32
                || (video
                    && (skip != 0
                        || !covers_track(
                            child(table, b"stts")?,
                            scale,
                            word(list, 0)?,
                            movie_scale,
                        )?))
            {
                return None;
            }
        }
        let chunks: Vec<u64> = match child(table, b"stco") {
            Some(data) => words(entries(data, 4)?).map(u64::from).collect(),
            None => entries(child(table, b"co64")?, 8)?
                .chunks_exact(8)
                .map(|b| u64::from_be_bytes(b.try_into().unwrap()))
                .collect(),
        };
        let runs: Vec<[u32; 3]> = entries(child(table, b"stsc")?, 12)?
            .chunks_exact(12)
            .map(|r| Some([word(r, 0)?, word(r, 4)?, word(r, 8)?]))
            .collect::<Option<_>>()?;
        let mut offsets = Vec::with_capacity(count);
        for (i, &[first, per_chunk, description]) in runs.iter().enumerate() {
            let last = runs.get(i + 1).map_or(chunks.len() + 1, |r| r[0] as usize);
            // A second description means the format changes part way through.
            if description != 1 || per_chunk == 0 {
                return None;
            }
            for &chunk in chunks.get((first as usize).checked_sub(1)?..last.checked_sub(1)?)? {
                let mut offset = chunk;
                for _ in 0..per_chunk {
                    let size = *sizes.get(offsets.len())?;
                    offsets.push(offset);
                    offset = offset.checked_add(u64::from(size))?;
                }
            }
        }
        if offsets.len() != count {
            return None;
        }
        let sync = match child(table, b"stss") {
            Some(data) => {
                let list: Vec<usize> = words(entries(data, 4)?)
                    .map(|n| (n as usize).wrapping_sub(1))
                    .collect();
                if list.iter().any(|&n| n >= count) {
                    return None;
                }
                Some(list)
            }
            None => None,
        };
        Some(Self {
            body,
            scale,
            times,
            sizes,
            offsets,
            sync,
            skip: u64::from(skip),
        })
    }

    fn len(&self) -> usize {
        self.sizes.len()
    }

    fn seconds(&self, sample: usize) -> f64 {
        self.times[sample] as f64 / f64::from(self.scale)
    }

    /// The keyframe closest to `at`. It must be near, and still remove most of what was asked for.
    fn keyframe(&self, at: f64, removed_from: f64) -> Option<usize> {
        if at == 0.0 {
            return self
                .sync
                .as_ref()
                .is_none_or(|s| s.first() == Some(&0))
                .then_some(0);
        }
        let near = |i: &usize| (self.seconds(*i) - at).abs();
        let best = match &self.sync {
            Some(sync) => sync
                .iter()
                .copied()
                .min_by(|a, b| near(a).total_cmp(&near(b)))?,
            None => (0..self.len()).min_by(|a, b| near(a).total_cmp(&near(b)))?,
        };
        (near(&best) <= MAX_SHIFT && self.seconds(best) - removed_from >= (at - removed_from) / 2.0)
            .then_some(best)
    }
}

/// Samples to keep from one track, in order, with their new durations.
#[derive(Default)]
struct Kept {
    samples: Vec<usize>,
    durations: Vec<u32>,
}

fn atom(name: &[u8; 4], parts: &[&[u8]]) -> Vec<u8> {
    let len = 8 + parts.iter().map(|p| p.len()).sum::<usize>();
    let mut out = Vec::with_capacity(len);
    out.extend_from_slice(&(len as u32).to_be_bytes());
    out.extend_from_slice(name);
    parts.iter().for_each(|p| out.extend_from_slice(p));
    out
}

/// A table with a version, an entry count and its rows.
fn table(name: &[u8; 4], count: usize, rows: impl Iterator<Item = u32>) -> Vec<u8> {
    let rows: Vec<u8> = rows.flat_map(u32::to_be_bytes).collect();
    atom(name, &[&[0; 4], &(count as u32).to_be_bytes(), &rows])
}

/// Copy a header, changing only the duration stored at `pos`.
fn with_duration(name: &[u8; 4], header: &[u8], pos: usize, duration: u64) -> Option<Vec<u8>> {
    if header.first() != Some(&0) {
        return None;
    }
    let mut header = header.to_vec();
    header
        .get_mut(pos..pos + 4)?
        .copy_from_slice(&u32::try_from(duration).ok()?.to_be_bytes());
    Some(atom(name, &[&header]))
}

/// Rebuild a box, replacing or dropping some of its children.
fn rebuild(
    name: &[u8; 4],
    data: &[u8],
    mut change: impl FnMut(&[u8], &[u8]) -> Option<Option<Vec<u8>>>,
) -> Option<Vec<u8>> {
    let mut parts = Vec::new();
    for (kind, body) in boxes(data)? {
        parts.push(change(kind, body)?.unwrap_or_default());
    }
    Some(atom(
        name,
        &parts.iter().map(Vec::as_slice).collect::<Vec<_>>(),
    ))
}

fn same(kind: &[u8], body: &[u8]) -> Option<Option<Vec<u8>>> {
    Some(Some(atom(kind.try_into().ok()?, &[body])))
}

fn track_atom(
    track: &Track,
    kept: &Kept,
    chunks: &[(usize, u64)],
    movie_scale: u32,
) -> Option<Vec<u8>> {
    let length: u64 = kept.durations.iter().map(|&d| u64::from(d)).sum();
    let mut runs: Vec<[u32; 2]> = Vec::new();
    for &d in &kept.durations {
        match runs.last_mut() {
            Some(run) if run[1] == d => run[0] += 1,
            _ => runs.push([1, d]),
        }
    }
    let mut chunk_runs: Vec<[u32; 3]> = Vec::new();
    for (i, &(count, _)) in chunks.iter().enumerate() {
        if chunk_runs.last().is_none_or(|r| r[1] != count as u32) {
            chunk_runs.push([i as u32 + 1, count as u32, 1]);
        }
    }
    let samples = |description: &[u8]| {
        let mut parts = vec![
            atom(b"stsd", &[description]),
            table(b"stts", runs.len(), runs.iter().flatten().copied()),
            table(
                b"stsc",
                chunk_runs.len(),
                chunk_runs.iter().flatten().copied(),
            ),
            // The extra leading zero says that every sample has its own size.
            table(
                b"stsz",
                0,
                std::iter::once(kept.samples.len() as u32)
                    .chain(kept.samples.iter().map(|&i| track.sizes[i])),
            ),
            table(
                b"co64",
                chunks.len(),
                chunks
                    .iter()
                    .flat_map(|&(_, at)| [(at >> 32) as u32, at as u32]),
            ),
        ];
        if let Some(sync) = &track.sync {
            let keys: Vec<u32> = kept
                .samples
                .iter()
                .enumerate()
                .filter(|(_, s)| sync.binary_search(s).is_ok())
                .map(|(i, _)| i as u32 + 1)
                .collect();
            parts.push(table(b"stss", keys.len(), keys.iter().copied()));
        }
        atom(
            b"stbl",
            &parts.iter().map(Vec::as_slice).collect::<Vec<_>>(),
        )
    };
    rebuild(b"trak", track.body, |kind, body| match kind {
        b"tkhd" => Some(Some(with_duration(
            b"tkhd",
            body,
            20,
            length * u64::from(movie_scale) / u64::from(track.scale),
        )?)),
        b"edts" => Some(None),
        b"mdia" => Some(Some(rebuild(b"mdia", body, |kind, body| match kind {
            b"mdhd" => Some(Some(with_duration(b"mdhd", body, 16, length)?)),
            b"minf" => Some(Some(rebuild(b"minf", body, |kind, body| match kind {
                b"stbl" => Some(Some(samples(child(body, b"stsd")?))),
                _ => same(kind, body),
            })?)),
            _ => same(kind, body),
        })?)),
        _ => same(kind, body),
    })
}

/// Write `ranges` of `src` to `output`. Returns the new length in seconds, or `None` when this
/// clip needs the exact export. Nothing is written when the result would pass `limit` bytes
/// (0 means no limit).
pub(super) fn copy(src: &Path, output: &Path, ranges: &[[f64; 2]], limit: u64) -> Option<f64> {
    if ranges.iter().map(|[a, b]| b - a).sum::<f64>() < MIN_KEPT {
        return None;
    }
    let data = movie(src)?;
    let header = child(&data, b"mvhd")?;
    let movie_scale = timescale(header)?;
    let (mut video, mut audio) = (None, None);
    for (kind, body) in boxes(&data)? {
        match kind {
            b"mvex" => return None,
            b"trak" => {
                let (slot, is_video) = match child(child(body, b"mdia")?, b"hdlr")?.get(8..12)? {
                    b"vide" => (&mut video, true),
                    b"soun" => (&mut audio, false),
                    _ => return None,
                };
                if slot
                    .replace(Track::read(body, is_video, movie_scale)?)
                    .is_some()
                {
                    return None;
                }
            }
            _ => (),
        }
    }
    let video = video?;
    if let Some(audio) = &audio {
        // Only the final packet may be shorter.
        let packet = audio.times[1];
        if audio.times[..audio.len()]
            .windows(2)
            .any(|t| t[1] - t[0] != packet)
        {
            return None;
        }
    }

    let (mut pictures, mut sound) = (Kept::default(), Kept::default());
    let mut ticks = 0u64;
    let mut removed_from = 0.0;
    for &[start, end] in ranges {
        let first = video.keyframe(start, removed_from)?;
        removed_from = end;
        let stop = ((end * f64::from(video.scale)).round() as u64).min(video.times[video.len()]);
        let last = video.times[..video.len()].partition_point(|&t| t < stop);
        if last <= first {
            return None;
        }
        for i in first..last {
            pictures.samples.push(i);
            pictures
                .durations
                .push(u32::try_from(video.times[i + 1].min(stop) - video.times[i]).ok()?);
        }
        ticks += stop - video.times[first];
        if let Some(audio) = &audio {
            // Sound comes in packets of about 20 ms. Counting from the start of the new clip
            // keeps the rounding from adding up over several cuts.
            let packet = audio.times[1];
            let at = (video.seconds(first) * f64::from(audio.scale)) as u64 + audio.skip;
            let from = ((at + packet / 2) / packet) as usize;
            let total = (ticks as f64 / f64::from(video.scale) * f64::from(audio.scale)
                / packet as f64)
                .round() as usize;
            let to = (from + total.saturating_sub(sound.samples.len())).min(audio.len());
            sound.samples.extend(from..to.max(from));
            sound
                .durations
                .resize(sound.samples.len(), u32::try_from(packet).ok()?);
        }
    }
    let seconds = ticks as f64 / f64::from(video.scale);

    // Store about a second of video, then its sound, so players never have to jump around.
    let mut plan: Vec<(bool, std::ops::Range<usize>)> = Vec::new();
    let (mut v, mut a, mut shown) = (0, 0, 0u64);
    while v < pictures.samples.len() {
        let (from, until) = (v, shown + u64::from(video.scale));
        while v < pictures.samples.len() && shown < until {
            shown += u64::from(pictures.durations[v]);
            v += 1;
        }
        plan.push((true, from..v));
        if let Some(audio) = &audio {
            let heard = shown as f64 / f64::from(video.scale) * f64::from(audio.scale)
                / audio.times[1] as f64;
            let to = if v == pictures.samples.len() {
                sound.samples.len()
            } else {
                (heard as usize).clamp(a, sound.samples.len())
            };
            if to > a {
                plan.push((false, a..to));
                a = to;
            }
        }
    }

    let part = |is_video: bool| {
        if is_video {
            (&video, &pictures)
        } else {
            (audio.as_ref().unwrap(), &sound)
        }
    };
    let index = |base: u64| -> Option<Vec<u8>> {
        let mut at = base;
        let (mut video_chunks, mut audio_chunks) = (Vec::new(), Vec::new());
        for (is_video, range) in &plan {
            let (track, kept) = part(*is_video);
            if *is_video {
                &mut video_chunks
            } else {
                &mut audio_chunks
            }
            .push((range.len(), at));
            at += kept.samples[range.clone()]
                .iter()
                .map(|&i| u64::from(track.sizes[i]))
                .sum::<u64>();
        }
        let mut parts = vec![
            with_duration(
                b"mvhd",
                header,
                16,
                (seconds * f64::from(movie_scale)) as u64,
            )?,
            track_atom(&video, &pictures, &video_chunks, movie_scale)?,
        ];
        if let Some(audio) = audio.as_ref().filter(|_| !sound.samples.is_empty()) {
            parts.push(track_atom(audio, &sound, &audio_chunks, movie_scale)?);
        }
        Some(atom(
            b"moov",
            &parts.iter().map(Vec::as_slice).collect::<Vec<_>>(),
        ))
    };
    let brand = atom(b"ftyp", &[b"isom\0\0\x02\0isomiso2mp41"]);
    // The index has the same length whatever the offsets in it are.
    let base = (brand.len() + index(0)?.len() + 16) as u64;
    let bytes: u64 = plan
        .iter()
        .map(|(is_video, range)| {
            let (track, kept) = part(*is_video);
            kept.samples[range.clone()]
                .iter()
                .map(|&i| u64::from(track.sizes[i]))
                .sum::<u64>()
        })
        .sum();
    if limit > 0 && base + bytes > limit {
        return None;
    }
    let index = index(base)?;
    let write = || -> io::Result<()> {
        let mut input = File::open(src)?;
        let mut out = BufWriter::with_capacity(1 << 20, File::create(output)?);
        out.write_all(&brand)?;
        out.write_all(&index)?;
        out.write_all(&[0, 0, 0, 1])?;
        out.write_all(b"mdat")?;
        out.write_all(&(bytes + 16).to_be_bytes())?;
        for (is_video, range) in &plan {
            let (track, kept) = part(*is_video);
            let mut samples = kept.samples[range.clone()].iter().copied().peekable();
            while let Some(first) = samples.next() {
                let start = track.offsets[first];
                let mut end = start + u64::from(track.sizes[first]);
                while let Some(next) = samples.next_if(|&n| track.offsets[n] == end) {
                    end += u64::from(track.sizes[next]);
                }
                input.seek(SeekFrom::Start(start))?;
                if io::copy(&mut (&mut input).take(end - start), &mut out)? != end - start {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
            }
        }
        out.flush()
    };
    match write() {
        Ok(()) => super::trim::complete_video(output, seconds).then_some(seconds),
        Err(err) => {
            log::warn!("Quick cut failed; exporting normally: {err}");
            None
        }
    }
}
