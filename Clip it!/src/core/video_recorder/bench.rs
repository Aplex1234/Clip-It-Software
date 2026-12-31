//! Manual before-and-after benchmark for the v2.30 performance changes.
//! Synthetic media only. Stage the test binary beside `ffmpeg.exe`, then run
//! `--ignored --nocapture --test-threads=1 bench_v230`.
use super::*;
use crate::core::{clips::HistoryEntry, edit, recorder::wav_envelope};
use std::process::Command;
use windows::Win32::UI::WindowsAndMessaging::{LoadCursorW, IDC_ARROW};

fn ms(at: Instant) -> f64 {
    at.elapsed().as_secs_f64() * 1000.0
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// Total GPU time this process has used, in milliseconds, per engine type.
fn gpu_ms() -> std::collections::BTreeMap<String, f64> {
    let script = format!(
        "Get-CimInstance Win32_PerfRawData_GPUPerformanceCounters_GPUEngine -Filter \"Name LIKE 'pid_{}_%'\" | \
         ForEach-Object {{ ($_.Name -replace '.*engtype_','') + '=' + $_.RunningTime }}", std::process::id());
    let out = Command::new("powershell")
        .args(["-NoProfile", "-Command", &script])
        .output()
        .unwrap();
    let mut all = std::collections::BTreeMap::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Some((name, t)) = line.trim().rsplit_once('=') {
            *all.entry(name.to_owned()).or_default() += t.parse::<f64>().unwrap_or(0.) / 10_000.;
        }
    }
    all
}

fn cpu_ms() -> f64 {
    use windows::Win32::{
        Foundation::FILETIME,
        System::Threading::{GetCurrentProcess, GetProcessTimes},
    };
    let mut t = [FILETIME::default(); 4];
    let [a, b, k, u] = &mut t;
    unsafe { GetProcessTimes(GetCurrentProcess(), a, b, k, u).unwrap() };
    [t[2], t[3]]
        .iter()
        .map(|f| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 10_000.)
        .sum()
}

fn report(
    name: &str,
    frames: f64,
    gpu: std::collections::BTreeMap<String, f64>,
    cpu: f64,
    wall: f64,
) {
    let after = gpu_ms();
    let total: f64 = after
        .iter()
        .map(|(k, v)| v - gpu.get(k).copied().unwrap_or(0.))
        .sum();
    let parts: Vec<_> = after
        .iter()
        .map(|(k, v)| (k, v - gpu.get(k).copied().unwrap_or(0.)))
        .filter(|(_, v)| *v > 0.5)
        .map(|(k, v)| format!("{k} {:.4}", v / frames))
        .collect();
    println!(
        "RESULT {name} gpu_ms_per_frame={:.4} cpu_ms_per_frame={:.4} wall_ms_per_frame={:.4} [{}]",
        total / frames,
        cpu / frames,
        wall / frames,
        parts.join(", ")
    );
}

#[test]
#[ignore = "manual benchmark, requires an interactive desktop and GPU"]
fn bench_v230_cursor() -> Result<()> {
    let mut capture = DxgiCapturer::new(1)?;
    let mut converter = BgraToNv12::new(&capture, capture.width & !1, capture.height & !1)?;
    let gray = vec![0xff808080u32; (capture.width * capture.height) as usize];
    unsafe {
        capture.context.UpdateSubresource(
            &capture.latest_bgra,
            0,
            None,
            gray.as_ptr().cast(),
            capture.width * 4,
            0,
        );
    }
    let arrow = unsafe { LoadCursorW(None, IDC_ARROW)? };
    println!("Display {}x{}", capture.width, capture.height);
    // Paced like a real 120 fps recording, so the GPU clock and idle time stay realistic.
    let frames = 960;
    for (name, moves, changes, visible) in [
        ("cursor_still_screen_still", false, false, true),
        ("cursor_moving_screen_still", true, false, true),
        ("cursor_moving_screen_changing", true, true, true),
        ("cursor_hidden_screen_changing", false, true, false),
    ] {
        let pacer = FramePacer::new();
        let gpu = gpu_ms();
        let cpu = cpu_ms();
        let start = Instant::now();
        let mut blocked = 0.;
        for i in 0..frames {
            let due = start + Duration::from_secs_f64(i as f64 / 120.);
            if let Some(left) = due.checked_duration_since(Instant::now()) {
                pacer.sleep(left);
            }
            if changes || i == 0 {
                capture.desktop_revision += 1;
            }
            let x = 200 + if moves { i % 900 } else { 0 };
            let pointer = visible.then_some((arrow, capture.mon_left + x, capture.mon_top + 300));
            let at = Instant::now();
            converter.convert(&capture, pointer, true)?;
            unsafe { capture.context.Flush() };
            blocked += ms(at);
        }
        let cpu = cpu_ms() - cpu;
        std::thread::sleep(Duration::from_millis(100));
        report(name, frames as f64, gpu, cpu, blocked);
    }
    Ok(())
}

