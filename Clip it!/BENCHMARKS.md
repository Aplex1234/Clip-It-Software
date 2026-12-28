# Clip it! Benchmarks — Progress Log

> **Test Machine:** Windows 11 Pro (build 26300) · AMD Ryzen 5 5500 (6 cores / 12 threads) · 16 GiB RAM (15.87 GiB visible)  
> **App:** `Clip it!` (formerly *Laugh Clipper*)

---

## Snapshot: Python v0.1.0 → Rust v0.9.0 → Clip it! v2.8.0

| Category | Metric (Plain English) | Python v0.1.0 | Rust v0.9.0 | **Clip it! v2.8.0** | Change vs Python | Change vs Rust v0.9.0 |
| :--- | :--- | ---: | ---: | ---: | :--- | :--- |
| **App Size** | Total folder size | 208.29 MiB | 47.29 MiB | **122.43 MiB** | **-41.2%** (-85.9 MiB) | +75.1 MiB *(upgraded AI models)* |
| **App Size** | App executable (`clip-it.exe`) | 10.32 MiB | 9.42 MiB | **10.44 MiB** | ~Same | +1.02 MiB *(video + UI + updater)* |
| **App Size** | Total files shipped | 1,212 files | 24 files | **26 files** | **-97.9%** (47× fewer) | +2 files *(release notes)* |
| **Startup** | Cold start to responsive tray (median) | 474.97 ms | 43.50 ms | **32.36 ms** | **14.7× faster** | **1.34× faster** (-25.6%) |
| **Active RAM** | Sitting in tray, paused (Task Manager / WS) | 86.44 MiB | 63.64 MiB | **73.12 MiB** | **-15.4%** (-13.3 MiB) | +9.5 MiB |
| **Reserved RAM** | Sitting in tray, paused (Private Bytes) | 401.69 MiB | 85.46 MiB | **96.34 MiB** | **-76.0%** (-305.4 MiB) | +10.9 MiB |
| **Active RAM** | Main window open, paused (WS) | 116.17 MiB | 74.21 MiB | **85.37 MiB** | **-26.5%** (-30.8 MiB) | +11.2 MiB *(Library + buffer UI)* |
| **Reserved RAM** | Main window open, paused (Private Bytes) | 423.36 MiB | 95.75 MiB | **109.02 MiB** | **-74.2%** (-314.3 MiB) | +13.3 MiB |
| **Active RAM** | Live in tray + mic + AI models (WS) | 177.20 MiB *(win)* | 136.61 MiB *(KWS)* | **243.44 MiB** *(Kroko ASR)* | +66.2 MiB *(65.7M ASR)* | +106.8 MiB *(Kroko vs KWS)* |
| **Reserved RAM** | Live + mic + AI models (Private Bytes) | 477.34 MiB *(win)* | 153.66 MiB *(KWS)* | **259.89 MiB** *(Kroko ASR)* | **-45.6%** (-217.5 MiB) | +106.2 MiB *(Kroko vs KWS)* |
| **Active RAM** | Live + mic + AI + **1080p30 Video** (WS) | *(n/a)* | *(n/a)* | **300.89 MiB** | New feature | +57.5 MiB over audio+AI |
| **CPU (Idle)** | Paused in tray (% of whole PC) | 0.000% | 0.052% | **0.000%** | Tied (0%) | **Fixed** (down to 0%) |
| **CPU (Live)** | Live mic, audio-only (% of whole PC) | 0.104% | 0.052% *(2/6 spiked ~8.2%)* | **0.013%** *(0/6 spikes)* | **8× lower** | **4× lower & spike fixed** |
| **CPU (Video)** | Live mic + Kroko + **1080p30 Video** (% PC) | *(n/a)* | *(n/a)* | **0.546%** | New feature | Hardware NVIDIA H.264 |
| **Speed** | Mix 30s 2-source stereo clip (mean) | 27.685 ms | 20.718 ms | **21.056 ms** | **1.31× faster** | ~Same (+0.34 ms) |
| **Speed** | Generate notification chime + WAV (uncached) | 3.744 ms | 3.306 ms | **3.006 ms** | **1.25× faster** | **1.10× faster** |
| **Speed** | Check 1s audio for laughter (CED-Mini mean) | 6.152 ms | 4.857 ms | **8.309 ms** | +2.16 ms *(21.6 MiB CED)* | +3.45 ms *(fuller CED)* |
| **Speed** | Voice command chunk (50ms mean / median) | 0.865 ms *(KWS)* | 0.823 ms *(KWS)* | **1.548 ms** *(0.046 ms med, Kroko)* | +0.68 ms *(full ASR)* | +0.73 ms *(full ASR)* |

