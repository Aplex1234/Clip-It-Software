//! Full vs Light voice mode comparison. Run each mode in its own process for clean memory numbers:
//!   cargo test --release --test bench_light_voice -j 2 -- --ignored --nocapture --exact bench_full_voice_mode
//!   cargo test --release --test bench_light_voice -j 2 -- --ignored --nocapture --exact bench_light_voice_mode

use std::sync::Arc;
use std::time::{Duration, Instant};

use clip_it::core::config::Settings;
use clip_it::core::version;
use clip_it::core::voice::{VoiceCommands, VoiceMode, VoiceSettings};
use clip_it::core::winutil;

#[repr(C)]
#[derive(Default)]
struct ProcessMemoryCountersEx {
    cb: u32,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_usage: usize,
}

#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcess() -> isize;
    fn GetProcessTimes(
        process: isize,
        start: *mut u64,
        end: *mut u64,
        kernel: *mut u64,
        user: *mut u64,
    ) -> i32;
    fn K32GetProcessMemoryInfo(
        process: isize,
        counters: *mut ProcessMemoryCountersEx,
        cb: u32,
    ) -> i32;
}

fn mem_mib() -> (f64, f64) {
    let mut pmc = ProcessMemoryCountersEx {
        cb: std::mem::size_of::<ProcessMemoryCountersEx>() as u32,
        ..Default::default()
    };
    assert_ne!(
        unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, pmc.cb) },
        0
    );
    let mib = |b: usize| b as f64 / (1024.0 * 1024.0);
    (mib(pmc.working_set_size), mib(pmc.private_usage))
}

fn read_wav_48k(name: &str) -> Vec<f32> {
    let mut reader =
        hound::WavReader::open(version::resource(&format!("tests/data/{name}"))).unwrap();
    let spec = reader.spec();
    assert_eq!(spec.sample_rate, 16_000);
    let scale = (1_i64 << (spec.bits_per_sample - 1)) as f32;
    let samples: Vec<f32> = reader
        .samples::<i32>()
        .map(|s| s.unwrap() as f32 / scale)
        .collect();
    samples
        .chunks(spec.channels as usize)
        .flat_map(|c| [c.iter().sum::<f32>() / c.len() as f32; 3])
        .collect()
}

fn cpu_ms() -> f64 {
    let (mut start, mut end, mut kernel, mut user) = (0, 0, 0, 0);
    assert_ne!(
        unsafe {
            GetProcessTimes(
                GetCurrentProcess(),
                &mut start,
                &mut end,
                &mut kernel,
                &mut user,
            )
        },
        0
    );
    (kernel + user) as f64 / 10000.0
}

fn run(mode: VoiceMode) {
    winutil::trim_working_set();
    std::thread::sleep(Duration::from_millis(150));
    let (ws0, pr0) = mem_mib();

    let (tx, rx) = crossbeam_channel::unbounded();
    let voice: Arc<VoiceCommands> = VoiceCommands::new(tx);
    voice.set_mode(mode);
    let t = Instant::now();
    voice.load();
    while !voice.is_ready() {
        assert!(
            voice.is_loading() || voice.is_ready(),
            "model failed to load"
        );
        assert!(t.elapsed() < Duration::from_secs(60), "model did not load");
        std::thread::sleep(Duration::from_millis(5));
    }
    let load_ms = t.elapsed().as_secs_f64() * 1000.0;
    std::thread::sleep(Duration::from_millis(150));
    let (ws1, pr1) = mem_mib();

    let mut settings = Settings::default();
    settings.hype_phrases = true;
    settings.voice_always_awake = true;
    settings.custom_clip_phrases = vec!["let's go".into(), "no way".into()];
    let cfg = VoiceSettings::from_settings(&settings);
    let zero = vec![0.0_f32; 2400];

    let mut feed_ms = Vec::new();
    let mut results = Vec::new();
    let cpu_start = cpu_ms();
    for name in [
        "clip_that.wav",
        "dont_clip.wav",
        "lets_go.wav",
        "no_way.wav",
        "nice_shot.wav",
        "lets_see.wav",
        "no_wait_come_back.wav",
    ] {
        let audio = read_wav_48k(name);
        voice.reset_stream_and_preroll();
        let mut feed = |buf: &[f32]| {
            let t = Instant::now();
            voice.feed_with_config(buf, false, &cfg);
            feed_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        };
        for _ in 0..20 {
            feed(&zero);
        }
        for chunk in audio.chunks(2400) {
            let mut buf = chunk.to_vec();
            buf.resize(2400, 0.0);
            feed(&buf);
        }
        for _ in 0..50 {
            feed(&zero);
        }
        let heard: Vec<String> = rx
            .try_iter()
            .map(|h| format!("{:?} \"{}\"", h.kind, h.text))
            .collect();
        results.push((name, heard));
    }
    let (ws2, pr2) = mem_mib();
    feed_ms.sort_by(f64::total_cmp);
    let mean = feed_ms.iter().sum::<f64>() / feed_ms.len() as f64;
    let median = feed_ms[feed_ms.len() / 2];
    let p95 = feed_ms[feed_ms.len() * 95 / 100];
    let total = cpu_ms() - cpu_start;
    let audio_secs = feed_ms.len() as f64 * 0.05;

    println!(
        "\n=== {mode:?} voice mode ({}) ===",
        voice.diagnostics().backend
    );
    println!("Load time:                {load_ms:.1} ms");
    println!(
        "RAM after load:           WS {:+.2} MiB | Private {:+.2} MiB",
        ws1 - ws0,
        pr1 - pr0
    );
    println!(
        "RAM after listening:      WS {:+.2} MiB | Private {:+.2} MiB",
        ws2 - ws0,
        pr2 - pr0
    );
    println!(
        "50 ms chunk cost:         mean {mean:.3} ms | median {median:.3} ms | p95 {p95:.3} ms ({} chunks)",
        feed_ms.len()
    );
    println!(
        "CPU per second of audio: {:.1} ms ({:.2}% of one core)",
        total / audio_secs,
        total / audio_secs / 10.0
    );
    for (name, heard) in results {
        println!(
            "  {name:<24} -> {}",
            if heard.is_empty() {
                "(nothing)".into()
            } else {
                heard.join(", ")
            }
        );
    }
    voice.unload();
}

