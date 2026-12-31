use clip_it::core::{
    clips::HistoryEntry,
    edit::{export, Edit},
};
use std::{fs, path::PathBuf, process::Command};
fn edit() -> Edit {
    Edit {
        start: 0.5,
        end: 3.5,
        cut: Some([1.5, 2.5]),
        height: 480,
        max_mb: 0,
        exact: false,
        volume: 0.5,
        fade_in: 0.2,
        fade_out: 0.2,
        text: "Close! 100% : ' [abc]".into(),
        from: 1.,
        to: 3.,
        position: 0,
        speed: 1.0,
        overlays: Default::default(),
        subtitles: Default::default(),
        crop: None,
        caption_scale: 1.0,
        center: None,
        style: 0,
    }
}
fn item() -> HistoryEntry {
    serde_json::from_str(r#"{"time":"2026-01-01T00:00:00"}"#).unwrap()
}
#[test]
fn invalid_caption_center_rejected() {
    let mut e = edit();
    e.center = Some([1.2, 0.5]);
    assert!(export(item(), e)
        .unwrap_err()
        .to_string()
        .contains("caption position"));
}

#[test]
fn invalid_cuts_rejected() {
    let mut e = edit();
    e.cut = Some([2., 1.]);
    assert!(export(item(), e).unwrap_err().to_string().contains("cut"));
}
fn decode_png_frames(ff: &std::path::Path, file: &str) -> Vec<image::RgbImage> {
    let out = Command::new(ff)
        .args([
            "-v",
            "error",
            "-i",
            file,
            "-an",
            "-f",
            "image2pipe",
            "-vcodec",
            "png",
            "pipe:1",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "frame decode failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    const PNG_SIG: &[u8] = b"\x89PNG\r\n\x1a\n";
    let mut starts: Vec<usize> = out
        .stdout
        .windows(PNG_SIG.len())
        .enumerate()
        .filter_map(|(i, w)| (w == PNG_SIG).then_some(i))
        .collect();
    starts.push(out.stdout.len());
    starts
        .windows(2)
        .map(|w| {
            image::load_from_memory(&out.stdout[w[0]..w[1]])
                .unwrap()
                .to_rgb8()
        })
        .collect()
}

fn decode_mono_16k(ff: &std::path::Path, file: &str) -> Vec<f32> {
    let out = Command::new(ff)
        .args([
            "-v", "error", "-i", file, "-vn", "-ac", "1", "-ar", "16000", "-f", "s16le", "pipe:1",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "audio decode failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
        .chunks_exact(2)
        .map(|b| i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0)
        .collect()
}

fn slice_rms(samples: &[f32], start_s: f64, end_s: f64) -> f32 {
    let s0 = (start_s * 16000.0).round() as usize;
    let s1 = ((end_s * 16000.0).round() as usize).min(samples.len());
    assert!(
        s1 > s0,
        "empty audio slice [{start_s}, {end_s}] for {} samples",
        samples.len()
    );
    let sum_sq: f32 = samples[s0..s1].iter().map(|&v| v * v).sum();
    (sum_sq / (s1 - s0) as f32).sqrt()
}

fn count_decoded_frames(ff: &std::path::Path, file: &str) -> usize {
    let out = Command::new(ff)
        .args(["-v", "info", "-i", file, "-an", "-f", "null", "-"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "null decode failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    stderr
        .rsplit("frame=")
        .next()
        .and_then(|s| s.split_whitespace().next())
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or_else(|| panic!("couldn't parse frame count from stderr:\n{stderr}"))
}

#[test]
#[ignore = "run by packaging beside the bundled ffmpeg.exe"]
fn editing_an_outside_file_saves_into_the_clips_folder() {
    let ff = clip_it::core::edit::ffmpeg_path().expect("Missing bundled ffmpeg.exe");
    let outside = tempfile::tempdir().unwrap();
    let library = tempfile::tempdir().unwrap();
    // The clips folder may not exist yet.
    let clips = library.path().join("Clips");
    let sample = outside.path().join("Mis vídeos クリップ.mp4");
    assert!(Command::new(&ff)
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=10:duration=3",
            "-c:v",
            "libx264",
        ])
        .arg(&sample)
        .status()
        .unwrap()
        .success());
    let before = std::fs::read(&sample).unwrap();
    let entry = clip_it::core::clips::entry_for_file(&sample, &[]);
    let job = || Edit {
        start: 0.5,
        end: 2.,
        cut: None,
        height: 0,
        text: String::new(),
        ..edit()
    };
    let first = clip_it::core::edit::export_into(entry.clone(), job(), &clips).unwrap();
    let second = clip_it::core::edit::export_into(entry, job(), &clips).unwrap();
    assert_ne!(first.file, second.file);
    for saved in [first, second] {
        let path = std::path::Path::new(&saved.file);
        assert_eq!(path.parent(), Some(clips.as_path()));
        assert!(path.metadata().unwrap().len() > 0);
        assert!(path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("Mis vídeos クリップ - edited "));
    }
    assert_eq!(std::fs::read(&sample).unwrap(), before);
    assert_eq!(
        std::fs::read_dir(outside.path()).unwrap().count(),
        1,
        "nothing is left beside the original"
    );
}

#[test]
#[ignore = "run by packaging beside the bundled ffmpeg.exe"]
fn long_cuts_keep_the_original_frames() {
    let ff = clip_it::core::edit::ffmpeg_path().expect("Missing bundled ffmpeg.exe");
    let dir = tempfile::tempdir().unwrap();
    // The tone starts 20 seconds in.
    let tone = dir.path().join("tone.wav");
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut wav = hound::WavWriter::create(&tone, spec).unwrap();
    for i in 0..48_000 * 40 {
        let loud = if i < 48_000 * 20 { 0. } else { 16_000. };
        wav.write_sample((loud * (i as f64 * 440. * std::f64::consts::TAU / 48_000.).sin()) as i16)
            .unwrap();
    }
    wav.finalize().unwrap();
    let make = |name: &str, bframes: &str| {
        let path = dir.path().join(name);
        // A keyframe every second, like the recorder.
        assert!(Command::new(&ff)
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=320x180:rate=10:duration=40",
                "-i",
            ])
            .arg(&tone)
            .args([
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-g",
                "10",
                "-sc_threshold",
                "0",
                "-bf",
                bframes,
                "-c:a",
                "aac",
            ])
            .arg(&path)
            .status()
            .unwrap()
            .success());
        path.to_string_lossy().into_owned()
    };
    let plain = make("plain.mp4", "0");
    let source = decode_png_frames(&ff, &plain);
    assert_eq!(source.len(), 400);
    let job = |start: f64, cut: Option<[f64; 2]>| Edit {
        start,
        end: 40.,
        cut,
        height: 0,
        volume: 1.,
        fade_in: 0.,
        fade_out: 0.,
        text: String::new(),
        ..edit()
    };
    let run = |file: &str, job: Edit| {
        let mut entry = item();
        entry.file = file.into();
        let saved = export(entry, job).unwrap();
        (decode_png_frames(&ff, &saved.file), saved)
    };
    let tone_at = |file: &str, at: f64| {
        let sound = decode_mono_16k(&ff, file);
        assert!(
            slice_rms(&sound, at - 0.5, at - 0.05) < 0.01,
            "sound is early"
        );
        assert!(
            slice_rms(&sound, at + 0.05, at + 0.5) > 0.2,
            "sound is late"
        );
    };

    // 5.3 moves to the keyframe at 5.0, and every kept frame is untouched.
    let (frames, saved) = run(&plain, job(5.3, None));
    assert!(frames == source[50..]);
    assert_eq!(saved.length, 35);
    tone_at(&saved.file, 15.);

    // The first part ends exactly at 10.2. The second starts at 15.0 instead of 14.8.
    let (frames, saved) = run(&plain, job(0., Some([10.2, 14.8])));
    assert!(frames == [&source[..102], &source[150..]].concat());
    tone_at(&saved.file, 15.2);

    // An edited copy can be cut again.
    let (again, _) = run(
        &saved.file,
        Edit {
            end: 35.2,
            ..job(0., Some([20.0, 22.0]))
        },
    );
    assert!(again.len() > 300 && again[..200] == frames[..200]);

    // Exact cuts land on the asked frame.
    assert_eq!(
        run(
            &plain,
            Edit {
                exact: true,
                ..job(5.3, None)
            }
        )
        .0
        .len(),
        347
    );

    // A cut that can't fit is never copied first, and is encoded at the asked length.
    let big = dir.path().join("big.mp4").to_string_lossy().into_owned();
    assert!(Command::new(&ff)
        .args([
            "-v",
            "error",
            "-i",
            &plain,
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-qp",
            "4",
            "-g",
            "10",
            "-bf",
            "0",
            "-c:a",
            "copy",
            &big
        ])
        .status()
        .unwrap()
        .success());
    let source_bytes = fs::metadata(&big).unwrap().len();
    let small = dir.path().join("small");
    let done = std::sync::atomic::AtomicBool::new(false);
    for (start, cut, frames) in [
        (5.3, None, 347),
        (5.0, None, 350),
        (0., Some([10.2, 14.8]), 354),
    ] {
        done.store(false, std::sync::atomic::Ordering::Relaxed);
        let (saved, largest) = std::thread::scope(|s| {
            let watch = s.spawn(|| {
                let mut largest = 0;
                while !done.load(std::sync::atomic::Ordering::Relaxed) {
                    for file in fs::read_dir(&small).into_iter().flatten().flatten() {
                        // Ask the file itself. Folder listings lag behind open files.
                        largest = largest.max(fs::metadata(file.path()).map_or(0, |m| m.len()));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                largest
            });
            let mut entry = item();
            entry.file = big.clone();
            let saved = clip_it::core::edit::export_into(
                entry,
                Edit {
                    max_mb: 1,
                    ..job(start, cut)
                },
                &small,
            );
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            (saved.unwrap(), watch.join().unwrap())
        });
        assert!(source_bytes > 4_000_000, "{source_bytes}");
        assert!(largest < 2_000_000, "copied {largest} bytes before fitting");
        assert_eq!(count_decoded_frames(&ff, &saved.file), frames);
        assert!(fs::metadata(&saved.file).unwrap().len() <= 1_000_000);
    }

    // Everything else stays exact: short results, tiny trims, sound changes and reordered frames.
    assert_eq!(run(&plain, job(15.3, None)).0.len(), 247);
    assert_eq!(run(&plain, job(0.3, None)).0.len(), 397);
    assert_eq!(
        run(
            &plain,
            Edit {
                volume: 0.5,
                ..job(5.3, None)
            }
        )
        .0
        .len(),
        347
    );
    assert_eq!(
        run(&make("reordered.mp4", "2"), job(5.3, None)).0.len(),
        347
    );
}

#[test]
#[ignore = "run by packaging beside the bundled ffmpeg.exe"]
fn real_exports() {
    let ff = clip_it::core::edit::ffmpeg_path().expect("Missing bundled ffmpeg.exe");
    let dir = tempfile::tempdir().unwrap();
    // A plain cover must force re-encoding even on a copy-eligible clip.
    let sample = dir.path().join("overlays.mp4");
    assert!(Command::new(&ff)
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=320x180:rate=10:duration=3",
            "-c:v",
            "libx264",
            "-bf",
            "0",
        ])
        .arg(&sample)
        .status()
        .unwrap()
        .success());
    let mut entry = item();
    entry.file = sample.to_string_lossy().into_owned();
    let job = || Edit {
        start: 0.,
        end: 3.,
        cut: None,
        height: 0,
        text: String::new(),
        overlays: serde_json::from_value(serde_json::json!({
            "covers":[{"rect":[0.,0.,1.,1.],"from":0.5,"to":2.5,"color":"#000000"}]
        }))
        .unwrap(),
        ..edit()
    };
    let saved = export(entry.clone(), job()).unwrap();
    let frames = decode_png_frames(&ff, &saved.file);
    let black = |i: usize| frames[i].pixels().all(|p| p.0.iter().all(|&v| v < 15));
    assert!(!black(4) && black(5) && black(24) && !black(25));
    let mut stacked = job();
    stacked.cut = Some([1., 2.]);
    stacked.overlays = serde_json::from_value(serde_json::json!({
        "covers":[
            {"rect":[0.,0.,0.5,1.],"color":"#000000","from":0.5,"to":2.5,"blur":true},
            {"rect":[0.5,0.,1.,1.],"color":"#000000","from":0.5,"to":2.5}
        ],
        "texts":[
            {"text":"X","color":"#ff0000","style":2,"center":[0.65,0.5],"caption_scale":4.,"fades":[0.,0.],"from":0.5,"to":2.5},
            {"text":"X","color":"#00ff00","style":2,"center":[0.85,0.5],"caption_scale":4.,"fades":[0.,0.],"from":0.5,"to":2.5}
        ]
    })).unwrap();
    let out = export(entry.clone(), stacked).unwrap();
    let stacked_frames = decode_png_frames(&ff, &out.file);
    assert_eq!(stacked_frames.len(), 20);
    for i in [7, 12] {
        let f = &stacked_frames[i];
        assert!(f.get_pixel(310, 10).0.iter().all(|&v| v < 20));
        for (x, channel) in [(208, 0), (272, 1)] {
            assert!(
                f.get_pixel(x, 90).0[channel] > 150,
                "Missing color {channel} at {i}"
            );
        }
        // Blur spreads a sharp edge over many pixels, preserving total contrast.
        let edge_energy = |img: &image::RgbImage| {
            (0..150)
                .flat_map(|x| (0..170).map(move |y| (x, y)))
                .map(|(x, y)| {
                    (img.get_pixel(x, y).0[1].abs_diff(img.get_pixel(x + 1, y).0[1]) as u64).pow(2)
                })
                .sum::<u64>()
        };
        assert!(
            edge_energy(f) * 4 < edge_energy(&stacked_frames[3]),
            "Missing blur at {i}"
        );
    }
    let mut dash = job();
    dash.cut = Some([1.25, 1.75]);
    dash.overlays.texts.push(
        serde_json::from_value(serde_json::json!({
            "text":"-","style":2,"center":[0.061,0.958],"caption_scale":10.,"ink":[0.07,0.34],
            "fades":[0.5,0.5],"from":0.5,"to":2.5,"color":"#ffffff"
        }))
        .unwrap(),
    );
    dash.from = 0.5;
    dash.to = 2.5;
    let saved = export(entry, dash).unwrap();
    let frames = decode_png_frames(&ff, &saved.file);
    let edge = |i: usize| frames[i].get_pixel(3, 176).0[0];
    assert!(edge(5) < 20 && edge(7) > 50 && edge(7) < 160);
    assert!(edge(11) > 220 && edge(14) > 220 && edge(19) < 160);
    // Rotated portrait footage (stored 320x180, displayed 180x320): covers and blur must land on displayed coordinates.
    let rotated = dir.path().join("rotated_portrait.mp4");
    assert!(Command::new(&ff)
        .args(["-v", "error", "-display_rotation", "90", "-i",])
        .arg(&sample)
        .args(["-c", "copy"])
        .arg(&rotated)
        .status()
        .unwrap()
        .success());
    let mut rot_entry = item();
    rot_entry.file = rotated.to_string_lossy().into_owned();
    let rot_solid = export(
        rot_entry.clone(),
        Edit {
            start: 0.,
            end: 2.,
            cut: None,
            height: 0,
            text: String::new(),
            overlays: serde_json::from_value(serde_json::json!({
                "covers":[{"rect":[0.6,0.0,1.0,1.0],"from":0.0,"to":2.0,"color":"#000000"}]
            }))
            .unwrap(),
            ..edit()
        },
    )
    .unwrap();
    let rot_frames = decode_png_frames(&ff, &rot_solid.file);
    assert_eq!(rot_frames[0].dimensions(), (180, 320));
    assert!(
        rot_frames[5].get_pixel(150, 260).0.iter().all(|&v| v < 20),
        "Solid cover missed displayed lower-right region on rotated portrait video"
    );
    let rot_blur = export(rot_entry, Edit {
        start: 0., end: 2., cut: None, height: 0, text: String::new(),
        overlays: serde_json::from_value(serde_json::json!({
            "covers":[{"rect":[0.0,0.6,1.0,1.0],"from":0.0,"to":2.0,"color":"#000000","blur":true}]
        })).unwrap(),
        ..edit()
    }).unwrap();
    let rot_blur_frames = decode_png_frames(&ff, &rot_blur.file);
    assert_eq!(rot_blur_frames[0].dimensions(), (180, 320));
    // A closed GOP at 1s with no reordered pictures can be copied exactly.
    let path = dir.path().join("keyframe.mp4");
    let mut original = item();
    original.file = path.to_string_lossy().into_owned();
    let made = Command::new(&ff)
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=128x72:rate=24:duration=4",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=4",
            "-c:v",
            "libx264",
            "-g",
            "24",
            "-bf",
            "0",
            "-c:a",
            "aac",
        ])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let frames = decode_png_frames(&ff, &original.file);
    for speed in [0.5, 2.0] {
        let result = export(
            original.clone(),
            Edit {
                speed,
                start: 0.,
                end: 4.,
                height: 0,
                cut: Some([1., 2.]),
                text: String::new(),
                volume: 1.,
                fade_in: 0.,
                fade_out: 0.,
                ..edit()
            },
        )
        .unwrap();
        let pcm = decode_mono_16k(&ff, &result.file);
        assert!(pcm.len().abs_diff((48000. / speed) as usize) < 800);
        let crossings = pcm[3200..19200]
            .windows(2)
            .filter(|s| s[0] < 0. && s[1] >= 0.)
            .count();
        assert!(crossings.abs_diff(440) < 10, "Pitch changed: {crossings}");
        let log = Command::new(&ff)
            .args(["-hide_banner", "-i", &result.file, "-an", "-f", "null", "-"])
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&log.stderr);
        let time: f64 = log
            .rsplit("time=00:00:")
            .next()
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse()
            .unwrap();
        assert!((time - 3. / speed).abs() < 0.15, "{log}");
        // Faster playback keeps the source frame rate instead of doubling it.
        let frames = decode_png_frames(&ff, &result.file).len();
        let expected = if speed > 1. { 36 } else { 72 };
        assert!(
            frames.abs_diff(expected) <= 1,
            "{speed}x wrote {frames} frames"
        );
    }
    for (start, end) in [(0, 60), (24, 72), (48, 96)] {
        let trimmed = export(
            original.clone(),
            Edit {
                start: start as f64 / 24.0,
                end: end as f64 / 24.0,
                cut: None,
                height: 0,
                text: String::new(),
                volume: 1.,
                fade_in: 0.,
                fade_out: 0.,
                ..edit()
            },
        )
        .unwrap();
        let decoded = decode_png_frames(&ff, &trimmed.file);
        assert_eq!(decoded.len(), end - start);
        assert!(decoded == frames[start..end], "lossy trim {start}..{end}");
        let sound = decode_mono_16k(&ff, &trimmed.file);
        assert!(sound.len().abs_diff((end - start) * 16000 / 24) < 350);
        assert!(slice_rms(&sound, 0.01, 0.1) > 0.05);
    }
    for (start, end, first, last) in [
        (0., 2. / 3., 0, 16),
        (1., 2.37, 24, 57),
        (1. / 3., 2. / 3., 8, 16),
    ] {
        let trimmed = export(
            original.clone(),
            Edit {
                start,
                end,
                cut: None,
                height: 0,
                text: String::new(),
                volume: 1.,
                fade_in: 0.,
                fade_out: 0.,
                ..edit()
            },
        )
        .unwrap();
        let decoded = decode_png_frames(&ff, &trimmed.file);
        assert_eq!(decoded.len(), last - first, "{start}..{end}");
        if first % 24 == 0 {
            assert!(decoded == frames[first..last], "lossy trim {start}..{end}");
        }
        let sound = decode_mono_16k(&ff, &trimmed.file);
        assert!(
            sound
                .len()
                .abs_diff(((end - start) * 16000.).round() as usize)
                < 350
        );
    }
    // All-intra files omit the sync table. The audio also extends past the video.
    let intra = dir.path().join("all intra.mp4");
    let made = Command::new(&ff)
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=128x72:rate=24:duration=2",
            "-itsoffset",
            "0.25",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=2",
            "-c:v",
            "libx264",
            "-g",
            "1",
            "-c:a",
            "aac",
        ])
        .arg(&intra)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    original.file = intra.to_string_lossy().into_owned();
    let intra_frames = decode_png_frames(&ff, &original.file);
    for (start, end, first, last) in [
        (0., 0.02, 0, 1),
        (0., 1.23456789, 0, 30),
        (2. / 3., 2.25, 16, 48),
    ] {
        let trimmed = export(
            original.clone(),
            Edit {
                start,
                end,
                cut: None,
                height: 0,
                text: String::new(),
                volume: 1.,
                fade_in: 0.,
                fade_out: 0.,
                ..edit()
            },
        )
        .unwrap();
        let decoded = decode_png_frames(&ff, &trimmed.file);
        assert!(
            decoded == intra_frames[first..last],
            "all-intra trim {start}..{end}"
        );
        if end > 1. {
            let sound = decode_mono_16k(&ff, &trimmed.file);
            assert!(
                sound
                    .len()
                    .abs_diff(((end - start) * 16000.).round() as usize)
                    < 350
            );
            if start == 0. {
                assert!(slice_rms(&sound, 0., 0.18) < 0.005);
                assert!(slice_rms(&sound, 0.3, 0.5) > 0.03);
            }
        }
    }
    // No AAC priming edit, 40 video frames and 75 complete audio packets.
    let aligned = dir.path().join("aligned audio.mp4");
    let made = Command::new(&ff)
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=128x72:rate=25:duration=3",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=3",
            "-c:v",
            "libx264",
            "-g",
            "25",
            "-bf",
            "0",
            "-c:a",
            "aac",
            "-use_editlist",
            "0",
            "-avoid_negative_ts",
            "disabled",
        ])
        .arg(&aligned)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    original.file = aligned.to_string_lossy().into_owned();
    let result = export(
        original.clone(),
        Edit {
            start: 0.,
            end: 1.6,
            cut: None,
            height: 0,
            text: String::new(),
            volume: 1.,
            fade_in: 0.,
            fade_out: 0.,
            ..edit()
        },
    )
    .unwrap();
    let before = decode_mono_16k(&ff, &original.file);
    let after = decode_mono_16k(&ff, &result.file);
    assert_eq!(after.len(), 25600);
    // Exclude the resampler's right-edge padding, which depends on future samples.
    assert!(before[..25500] == after[..25500]);
    assert_eq!(count_decoded_frames(&ff, &result.file), 40);
    for mode in ["mixed", "silent", "wav", "m4a", "flac"] {
        let mut source = item();
        let audio_only = matches!(mode, "wav" | "m4a" | "flac");
        let ext = if audio_only { mode } else { "mp4" };
        let src = dir.path().join(format!("test {mode}.{ext}"));
        let mut cmd = Command::new(&ff);
        cmd.args(["-v", "error"]);
        if !audio_only {
            cmd.args([
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=960x540:rate=24:duration=4",
            ]);
        }
        if mode != "silent" {
            cmd.args(["-f", "lavfi", "-i", "sine=frequency=500:duration=4"]);
        }
        assert!(cmd.arg(&src).status().unwrap().success());
        source.file = src.to_string_lossy().into();
        if mode != "silent" {
            let wave = clip_it::core::edit::waveform(&source.file).unwrap();
            assert!(wave.iter().any(|&peak| peak > 0.0));
        }
        let before = fs::read(&src).unwrap();
        if mode == "silent" {
            // Confirm the caption actually lands where it was dragged after resizing.
            for style in 0..=2 {
                let mut settings = edit();
                settings.center = Some([0.25, 0.30]);
                settings.caption_scale = 1.4;
                settings.text = "TEST".into();
                settings.style = style;
                let saved = export(source.clone(), settings).unwrap();
                let frame = Command::new(&ff)
                    .args([
                        "-v",
                        "error",
                        "-ss",
                        "0.75",
                        "-i",
                        &saved.file,
                        "-frames:v",
                        "1",
                        "-f",
                        "image2pipe",
                        "-vcodec",
                        "png",
                        "pipe:1",
                    ])
                    .output()
                    .unwrap();
                let frame = image::load_from_memory(&frame.stdout).unwrap().to_rgb8();
                let letters: Vec<_> = frame
                    .enumerate_pixels()
                    .filter(|(x, y, pixel)| {
                        (150..278).contains(x)
                            && (110..178).contains(y)
                            && pixel.0.iter().all(|&channel| channel > 220)
                    })
                    .map(|(x, y, _)| (x, y))
                    .collect();
                assert!(letters.len() > 150, "No white text for style {style}");
                let x = letters.iter().map(|p| p.0).sum::<u32>() / letters.len() as u32;
                let y = letters.iter().map(|p| p.1).sum::<u32>() / letters.len() as u32;
                assert!(
                    x.abs_diff(214) < 10 && y.abs_diff(144) < 8,
                    "style {style} at {x}, {y}"
                );
            }
        }
        let copy = export(source.clone(), edit()).unwrap();
        assert_ne!(PathBuf::from(&copy.file), src);
        assert_eq!(std::path::Path::new(&copy.file).extension().unwrap(), ext);
        assert_eq!(before, fs::read(&src).unwrap());
        let probe = Command::new(&ff)
            .args(["-hide_banner", "-i", &copy.file, "-f", "null", "-"])
            .output()
            .unwrap();
        let meta = String::from_utf8_lossy(&probe.stderr);
        assert!(
            probe.status.success() && meta.contains("Duration: 00:00:02."),
            "{meta}"
        );
        assert_eq!(meta.contains("Audio:"), mode != "silent");
        if !audio_only {
            assert!(meta.contains("854x480"), "{meta}");
        }

        // Fast-path & accuracy checks on mixed video (exact frame count, whole-stream audio edit, start trim).
        if mode == "mixed" {
            let trim_end = Edit {
                start: 0.0,
                end: 2.0,
                cut: None,
                height: 0,
                max_mb: 0,
                exact: false,
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
                text: String::new(),
                from: 0.0,
                to: 0.0,
                position: 0,
                speed: 1.0,
                overlays: Default::default(),
                subtitles: Default::default(),
                crop: None,
                caption_scale: 1.0,
                center: None,
                style: 0,
            };
            let trimmed_end = export(source.clone(), trim_end).unwrap();
            assert_eq!(
                count_decoded_frames(&ff, &trimmed_end.file),
                48,
                "expected exact 48 frames (2.0s @ 24fps)"
            );

            // Whole-stream video copy + audio-only edit (full 4.0s duration kept).
            let whole_vol = Edit {
                start: 0.0,
                end: 4.0,
                cut: None,
                height: 0,
                max_mb: 0,
                exact: false,
                volume: 2.0,
                fade_in: 0.2,
                fade_out: 0.2,
                text: String::new(),
                from: 0.0,
                to: 0.0,
                position: 0,
                speed: 1.0,
                overlays: Default::default(),
                subtitles: Default::default(),
                crop: None,
                caption_scale: 1.0,
                center: None,
                style: 0,
            };
            let vcopy_aedit = export(source.clone(), whole_vol).unwrap();
            let level = |path: &str| slice_rms(&decode_mono_16k(&ff, path), 0.5, 3.5);
            let ratio = level(&vcopy_aedit.file) / level(&source.file);
            assert!((1.9..=2.1).contains(&ratio), "Unexpected boost: {ratio}");
            assert_eq!(
                count_decoded_frames(&ff, &vcopy_aedit.file),
                96,
                "whole-stream video-copy + audio-edit should keep all 96 frames"
            );

            let trim_start = Edit {
                start: 1.5,
                end: 3.5,
                cut: None,
                height: 0,
                max_mb: 0,
                exact: false,
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
                text: String::new(),
                from: 0.0,
                to: 0.0,
                position: 0,
                speed: 1.0,
                overlays: Default::default(),
                subtitles: Default::default(),
                crop: None,
                caption_scale: 1.0,
                center: None,
                style: 0,
            };
            let fast_seek = export(source.clone(), trim_start).unwrap();
            assert_eq!(
                count_decoded_frames(&ff, &fast_seek.file),
                48,
                "fast-seek start trim expected exact 48 frames"
            );
        }
        if mode == "wav" {
            // 16 kHz mono WAV trimmed to [0.100, 0.300] must yield exact 3,200 samples (no trailing packet leak).
            let wav16 = dir.path().join("trim_exact_16k.wav");
            assert!(Command::new(&ff)
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=500:sample_rate=16000:duration=1",
                    "-c:a",
                    "pcm_s16le",
                ])
                .arg(&wav16)
                .status()
                .unwrap()
                .success());
            let mut wav_src = item();
            wav_src.file = wav16.to_string_lossy().into();
            let wav_trim = Edit {
                start: 0.1,
                end: 0.3,
                cut: None,
                height: 0,
                max_mb: 0,
                exact: false,
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
                text: String::new(),
                from: 0.0,
                to: 0.0,
                position: 0,
                speed: 1.0,
                overlays: Default::default(),
                subtitles: Default::default(),
                crop: None,
                caption_scale: 1.0,
                center: None,
                style: 0,
            };
            let exact_wav = export(wav_src, wav_trim).unwrap();
            let reader = hound::WavReader::open(&exact_wav.file).unwrap();
            assert_eq!(
                reader.len(),
                3200,
                "WAV trim must produce exact 3,200 samples for 0.2s @ 16 kHz"
            );
        }
    }

    // 1. Visual marker right after an end trim on a B-frame H.264 clip must never leak into the export.
    {
        let marker_src = dir.path().join("bframe_marker.mp4");
        assert!(Command::new(&ff)
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=2x2:rate=24:duration=2",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=2x2:rate=24:duration=1",
                "-filter_complex",
                "[0:v]pad=64:64:0:0:color=black[b];[1:v]pad=64:64:0:0:color=white[w];[b][w]concat=n=2:v=1:a=0[v]",
                "-map",
                "[v]",
                "-c:v",
                "libx264",
                "-bf",
                "3",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&marker_src)
            .status()
            .unwrap()
            .success());
        let mut src = item();
        src.file = marker_src.to_string_lossy().into();
        let out = export(
            src.clone(),
            Edit {
                start: 0.0,
                end: 2.0,
                cut: None,
                height: 0,
                max_mb: 0,
                exact: false,
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
                text: String::new(),
                from: 0.0,
                to: 0.0,
                position: 0,
                speed: 1.0,
                overlays: Default::default(),
                subtitles: Default::default(),
                crop: None,
                caption_scale: 1.0,
                center: None,
                style: 0,
            },
        )
        .unwrap();
        let frames = decode_png_frames(&ff, &out.file);
        assert_eq!(
            frames.len(),
            48,
            "expected exact 48 frames on B-frame end trim"
        );
        for (idx, frame) in frames.iter().enumerate() {
            let center = frame.get_pixel(32, 32);
            assert!(
                center.0[0] < 40 && center.0[1] < 40 && center.0[2] < 40,
                "white post-trim marker leaked into frame {idx}: {:?}",
                center.0
            );
        }

        // 1b. Trim starting between frames (0.99..2.00 @ 24fps) must produce exact 24 frames with zero leaked marker.
        let out_mid = export(
            src,
            Edit {
                start: 0.99,
                end: 2.0,
                cut: None,
                height: 0,
                max_mb: 0,
                exact: false,
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
                text: String::new(),
                from: 0.0,
                to: 0.0,
                position: 0,
                speed: 1.0,
                overlays: Default::default(),
                subtitles: Default::default(),
                crop: None,
                caption_scale: 1.0,
                center: None,
                style: 0,
            },
        )
        .unwrap();
        let mid_frames = decode_png_frames(&ff, &out_mid.file);
        assert_eq!(
            mid_frames.len(),
            24,
            "expected exact 24 frames on between-frame trim [0.99, 2.00]"
        );
        for (idx, frame) in mid_frames.iter().enumerate() {
            let center = frame.get_pixel(32, 32);
            assert!(
                center.0[0] < 40 && center.0[1] < 40 && center.0[2] < 40,
                "white post-trim marker leaked into between-frame trim frame {idx}: {:?}",
                center.0
            );
        }
    }

    // 1c. Near-end trim hidden by FFmpeg's 0.01s duration rounding (241 frames @ 240fps = 1.004167s,
    // displayed as Duration: 00:00:01.00) must drop the 241st white marker frame when end=1.00,
    // while keeping all 241 frames when end=1.004167.
    {
        let high_fps = dir.path().join("fps240_241frames.mp4");
        assert!(Command::new(&ff)
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=2x2:rate=240:duration=1",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=2x2:rate=240:duration=0.004167",
                "-filter_complex",
                "[0:v]pad=16:16:0:0:color=black[b];[1:v]pad=16:16:0:0:color=white[w];[b][w]concat=n=2:v=1:a=0[v]",
                "-map",
                "[v]",
                "-frames:v",
                "241",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&high_fps)
            .status()
            .unwrap()
            .success());
        let mut src = item();
        src.file = high_fps.to_string_lossy().into();
        let trimmed = export(
            src.clone(),
            Edit {
                start: 0.0,
                end: 1.0,
                cut: None,
                height: 0,
                max_mb: 0,
                exact: false,
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
                text: String::new(),
                from: 0.0,
                to: 0.0,
                position: 0,
                speed: 1.0,
                overlays: Default::default(),
                subtitles: Default::default(),
                crop: None,
                caption_scale: 1.0,
                center: None,
                style: 0,
            },
        )
        .unwrap();
        let trimmed_frames = decode_png_frames(&ff, &trimmed.file);
        assert_eq!(
            trimmed_frames.len(),
            240,
            "near-end trim at 1.00s on 241-frame 240fps clip must drop the 241st frame"
        );
        let last_px = trimmed_frames.last().unwrap().get_pixel(8, 8);
        assert!(
            last_px.0[0] < 40 && last_px.0[1] < 40 && last_px.0[2] < 40,
            "white 241st marker leaked into near-end trim: {:?}",
            last_px.0
        );

        let untrimmed = export(
            src,
            Edit {
                start: 0.0,
                end: 241.0 / 240.0,
                cut: None,
                height: 0,
                max_mb: 0,
                exact: false,
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
                text: String::new(),
                from: 0.0,
                to: 0.0,
                position: 0,
                speed: 1.0,
                overlays: Default::default(),
                subtitles: Default::default(),
                crop: None,
                caption_scale: 1.0,
                center: None,
                style: 0,
            },
        )
        .unwrap();
        assert_eq!(
            count_decoded_frames(&ff, &untrimmed.file),
            241,
            "untrimmed 241-frame 240fps clip must keep all 241 frames"
        );
    }

    // 2. Both a volume-only edit AND a middle cut on a clip with 0.5s delayed audio must preserve
    // the initial silence and keep audio synchronized with video.
    {
        let delay_src = dir.path().join("delayed_audio.mp4");
        assert!(Command::new(&ff)
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=1280x720:rate=24:duration=18",
                "-itsoffset",
                "0.5",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=880:duration=17.5",
                "-map",
                "0:v:0",
                "-map",
                "1:a:0",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
            ])
            .arg(&delay_src)
            .status()
            .unwrap()
            .success());
        let mut src = item();
        src.file = delay_src.to_string_lossy().into();
        // Exercise hardware export where available and the same job on CPU elsewhere.
        let long = export(
            src.clone(),
            Edit {
                start: 0.01,
                end: 17.,
                cut: Some([1., 2.]),
                height: 0,
                volume: 1.,
                fade_in: 0.,
                fade_out: 0.,
                text: "Timing".into(),
                from: 0.5,
                to: 9.,
                ..edit()
            },
        )
        .unwrap();
        assert_eq!(count_decoded_frames(&ff, &long.file), 383);
        let pcm = decode_mono_16k(&ff, &long.file);
        assert!(pcm.len().abs_diff(255840) < 350);
        assert!(slice_rms(&pcm, 0., 0.35) < 0.005 && slice_rms(&pcm, 0.6, 0.9) > 0.03);
        let out = export(
            src.clone(),
            Edit {
                start: 0.0,
                end: 18.1,
                cut: None,
                height: 0,
                max_mb: 0,
                exact: false,
                volume: 0.5,
                fade_in: 0.0,
                fade_out: 0.0,
                text: String::new(),
                from: 0.0,
                to: 0.0,
                position: 0,
                speed: 1.0,
                overlays: Default::default(),
                subtitles: Default::default(),
                crop: None,
                caption_scale: 1.0,
                center: None,
                style: 0,
            },
        )
        .unwrap();
        let vol_pcm = decode_mono_16k(&ff, &out.file);
        let vol_early = slice_rms(&vol_pcm, 0.0, 0.35);
        let vol_tone = slice_rms(&vol_pcm, 0.60, 2.50);
        assert!(
            vol_early < 0.005 && vol_tone > 0.02,
            "volume edit shifted delayed audio (early_rms={vol_early}, tone_rms={vol_tone})"
        );

        let cut_out = export(
            src,
            Edit {
                start: 0.0,
                end: 3.0,
                cut: Some([1.0, 2.0]),
                height: 0,
                max_mb: 0,
                exact: false,
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
                text: String::new(),
                from: 0.0,
                to: 0.0,
                position: 0,
                speed: 1.0,
                overlays: Default::default(),
                subtitles: Default::default(),
                crop: None,
                caption_scale: 1.0,
                center: None,
                style: 0,
            },
        )
        .unwrap();
        let cut_pcm = decode_mono_16k(&ff, &cut_out.file);
        let cut_early = slice_rms(&cut_pcm, 0.0, 0.35);
        let cut_seg0 = slice_rms(&cut_pcm, 0.55, 0.95);
        let cut_seg1 = slice_rms(&cut_pcm, 1.10, 1.90);
        assert!(
            cut_early < 0.005 && cut_seg0 > 0.03 && cut_seg1 > 0.03,
            "middle cut shifted delayed audio (early={cut_early}, seg0={cut_seg0}, seg1={cut_seg1})"
        );
    }

    // 3. Captions on both sides of a middle cut must land accurately even with a non-zero source start timestamp.
    {
        let nz_src = dir.path().join("nonzero_start.mp4");
        assert!(Command::new(&ff)
            .args([
                "-v",
                "error",
                "-itsoffset",
                "2.0",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=size=2x2:rate=24:duration=4",
                "-vf",
                "pad=640:360:0:0:color=black",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&nz_src)
            .status()
            .unwrap()
            .success());
        let mut src = item();
        src.file = nz_src.to_string_lossy().into();
        let out = export(
            src,
            Edit {
                start: 0.5,
                end: 3.5,
                cut: Some([1.5, 2.5]),
                height: 0,
                max_mb: 0,
                exact: false,
                volume: 1.0,
                fade_in: 0.0,
                fade_out: 0.0,
                text: "HELLO".into(),
                from: 1.0,
                to: 3.0,
                position: 1,
                speed: 1.0,
                overlays: Default::default(),
                subtitles: Default::default(),
                crop: None,
                caption_scale: 1.0,
                center: Some([0.5, 0.5]),
                style: 2,
            },
        )
        .unwrap();
        let white_count = |ts: &str| -> usize {
            let png = Command::new(&ff)
                .args([
                    "-v",
                    "error",
                    "-ss",
                    ts,
                    "-i",
                    &out.file,
                    "-frames:v",
                    "1",
                    "-f",
                    "image2pipe",
                    "-vcodec",
                    "png",
                    "pipe:1",
                ])
                .output()
                .unwrap();
            let img = image::load_from_memory(&png.stdout).unwrap().to_rgb8();
            img.pixels()
                .filter(|p| p.0.iter().all(|&c| c > 200))
                .count()
        };
        assert!(
            white_count("0.20") < 20,
            "caption appeared too early before `from`"
        );
        assert!(
            white_count("0.75") > 100,
            "caption missing on first side of middle cut"
        );
        assert!(
            white_count("1.25") > 100,
            "caption missing on second side of middle cut"
        );
        assert!(
            white_count("1.75") < 20,
            "caption stayed visible after `to`"
        );
    }
}