> **Plain-English RAM Guide:**
> - **Active RAM (Working Set):** Physical RAM the app is actively using right now (what Windows Task Manager shows).
> - **Reserved RAM (Private Bytes):** Total private memory the app claimed from Windows up front (including pages Windows hasn't loaded into physical RAM yet).

---

## 1. App Folder Size Breakdown

### Python v0.1.0 (`dist/LaughClipper/` — 208.29 MiB, 1,212 files)
| Component | Files | Size (MiB) |
| :--- | ---: | ---: |
| PySide6 / Qt / Shiboken | 150 | 94.42 |
| NumPy | 947 | 40.04 |
| sherpa-onnx / ONNX Runtime | 30 | 30.97 |
| Python runtime & DLLs | 26 | 16.57 |
| AI Models (`ced/` + `kws/`) | 8 | 15.23 |
| `LaughClipper.exe` (PyInstaller bootloader) | 1 | 10.32 |
| SoundCard / CFFI + other assets | 50 | 0.75 |

### Rust v0.9.0 (`dist-rust/LaughClipper/` — 47.29 MiB, 24 files)
| Component | Files | Size (MiB) |
| :--- | ---: | ---: |
| `onnxruntime.dll` | 1 | 16.97 |
| AI Models (`ced/` + `kws/`) | 8 | 15.23 |
| `LaughClipper.exe` (entire Rust app + UI) | 1 | 9.42 |
| `sherpa-onnx-c-api.dll` | 1 | 5.59 |
| `assets/` + `release-notes/` | 13 | 0.08 |

### Clip it! v2.8.0 (`dist-rust/ClipIt/` — 122.43 MiB, 26 files)
| Component | Files | Size (MiB) |
| :--- | ---: | ---: |
| AI Models — Kroko-EN Streaming ASR (`models/asr/`) | 4 | 67.77 |
| AI Models — CED-Mini Audio Tagger (`models/ced/`) | 2 | 21.59 |
| `onnxruntime.dll` | 1 | 16.97 |
| `clip-it.exe` (app + redesigned UI + DXGI video + updater) | 1 | 10.44 |
| `sherpa-onnx-c-api.dll` | 1 | 5.59 |
| `assets/` + `release-notes/` | 17 | 0.07 |

*Note: Nearly all of the +75.1 MiB disk growth vs v0.9.0 comes from bundling the 65.7M Kroko-EN streaming speech recognizer (67.77 MiB) and 21.58 MiB CED-Mini model for offline voice/sound accuracy. The Rust app executable itself only grew by 1.02 MiB.*

---

## 2. Startup Time (7 Fresh Launches Each)

| Milestone | Python v0.1.0 Median (Min–Max) | Rust v0.9.0 Median (Min–Max) | **Clip it! v2.8.0 Median (Min–Max)** |
| :--- | ---: | ---: | ---: |
| Packaged EXE (`--minimized`) to responsive tray | 474.97 ms (465.87–492.15 ms) | 43.50 ms (40.42–62.58 ms) | **32.36 ms** (27.91–53.84 ms) |
| Load CED-Mini classifier | 119.48 ms | ~121–124 ms *(299.87 ms 1st DLL)* | **158.58 ms** *(incl. initial DLL load)* |
| Load Voice model | 875.47 ms *(Zipformer-KWS)* | ~801–983 ms *(Zipformer-KWS)* | **2,955.25 ms** *(Kroko-EN ASR, background)* |

*v2.8.0 startup trials (ms): 53.84, 27.91, 30.12, 32.36, 28.55, 32.60, 33.29. Voice model loading happens asynchronously on a background thread so it never delays app startup.*

---

## 3. Memory Usage Details (Medians of 3 Independent Processes)

### Python v0.1.0
| Stage | Active RAM / WS (MiB) | Reserved RAM / Private (MiB) |
| :--- | ---: | ---: |
| Python + Qt only | 44.88 | 21.71 |
| Packaged app in tray (paused) | 86.44 | 401.69 |
| Studio settings window open | 116.17 | 423.36 |
| + CED-Mini model | 154.14 | 454.15 |
| + Zipformer-KWS model | 177.20 | 477.34 |
| + 45s 2-source audio buffer | 195.89 | 495.57 |

### Rust v0.9.0
| Stage | Active RAM / WS (MiB) | Reserved RAM / Private (MiB) |
| :--- | ---: | ---: |
| Packaged app in tray (paused) | 63.64 | 85.46 |
| Packaged main window open (paused) | 74.21 | 95.75 |
| Packaged tray + live mic + CED-Mini + KWS | 136.61 | 153.66 |
| Headless Rust core (no UI) | 7.36 | 1.38 |
| + CED-Mini model (headless) | 45.65 | 30.92 |
| + Zipformer-KWS model (headless) | 68.77 | 53.62 |
| + 45s 2-source audio buffer (headless) | 84.85 | 70.30 |

### Clip it! v2.8.0 (Current)
| Stage | Active RAM / WS (MiB) | Reserved RAM / Private (MiB) |
| :--- | ---: | ---: |
| Packaged app in tray (paused) | **73.12** *(73.08, 73.12, 73.14)* | **96.34** *(95.73, 96.34, 97.32)* |
| Packaged main window open (paused) | **85.37** *(85.25, 85.37, 85.56)* | **109.02** *(108.38, 109.02, 109.10)* |
| Packaged tray + mic + CED-Mini + Kroko ASR (audio) | **243.44** *(243.10, 243.44, 251.10)* | **259.89** *(259.14, 259.89, 267.30)* |
| Packaged tray + mic + AI + **1080p30 Video** | **300.89** *(288.36, 300.89, 307.48)* | **385.26** *(367.34, 385.26, 391.46)* |
| Headless Rust core (no UI) | 7.55 | 1.34 |
| + CED-Mini model (headless) | 58.39 *(+50.83)* | 43.34 *(+42.00)* |
| + Kroko-EN ASR model (headless) | 176.21 *(+117.82)* | 158.90 *(+115.55)* |
| + 45s 2-source audio buffer (headless) | 189.88 *(+13.68)* | 173.06 *(+14.16)* |

---

## 4. Microbenchmarks (Warm Paths)

| Operation | Python v0.1.0 Mean (P95) | Rust v0.9.0 Mean (P95) | **Clip it! v2.8.0 Mean (P95)** |
| :--- | ---: | ---: | ---: |
| CED-Mini classify 1s window (100 runs) | 6.152 ms (6.333 ms) | 4.857 ms (5.082 ms) | **8.309 ms** (8.788 ms) |
| Voice `feed()` 50ms chunk (2,325 calls) | 0.865 ms (5.546 ms) | 0.823 ms (5.704 ms) | **1.548 ms** (0.075 ms P95; 0.046 ms med) |
| Mix 30s 2-source stereo clip (50 runs) | 27.685 ms (30.219 ms) | 20.718 ms (21.677 ms) | **21.056 ms** (23.304 ms) |
| Uncached chime render + WAV (100 runs) | 3.744 ms (3.837 ms) | 3.306 ms (3.551 ms) | **3.006 ms** (3.201 ms) |

*Kroko-EN ASR processes frames in batched encoder windows (~40 ms spikes when a full window decodes, 0.046 ms median otherwise) and recognized `"clip that"`, `"don't clip"`, `"let's go"`, and `"no way"` across all bundled fixtures.*

---

## 5. Runtime CPU (5-Second Intervals, 12-Thread Host)

| Condition | Python v0.1.0 Median | Rust v0.9.0 Median | **Clip it! v2.8.0 Median (Range)** |
| :--- | ---: | ---: | ---: |
| Paused in tray (3 × 5s) | 0.000% | 0.052% | **0.000%** (0.000%–0.000%) |
| Live mic, audio-only (6 × 5s) | 0.104% | 0.052% *(2/6 spiked 8.10–8.23%)* | **0.013%** (0.000%–0.052%, **0 spikes**) |
| Live mic + Kroko ASR + **1080p30 NVIDIA H.264 Video** (3 × 5s) | *(n/a)* | *(n/a)* | **0.546%** (0.494%–0.572%) |

---

## Milestone Tracking

| Date | Milestone / Version | Folder Size | Startup (Tray) | Active RAM (Tray) | Active RAM (Window) | Live CPU (Audio) | 30s Mix | Notes |
| :--- | :--- | ---: | ---: | ---: | ---: | ---: | ---: | :--- |
| 2026-12-10 | Python v0.1.0 baseline | 208.29 MiB | 474.97 ms | 86.44 MiB | 116.17 MiB | 0.104% | 27.69 ms | PySide6 + NumPy + PyInstaller |
| 2026-12-10 | Rust v0.9.0 rewrite | 47.29 MiB | 43.50 ms | 63.64 MiB | 74.21 MiB | 0.052%* | 20.72 ms | Pure Rust + egui + WASAPI (*2/6 trials spiked to ~8.2%) |
| 2026-12-11 | **Clip it! v2.8.0** | **122.43 MiB** | **32.36 ms** | **73.12 MiB** | **85.37 MiB** | **0.013%** | **21.06 ms** | Redesigned UI, Kroko-EN ASR, 1080p30 NVENC video (0.55% CPU), auto-updater, 0 CPU spikes |
| 2026-12-11 | **Clip it! v2.9.0** | **118.43 MiB** *(6.44 MiB exe)* | **33.31 ms** | **10.89 MiB** *(11.45 MiB waiting)* | **80.28 MiB** | **0.013%** | **13.95 ms** | -38% exe size, -85% tray RAM, -38% live video RAM (187 MiB), 1.5× faster clip mix, lazy AI unload |
| 2026-12-11 | **Clip it! v2.15.0** | **119.34 MiB** *(7.35 MiB exe, 75.94 MiB installer)* | — | — | **314.30 MiB** *(live window)* | **0.260%** *(live window)* | **15.44 ms** | Built-in player & video/audio editor, per-game profiles, custom cues, favorites, overlapping clips, 1.86× faster voice chunk mean (0.834 ms) |
| 2026-12-11 | **Clip it! v2.15.1** | **119.34 MiB** *(7.35 MiB exe)* | — | — | **47.9 MiB** *(1080p30 NVENC headless)* | **0.260%** *(10× lower unfocused UI)* | **15.44 ms** | Fixed MFT/NVENC shutdown leak (15/15 restarts flat ~48 MiB / 0.6 MiB stopped, 0 leaked threads), lowered unfocused UI redraws |
| 2026-12-11 | **Clip it! v2.15.2** | **119.34 MiB** *(7.35 MiB exe, 75.94 MiB installer)* | — | **0.00% UI thread** | **364.9 MiB** *(always-on 1080p30+AI)* | **1.52%** *(all-in 1080p30+mic+out+AI)* | **15.44 ms** | Fixed Windows hidden-window `ControlFlow::Poll` 100%-core spin (11% → 1.52% total CPU), auto-close WebView2 player in tray (-122 MiB) |
| 2026-12-14 | **Clip it! v2.21.0** | **139.55 MiB** *(7.78 MiB exe, +19.6 MiB FFmpeg)* | — | — | **446.5 MiB** *(live 1080p AV1+AI)* | **0.521%** *(live all-in)* | **16.70 ms** | Pre-overhaul baseline: bundled FFmpeg editor, 6-min lookback, high-FPS capture, multi-format video |
| 2026-12-14 | **Clip it! v2.23.0** | — | — | **21–26 MiB** *(paused)* / **70–107 MiB** *(1080p30)* / **93–99 MiB** *(1080p60)* | — | **0.44%–0.75%** *(1080p60 tray)* | — | Major performance overhaul: silence-gated voice AI, shared `Arc<Settings>`, GPU capture optimizations, cached Library & storage worker |
| 2026-12-16 | **Clip it! v2.26.0 (Dev)** | — | — | **72.3 MB** *(Light voice, laughs off)* / **~110 MB** *(Light voice + laughs on)* | — | **0%** *(Task Manager, 6.0% GPU)* | — | Labs **Light voice mode** (3.3M Keyword Spotter vs 65.7M full ASR): **-84% RAM vs v2.21**, inside NVIDIA ShadowPlay's range while keeping live voice clipping |
| 2026-12-27 | **Clip it! v2.40.0** | — | **38 ms** | **41 MiB** *(1080p60, 30 s)* / **452 MiB** *(busy 6 min)* | **53 MiB** *(recording)* / **74 MiB** *(new look)* | — | — | Lossless sound packing in the replay buffer: -22% RAM at 6 minutes, -23% in the tray vs v2.35. Excluded mic no longer buffered. New look is a Labs option |

---

## 6. Current Release Benchmark: Clip it! v2.15.0 (2026-12-11)

> **Test Machine:** Windows 11 Pro (build 26300) · AMD Ryzen 5 5500 (6 cores / 12 threads) · 15.87 GiB RAM · NVIDIA GeForce RTX 4060  
> **Build:** `--release` (`opt-level = "s"`, `lto = "fat"`, `codegen-units = 1`, `strip = true`)

### Packaged Size Breakdown (`dist-rust/ClipIt/` — 119.34 MiB, 34 files)
| Component | Files | Size (MiB) |
| :--- | ---: | ---: |
| AI Models — Kroko-EN Streaming ASR (`models/asr/`) | 4 | 67.76 |
| AI Models — CED-Small Audio Tagger (`models/ced/`) | 2 | 21.59 |
| `onnxruntime.dll` | 1 | 16.97 |
| `clip-it.exe` (entire Rust app + UI + DXGI video + WebView2 editor + updater) | 1 | 7.35 |
| `sherpa-onnx-c-api.dll` | 1 | 5.59 |
| `assets/` + `release-notes/` + `update-feed.json` | 25 | 0.07 |
| **Single-file Windows Installer (`ClipIt-Setup-2.15.0.exe`, LZMA2/max)** | **1** | **75.94** |

### Headless Core Memory & Model Load Times
| Stage | Load Time | Active RAM / WS (MiB) | Reserved RAM / Private (MiB) |
| :--- | ---: | ---: | ---: |
| Headless Rust core (no UI) | — | 7.56 | 1.32 |
| + CED-Small audio classifier (incl. initial DLL load) | 159.83 ms | 58.39 *(+50.83)* | 43.36 *(+42.04)* |
| + Kroko-EN Streaming ASR (loads asynchronously) | 3,077.99 ms | 175.73 *(+117.33)* | 159.41 *(+116.06)* |
| + 45s 2-source stereo 48 kHz audio buffer | — | 213.87 *(+38.14)* | 208.64 *(+49.22)* |

### Microbenchmarks (Warm Paths, Release Build)
| Operation | Mean | Median | P95 | Comparison vs Python v0.1.0 |
| :--- | ---: | ---: | ---: | :--- |
| CED-Small classify 1s window (100 runs) | **8.621 ms** | 8.524 ms | 9.477 ms | Upgraded 21.6 MiB CED model |
| Voice `feed()` 50ms chunk (2,325 calls, Kroko-EN) | **0.834 ms** | **0.043 ms** | **0.072 ms** | **1.86× faster** than v2.8.0 (full ASR at KWS speed) |
| Mix 30s 2-source stereo clip (50 runs) | **15.443 ms** | 14.839 ms | 19.585 ms | **1.79× faster** than Python (27.69 ms) |
| Uncached chime render + WAV (100 runs) | **3.709 ms** | 3.619 ms | 4.693 ms | ~Same (cached instantaneously after first play) |

### Live App Session Snapshot (Main Window Open, 3 × 5-Second Intervals)
| Metric | Median | Range |
| :--- | ---: | ---: |
| Whole-PC CPU usage (12-thread host) | **0.260%** | 0.052%–1.562% |
| Active RAM (Working Set) | **314.30 MiB** | 314.30–314.31 MiB |

---

## 7. v2.26.0 Benchmark — Light Voice Mode (2026-12-16)

> **Build:** `Clip it! Dev` v2.26.0 (Labs **Light voice mode** enabled)  
> **Observed in Windows Task Manager:** Active video recording + offline `"Clip that"` voice commands

### Live Task Manager Snapshot (`Clip it! Dev` v2.26.0)
| Mode | Active RAM (Task Manager) | CPU | Disk / Net | GPU | Change vs v2.21.0 (446.5 MiB) |
| :--- | ---: | ---: | ---: | ---: | :--- |
| **Light voice mode (laugh/sound detection OFF)** | **72.3 MB** | **0%** | 0 MB/s · 0 Mbps | **6.0%** | **-83.8%** (-374 MB) |
| **Light voice mode + laugh/sound detection ON** | **~110 MB** | **<1%** | 0 MB/s · 0 Mbps | **~6%** | **-75.4%** (-337 MB) |

### Progression: Clip it! Before vs. v2.26.0
| Version / Mode | Typical Active RAM | Notes |
| :--- | ---: | :--- |
| Clip it! v2.8.0 (first video build) | 300.9 MiB | Live 1080p30 + Kroko ASR + CED |
| Clip it! v2.15.2 | 364.9 MiB | Always-on 1080p30 + full AI |
| Clip it! v2.21.0 (pre-overhaul) | 315–446.5 MiB | Live 1080p AV1 + full AI, unoptimized |
| Clip it! v2.23.0 (tray, 1080p30 / 1080p60) | 70–107 MiB / 93–99 MiB | Post-overhaul tray capture (0.44%–0.75% CPU) |
| **Clip it! v2.26.0 — Light voice + Laugh AI ON** | **~110 MB** | Live video + offline voice commands + laugh detection |
| **Clip it! v2.26.0 — Light voice, Laugh AI OFF** | **72.3 MB** | Live video + offline voice commands (**0% CPU**; less than half of Windows Search at 159.7 MB) |

### Competitor Context (Reported Community Ranges)
| App | Typical Active RAM | Notes |
| :--- | ---: | :--- |
| **Clip it! v2.26.0 (Light voice, laughs off)** | **72.3 MB** | Any GPU · Live video + offline `"Clip that"` AI + Library & Editor |
| NVIDIA ShadowPlay | 50–150 MB | NVIDIA GPUs only · Driver-level hotkey recording (no voice AI, no editor) |
| **Clip it! v2.26.0 (Light voice + laughs on)** | **~110 MB** | Any GPU · Live video + offline voice AI + laugh AI + Library & Editor |
| Outplayed (Overwolf) | 300–700 MB | Chromium / Overwolf client |
| SteelSeries Moments (GG) | 400–800 MB | Bundled inside SteelSeries GG suite |
| Medal.tv | 400–1,000+ MB | Electron UI + `MedalEncoder` |

---

## 8. v2.35 vs v2.40, and the 6-minute buffer (2026-12-27)

> **Build:** `--release` with the isolated test profile. 1080p60 H.264 at 8 Mbps, mic plus PC audio, sound and voice detection off, NVIDIA encoder. Memory is private working set (active) and private bytes (reserved), in MiB.

### Everyday use, 30-second buffer
v2.35 is the median of three runs, the others the average of two.

| Metric | v2.35 | Now | Now, new look |
| :--- | ---: | ---: | ---: |
| Active / reserved RAM, tray | 53 / 217 | **41 / 199** | 41 / 197 |
| Active / reserved RAM, window open | 65 / 227 | **53 / 210** | 74 / 236 |
| CPU, whole PC, tray / window | 0.2% / 0.5% | 0.2% / 0.6% | 0.2% / 0.7% |
| GPU 3D, window open | 1.0% | 1.0% | 1.5% |
| Video memory, window open | 65 | 65 | 73 |
| Start to tray | 33 ms | 38 ms | 42 ms |
| Save a 30 s clip | 0.12 s | 0.14 s | 0.16 s |

### Full replay buffer, in the tray
| Active RAM | v2.35 | Before sound packing | Now |
| :--- | ---: | ---: | ---: |
| 30 s, busy screen | 72 | 69 | **57** |
| 6 min, busy screen | 583 | 584 | **452** |
| 6 min, still screen | not run | 263 | **113** |
| Save a 6 min clip | 1.8 s | 1.4 s | 1.5 s |

- "Busy" is constantly moving noise, the worst case: the encoder went to about 9.6 Mbps. GPU encode was 9% in every run and CPU stayed under 1% of the whole PC.
- Almost no sound was playing, which packs to nearly nothing. On eight real clips (229 s) sound packed to 38% of its size and came back identical, so expect roughly 480 to 505 with game sound (estimate, not measured).
- Saving a full 6-minute clip briefly needs about 260 to 500 more, depending on how fast the disk takes it. This was already so in v2.35 (about 300).
- Long-buffer figures are one to four runs each.

### How much RAM does a longer buffer use?
Active RAM while a 6-minute buffer fills, so the earlier rows approximate shorter buffers.

| Buffered so far | Before, busy screen | Now, busy screen | Now, still screen |
| :--- | ---: | ---: | ---: |
| 1 min | 108 | 87 | 34 |
| 2 min | 202 | 160 | 48 |
| 3 min | 296 | 231 | 63 |
| 4 min | 390 | 303 | 78 |
| 5 min | 482 | 374 | 92 |
| 6 min, full | 584 | **452** | **113** |
| 6 min, full (reserved RAM) | 750 | 618 | 273 |

**In plain English:** a full 6-minute buffer uses about 110 MB on a still screen and 450 MB on a very busy one, recording 1080p at 60 FPS with sound and voice detection off. Game sound can add up to about 50 MB (estimated). CPU stays under 1%, GPU video encoding is about 9%, and the buffer is not written to the drive unless the Recording setting below is on.

### Paused in the tray (medians of three)
| | v2.35 | Before sound packing |
| :--- | ---: | ---: |
| Active / reserved RAM | 12 / 89 | 11 / 83 |
| CPU and GPU | 0% | 0% |

### With detection on (30 s buffer, busy screen, tray, one run each)
| | Active / reserved RAM | CPU, whole PC |
| :--- | ---: | ---: |
| Sound detection + Light voice mode | 105 / 351 | 0.4% |
| Sound detection + normal voice commands | 165 / 345 | 0.8% |

Default 8 Mbps, `dev-fast` build. Someone may have been talking during these runs, which wakes the voice model.

## 9. Clip it! vs Medal (2026-12-27)

> **Setup:** same PC (Windows 11, Ryzen 5 5500, RTX 4060, 16 GB), one after the other, one run each. Both in the tray, set to 1080p60 H.264 at 10 Mbps with mic and PC audio, same constantly moving test picture, almost no sound playing, voice and sound detection off. Clip it! is a v2.40 build from before release. Medal is all 8 of its processes added together.

| Metric | Clip it!, 30 s | Medal, 30 s | Clip it!, 6 min | Medal, 6 min |
| :--- | ---: | ---: | ---: | ---: |
| Active RAM (MiB) | **58** | 548 | 466 | **292** |
| Reserved RAM (MiB) | **220** | 986 | **630** | 956 |
| CPU, whole PC | **0.3%** | 1.0% | **0.7%** | 0.9% |
| GPU 3D | **0.4%** | 12.4% | **0.4%** | 16.3% |
| GPU video encoder | **8.9%** | 11.0% | **9.0%** | 10.9% |
| Video memory (MiB) | **59** | 276 | **59** | 278 |
| Written to the drive while buffering | 0 | 0 | **0** | 6.8 GB per hour |

**With Clip it! features on, 30-second buffer:**

| | Active RAM (MiB) | CPU, whole PC |
| :--- | ---: | ---: |
| Clip it!, recording only | 58 | 0.3% |
| Clip it!, sound detection + Light voice mode | 105 | 0.4% |
| Clip it!, sound detection + normal voice commands | 165 | 0.8% |
| Medal, recording | 548 | 1.0% |

The two runs with features on used 8 Mbps instead of 10 and a `dev-fast` build.

**6-minute buffer with "Keep long buffers on your drive" on (Settings > Recording, off by default):**

| | Clip it!, switch on | Clip it!, normal | Medal |
| :--- | ---: | ---: | ---: |
| Active RAM (MiB) | **66** | 466 | 292 |
| Reserved RAM (MiB) | **230** | 630 | 956 |
| CPU, whole PC | **0.4%** | 0.7% | 0.9% |
| Written to the drive while buffering | 4.7 GB per hour | **0** | 6.8 GB per hour |

One run, `dev-fast` build, same scene and settings. RAM peaked at 89 after the first minute, then stayed at 60 to 68. Saving the full 6-minute clip took 1.7 s and peaked at 204 active. AV1 with sound detection and normal voice commands on, 90-second buffer: 146 active, 2.6 GB per hour.

- At 6 minutes Medal keeps its buffer on the drive instead of in RAM, so its active RAM is lower than Clip it! at default settings. Only claim less RAM than Medal at 6 minutes when saying that switch is on and that it writes to the drive.
- Medal's recorder process alone used 249 active at 30 s and 141 at 6 min.
- Medal's settings were chosen in its own settings page. Its real codec and bitrate could not be confirmed from its logs.
- Game sound can add up to about 50 to Clip it! at 6 minutes (estimate).