#[test]
#[ignore]
fn bench_full_voice_mode() {
    run(VoiceMode::Full);
}

#[test]
#[ignore]
fn bench_light_voice_mode() {
    run(VoiceMode::Light);
}

#[cfg(feature = "dev-build")]
mod switching {
    use super::*;
    use clip_it::core::recorder::{AudioRecorder, SourceKey};
    use clip_it::core::video_recorder::VideoRecorder;
    use clip_it::core::voice::VoiceKind;
    use std::process::Command;

    // Diagnostic only: ask Windows to release unused heap pages in this test process.
    fn compact_test_heap() {
        extern "system" {
            fn HeapSetInformation(heap: isize, class: u32, info: *mut u32, len: usize) -> i32;
        }
        let mut info = [1u32, 0];
        assert_ne!(unsafe { HeapSetInformation(0, 3, info.as_mut_ptr(), 8) }, 0);
    }

    fn select(v: &Arc<VoiceCommands>, mode: VoiceMode) {
        v.set_mode(mode);
        v.load();
        let start = Instant::now();
        while v.is_loading() {
            assert!(start.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(10));
        }
        let expected = match mode {
            VoiceMode::Full => "VoxNexus 24M",
            VoiceMode::Light => "Zipformer-KWS (light mode)",
        };
        assert_eq!(v.diagnostics().backend, expected);
    }

    fn command() -> Vec<f32> {
        let mut pcm = read_wav_48k("clip_that.wav");
        pcm.resize(pcm.len() + 144_000, 0.0);
        pcm
    }

    #[test]
    #[ignore = "loads both voice models repeatedly"]
    fn retained_memory() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let v = VoiceCommands::new(tx);
        let cfg = VoiceSettings::from_settings(&Settings {
            hype_phrases: true,
            ..Settings::default()
        });
        let pcm = command();
        for cycle in 1..=10 {
            for mode in [VoiceMode::Full, VoiceMode::Light] {
                select(&v, mode);
                for block in pcm.chunks(2400) {
                    v.feed_with_config(block, false, &cfg);
                }
                assert_eq!(rx.try_recv().unwrap().kind, VoiceKind::Clip);
                assert!(rx.is_empty());
                print!("{mode:?} {:.2} ", mem_mib().1);
            }
            v.unload();
            std::thread::sleep(Duration::from_millis(150));
            assert_eq!(v.diagnostics().backend, "unloaded");
            let before = mem_mib().1;
            compact_test_heap();
            println!(
                "cycle {cycle} private MiB unloaded {before:.2}, after heap release {:.2}",
                mem_mib().1
            );
        }
        v.set_mode(VoiceMode::Light);
        v.load();
        std::thread::sleep(Duration::from_millis(100));
        v.unload();
        let start = Instant::now();
        while v.is_loading() {
            assert!(start.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!v.is_ready());
        select(&v, VoiceMode::Full);
        v.unload();
    }

