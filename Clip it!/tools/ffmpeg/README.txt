FFmpeg 9.1 for Windows x64

This is a standalone FFmpeg command-line build. The FFmpeg executable reports
GPL version 2 or later. See FFmpeg-LICENSE.txt and the licenses folder for
the license texts and dependency notices. FFmpeg-README.txt lists the exact
upstream releases, archive checksums and configuration.

To build on Windows x64, copy these build files to a fresh folder at the root
of a drive, for example C:\clipit-ffmpeg-build. Use a neutral name without
spaces because FFmpeg records the build path in its configuration. Open
PowerShell in that folder and run .\run_build.ps1. The runner unpacks an
isolated MSYS2 toolchain. Internet access is needed for the build tools.
The build script downloads the seven pinned upstream source archives into
downloads, or uses copies already there, and verifies them before use.
The executable and notices are written to out. Compiler packages may change
over time, so independently rebuilt files can have different hashes.

No application source or recording data is required to build FFmpeg.
