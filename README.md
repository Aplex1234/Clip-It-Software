<div align="center">

<img src="Clip%20it!/assets/icon.png" width="80" height="80" alt="Clip it! app icon">

# Clip it!

**Lightweight instant replay and voice clipper for Windows**

<a href="https://github.com/Aplex1234/Clip-It-Software/releases/download/v2.36.1/ClipIt-Setup-2.36.1.exe"><img width="320" alt="Download Clip it! for Windows" src="https://img.shields.io/badge/Download%20for%20Windows-ffb787?style=for-the-badge&amp;logo=data%3Aimage%2Fsvg%2Bxml%3Bbase64%2CPHN2ZyB4bWxucz0iaHR0cDovL3d3dy53My5vcmcvMjAwMC9zdmciIHZpZXdCb3g9IjAgMCAyNCAyNCIgZmlsbD0iIzE4MTgxYiI%2BPHBhdGggZD0iTTIgMmg5LjV2OS41SDJ6TTEyLjUgMkgyMnY5LjVoLTkuNXpNMiAxMi41aDkuNVYyMkgyek0xMi41IDEyLjVIMjJWMjJoLTkuNXoiLz48L3N2Zz4%3D"></a>

<p><sub>Free, no account needed · <a href="https://github.com/Aplex1234/Clip-It-Software/releases/latest">Release notes and older versions</a></sub></p>

<p>
  <a href="https://github.com/Aplex1234/Clip-It-Software/releases"><img alt="Total downloads" src="https://img.shields.io/github/downloads/Aplex1234/Clip-It-Software/total?style=flat-square&amp;labelColor=18181b&amp;color=ffb787&amp;label=Downloads"></a>
  <a href="https://github.com/Aplex1234/Clip-It-Software/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/Aplex1234/Clip-It-Software?style=flat-square&amp;labelColor=18181b&amp;color=ffb787&amp;label=Release"></a>
  <a href="https://github.com/Aplex1234/Clip-It-Software/releases/latest"><img alt="Platform: Windows 10 and 11" src="https://img.shields.io/badge/Platform-Windows%2010%20%26%2011-52525b?style=flat-square&amp;labelColor=18181b&amp;color=52525b&amp;label=Platform"></a>
  <a href="LICENSE"><img alt="MIT License" src="https://img.shields.io/github/license/Aplex1234/Clip-It-Software?style=flat-square&amp;labelColor=18181b&amp;color=52525b&amp;label=License"></a>
  <a href="https://rustyard.store/apps/clip-it/"><img alt="Listed on Rustyard" src="https://rustyard.store/badge.svg"></a>
</p>