/// Stage this test beside either FFmpeg build to measure the same synthetic job.
#[test]
#[ignore = "manual editor benchmark with the staged FFmpeg binary"]
fn benchmark_video_exports() {
    use std::time::Instant;
    let ff = clip_it::core::edit::ffmpeg_path().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("game.mp4");
    let made = Command::new(&ff)
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=1920x1080:rate=60:duration=12",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=48000:duration=12",
            "-c:v",
            "libx264",
            "-threads",
            "3",
            "-preset",
            "ultrafast",
            "-b:v",
            "10M",
            "-g",
            "60",
            "-bf",
            "0",
            "-c:a",
            "aac",
        ])
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        made.status.success(),
        "{}",
        String::from_utf8_lossy(&made.stderr)
    );
    let mut source = item();
    source.file = src.to_string_lossy().into_owned();
    for (label, start, end, frames, caption) in [
        ("aligned", 1.0, 7., 360, ""),
        ("off-key", 1.1, 7., 354, ""),
        ("caption", 1.0, 11., 600, "Clip it!"),
    ] {
        let job = Edit {
            start,
            end,
            cut: None,
            height: 0,
            text: caption.into(),
            volume: 1.,
            fade_in: 0.,
            fade_out: 0.,
            from: 1.,
            to: 7.,
            ..edit()
        };
        let at = Instant::now();
        let result = export(source.clone(), job).unwrap();
        let elapsed = at.elapsed();
        let out = Command::new(&ff)
            .args(["-hide_banner", "-i", &result.file])
            .output()
            .unwrap();
        let meta = String::from_utf8_lossy(&out.stderr);
        let encoder = meta
            .lines()
            .find(|line| line.contains("h264_mf") || line.contains("libx264"));
        println!(
            "{label}: {elapsed:.1?}, {} bytes, {}",
            fs::metadata(&result.file).unwrap().len(),
            encoder.unwrap_or("no encoder tag").trim()
        );
        assert_eq!(count_decoded_frames(&ff, &result.file), frames);
        let audio = decode_mono_16k(&ff, &result.file);
        assert!(audio.len().abs_diff(frames * 16000 / 60) <= 350);
    }
}

