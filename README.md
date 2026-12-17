# Clip it!

Save the last few seconds of a game after the moment happens. Press **F9**, say **"clip that"**, or let Clip it! catch your laugh automatically. You can trim the replay and save a copy without leaving the app.

**[Download Clip it! for Windows](https://github.com/Aplex1234/Clip-It-Software/releases/latest)** · [Performance tests](#performance-tests) · [Troubleshooting](#troubleshooting) · [Report a bug](https://github.com/Aplex1234/Clip-It-Software/issues)

Windows 10 and 11 (64-bit) · Local voice and sound detection · Video, audio and screenshots

## Save your first clip

1. Open the [latest release](https://github.com/Aplex1234/Clip-It-Software/releases/latest) and download **`ClipIt-Setup-<version>.exe`** under **Assets**. Run the installer. It installs for your Windows account.
2. Choose your display and microphone. In **Settings > Recording**, choose how much time to keep before and after a trigger. Try 30 seconds before and 5 seconds after.
3. Check that Home shows recording is active. Play for a few seconds, then press **F9** or click **Save clip**.
4. Open **Library** to play it back. Check that you can hear the audio you wanted before starting a longer session.

Clip it! keeps a rolling buffer while recording is active. A trigger saves the recent footage plus any extra time you chose. If recording just started, the clip can only go back that far.

## Choose what saves a moment

| When you want to... | What to do |
| --- | --- |
| Save a replay yourself | Press **F9** by default. Change the key or assign a controller button in **Settings > Shortcuts**. |
| Keep both hands on the controls | Enable **Voice commands**. Say **"clip that"**, **"clip it"** or **"save a clip"**, or add your own phrase. |
| Catch a reaction automatically | In **Detection**, choose laughter, cheering, shouting, screaming or gasping. Adjust sensitivity for each sound. |
| Save a screenshot | Enable screenshots in **Voice commands** and say **"screenshot this"**, or assign a shortcut. Find it under **Library > Screenshots**. |
| Record only during games | Turn on **Game-Only** and choose your games. Recording pauses when you switch away. |

**What triggers a clip and what you hear in it are separate.** By default, only your microphone triggers sound detection. You can still hear game and chat audio in the recording. To let a friend's laugh trigger a clip, open **Settings > Detection**, select the gear beside laughter and enable the output device you hear them on.

## Record, edit and organize

- **Recording quality.** Choose a display, resolution up to 4K where supported, frame rate and cursor visibility. Switch to audio-only recording when the conversation is what matters.
- **Library.** Press **Ctrl+F** to search. Filter by game, favorites, edits or screenshots. Rename a clip by clicking its title.
- **Editor.** Trim the ends, cut out a section in the middle, crop the picture, add timed text or fade the audio. Save a new copy to keep the original.
- **Storage.** Automatic deletion is off by default. Choose a cleanup schedule in **Settings > Storage** if you want one.

### Settings worth trying

| Goal | Setting |
| --- | --- |
| Use less memory for short commands | **Labs > Light voice mode** uses a smaller offline model. Try it with the phrases you use most. |
| Try a different voice recognizer | **Labs > Experimental voice** uses VoxNexus. This is a separate option from Light voice mode. |
| Use voice commands without saving your voice | Turn on **Exclude mic from saved clips** in **Labs**. The mic still listens for triggers. |
| Reduce GPU work on still screens | Try **Labs > Skip unchanged frames**. Audio keeps recording while the picture stays the same. |

## Performance tests

These are measurements from one Windows 11 Pro PC with a Ryzen 5 5500, an RTX 4060 and 16 GB of RAM. Each test answers a different question. Hardware, display activity and recording settings can change the results.

### How much memory does voice clipping use?

With video recording and **Light voice mode** active, Windows Task Manager showed **72.3 MB** with automatic sound detection off and **about 110 MB** with it on. Voice commands were enabled in both setups.

| [v2.26.0](https://github.com/Aplex1234/Clip-It-Software/releases/tag/v2.26.0) recording setup | Memory | CPU | GPU |
| --- | ---: | ---: | ---: |
| Voice commands only, recording video | 72.3 MB | 0% displayed | 6% |
| Voice commands and sound detection, recording video | ~110 MB | <1% | ~6% |

These are individual Task Manager readings from pre-release testing of v2.26.0. A displayed 0% can include small amounts of CPU work. Neither reading measures average usage over a session or the difference between Light and standard voice modes.

### What does 1080p recording use in the background?

In a separate **v2.23.0** test, the recorder averaged **under 1% of total CPU capacity** in every 30-second recording run. The GPU handled video encoding. This test did not measure game FPS.

| App minimized to the tray | Average CPU per run | Median resident memory per run |
| --- | ---: | ---: |
| Paused | <0.01% to 0.02% | 21 to 26 MiB |
| 1080p at 30 FPS | 0.53% to 0.66% | 70 to 107 MiB |
| 1080p at 60 FPS | 0.44% to 0.75% | 93 to 99 MiB |

Each range covers three 30-second runs after warm-up. The optimized test build used a separate profile, a 60 Hz display, NVIDIA H.264 at 8 Mbps and a 30-second buffer. It recorded mic and PC audio with mic-only laughter detection. Voice commands were off.

### How fast do clips reopen and export?

The biggest gains came from reusing work. Clip it! can load saved thumbnails when you reopen the Library and copy existing video when a simple trim starts at a suitable frame.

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

## Privacy and updates

Voice recognition and sound detection run on your PC. Clips and screenshots are saved to your chosen folder. You can use recording and editing offline.

The updater connects to GitHub to check for and download releases. By default, verified updates install the next time Clip it! starts. You can turn off automatic installation or check manually in **Settings > General**.

## Troubleshooting

- **F9 did nothing?** Check Home for recording warnings, then check the shortcut. In Game-Only mode, make sure a configured game is in focus on the selected display.
- **Missing audio?** Check the selected mic and PC output. If only your own voice is missing, check **Exclude mic from saved clips** in Labs.
- **Too many automatic clips?** Check the sources and sensitivity for that sound in **Detection**. You can set different preferences for games and the desktop.
- **Player or editor will not open?** Check that the [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/) is installed. For video recording, a DirectX 11 GPU with hardware H.264 encoding is recommended.

If the problem continues, [open an issue](https://github.com/Aplex1234/Clip-It-Software/issues/new). Include your app version, what you did, what you expected and what happened. **Settings > General > Copy Diagnostics** can help. Review the text for personal details before posting it publicly.

## Credits

Inspired by [laugh-clipper](https://github.com/Bryson-he/laugh-clipper) by Bryson-he. Clip it! has since been rewritten in Rust. Third-party media software and source downloads are listed in the [release notes](https://github.com/Aplex1234/Clip-It-Software/releases/latest).
