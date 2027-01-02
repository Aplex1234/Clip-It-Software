use super::*;
use std::path::PathBuf;

pub(crate) struct Saved {
    pub path: PathBuf,
    pub seconds: u32,
    pub interrupted: Option<String>,
}

pub(super) struct GameFeed {
    target: Arc<Mutex<VideoRingBuffer>>,
    start: f64,
    offset: f64,
    generation: Option<(u64, u64)>,
    keep: f64,
}

impl GameFeed {
    pub(super) fn forward(&mut self, meta: &StreamMeta, packet: &EncodedPacket) {
        if packet.pts_secs < self.start {
            return;
        }
        let mut target = self.target.lock();
        let gen = match self.generation {
            Some((source, dest)) if source == packet.gen => dest,
            _ if !packet.is_keyframe => return,
            _ => {
                let dest = target.start_stream(
                    meta.codec,
                    meta.width,
                    meta.height,
                    meta.fps,
                    meta.bitrate_bps,
                    meta.sps_pps.clone(),
                    meta.user_data.clone(),
                );
                self.generation = Some((packet.gen, dest));
                dest
            }
        };
        target.push(
            EncodedPacket {
                gen,
                pts_secs: packet.pts_secs + self.offset,
                ..packet.clone()
            },
            self.keep,
        );
    }

    pub(super) fn extend_tail(&self, end: f64) {
        if let Some((_, gen)) = self.generation {
            if let Some(last) = self
                .target
                .lock()
                .packets
                .back_mut()
                .filter(|p| p.gen == gen)
            {
                last.duration_secs = (end + self.offset - last.pts_secs).max(last.duration_secs);
            }
        }
    }
}

struct Desktop {
    engine: Arc<crate::core::engine::Engine>,
    video: Arc<VideoRecorder>,
}

impl Drop for Desktop {
    fn drop(&mut self) {
        self.engine.stop_all();
        self.video.stop();
    }
}

pub(crate) struct Session {
    pub desktop: bool,
    pub(crate) desktop_engine: Option<Arc<crate::core::engine::Engine>>,
    pub video: Arc<VideoRecorder>,
    pub clock: Instant,
    pub game: String,
    pub time: String,
    pub start: Arc<Mutex<Option<f64>>>,
    pub stop: Arc<Mutex<Option<f64>>>,
    pub worker: JoinHandle<Result<Option<Saved>>>,
}

impl Session {
    pub fn update_active_game_target(&self, target: Option<config::ActiveGameAudio>) {
        if let Some(engine) = &self.desktop_engine {
            engine.update_active_game_target(target);
        }
    }

    /// Relay only frames captured after game detection. The desktop recorder
    /// owns the encoder, while ordinary highlights retain a separate timeline.
    pub fn share_game_video(&self, target: &VideoRecorder, enabled: bool, keep: f64) {
        if !self.desktop {
            return;
        }
        let mut source = self.video.ring.lock();
        if !enabled {
            source.game_feed = None;
            return;
        }
        if let Some(feed) = &mut source.game_feed {
            feed.keep = keep;
            return;
        }
        source.request_key = true;
        source.game_feed = Some(GameFeed {
            target: target.ring.clone(),
            start: self.video.now_secs(),
            offset: self.clock.duration_since(target.epoch).as_secs_f64(),
            generation: None,
            keep,
        });
    }

    #[cfg(test)]
    pub fn begin(
        video: Arc<VideoRecorder>,
        audio: Arc<AudioRecorder>,
        settings: &Settings,
        game: String,
        desktop: bool,
    ) -> Result<Self> {
        Self::begin_with_live_settings(video, audio, settings, None, game, desktop)
    }