#[test]
#[ignore = "run by packaging beside the bundled ffmpeg.exe"]
fn fit_for_discord_stays_under_the_limit() {
    let ff = clip_it::core::edit::ffmpeg_path().expect("Missing bundled ffmpeg.exe");
    let dir = tempfile::tempdir().unwrap();
    let clip = dir.path().join("large.mp4");
    assert!(Command::new(&ff)
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=1280x720:rate=60:duration=8",
            "-f",
            "lavfi",
            "-i",
            "sine=duration=8",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-qp",
            "1",
            "-c:a",
            "aac",
        ])
        .arg(&clip)
        .status()
        .unwrap()
        .success());
    let mut entry = item();
    entry.file = clip.to_string_lossy().into_owned();
    assert!(fs::metadata(&clip).unwrap().len() > 4_000_000);
    for (speed, max_mb) in [(1.0, 2), (0.5, 3)] {
        let job = Edit {
            start: 0.,
            end: 8.,
            cut: None,
            height: 0,
            max_mb,
            speed,
            text: String::new(),
            ..edit()
        };
        let saved = export(entry.clone(), job).unwrap();
        let bytes = fs::metadata(&saved.file).unwrap().len();
        assert!(bytes <= u64::from(max_mb) * 1_000_000, "{bytes}");
        assert!(
            bytes > u64::from(max_mb) * 600_000,
            "wasted quality: {bytes}"
        );
        assert_eq!(saved.length, (8. / speed) as u32);
    }
    // Clips already under the limit keep their picture untouched.
    let job = Edit {
        start: 0.,
        end: 8.1,
        cut: None,
        max_mb: 500,
        height: 0,
        volume: 1.,
        fade_in: 0.,
        fade_out: 0.,
        text: String::new(),
        ..edit()
    };
    let same = export(entry, job).unwrap();
    assert!(count_decoded_frames(&ff, &same.file) >= 479);
}