    #[test]
    #[ignore = "interactive Windows desktop, GLFW, and AV1 required"]
    fn fullscreen_switch() {
        let settings = Settings {
            clip_mode: "video".into(),
            video_format: "av1".into(),
            video_resolution: "1080p".into(),
            video_fps: 30,
            skip_unchanged_frames: true,
            hype_phrases: true,
            ..Settings::default()
        };
        let cfg = VoiceSettings::from_settings(&settings);
        let (tx, rx) = crossbeam_channel::unbounded();
        let v = VoiceCommands::new(tx);
        select(&v, VoiceMode::Light);
        let dir = tempfile::tempdir().unwrap();
        let pcm = command();
        let audio = AudioRecorder::new(Some(25.0));
        let video = VideoRecorder::new(audio.epoch(), &settings);
        video.sync(true, &settings);
        let mut pattern = Command::new("python")
            .args(["-u", "tools/fullscreen_qa.py", "--exclusive"])
            .spawn()
            .unwrap();
        let mic = SourceKey::mic("test");
        let mut hits = Vec::new();
        let mut switched = false;
        let mut tick = 0;
        while pattern.try_wait().unwrap().is_none() {
            let t = audio.now_secs();
            assert!(t < 30.0);
            if t >= 5.5 && !switched {
                switched = true;
                v.set_mode(VoiceMode::Full);
                v.load();
            }
            let mut block = [0.0; 2400];
            for start in [50, 210] {
                if tick >= start {
                    let pos = (tick - start) * 2400;
                    if pos < pcm.len() {
                        let n = (pcm.len() - pos).min(block.len());
                        block[..n].copy_from_slice(&pcm[pos..pos + n]);
                    }
                }
            }
            audio.feed(&mic, &block, 1, 25.0, None);
            v.feed_with_config(&block, false, &cfg);
            for hit in rx.try_iter() {
                assert_eq!(hit.kind, VoiceKind::Clip);
                hits.push((t, v.diagnostics().backend));
            }
            tick += 1;
            std::thread::sleep(Duration::from_secs_f64(
                (tick as f64 * 0.05 - audio.now_secs()).max(0.0),
            ));
        }
        assert!(pattern.wait().unwrap().success());
        let end = audio.now_secs();
        println!(
            "hits {hits:?}, buffered {:.2} of {end:.2}s",
            video.buffered_seconds(None)
        );
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].1, "Zipformer-KWS (light mode)");
        assert_eq!(hits[1].1, "VoxNexus 24M");
        assert!(video.buffered_seconds(None) > 12.0);
        let (path, _) = video
            .save_clip_window(&audio, &settings, 0.0, end, Some(dir.path()), "test", "QA")
            .unwrap()
            .unwrap();
        video.stop();
        let ffmpeg =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("native/ffmpeg/ffmpeg.exe");
        let decoded = Command::new(&ffmpeg)
            .args([
                "-v",
                "error",
                "-xerror",
                "-i",
                &path,
                "-an",
                "-vf",
                "fps=2,scale=8:8",
                "-c:v",
                "png",
                "-f",
                "image2pipe",
                "pipe:1",
            ])
            .output()
            .unwrap();
        assert!(
            decoded.status.success(),
            "{}",
            String::from_utf8_lossy(&decoded.stderr)
        );
        let mut green = Vec::new();
        let mut remaining = decoded.stdout.as_slice();
        while !remaining.is_empty() {
            let end = remaining
                .windows(8)
                .position(|s| s == b"IEND\xaeB`\x82")
                .unwrap()
                + 8;
            let rgb = image::load_from_memory(&remaining[..end])
                .unwrap()
                .to_rgb8();
            green.push(rgb.get_pixel(4, 4)[1]);
            remaining = &remaining[end..];
        }
        println!("green at 2 fps: {green:?}");
        assert!(green.len() >= 26);
        for start in [4, 18] {
            assert!(green[start + 6] > green[start].saturating_add(12));
        }
        let sound = Command::new(ffmpeg)
            .args([
                "-v", "error", "-i", &path, "-vn", "-ac", "1", "-ar", "16000", "-f", "s16le",
                "pipe:1",
            ])
            .output()
            .unwrap();
        assert!(sound.status.success());
        for second in [1, 9] {
            assert!(sound.stdout[second * 32000..(second + 4) * 32000]
                .chunks_exact(2)
                .any(|b| i16::from_le_bytes([b[0], b[1]]).unsigned_abs() > 500));
        }
    }
}