fn ffmpeg() -> Command {
    Command::new(edit::ffmpeg_path().expect("stage ffmpeg.exe beside this test"))
}

fn job(json: serde_json::Value) -> edit::Edit {
    let mut all = serde_json::json!({"start":0.,"end":1.,"cut":null,"height":0,"volume":1.,"fade_in":0.,"fade_out":0.});
    all.as_object_mut()
        .unwrap()
        .extend(json.as_object().unwrap().clone());
    serde_json::from_value(all).unwrap()
}

fn entry(path: &Path) -> HistoryEntry {
    let mut e: HistoryEntry = serde_json::from_str(r#"{"time":"2026-01-01T00:00:00"}"#).unwrap();
    e.file = path.to_string_lossy().into_owned();
    e
}

/// A real recorder file: this machine's hardware encoder plus the app's own MP4 writer.
fn record_synthetic(
    path: &Path,
    codec: VideoCodec,
    (w, h): (u32, u32),
    fps: u32,
    secs: u32,
) -> Result<()> {
    let _com = com_init_mta();
    ensure_mf_started();
    let capture = DxgiCapturer::new(1)?;
    let mut enc = MfVideoEncoder::new(codec, &capture.device, false, w, h, fps, 8_000_000)?;
    let mut rb = VideoRingBuffer::default();
    let gen = rb.start_stream(
        codec,
        w,
        h,
        fps,
        8_000_000,
        enc.sps_pps.clone(),
        enc.user_data.clone(),
    );
    let stop = AtomicBool::new(false);
    let dur = 1.0 / fps as f64;
    let luma = (w * h) as usize;
    for i in 0..fps * secs {
        let mut nv12 = vec![128u8; luma * 3 / 2];
        for (y, row) in nv12[..luma].chunks_exact_mut(w as usize).enumerate() {
            row.fill(((y as u32 / 4 + i * 3) % 200 + 20) as u8);
        }
        for (pts, d, key, bytes, header) in
            enc.encode_frame(Nv12Frame::CpuBuffer(nv12), i as f64 * dur, dur, &stop)?
        {
            if let Some(header) = header {
                rb.update_sps_pps(gen, header);
            }
            if !enc.user_data.is_empty() {
                rb.update_user_data(gen, enc.user_data.clone());
            }
            rb.push(
                EncodedPacket {
                    pts_secs: pts,
                    duration_secs: d,
                    is_keyframe: key,
                    gen,
                    data: bytes.into(),
                },
                600.0,
            );
        }
    }
    enc.shutdown();
    let (meta, packets) = rb.snapshot_window(0.0, secs as f64).context("no packets")?;
    let pcm: Vec<i16> = (0..SR as usize * secs as usize)
        .flat_map(|n| {
            let s = ((n as f32 * 440.0 * std::f32::consts::TAU / SR as f32).sin() * 8000.0) as i16;
            [s, s]
        })
        .collect();
    mux_mp4(path, &meta, &packets, Some(&pcm), packets[0].pts_secs)
}

/// Decoded video frames as checksums, plus the stream description line.
fn frames(path: &Path) -> (Vec<u32>, String) {
    let out = ffmpeg()
        .args(["-hide_banner", "-i"])
        .arg(path)
        .args([
            "-an",
            "-vf",
            "scale=160:90",
            "-f",
            "image2pipe",
            "-c:v",
            "png",
            "pipe:1",
        ])
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{log}");
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
    let mut starts: Vec<_> = out
        .stdout
        .windows(PNG.len())
        .enumerate()
        .filter(|(_, w)| *w == PNG)
        .map(|(i, _)| i)
        .collect();
    starts.push(out.stdout.len());
    (
        starts
            .windows(2)
            .map(|w| crc32fast::hash(&out.stdout[w[0]..w[1]]))
            .collect(),
        log.lines()
            .find(|l| l.contains("Video:"))
            .unwrap_or_default()
            .trim()
            .to_owned(),
    )
}

#[test]
#[ignore = "requires hardware HEVC and AV1 encoding and a staged ffmpeg.exe"]
fn hevc_and_av1_end_trims_copy_the_original_frames() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (codec, name) in [(VideoCodec::Hevc, "hevc"), (VideoCodec::Av1, "av1")] {
        let src = dir.path().join(format!("{name}.mp4"));
        record_synthetic(&src, codec, (1280, 720), 60, 6)?;
        let (all, _) = frames(&src);
        eprintln!("OBUCHECK {name} source");
        assert!(extract_video_thumbnail_mf(&src, 320).is_some());
        eprintln!("OBUCHECK copies");
        for end in [4.0, 2.51, 0.7] {
            let out = edit::export(entry(&src), job(serde_json::json!({"end": end})))?;
            let (kept, meta) = frames(Path::new(&out.file));
            assert!(meta.contains(&format!("Video: {name}")), "{meta}");
            assert_eq!(kept.len(), (end * 60.0f64).ceil() as usize);
            assert!(kept == all[..kept.len()], "{name} frames changed at {end}");
            // Windows' own player has to open the copy too.
            assert!(
                extract_video_thumbnail_mf(Path::new(&out.file), 320).is_some(),
                "{name}: {meta}"
            );
        }
        // Anything beyond an end trim still becomes universal H.264.
        for edits in [
            serde_json::json!({"start": 1.0, "end": 4.0}),
            serde_json::json!({"end": 4.0, "height": 480}),
        ] {
            let out = edit::export(entry(&src), job(edits))?;
            assert!(frames(Path::new(&out.file)).1.contains("Video: h264"));
        }
    }
    Ok(())
}