[Features](#why-clip-it) · [Performance tests](#performance-tests-low-cpu--low-ram) · [Troubleshooting](#troubleshooting) · [Build from source](#build-from-source) · [Report a bug](https://github.com/Aplex1234/Clip-It-Software/issues) · [llms.txt](llms.txt)

</div>

**Clip it!** is a free, open-source **Windows instant replay buffer and game clipper** built in native **Rust**. It is a fast, low-CPU, low-RAM alternative to NVIDIA ShadowPlay, Medal.tv, and OBS Replay Buffer, with **no OBS, no account, and no cloud uploads**.

Save the **last 30 seconds** (or any custom duration) of your game or desktop after a moment happens: press **F9**, say **"clip that"** with built-in **offline voice commands**, or let Clip it! **automatically clip laughs and hype reactions**. Review, trim, and paste clips straight into Discord or chat without leaving the app.

## Clip it! in 60 seconds

https://github.com/user-attachments/assets/1f8c4f50-d0e9-4f6b-869d-27b31e310528

## Why Clip it?

- **Always-on instant replay buffer + full recording:** Continuously buffers recent gameplay using Windows Desktop Duplication and hardware H.264 GPU encoding (NVIDIA, AMD, or Intel) with multi-source audio (mic, game, and Discord/voice chat via WASAPI loopback). You can also start and stop manual full-length recordings anytime while still saving highlights.
- **Hands-free offline voice commands ("clip that"):** Built-in local speech recognition works like a wake word on your PC — say **"clip that"**, **"clip it"**, **"save a clip"**, **"screenshot this"**, or your own custom phrases. Phrase boosting helps commands trigger reliably over game audio and at lower mic volume.
- **Automatic laugh & reaction detection:** Local audio detection catches laughter, cheering, shouting, screaming, and gasping automatically — no third-party bridge or Medal/OBS setup required.
- **Low CPU and low RAM:** Written in native Rust and designed to stay out of your way in the Windows system tray — under **1% CPU** during 1080p60 recording. In the tray with a 30-second buffer it uses about **58 MB of RAM** with sound detection and voice commands off, **105 MB** with sound detection and Light voice mode on, and **165 MB** with sound detection and normal voice commands on. A full 6-minute buffer uses about 110 MB on a still screen and 450 MB on a very busy one, and isn't written to your drive unless you turn on "Keep long buffers on your drive" in Settings > Recording.
- **Built-in clip library, editor & quick sharing:** Search clips, trim, cut out middle sections, crop, add timed text, fade audio, edit screenshots, or choose **Copy clip** and press **Ctrl+V** to paste directly into a chat or folder.
- **100% local & private:** Free Windows desktop app with no login, no ads, and no telemetry. Voice recognition and sound detection run entirely offline on your PC.

## Save your first clip

1. Open the [latest release](https://github.com/Aplex1234/Clip-It-Software/releases/latest) and download **`ClipIt-Setup-<version>.exe`** under **Assets**. Run the installer — it installs cleanly for your Windows account with no admin password required.
2. Choose your display and microphone. In **Settings > Recording**, set how much time to keep before and after a trigger (for example, 30 seconds before and 5 seconds after).
3. Check that Home shows **Ready to clip**. Play for a few seconds, then press **F9**, say **"clip that"**, or click **Save clip**.
4. Open **Library** to play it back and verify your game and mic audio before a longer session.

Clip it! keeps a rolling replay buffer while capture is active. A trigger saves the recent footage plus any extra time you chose after the moment. If capture just started, the clip can only go back that far.

![Clip it! Home screen — lightweight Windows instant replay buffer and game clipper showing Apex Legends, EA SPORTS FC 26, and Roblox clips](docs/screenshots/home.png)

## Choose what saves a moment

| When you want to... | What to do |
| --- | --- |
| Save the last 30 seconds on demand | Press **F9** by default. Change the hotkey or assign a controller/gamepad button in **Settings > Shortcuts**. |
| Keep both hands on the controls | Enable **Voice commands**. Say **"clip that"**, **"clip it"** or **"save a clip"**, or add your own custom phrases. Say **"don't clip"** or **"cancel clip"** to dismiss a popup. |
| Catch a funny reaction automatically | In **Detection**, enable laughter, cheering, shouting, screaming or gasping, and tune sensitivity per sound or per game. |
| Save a screenshot hands-free | Enable screenshots in **Voice commands** and say **"screenshot this"**, or assign a shortcut. Find it under **Library > Screenshots**. |
| Record a full session | Start and stop a manual recording from **Home**, the system tray, or a shortcut (or choose **Record desktop** even while paused or waiting for a game). |
| Record only during games | Turn on **Game-Only** and choose your games. Capture pauses automatically when you switch away. |

![Clip it! offline voice commands settings — say "clip that", "screenshot this", or "don't clip" locally on your PC](docs/screenshots/voice-commands.png)

**What triggers a clip and what you hear in it are separate.** By default, only your microphone triggers sound detection while game and chat audio stay in your recording. To let a friend's laugh trigger a clip too, open **Settings > Detection**, select the gear beside laughter, and enable the output device you hear them on.

## Record, edit and organize

- **Hardware-accelerated recording:** Choose a display, resolution up to 4K where supported, frame rate (30 or 60 FPS, plus 120, 240 or 360 if your display supports it), and cursor visibility — or switch to lightweight audio-only recording when the conversation is what matters.
- **Library & quick sharing:** Press **Ctrl+F** to search. Filter by game, favorites, edits, or screenshots, rename clips inline, or use **Copy clip** from the three-dot menu to paste the file with **Ctrl+V** into Discord, chat, or a folder.
- **Built-in editor:** Trim the ends, cut out a middle section, crop video, add timed text overlays, or adjust/fade audio — plus crop, draw, and add captions to screenshots. Saving makes a new copy and leaves the original alone, unless you choose **Replace original** for a clip. The old version then goes to the Recycle Bin.
- **Open any video or picture:** Drag a file onto Clip it!, or right-click it in Windows and choose **Open with**.
- **Fast trims:** Plain trims and cuts of long clips save in seconds.
- **Storage & retention:** Automatic cleanup is off by default. Set a cleanup schedule in **Settings > Storage** if you want one; favorited clips and manual recordings stay until you delete them.

### Settings worth trying

| Goal | Setting |
| --- | --- |
| Reduce GPU work on still screens | Turn on **Labs > Skip unchanged frames**. Audio keeps recording while the picture stays still. |
| Lighter voice commands | **Labs > Light voice mode** uses a small model trained for Clip it!. In our tests it caught more commands than standard voice with half the memory, but it can save a clip by accident now and then. Phrases you add yourself work less reliably. |
| Use less memory in the background | **General > Light tray startup** skips loading the window when Clip it! starts minimized, until you first open it. |
| See recording status at a glance | Turn on system tray colors in **General** and hover over the tray icon to see how long you have been recording. |
| Use voice commands without saving your voice | Turn on **Exclude mic from saved clips** in **Labs**. Your mic still listens for triggers. |

## Performance tests (Low CPU & Low RAM)

Clip it! is built in native Rust to keep CPU, RAM, and GPU overhead minimal during gaming. These measurements are from one Windows 11 Pro PC with a Ryzen 5 5500, an RTX 4060, and 16 GB of RAM. Hardware, display activity, and recording settings can change results.

### V2.35

![Clip it! V2.35 specs: startup time, RAM and CPU in the tray, and how long edited clips take to save](docs/benchmarks/v2.35.png)

| Running in the tray | Active RAM |
| --- | ---: |
| Paused | 12 MB |
| Recording 1080p at 60 FPS | 30 MB |
| Recording + light voice | 58 MB |
| Recording + normal voice | 106 MB |
| Recording + normal voice + sound detection | 112 MB |

| Saving an edited clip | Time |
| --- | ---: |
| Trim a 35 second clip | 4.4 s |
| Add text to a 35 second clip | 6.0 s |
| Shrink a 35 second clip to 10 MB | 8.0 s |
| Cut a minute off a 9 minute clip | 1.0 s |
| Trim an 18 minute recording | 2.2 s |

It starts in the tray in about 0.04 seconds, takes 113 MB installed, and used 0.1 to 0.3% of the whole processor while recording, with or without voice commands. CPU use goes up while people are talking.

RAM and CPU are the middle of three runs, about 30 seconds after starting, in a quiet room with NVIDIA H.264 and a 30-second buffer. Save times are the average or the slower of two runs.

### Live comparison during gameplay: Clip it! vs Medal.tv

In a live **Roblox** gameplay session on the same PC, both **Clip it! v2.28.0** and **Medal.tv** ran minimized to the system tray at the same time. Clip it! was running **full standard voice commands** (not Light voice mode), **Roblox sound detection**, and **1080p60 AV1** recording.

| App (minimized to tray) | Processes | Active RAM (median) | Private RAM (median) | Avg CPU | Avg GPU Encode | Avg GPU 3D | Avg Writes | Threads |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **Clip it! v2.28.0** *(1080p60 AV1, full voice + sound AI)* | **1** | **93.7 MB** *(86.9–97.8 MB)* | **377.6 MB** | **0.29%** | **11.3%** | **1.0%** | **0 KB/s** | **51** |
| **MedalEncoder** *(encoder only, no UI)* | 1 | 451.7 MB | 683.4 MB | 1.89% | 13.2% | 10.2% | 1,252 KB/s *(~4.3 GiB/hr)* | 146 |
| **Medal.tv** *(all processes)* | 7 | 1,289.9 MB | 1,231.4 MB | 1.92% | 13.2% | 10.2% | 1,254 KB/s *(~4.3 GiB/hr)* | 319 |

Key takeaways from this run:

- **Against Medal.tv overall:** Clip it! used **13.8× less Active RAM**, **3.3× less Private RAM**, **6.6× less CPU**, **10.2× less GPU 3D load**, and **6.3× fewer threads**.
- **Against MedalEncoder alone (without Medal's UI):** Clip it! still used **4.8× less Active RAM**, **1.8× less Private RAM**, **6.5× less CPU**, and **10.2× less GPU 3D load**.
- **Zero continuous disk writes:** Clip it! buffered in RAM (**0 KB/s** written), while Medal wrote **~1.25 MB/s (~4.3 GiB/hr)** continuously during the test.

<details>
<summary>How the live comparison was measured</summary>

21 samples were collected about every 11 seconds (nearly 4 minutes) after a 20-second warm-up during live Roblox gameplay on Windows 11 Pro (Ryzen 5 5500, 12 threads, RTX 4060, 16 GB RAM). Both Clip it! and Medal.tv ran minimized to the system tray at the same time in the same session, so both shared the RTX 4060 GPU encoder — CPU and GPU numbers reflect simultaneous real-world use rather than isolated solo runs.

- **Clip it! v2.28.0 settings:** Video mode at native 1080p, 60 FPS, AV1 (15 Mbps setting), 35-second rolling buffer, standard voice commands (not Light mode and not VoxNexus), hype phrases on, voice screenshots on, voice cancel on, and sound detection enabled for the Roblox profile.
- **Active RAM** is Windows Working Set. **Private RAM** is private committed bytes (`PrivatePageCount`).
- **Writes** are per-process Windows write I/O (`WriteTransferCount`) deltas divided by sample interval. **GPU Encode** and **GPU 3D** are summed per-process Windows GPU Engine utilization percentages.
- **Handles (median):** Clip it! 771 · MedalEncoder 2,200 · Medal.tv (all) 6,311.

</details>

<details>
<summary>Older tests (v2.23 to v2.26)</summary>

#### How much memory does voice clipping use?

With video recording and **Light voice mode** active, Windows Task Manager showed **72.3 MB** with automatic sound detection off and **about 110 MB** with it on. Voice commands were enabled in both setups.

| [v2.26.0](https://github.com/Aplex1234/Clip-It-Software/releases/tag/v2.26.0) recording setup | Memory | CPU | GPU |
| --- | ---: | ---: | ---: |
| Voice commands only, recording video | 72.3 MB | 0% displayed | 6% |
| Voice commands and sound detection, recording video | ~110 MB | <1% | ~6% |

These are individual Task Manager readings from pre-release testing of v2.26.0. A displayed 0% can include small amounts of CPU work. Neither reading measures average usage over a session or the difference between Light and standard voice modes.

#### What does 1080p recording use in the background?

In a separate **v2.23.0** test, the recorder averaged **under 1% of total CPU capacity** in every 30-second recording run. The GPU handled video encoding. This test did not measure game FPS.

| App minimized to the tray | Average CPU per run | Median resident memory per run |
| --- | ---: | ---: |
| Paused | <0.01% to 0.02% | 21 to 26 MiB |
| 1080p at 30 FPS | 0.53% to 0.66% | 70 to 107 MiB |
| 1080p at 60 FPS | 0.44% to 0.75% | 93 to 99 MiB |

Each range covers three 30-second runs after warm-up. The optimized test build used a separate profile, a 60 Hz display, NVIDIA H.264 at 8 Mbps, and a 30-second buffer. It recorded mic and PC audio with mic-only laughter detection. Voice commands were off.

#### How fast do clips reopen and export?

The biggest gains came from reusing work. Clip it! loads saved thumbnails when you reopen the Library and copies existing video streams when a simple trim starts on a keyframe.

| Task | v2.24.3 | v2.25 development build |
| --- | ---: | ---: |
| Generate eight thumbnails for the first time | 976 ms | 652 ms |
| Reload those eight thumbnails after clearing memory | 964 ms | 7.6 ms |
| Extra private memory for six minutes of mono mic audio | 70.2 MiB | 36.1 MiB |
| Export a six-second trim starting on a keyframe | 1.60 s | 0.16 s |
| Start the cut 0.1 seconds later, between keyframes | 1.47 s | 1.43 s |
| Export ten seconds with a text overlay | 2.40 s | 2.34 s |

A keyframe is a complete picture the video can start from. Moving the cut just a tenth of a second meant the editor had to encode video again. Expect the largest speedup on simple cuts that line up with keyframes.

<details>
<summary>How the comparison was measured</summary>

Both versions used matching debug build settings and the same synthetic media. These are individual tasks, so the thumbnail times exclude opening the rest of the Library, and the audio numbers measure only the increase in private memory while filling the buffer.

- **Thumbnails** used eight 1080p clips and 480-pixel-wide previews. Times are medians of three runs. The reopen test started with a fresh in-memory cache so it could benefit from thumbnails saved on disk.
- **Audio** used the same 360 seconds of mono microphone samples in each build.
- **Exports** used a 12-second 1080p60 H.264 video. The table reports medians from six trials per edit per build in a follow-up test that reversed the build order. An earlier test found slower exports for the between-keyframe cut and captioned clip, so the small differences on those two tasks were inconsistent. The cuts ran from 1.0 to 7.0 seconds and 1.1 to 7.0 seconds. The captioned clip ran from 1.0 to 11.0 seconds. The tests checked decoded frame counts and audio sample counts.

</details>

</details>

## Privacy and updates

Voice recognition and sound detection run 100% locally on your PC. Clips and screenshots stay in the folder you choose — no account, no cloud upload, and no internet connection required for recording or editing.

The built-in updater connects to GitHub Releases to check for and download new versions. By default, verified updates install the next time Clip it! starts. You can turn off automatic updates or check manually in **Settings > General**.

Read the full [privacy policy](Clip%20it!/PRIVACY.md).

## Troubleshooting

- **F9 did nothing?** Check Home for recording warnings, then check the shortcut. In Game-Only mode, make sure a configured game is in focus on the selected display.
- **Missing audio?** Check the selected mic and PC output. If only your own voice is missing, check **Exclude mic from saved clips** in Labs.
- **Too many automatic clips?** Check the sources and sensitivity for that sound in **Detection**. You can set different preferences for games and the desktop.
- **Player or editor will not open?** Check that the [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/) is installed. For video recording, a DirectX 11 GPU with hardware H.264 encoding is recommended.

If the problem continues, [open an issue](https://github.com/Aplex1234/Clip-It-Software/issues/new). Include your app version, what you did, what you expected, and what happened. **Settings > General > Copy Diagnostics** can help — review the text for personal details before posting it publicly.

## Build from source

Clip it! is open source. You need Windows, [Git](https://git-scm.com/) and the [Rust toolchain](https://rustup.rs/) with the MSVC target. The AI models and native libraries are included, so there is nothing else to download.

```powershell
cd "Clip it!"

# Run unit tests
cargo test --locked --lib -- --test-threads=1

# Quick local build
cargo build --locked --profile dev-fast --features dev-build --bin clip-it

# Full release build
cargo build --locked --release
```

To build the installer, install [Inno Setup 6](https://jrsoftware.org/isinfo.php) and run `tools/package_release.ps1`.

Found a bug or have an idea? [Opening an issue](https://github.com/Aplex1234/Clip-It-Software/issues/new/choose) is the best way to help. Pull requests are okay too, but please open an issue first. See [CONTRIBUTING.md](CONTRIBUTING.md).

### Project Layout

```text
├── README.md                          # Project overview, download guide & benchmarks
├── LICENSE                            # MIT license
└── Clip it!/
    ├── Cargo.toml                     # Rust package manifest
    ├── build.rs                       # Copies ONNX/Sherpa DLLs & embeds icon/version info
    ├── src/
    │   ├── main.rs                    # Entry point, single-instance lock, tray & app startup
    │   ├── core/                      # Audio/video capture, CED/VoxNexus AI, editor, hotkeys, updater
    │   └── ui/                        # egui app UI, WebView2 player/editor, toast overlay, tray
    ├── assets/                        # App icons (.ico / .png)
    ├── models/                        # Bundled offline AI models (CED-Small, VoxNexus ASR, KWS)
    ├── native/sherpa-onnx/            # sherpa-onnx & ONNX Runtime DLLs + C header
    ├── installer/ClipIt.iss           # Inno Setup 6 Windows installer script
    ├── tools/package_release.ps1      # One-command release builder & packager
    ├── tools/light-voice/             # How the light voice model was trained
    ├── release-notes/                 # Per-version What's New notes shown inside the app
    ├── tests/                         # Integration tests & voice command WAV test fixtures
    └── BENCHMARKS.md                  # Full historical benchmark log
```

## Credits

Inspired by [laugh-clipper](https://github.com/Bryson-he/laugh-clipper) by Bryson-he. Clip it! has since been completely rewritten in native Rust with built-in GPU replay buffering, offline voice commands, and a clip editor. FFmpeg source downloads are linked in every [release](https://github.com/Aplex1234/Clip-It-Software/releases/latest).

## License

Clip it! is released under the [MIT License](LICENSE).

The bundled models and libraries keep their own licenses, listed in the [third-party notices](Clip%20it!/licenses/THIRD-PARTY-NOTICES.txt). Two to know about if you reuse this code:

- **VoxNexus** (normal voice commands) uses the VoxNexus Community License. Companies that use it commercially must register with VoxNexus first.
- **FFmpeg** (video editing) is a separate GPL program that Clip it! runs.