#[test]
fn invalid_subtitles_rejected() {
    use clip_it::core::subtitles::{SubtitleCue, SubtitleTrack, SubtitleWord};
    let mut e = edit();
    e.subtitles = SubtitleTrack {
        style: 9,
        cues: vec![SubtitleCue {
            start: 0.5,
            end: 1.5,
            words: vec![SubtitleWord {
                text: "Hello".into(),
                start: 0.5,
                end: 1.5,
            }],
        }],
        ..Default::default()
    };
    assert!(export(item(), e)
        .unwrap_err()
        .to_string()
        .contains("subtitle style"));
}

#[test]
#[ignore = "run with bundled ffmpeg.exe beside the test binary"]
fn subtitle_burn_in_renders_highlights_and_clears_pauses() {
    use clip_it::core::subtitles::{SubtitleCue, SubtitleTrack, SubtitleWord};
    let ff = clip_it::core::edit::ffmpeg_path().expect("Missing bundled ffmpeg.exe");
    let dir = tempfile::tempdir().unwrap();
    let clip = dir.path().join("dark.mp4");
    assert!(Command::new(&ff)
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=1280x720:rate=10:duration=4",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=4",
            "-vf",
            "drawbox=x=0:y=0:w=iw:h=ih:color=0x101420:t=fill",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
        ])
        .arg(&clip)
        .status()
        .unwrap()
        .success());

    let mut entry = item();
    entry.file = clip.to_string_lossy().into_owned();

    let dump_dir = std::env::var_os("SUBTITLE_DUMP_DIR").map(PathBuf::from);
    for style in 0..=3u8 {
        let track = SubtitleTrack {
            style,
            cues: vec![SubtitleCue {
                start: 1.0,
                end: 2.6,
                words: vec![
                    SubtitleWord {
                        text: "Clip".into(),
                        start: 1.0,
                        end: 1.8,
                    },
                    SubtitleWord {
                        text: "that!".into(),
                        start: 1.8,
                        end: 2.6,
                    },
                ],
            }],
            ..Default::default()
        };
        let job = Edit {
            start: 0.0,
            end: 4.0,
            cut: None,
            height: 0,
            text: String::new(),
            volume: 1.0,
            fade_in: 0.0,
            fade_out: 0.0,
            subtitles: track,
            ..edit()
        };
        let saved = export(entry.clone(), job).expect("subtitle export failed");
        let frames = decode_png_frames(&ff, &saved.file);
        assert!(
            frames.len() >= 38,
            "style {style}: expected ~40 frames, got {}",
            frames.len()
        );
        if let Some(ref dd) = dump_dir {
            let _ = frames[14].save(dd.join(format!("style_{style}_word1.png")));
            let _ = frames[22].save(dd.join(format!("style_{style}_word2.png")));
        }
        let bright_in_band = |img: &image::RgbImage| -> usize {
            (540..680)
                .flat_map(|y| (200..1080).map(move |x| img.get_pixel(x, y)))
                .filter(|p| p[0] > 120 || p[1] > 120 || p[2] > 120)
                .count()
        };
        // t=0.4s (frame 4): before subtitle -> clean dark frame
        assert_eq!(
            bright_in_band(&frames[4]),
            0,
            "style {style}: leaked text before start"
        );
        // t=1.4s (frame 14): first word active -> visible bright pixels
        assert!(
            bright_in_band(&frames[14]) > 200,
            "style {style}: missing subtitle at t=1.4s"
        );
        // t=2.2s (frame 22): second word active -> visible bright pixels
        assert!(
            bright_in_band(&frames[22]) > 200,
            "style {style}: missing subtitle at t=2.2s"
        );
        // t=3.2s (frame 32): after cue end -> cleared cleanly
        assert_eq!(
            bright_in_band(&frames[32]),
            0,
            "style {style}: leaked text after cue end"
        );
    }

    // Verify trim + middle cut + speed with subtitles exports cleanly without error.
    let cut_track = SubtitleTrack {
        style: 0,
        cues: vec![
            SubtitleCue {
                start: 0.6,
                end: 1.2,
                words: vec![SubtitleWord {
                    text: "First".into(),
                    start: 0.6,
                    end: 1.2,
                }],
            },
            SubtitleCue {
                start: 1.7,
                end: 2.2,
                words: vec![SubtitleWord {
                    text: "Removed".into(),
                    start: 1.7,
                    end: 2.2,
                }],
            },
            SubtitleCue {
                start: 2.7,
                end: 3.3,
                words: vec![SubtitleWord {
                    text: "Second".into(),
                    start: 2.7,
                    end: 3.3,
                }],
            },
        ],
        ..Default::default()
    };
    let cut_job = Edit {
        start: 0.4,
        end: 3.6,
        cut: Some([1.5, 2.5]),
        height: 0,
        text: String::new(),
        volume: 1.0,
        fade_in: 0.0,
        fade_out: 0.0,
        speed: 1.25,
        subtitles: cut_track,
        ..edit()
    };
    let cut_saved = export(entry, cut_job).expect("trimmed/cut/sped subtitle export failed");
    assert!(fs::metadata(&cut_saved.file).unwrap().len() > 2_000);
}