fn time_export(src: &Path, name: &str, edits: serde_json::Value) {
    let runs: Vec<f64> = (0..3)
        .map(|_| {
            let at = Instant::now();
            let out = edit::export(entry(src), job(edits.clone()))
                .unwrap_or_else(|e| panic!("{name}: {e:#}"));
            let took = ms(at);
            fs::remove_file(out.file).unwrap();
            took
        })
        .collect();
    println!(
        "RESULT {name}_1080p60 ms={:.0} runs={runs:.0?}",
        median(runs.clone())
    );
}

#[test]
#[ignore = "manual benchmark with a staged ffmpeg.exe"]
fn bench_v230_trims() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (codec, name) in [(VideoCodec::Hevc, "hevc"), (VideoCodec::Av1, "av1")] {
        let src = dir.path().join(format!("{name}.mp4"));
        record_synthetic(&src, codec, (1920, 1080), 60, 15)?;
        time_export(
            &src,
            &format!("trim_end_{name}_15s"),
            serde_json::json!({"end": 12.0}),
        );
    }
    Ok(())
}

#[test]
#[ignore = "manual benchmark with a staged ffmpeg.exe"]
fn bench_v230_blur() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let src = dir.path().join("h264.mp4");
    record_synthetic(&src, VideoCodec::H264, (1920, 1080), 60, 15)?;
    for (label, from, to) in [("2s", 5., 7.), ("whole", 0., 15.)] {
        time_export(
            &src,
            &format!("blur_{label}_of_15s"),
            serde_json::json!({"end": 15.0, "overlays": {"covers": [
            {"rect": [0.1, 0.1, 0.6, 0.6], "color": "#000000", "from": from, "to": to, "blur": true}]}}),
        );
    }
    Ok(())
}

