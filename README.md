# Clip it!

**Automatic highlight & laugh clipper for Windows** with 100% offline AI sound detection, offline voice commands, hardware-accelerated video capture, and a built-in clip library & editor.

> **Platform:** Windows 10 / 11 (64-bit) · **Privacy:** 100% Local & Offline · **Updates:** Automatic built-in updater

---

## Download & Install

**[Download the latest version of Clip it!](https://github.com/Aplex1234/Clip-It-Software/releases/latest)**

1. Open the **[Latest Release](https://github.com/Aplex1234/Clip-It-Software/releases/latest)**.
2. Download **`ClipIt-Setup-*.exe`** (~76 MB, single-file installer with everything included).
3. Double-click the downloaded `.exe` to install and launch **Clip it!** automatically.
   - **No administrator password required:** installs cleanly to your user folder and adds a Start Menu shortcut (plus an optional Desktop shortcut).
   - **Windows SmartScreen note:** Because this is an independent build without a paid code-signing certificate, Windows may show *"Windows protected your PC."* Click **More info → Run anyway** to continue.

**Prefer not to install?** Download **`ClipIt-*-Portable.zip`** from the same release, extract the folder anywhere, and double-click `clip-it.exe`.

### Automatic Updates
**Clip it!** checks this repository automatically for new releases in the background. When an update is available, it downloads and verifies the file using SHA-256 checksums, then lets you click **Restart to Update** to upgrade cleanly while keeping all of your settings and saved clips. You can also check manually anytime in **Settings**.

---

## Features

### 1. Automatic Sound & Laugh Detection (100% Offline AI)
Clip it! listens locally to your microphone and/or desktop/voice-chat audio using an embedded **CED-Small AudioSet** neural network and automatically clips hype moments across **5 sound categories**:
- **Laughter** (laughs, giggles, chuckles, snickers)
- **Cheering** (cheers, whoops, applause)
- **Shouting** (shouts, yells, bellows)
- **Screaming** (screams of fright or excitement)
- **Gasp** (sharp inhales after a close call)

Smart controls included:
- **Fullscreen game detection** skips common browsers so fullscreen YouTube won't activate game-only recording (unless you explicitly add a browser as a game).
- **Per-game & Desktop profiles:** Customize which sounds trigger, which audio sources are watched, and sensitivity thresholds independently for each game or Desktop.
- **Guided calibration & thumbs-down feedback:** Calibrate thresholds to your voice and room, or click thumbs-down on a false trigger toast to nudge that sound's threshold higher automatically.
- **Overlapping clips & safe exports:** Overlapping moments are preserved cleanly, and quitting or restarting waits for pending exports to finish.

### 2. Offline Voice Commands
Powered by an embedded **Kroko-EN** streaming speech recognizer running completely offline on your CPU:
- **Save instantly:** Say **`"clip that"`** or **`"clip it"`**, or add your own custom clip phrases (like `"let's go"` or `"no way"`).
- **Hands-free cancel:** Say **`"don't clip"`**, **`"do not clip"`**, or **`"cancel clip"`** while a confirmation popup is up to dismiss it.
- Loads asynchronously in the background so startup is instant, and unloads automatically while idle to save RAM.

### 3. Hardware-Accelerated Video & Multi-Track Audio Capture
- **Rolling replay buffer:** Continuously buffers the last *N* seconds of screen video (DXGI Desktop Duplication + hardware H.264) and multi-source 48 kHz stereo audio (your mic + game/Discord outputs via WASAPI loopback).
- **Video or Audio-Only mode:** Record full-screen video (configurable monitor, resolution up to 1080p+, 30/60 FPS, bitrate, and cursor capture) or lightweight audio-only WAV clips.
- **Lookback + Forward capture:** Capture footage from *before* the moment plus extra seconds *after* it finishes.
- **Game-only recording:** Optionally record only while a configured game is focused on the selected display, automatically pausing when you tab out.

### 4. Built-In Clip Library & Non-Destructive Editor
Review, organize, and edit clips directly inside **Clip it!**:
- **Library search & filters:** Press **Ctrl+F** to search by title, app, or date, filter by **Game / App**, **Favorites**, or **Edited**, and sort by newest, largest, or smallest.
- **Inline Player:** Play clips directly from Home or Library with timeline scrubbing, volume control, and fullscreen playback.
- **Non-Destructive Editor:**
  - **Trim** start and end points
  - **Cut out** unwanted middle sections
  - **Resize / crop** video
  - **Add timed text overlays**
  - **Audio polish:** adjust clip volume, mute, or add fade-in / fade-out
  - **Save as a new copy** so your original clip is never overwritten
- **Organization:** Favorite clips with a heart (protected from accidental deletion) and click any clip title to rename it.

### 5. Manual Clipping, Notifications & System Tray
- **Hotkeys & Gamepad support:** Trigger a clip anytime with a customizable keyboard shortcut or controller button.
- **Live Toast Popups:** Compact corner notifications showing what triggered the clip, with quick confirm/cancel actions.
- **Custom Notification Sounds:** Choose from 8 built-in chimes or import your own `.wav`, `.mp3`, or `.flac` sound (up to 3 seconds).
- **Tray-first & lightweight:** Runs quietly in the Windows system tray with optional **Start with Windows**, near-zero idle CPU, and automatic memory cleanup.

---

## Performance Highlights

> **Reference Machine:** Windows 11 Pro · AMD Ryzen 5 5500 · 16 GB RAM · NVIDIA RTX 4060

| Metric | Clip it! |
| :--- | ---: |
| **Installer size** | **~76 MiB** *(~119 MiB installed)* |
| **Cold start to tray** | **~33 ms** |
| **Mix 30s stereo clip** | **15.4 ms** |
| **Hidden-in-tray UI CPU** | **0.00%** *(player auto-unloads)* |
| **Live 1080p30 video + AI in tray** | **1.52% total PC CPU** |
| **Paused in tray RAM** | **~11 MiB** |

---

## System Requirements

- **OS:** Windows 10 or Windows 11 (64-bit)
- **WebView2 Runtime:** Pre-installed on Windows 11 and modern Windows 10 (used for the built-in clip player & editor)
- **GPU (recommended for video clips):** Any DirectX 11 GPU with hardware H.264 encoding (NVIDIA, AMD, or Intel)
- **Audio:** Any Windows microphone and/or output device (WASAPI)

---

## Feedback & Bug Reports

Found a bug or have a feature suggestion? Open an issue on the **[Issues tab](https://github.com/Aplex1234/Clip-It-Software/issues)**.

---

## Credits

Inspired by [laugh-clipper](https://github.com/Bryson-he/laugh-clipper) by Bryson-he. Thanks for the original idea that sparked this project! **Clip it!** has since been completely rewritten from the ground up in Rust with new features, offline voice commands, video capture, and a built-in editor.
