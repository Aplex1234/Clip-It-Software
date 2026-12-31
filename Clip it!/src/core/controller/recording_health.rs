use super::{config, winutil, Controller, HealthCheck, Settings};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Default)]
struct Incidents {
    recent: [Option<Instant>; 3],
    total: u64,
}

impl Incidents {
    pub(super) fn record(&mut self, now: Instant, count: u32) {
        self.total += u64::from(count);
        for _ in 0..count.min(3) {
            self.recent.rotate_left(1);
            self.recent[2] = Some(now);
        }
    }

    pub(super) fn repeating(&self, now: Instant) -> bool {
        self.recent[0].is_some_and(|at| now.duration_since(at) < Duration::from_secs(300))
    }
}

#[derive(Default)]
pub(super) struct Monitor {
    checks: u64,
    audio: Incidents,
    video: Incidents,
    last_restarts: u32,
    bad_video_checks: u32,
    missing_display_checks: u32,
    disk_job: Option<std::thread::JoinHandle<(PathBuf, Option<u64>)>>,
    disk_checked: Option<Instant>,
    low_space: Option<PathBuf>,
}

impl Controller {
    pub(super) fn check_recording(&mut self, slept: bool, restarted_audio: bool) {
        let s = self.settings_arc();
        let recording = s.running && !self.engine.is_gated();
        let video = recording && s.use_video_mode();
        // The manual writer has its own stream generation guard. Only freeze
        // recovery while a highlight still needs the old ring.
        self.check_display(slept, &s);
        let repair = !self.highlight_pending() && !self.has_live_prompt();
        let m = &mut self.recording_health;
        if !video || slept {
            m.bad_video_checks = 0;
        }
        if !recording || slept {
            return;
        }

        let now = Instant::now();
        if m.checks == 0 {
            log::info!("Recording checks active: 10s interval, clips drive space every 60s");
        }
        m.checks += 1;
        if restarted_audio {
            m.audio.record(now, 1);
        }
        m.check_space(now, &s);
        if !video {
            return;
        }

        let recorder = self
            .manual
            .as_ref()
            .map_or(&self.video_recorder, |session| &session.video);
        if self.protected_block.is_some() || recorder.capture_block().is_some() {
            m.bad_video_checks = 0;
            return;
        }
        let (stopped, unhealthy, restarts) = recorder.check_output(repair);
        m.video
            .record(now, restarts.saturating_sub(m.last_restarts));
        m.last_restarts = restarts;
        if stopped || unhealthy {
            m.bad_video_checks = m.bad_video_checks.saturating_add(1);
            if m.bad_video_checks == 1 {
                log::warn!("Recording check: video unavailable, monitoring recovery");
            }
            if stopped && repair {
                log::warn!("Recording check: restarting stopped video worker");
                m.video.record(now, 1);
                self.sync_video_recorder();
            }
        } else if std::mem::take(&mut m.bad_video_checks) > 0 {
            log::info!("Recording check: video capture recovered");
        }
    }
}

impl Controller {
    /// Nothing can record while a pinned display is unplugged, and game-only mode looks idle
    /// because no game is on that display. Say so once instead of leaving Home to explain it.
    pub(super) fn check_display(&mut self, slept: bool, s: &Settings) {
        let missing = !slept
            && s.running
            && s.use_video_mode()
            && !s.video_display_id.is_empty()
            && super::capture_monitor(s).is_none();
        let checks = &mut self.recording_health.missing_display_checks;
        *checks = if missing { checks.saturating_add(1) } else { 0 };
        // Two checks in a row ignore displays that blink during sleep or a mode change.
        if *checks == 2 {
            log::warn!("Recording check: chosen capture display is disconnected");
            self.show_or_defer_info(
                "Not recording: display disconnected",
                "Reconnect it or choose another in Video settings",
            );
        }
    }
}