fn peak_extra_mib(work: impl FnOnce()) -> f64 {
    use windows::Win32::System::{ProcessStatus::*, Threading::GetCurrentProcess};
    let now = || {
        let mut m = PROCESS_MEMORY_COUNTERS::default();
        unsafe {
            K32GetProcessMemoryInfo(
                GetCurrentProcess(),
                &mut m,
                std::mem::size_of_val(&m) as u32,
            )
            .unwrap()
        };
        m.PagefileUsage
    };
    let base = now();
    let done = AtomicBool::new(false);
    let peak = std::thread::scope(|s| {
        let watch = s.spawn(|| {
            let mut peak = 0;
            while !done.load(Ordering::Relaxed) {
                peak = peak.max(now());
                std::thread::sleep(Duration::from_millis(1));
            }
            peak
        });
        work();
        done.store(true, Ordering::Relaxed);
        watch.join().unwrap()
    });
    peak.saturating_sub(base) as f64 / 1048576.
}

#[test]
#[ignore = "manual benchmark"]
fn bench_v230_cpu() -> Result<()> {
    let dir = tempfile::tempdir()?;
    // A 10-minute audio clip, the longest one the Library reads in full.
    let wav = dir.path().join("long.wav");
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: SR,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut out = hound::WavWriter::create(&wav, spec)?;
    for n in 0..SR as usize * 600 {
        let s = ((n as f32 * 0.05).sin() * 9000.) as i16;
        out.write_sample(s)?;
        out.write_sample(s)?;
    }
    out.finalize()?;
    let flac = dir.path().join("long.flac");
    anyhow::ensure!(ffmpeg()
        .args(["-v", "error", "-i"])
        .arg(&wav)
        .arg(&flac)
        .status()?
        .success());
    for (name, path) in [("wav", &wav), ("flac", &flac)] {
        let times = (0..3)
            .map(|_| {
                let at = Instant::now();
                wav_envelope(path, 40).unwrap();
                ms(at)
            })
            .collect();
        let peak = peak_extra_mib(|| {
            wav_envelope(path, 40).unwrap();
        });
        println!(
            "RESULT waveform_10min_{name} ms={:.0} extra_ram_mib={peak:.1}",
            median(times)
        );
    }

    // A busy synthetic 1440p picture through the image code screenshots use.
    let img = image::RgbImage::from_fn(2560, 1440, |x, y| {
        let n = (x.wrapping_mul(2654435761) ^ y.wrapping_mul(40503)) >> 27;
        image::Rgb([
            (x / 10) as u8 ^ n as u8,
            (y / 6) as u8,
            ((x + y) / 16) as u8,
        ])
    });
    for (name, format) in [
        ("png", image::ImageFormat::Png),
        ("jpeg", image::ImageFormat::Jpeg),
    ] {
        let mut bytes = Vec::new();
        let save = (0..7)
            .map(|_| {
                bytes.clear();
                let at = Instant::now();
                img.write_to(&mut std::io::Cursor::new(&mut bytes), format)
                    .unwrap();
                ms(at)
            })
            .collect();
        let open = (0..7)
            .map(|_| {
                let at = Instant::now();
                image::load_from_memory(&bytes).unwrap();
                ms(at)
            })
            .collect();
        println!(
            "RESULT image_{name}_1440p save_ms={:.1} open_ms={:.1}",
            median(save),
            median(open)
        );
    }

    // A full UI frame with plenty of text and shapes, laid out and turned into triangles.
    let ctx = egui::Context::default();
    let first = Instant::now();
    crate::ui::theme::apply_theme(&ctx);
    println!("RESULT theme_first ms={:.1}", ms(first));
    let frame = |ctx: &egui::Context| {
        let at = Instant::now();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280., 2000.),
            )),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for i in 0..60 {
                    ui.group(|ui| {
                        ui.horizontal(|ui| {
                            ui.heading(format!("Clip {i}"));
                            ui.label("Rocket League, saved a moment ago, 30 seconds");
                            let _ = ui.button("Open");
                        })
                    });
                }
            });
        });
        std::hint::black_box(ctx.tessellate(out.shapes, 1.0));
        ms(at)
    };
    frame(&ctx);
    println!(
        "RESULT ui_frame ms={:.3}",
        median((0..200).map(|_| frame(&ctx)).collect())
    );
    let toggles = (0..9)
        .map(|i| {
            let at = Instant::now();
            crate::ui::theme::set_light(i % 2 == 0);
            crate::ui::theme::apply_theme(&ctx);
            frame(&ctx);
            ms(at)
        })
        .collect();
    println!("RESULT theme_switch ms={:.1}", median(toggles));
    Ok(())
}