    pub fn begin_with_live_settings(
        video: Arc<VideoRecorder>,
        audio: Arc<AudioRecorder>,
        settings: &Settings,
        live_settings: Option<Arc<parking_lot::RwLock<Arc<Settings>>>>,
        game: String,
        desktop: bool,
    ) -> Result<Self> {
        let mut config = settings.clone();
        let owned = if desktop {
            config.audio_clip_length = 5;
            let engine = crate::core::engine::Engine::desktop_audio(config.clone());
            let video = VideoRecorder::new(engine.recorder.epoch(), &config);
            Some(Desktop { engine, video })
        } else {
            None
        };
        let desktop_engine = owned.as_ref().map(|d| Arc::clone(&d.engine));
        let (video, audio) = match &owned {
            Some(d) => (d.video.clone(), d.engine.recorder.clone()),
            None => (video, audio),
        };
        let clock = video.epoch;
        let requested = video.now_secs();
        let (generation, seq) = if desktop {
            (0, 0)
        } else {
            let mut ring = video.ring.lock();
            let generation = ring.meta.as_ref().context("Waiting for video")?.gen;
            ring.request_key = true;
            (generation, ring.head_seq + ring.packets.len() as u64)
        };
        let now = Local::now();
        let folder = config::audio_clips_folder(settings).join(recorder::game_folder_name(&game));
        let stem = format!(
            "Recording_{}_{}",
            recorder::safe_slug(&game, "Desktop"),
            now.format("%Y-%m-%d_%H-%M-%S")
        );
        let start = Arc::new(Mutex::new(None));
        let stop = Arc::new(Mutex::new(None));
        let initial_mix = recorder::AudioMixConfig::from_settings(settings);
        let mic = settings.listen_mic && initial_mix.include_mic;
        let sound = (settings.has_pc_audio_sources() && initial_mix.pc_gain > 0.0) || mic;
        let mut feed = Feed {
            video: video.clone(),
            audio,
            requested,
            generation,
            seq,
            start: start.clone(),
            stop: stop.clone(),
            fallback_mix: initial_mix,
            live_settings,
            sound,
        };
        feed.audio.manual_mic.store(mic, Ordering::Release);
        feed.protect_from(requested);
        let worker = std::thread::Builder::new()
            .name("manual-mp4".into())
            .spawn(move || {
                if let Some(d) = &owned {
                    d.engine.sync();
                    d.video.sync(true, &config);
                    loop {
                        if let Some(meta) = d.video.ring.lock().meta.as_ref() {
                            feed.generation = meta.gen;
                            break;
                        }
                        if let Some(block) = d.video.capture_block() {
                            let msg = match block
                                .app
                                .as_ref()
                                .map(|a| a.name.as_str())
                                .filter(|n| !n.is_empty())
                            {
                                Some(name) => format!("{name} prevents screen recording"),
                                None => "An open app prevents screen recording".to_string(),
                            };
                            anyhow::bail!("{msg}");
                        }
                        if feed.stop.lock().is_some() {
                            return Ok(None);
                        }
                        anyhow::ensure!(
                            clock.elapsed().as_secs() < 6,
                            "Display capture unavailable"
                        );
                        std::thread::sleep(Duration::from_millis(25));
                    }
                }
                let result = feed.record(&folder, &stem, owned.as_ref());
                drop(owned);
                result
            })?;
        Ok(Self {
            desktop,
            desktop_engine,
            video,
            clock,
            game,
            time: now.format("%Y-%m-%dT%H:%M:%S").to_string(),
            start,
            stop,
            worker,
        })
    }
}

struct Feed {
    video: Arc<VideoRecorder>,
    audio: Arc<AudioRecorder>,
    requested: f64,
    generation: u64,
    seq: u64,
    start: Arc<Mutex<Option<f64>>>,
    stop: Arc<Mutex<Option<f64>>>,
    fallback_mix: recorder::AudioMixConfig,
    live_settings: Option<Arc<parking_lot::RwLock<Arc<Settings>>>>,
    sound: bool,
}

impl Drop for Feed {
    fn drop(&mut self) {
        self.video.ring.lock().manual_since = None;
        *self.audio.manual_since.lock() = None;
        self.audio.manual_mic.store(false, Ordering::Release);
    }
}