impl Monitor {
    pub(super) fn check_space(&mut self, now: Instant, s: &Settings) {
        // Never scan the library or block the controller on a slow drive.
        if let Some(job) = &self.disk_job {
            if !job.is_finished() {
                return;
            }
            if let Ok((path, free)) = self.disk_job.take().unwrap().join() {
                let low = free.is_some_and(|bytes| bytes < 512 * 1024 * 1024);
                if low != self.low_space.is_some() {
                    log::info!("Recording check: clips drive low space = {low}, available bytes = {free:?}");
                }
                self.low_space = low.then_some(path);
            }
        }
        if self
            .disk_checked
            .is_some_and(|at| now.duration_since(at) < Duration::from_secs(60))
        {
            return;
        }
        self.disk_checked = Some(now);
        let path = config::audio_clips_folder(s);
        self.disk_job = std::thread::Builder::new()
            .name("clip-space".into())
            .spawn(move || {
                let free = winutil::disk_free_space_bytes(&path);
                (path, free)
            })
            .ok();
    }

    pub(super) fn warnings(&self, checks: &mut Vec<HealthCheck>, video: bool, s: &Settings) {
        let now = Instant::now();
        let video_error = checks
            .iter()
            .any(|c| c.key == "video" && c.ok == Some(false));
        let mut warn = |key, message: &str| {
            checks.push(HealthCheck {
                key,
                ok: Some(false),
                message: message.into(),
            })
        };
        if video && self.interrupted() && !video_error {
            warn(
                "capture",
                "Video recording is interrupted. Clip it! is trying to reconnect.",
            );
        } else if video && self.video.repeating(now) && self.bad_video_checks == 0 {
            warn(
                "capture",
                "Video recording has restarted several times. Some clips may have gaps.",
            );
        }
        if self.audio.repeating(now) {
            warn(
                "audio_restarts",
                if crate::core::version::STORE {
                    "Audio recording has restarted several times. Check your audio devices and allow the microphone for Clip it! in Windows Settings."
                } else {
                    "Audio recording has restarted several times. Check your audio devices."
                },
            );
        }
        if self
            .low_space
            .as_ref()
            .is_some_and(|path| *path == config::audio_clips_folder(s))
        {
            warn(
                "space",
                "Less than 512 MB free on your clips drive. Free up space to keep saving clips.",
            );
        }
    }

    pub(super) fn display_missing(&self) -> bool {
        self.missing_display_checks >= 2
    }

    pub(super) fn interrupted(&self) -> bool {
        self.bad_video_checks >= 2
    }

    pub(super) fn report(&self) -> String {
        format!("  Recording checks: {} (10s interval) | video restart attempts: {} | checks that restarted audio: {} | consecutive video failures: {}",
            self.checks, self.video.total, self.audio.total, self.bad_video_checks)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    pub(super) fn warnings_are_quiet_until_persistent_or_recurring() {
        let now = Instant::now();
        let s = Settings::default();
        let mut m = Monitor::default();
        let mut checks = Vec::new();
        m.bad_video_checks = 1;
        m.audio.record(now, 1);
        m.video.record(now, 1);
        m.warnings(&mut checks, true, &s);
        assert!(checks.is_empty());
        m.bad_video_checks = 2;
        m.warnings(&mut checks, true, &s);
        assert_eq!(checks.len(), 1);
        checks.clear();
        m.bad_video_checks = 0;
        m.warnings(&mut checks, true, &s);
        assert!(checks.is_empty());
        m.video.record(now, 2);
        m.audio.record(now, 2);
        m.warnings(&mut checks, true, &s);
        assert_eq!(checks.len(), 2);
        assert!(!m.video.repeating(now + Duration::from_secs(301)));
        assert!(m.report().contains("video restart attempts: 3"));
    }

    #[test]
    pub(super) fn space_warning_applies_only_to_the_checked_folder() {
        let mut s = Settings {
            audio_clips_folder: "first".into(),
            ..Settings::default()
        };
        let mut m = Monitor::default();
        m.low_space = Some(PathBuf::from("first"));
        let mut checks = Vec::new();
        m.warnings(&mut checks, false, &s);
        assert_eq!(checks[0].key, "space");
        s.audio_clips_folder = "second".into();
        checks.clear();
        m.warnings(&mut checks, false, &s);
        assert!(checks.is_empty());
    }
}
