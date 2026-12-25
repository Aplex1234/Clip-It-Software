Clip it! Slim Windows x64 Static FFmpeg Build

Version: 9.1 (custom slim build for Clip it!)
License: GNU General Public License v2 or later (GPLv2+)
Built with: gcc.exe (Rev7, Built by MSYS2 project) 16.2.0, static link, Windows native threads (w32threads)

Pinned Upstream Sources (Complete Corresponding Source):
- FFmpeg 9.1 (GPLv2+)
  https://ffmpeg.org/releases/ffmpeg-9.1.tar.xz
  SHA-256: 1A4D394AE63D190A526CD052EB4415C156B5C5E2DF37EFAB41A7DE0B8FDE2433
- x264 stable commit b35605ace3ddf7c1a5d67a2eb553f034aef41d55 (GPLv2+)
  https://code.videolan.org/videolan/x264/-/archive/b35605ace3ddf7c1a5d67a2eb553f034aef41d55/x264-b35605ace3ddf7c1a5d67a2eb553f034aef41d55.tar.bz2
  SHA-256: 6EEB82934E69FD51E043BD8C5B0D152839638D1CE7AA4EEA65A3FEDCF83FF224
- zlib 1.4 (zlib License)
  https://github.com/madler/zlib/releases/download/v1.4/zlib-1.4.tar.xz
  SHA-256: 4F11C512053D7BAB8D9E9B89BDE3575ADD3E4C50A383B42EF6CB837035FC5A7C
- FreeType 2.14.3 (FTL / GPLv2+)
  https://download.savannah.gnu.org/releases/freetype/freetype-2.14.3.tar.xz
  SHA-256: 36BC4F1CC413335368EE656C42AFCA65C5A3987E8768CC28CF11BA775E785A5F
- HarfBuzz 15.2.0 (MIT License)
  https://github.com/harfbuzz/harfbuzz/releases/download/15.2.0/harfbuzz-15.2.0.tar.xz
  SHA-256: E2EC49090744383CDBE7DF808C1CEDAAFBA06A97BE8DC4211FE546BA585F12CB
- FriBidi 1.0.18 (LGPLv2.1+)
  https://github.com/fribidi/fribidi/releases/download/v1.0.18/fribidi-1.0.18.tar.xz
  SHA-256: 1DE5E8073D035388B71D0B2D452B1DA1F8CAEEA8A7702997B401FE1B6250727F
- dav1d 1.5.5 (BSD-2-Clause)
  https://code.videolan.org/videolan/dav1d/-/archive/1.5.5/dav1d-1.5.5.tar.bz2
  SHA-256: AFC5378DABA30EAFD11D7B4F0EC863270D7B175F38393A2E1E0FF76F3A45C8B9

Build Configuration:
ffmpeg version 9.1 Copyright (c) 2000-2026 the FFmpeg developers
built with gcc 16.2.0 (Rev7, Built by MSYS2 project)
configuration: --prefix=/c/clipit225/prefix --arch=x86_64 --target-os=mingw32 --pkg-config-flags=--static --extra-cflags='-I/c/clipit225/prefix/include -O2 -ffunction-sections -fdata-sections' --extra-ldflags='-L/c/clipit225/prefix/lib -static -static-libgcc -static-libstdc++ -Wl,--gc-sections' --enable-gpl --enable-static --disable-shared --enable-w32threads --disable-pthreads --disable-debug --disable-doc --disable-network --disable-autodetect --disable-programs --enable-ffmpeg --disable-everything --enable-zlib --enable-libx264 --enable-libfreetype --enable-libharfbuzz --enable-libfribidi --enable-libdav1d --enable-protocol='file,pipe' --enable-indev=lavfi --enable-demuxer='mov,matroska,wav,flac,mp3,ogg' --enable-muxer='mp4,ipod,wav,flac,pcm_s16le,image2pipe,null' --enable-d3d11va --enable-hwaccel='av1_d3d11va,av1_d3d11va2' --enable-decoder='h264,hevc,libdav1d,av1,vp8,vp9,mpeg4,mjpeg,png,rawvideo,wrapped_avframe,aac,aac_latm,alac,flac,mp3,mp3float,opus,vorbis,ac3,eac3,adpcm_ms,adpcm_ima_wav,pcm_s16le,pcm_s16be,pcm_s24le,pcm_s24be,pcm_s32le,pcm_s32be,pcm_f32le,pcm_f32be,pcm_f64le,pcm_u8,pcm_s8,pcm_alaw,pcm_mulaw' --enable-mediafoundation --enable-encoder='libx264,h264_mf,aac,flac,pcm_s16le,png,wrapped_avframe' --enable-parser='h264,hevc,av1,vp8,vp9,mpeg4video,mjpeg,png,aac,flac,mpegaudio,opus,vorbis,ac3' --enable-bsf='aac_adtstoasc,h264_mp4toannexb,hevc_mp4toannexb,extract_extradata,null' --enable-filter='scale,pad,drawtext,drawbox,crop,gblur,overlay,split,trim,settb,setpts,concat,format,null,fps,copy,transpose,hflip,vflip,asplit,atrim,asetpts,atempo,apad,volume,afade,aformat,aresample,anull,acopy,testsrc2,sine'
libavutil      61. 19.100 / 61. 19.100
libavcodec     63. 24.100 / 63. 24.100
libavformat    63. 16.100 / 63. 16.100
libavdevice    63.  5.100 / 63.  5.100
libavfilter    12.  8.100 / 12.  8.100
libswscale     10.  5.100 / 10.  5.100
libswresample   7.  6.100 /  7.  6.100

Exiting with exit code 0