impl Feed {
    // Advance only after both tracks are written. Existing RAM/time limits still apply.
    fn protect_from(&self, at: f64) {
        self.video.ring.lock().manual_since = Some(at);
        *self.audio.manual_since.lock() = Some(at);
    }
    fn next(&mut self, first: bool) -> Result<Option<(EncodedPacket, Option<StreamMeta>)>> {
        let ring = self.video.ring.lock();
        let meta = ring.meta.as_ref().context("Capture stopped")?;
        anyhow::ensure!(meta.gen == self.generation, "Capture restarted");
        let idx = self
            .seq
            .checked_sub(ring.head_seq)
            .context("Recording fell behind")? as usize;
        let Some(pkt) = ring.packets.get(idx) else {
            return Ok(None);
        };
        self.seq += 1;
        Ok(Some((pkt.clone(), first.then(|| meta.clone()))))
    }

    fn record(
        &mut self,
        folder: &Path,
        stem: &str,
        desktop: Option<&Desktop>,
    ) -> Result<Option<Saved>> {
        fs::create_dir_all(folder)?;
        let space_ok =
            || winutil::disk_free_space_bytes(folder).is_none_or(|n| n > 256 * 1024 * 1024);
        anyhow::ensure!(space_ok(), "Low disk space");
        // Keep the guard alive until the sink closes, including finalize/publish errors.
        let tmp =
            tempfile::TempPath::try_from_path(recorder::unique_temp_path(folder, stem, ".mp4"))?;
        let mut sink: Option<Mp4Writer> = None;
        let mut written_end = 0.;
        let mut last_space = Instant::now();
        let mut last_output = Instant::now();
        let outcome = (|| -> Result<()> {
            loop {
                let now = self.video.now_secs();
                let stop = *self.stop.lock();
                if last_space.elapsed() >= Duration::from_secs(1) {
                    if let Some(d) = desktop {
                        d.engine.restart_stalled();
                    }
                    if stop.is_none() && last_output.elapsed() > Duration::from_secs(2) {
                        // Try to wake the existing encoder before falling back to
                        // finalizing the last contiguous portion of this stream.
                        self.video.ring.lock().request_key = true;
                    }
                    anyhow::ensure!(space_ok(), "Low disk space");
                    last_space = Instant::now();
                }

                // Stop is a cutoff, not a cancellation. Drain delayed packets even
                // when Stop arrived during the normal audio settling interval.
                let horizon = stop.unwrap_or(now - 0.25);
                let Some((mut pkt, meta)) = self.next(sink.is_none())? else {
                    anyhow::ensure!(
                        last_output.elapsed() < Duration::from_secs(5),
                        "No video frames received"
                    );
                    if stop.is_some_and(|at| now >= at + 0.25) {
                        return Ok(());
                    }
                    std::thread::sleep(Duration::from_millis(15));
                    continue;
                };
                if pkt.pts_secs >= horizon {
                    if stop.is_some() {
                        return Ok(());
                    }
                    self.seq -= 1;
                    std::thread::sleep(Duration::from_millis(15));
                    continue;
                }
                if let Some(meta) = meta {
                    if pkt.pts_secs < self.requested || !pkt.is_keyframe {
                        continue;
                    }
                    sink = Some(Mp4Writer::open(&tmp, &meta, pkt.pts_secs, self.sound)?);
                }
                let writer = sink.as_mut().unwrap();
                // The encoder extends a still frame in place. Wait for the next
                // packet before committing that duration, except during drain.
                let next_pts = {
                    let ring = self.video.ring.lock();
                    let idx = self
                        .seq
                        .checked_sub(ring.head_seq)
                        .context("Recording fell behind")?;
                    ring.packets
                        .get(idx as usize)
                        .filter(|p| p.gen == self.generation)
                        .map(|p| p.pts_secs)
                };
                let end = match next_pts {
                    Some(t) if t <= horizon => t,
                    _ if stop.is_some() && (next_pts.is_some() || now >= horizon + 0.25) => {
                        horizon.min(next_pts.unwrap_or(pkt.pts_secs + pkt.duration_secs))
                    }
                    _ => {
                        anyhow::ensure!(
                            last_output.elapsed() < Duration::from_secs(5),
                            "No video frames received"
                        );
                        self.seq -= 1;
                        std::thread::sleep(Duration::from_millis(15));
                        continue;
                    }
                };
                pkt.duration_secs = end - pkt.pts_secs;
                writer.write_video(&pkt)?;
                self.start.lock().get_or_insert(writer.origin);
                last_output = Instant::now();
                written_end = end - writer.origin;
                if self.sound {
                    let target = (written_end * SR as f64).round() as u64;
                    let live_mix = self.live_settings.as_ref().map(|ls| {
                        let snap = ls.read();
                        recorder::AudioMixConfig::from_settings(&snap)
                    });
                    let mix = live_mix.as_ref().unwrap_or(&self.fallback_mix);
                    while writer.audio_frames < target {
                        let count = (target - writer.audio_frames).min(4800) as usize;
                        let start = writer.origin + writer.audio_frames as f64 / SR as f64;
                        writer.write_audio(
                            &self.audio.mix_recording_block_with_mix(start, count, mix),
                        )?;
                    }
                }
                self.protect_from(end);
                if stop.is_some() && end >= horizon {
                    return Ok(());
                }
            }
        })();
        let Some(writer) = sink else {
            return outcome.map(|_| None);
        };
        if written_end <= 0. {
            drop(writer);
            return outcome.map(|_| None);
        }
        writer.finish()?;
        let path = recorder::publish_unique_file(&tmp, folder, stem, ".mp4")
            .with_context(|| format!("Could not publish {}", tmp.display()))?;
        Ok(Some(Saved {
            path,
            seconds: written_end.round().max(1.) as u32,
            interrupted: outcome.err().map(|e| e.to_string()),
        }))
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn live_manual_with_simultaneous_highlight() {
        let folder = tempfile::tempdir().unwrap();
        let mut settings = Settings::default();
        settings.clip_mode = "video".into();
        settings.listen_mic = true;
        settings.exclude_mic_from_clips = false;
        settings.video_format = "av1".into();
        settings.video_resolution = "720p".into();
        settings.skip_unchanged_frames = true;
        settings.audio_clip_length = 5;
        settings.audio_clips_folder = folder.path().to_string_lossy().into_owned();
        let audio = Arc::new(AudioRecorder::new(Some(10.)));
        let video = VideoRecorder::new(audio.epoch(), &settings);
        video.sync(true, &settings);
        for _ in 0..100 {
            if !video.ring.lock().packets.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let session = Session::begin(
            video.clone(),
            audio.clone(),
            &settings,
            "Test".into(),
            false,
        )
        .unwrap();
        assert!(audio.manual_mic.load(Ordering::Acquire));
        let tone: Vec<_> = (0..2400)
            .map(|i| (i as f32 * 0.057596).sin() * 0.25)
            .collect();
        let mic = recorder::SourceKey::mic("");
        let mut highlight = None;
        for i in 0..210 {
            std::thread::sleep(Duration::from_millis(50));
            audio.feed(&mic, &tone, 1, 5., None);
            if i == 105 {
                let end = video.now_secs();
                highlight = video
                    .save_clip_window(&audio, &settings, end - 3., end, None, "", "Test")
                    .unwrap();
            }
        }
        let codec = video.diagnostics().codec;
        *session.stop.lock() = Some(video.now_secs());
        let result = session.worker.join().unwrap();
        assert!(!audio.manual_mic.load(Ordering::Acquire));
        let replay_active = video.is_running();
        video.stop();
        let saved = result.unwrap().unwrap();
        println!(
            "{codec}, {} s, {} bytes",
            saved.seconds,
            saved.path.metadata().unwrap().len()
        );
        assert!(saved.interrupted.is_none());
        assert!(saved.seconds >= 9);
        assert!(replay_active);
        let other = PathBuf::from(highlight.unwrap().0);
        assert_ne!(saved.path, other);
        for file in [saved.path, other] {
            assert_eq!(extract_video_thumbnail(&file, 160).unwrap().height, 90);
            let output = Command::new(
                Path::new(env!("CARGO_MANIFEST_DIR")).join("native/ffmpeg/ffmpeg.exe"),
            )
            .args(["-v", "error", "-i"])
            .arg(file)
            .args(["-map", "0:a:0", "-f", "s16le", "pipe:1"])
            .output()
            .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(output
                .stdout
                .chunks_exact(2)
                .any(|v| i16::from_le_bytes([v[0], v[1]]).unsigned_abs() > 500));
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and a hardware encoder"]
    fn live_manual_desktop_stops_without_waking_replay() {
        exercise_desktop(false);
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and a hardware encoder"]
    fn live_manual_game_highlight_while_desktop_continues() {
        exercise_desktop(true);
    }

    fn exercise_desktop(game: bool) {
        let folder = tempfile::tempdir().unwrap();
        let mut settings = Settings::default();
        settings.running = false;
        settings.game_only = true;
        settings.listen_mic = false;
        settings.outputs = Some(Vec::new());
        settings.video_format = "av1".into();
        settings.video_resolution = "720p".into();
        settings.video_fps = 30;
        settings.audio_clips_folder = folder.path().to_string_lossy().into_owned();
        let audio = Arc::new(AudioRecorder::new(Some(5.)));
        let video = VideoRecorder::new(audio.epoch(), &settings);
        let session =
            Session::begin(video.clone(), audio.clone(), &settings, String::new(), true).unwrap();
        for _ in 0..250 {
            if session.start.lock().is_some() || session.worker.is_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if session.start.lock().is_some() {
            if game {
                std::thread::sleep(Duration::from_secs(2));
                let boundary = video.now_secs();
                session.share_game_video(&video, true, 8.);
                std::thread::sleep(Duration::from_secs(4));
                assert!(
                    !video.is_running(),
                    "replay must not start a second encoder"
                );
                assert!(video.ring.lock().packets.front().unwrap().pts_secs >= boundary);
                let (clip, _) = video
                    .save_clip_window(&audio, &settings, 0., video.now_secs(), None, "", "Game")
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    extract_video_thumbnail(Path::new(&clip), 160)
                        .unwrap()
                        .height,
                    90
                );
                session.share_game_video(&video, false, 0.);
                video.ring.lock().clear();
                std::thread::sleep(Duration::from_secs(2));
            } else {
                std::thread::sleep(Duration::from_secs(8));
            }
        }
        let stop = Instant::now();
        *session.stop.lock() = Some(session.clock.elapsed().as_secs_f64());
        let saved = session.worker.join().unwrap().unwrap().unwrap();
        println!(
            "{} s, {} bytes, stop took {:?}",
            saved.seconds,
            saved.path.metadata().unwrap().len(),
            stop.elapsed()
        );
        assert!(saved.interrupted.is_none());
        assert!(saved.seconds >= 8);
        assert!(saved.path.starts_with(folder.path()));
        assert!(!video.is_running());
        assert!(video.ring.lock().packets.is_empty());
        assert_eq!(
            extract_video_thumbnail(&saved.path, 160).unwrap().height,
            90
        );
    }

    #[test]
    fn manual_recording_game_feed_starts_with_a_fresh_keyframe() {
        let target = Arc::new(Mutex::new(VideoRingBuffer::default()));
        let mut src = VideoRingBuffer::default();
        let gen = src.start_stream(VideoCodec::Av1, 320, 180, 30, 1000000, vec![], vec![]);
        src.game_feed = Some(GameFeed {
            target: target.clone(),
            start: 2.,
            offset: 10.,
            generation: None,
            keep: 30.,
        });
        for (pts_secs, is_keyframe) in [(1.9, true), (2.01, false), (2.1, true), (2.2, false)] {
            src.push(
                EncodedPacket {
                    pts_secs,
                    duration_secs: 0.1,
                    is_keyframe,
                    gen,
                    data: vec![1].into(),
                },
                5.,
            );
        }
        src.game_feed.as_ref().unwrap().extend_tail(2.5);
        src.game_feed = None;
        src.push(
            EncodedPacket {
                pts_secs: 3.,
                duration_secs: 0.1,
                is_keyframe: true,
                gen,
                data: vec![2].into(),
            },
            5.,
        );
        let replay = target.lock();
        assert_eq!(replay.packets.len(), 2);
        assert_eq!(replay.packets[0].pts_secs, 12.1);
        assert!(replay.packets[0].is_keyframe);
        assert!((replay.packets[1].duration_secs - 0.3).abs() < 1e-6);
        assert!(src.packets[2].data.shares(&replay.packets[0].data));
    }

    #[test]
    fn manual_recording_quick_stop_saves_buffered_frames() {
        check_recording(true);
    }

    #[test]
    fn manual_recording_uses_new_keyframe_and_leaves_replay_intact() {
        check_recording(false);
    }

    fn check_recording(quick: bool) {
        let _com = com_init_mta();
        ensure_mf_started();
        let folder = tempfile::tempdir().unwrap();
        let mut settings = Settings::default();
        settings.audio_clips_folder = folder.path().to_string_lossy().into_owned();
        settings.listen_mic = true;
        let audio = Arc::new(AudioRecorder::new(Some(5.)));
        let video = VideoRecorder::new(audio.epoch(), &settings);
        let mut enc = MfVideoEncoder::new_software_h264(320, 180, 30, 1_500_000).unwrap();
        let gen = video.ring.lock().start_stream(
            VideoCodec::H264,
            320,
            180,
            30,
            1_500_000,
            enc.sps_pps.clone(),
            enc.user_data.clone(),
        );
        let session = Session::begin(
            video.clone(),
            audio.clone(),
            &settings,
            "Example".into(),
            false,
        )
        .unwrap();
        let first = video.now_secs();
        let stop = AtomicBool::new(false);
        for n in 0..65 {
            let mut pixels = vec![128; 320 * 180 * 3 / 2];
            pixels[..320 * 180].fill(30 + n);
            let packets = enc
                .encode_frame(
                    Nv12Frame::CpuBuffer(pixels),
                    f64::from(n) / 30.,
                    1. / 30.,
                    &stop,
                )
                .unwrap();
            for (pts, duration_secs, is_keyframe, bytes, headers) in packets {
                let mut rb = video.ring.lock();
                if let Some(h) = headers {
                    rb.update_sps_pps(gen, h);
                }
                let packet = EncodedPacket {
                    pts_secs: first + pts,
                    duration_secs,
                    is_keyframe,
                    gen,
                    data: bytes.into(),
                };
                if rb.packets.is_empty() {
                    rb.push(
                        EncodedPacket {
                            pts_secs: first - 1.,
                            is_keyframe: true,
                            ..packet.clone()
                        },
                        5.,
                    );
                    rb.push(
                        EncodedPacket {
                            pts_secs: first - 0.1,
                            is_keyframe: false,
                            ..packet.clone()
                        },
                        5.,
                    );
                }
                rb.push(packet, 5.);
            }
        }
        enc.shutdown();
        if quick {
            *session.stop.lock() = Some(first + 0.15);
        } else {
            for _ in 0..150 {
                if session.start.lock().is_some() || session.worker.is_finished() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(*session.start.lock(), Some(first));
            *session.stop.lock() = Some(first + 1.5);
        }
        let saved = session.worker.join().unwrap().unwrap().unwrap();
        assert!(saved.interrupted.is_none());
        assert!(saved.path.starts_with(folder.path()));
        assert!(saved.path.is_file());
        if !quick {
            assert_eq!(
                crate::core::edit::trim_frame_count(&saved.path, 0., 1.),
                Some(30)
            );
        }
        assert_eq!(
            extract_video_thumbnail(&saved.path, 160).unwrap().height,
            90
        );
        assert!(video.ring.lock().packets.len() > 45);
        assert!(video.ring.lock().retain_since.is_none());
    }
}
