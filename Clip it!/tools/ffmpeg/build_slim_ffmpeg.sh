#!/usr/bin/env bash
set -euo pipefail

# Reproducible slim Windows x64 static FFmpeg 9.1 builder for Clip it!
# Runs inside MSYS2 UCRT64 (isolated portable MSYS2 or GitHub Actions setup-msys2).
# Builds ALL 7 components strictly from pinned, SHA-256-verified upstream source tarballs.

export PATH="/ucrt64/bin:/usr/bin"
export MSYSTEM="UCRT64"

WORK_DIR="${WORK_DIR:-$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)}"
DL_DIR="$WORK_DIR/downloads"
SRC_DIR="$WORK_DIR/src"
BUILD_DIR="$WORK_DIR/build"
PREFIX="$WORK_DIR/prefix"
OUT_DIR="$WORK_DIR/out"
JOBS="${JOBS:-$(nproc)}"

mkdir -p "$DL_DIR" "$SRC_DIR" "$BUILD_DIR" "$PREFIX" "$OUT_DIR"

# Strictly isolate pkg-config to ONLY our self-built $PREFIX so no MSYS2 system
# library can accidentally be linked into ffmpeg.exe.
export PKG_CONFIG_PATH="$PREFIX/lib/pkgconfig"
export PKG_CONFIG_LIBDIR="$PREFIX/lib/pkgconfig"

COMMON_CFLAGS="-O2 -ffunction-sections -fdata-sections"
COMMON_CXXFLAGS="-O2 -ffunction-sections -fdata-sections -fno-exceptions -fno-rtti"
COMMON_LDFLAGS="-Wl,--gc-sections"

fetch_and_verify() {
  local name="$1"
  local url="$2"
  local expected_sha256="$3"
  local file="$DL_DIR/$name"

  if [ ! -f "$file" ]; then
    echo ">>> Downloading $name ..."
    curl -fsSL --retry 3 -o "$file" "$url"
  fi
  local actual_sha256
  actual_sha256="$(sha256sum "$file" | awk '{print toupper($1)}')"
  if [ "$actual_sha256" != "${expected_sha256^^}" ]; then
    echo "ERROR: SHA-256 mismatch for $name" >&2
    echo "  expected: $expected_sha256" >&2
    echo "  actual:   $actual_sha256" >&2
    exit 1
  fi
  echo "OK SHA-256: $name"
}

extract_clean() {
  local archive="$1"
  local target_dir="$2"
  rm -rf "$SRC_DIR/$target_dir"
  mkdir -p "$SRC_DIR/$target_dir"
  tar -xf "$DL_DIR/$archive" -C "$SRC_DIR/$target_dir" --strip-components=1
}

echo "=== 1. Verifying pinned upstream source tarballs ==="
fetch_and_verify \
  "zlib-1.4.tar.xz" \
  "https://github.com/madler/zlib/releases/download/v1.4/zlib-1.4.tar.xz" \
  "4F11C512053D7BAB8D9E9B89BDE3575ADD3E4C50A383B42EF6CB837035FC5A7C"

fetch_and_verify \
  "x264-b35605ace3ddf7c1a5d67a2eb553f034aef41d55.tar.bz2" \
  "https://code.videolan.org/videolan/x264/-/archive/b35605ace3ddf7c1a5d67a2eb553f034aef41d55/x264-b35605ace3ddf7c1a5d67a2eb553f034aef41d55.tar.bz2" \
  "6EEB82934E69FD51E043BD8C5B0D152839638D1CE7AA4EEA65A3FEDCF83FF224"

fetch_and_verify \
  "freetype-2.14.3.tar.xz" \
  "https://download.savannah.gnu.org/releases/freetype/freetype-2.14.3.tar.xz" \
  "36BC4F1CC413335368EE656C42AFCA65C5A3987E8768CC28CF11BA775E785A5F"

fetch_and_verify \
  "harfbuzz-15.2.0.tar.xz" \
  "https://github.com/harfbuzz/harfbuzz/releases/download/15.2.0/harfbuzz-15.2.0.tar.xz" \
  "E2EC49090744383CDBE7DF808C1CEDAAFBA06A97BE8DC4211FE546BA585F12CB"

fetch_and_verify \
  "fribidi-1.0.18.tar.xz" \
  "https://github.com/fribidi/fribidi/releases/download/v1.0.18/fribidi-1.0.18.tar.xz" \
  "1DE5E8073D035388B71D0B2D452B1DA1F8CAEEA8A7702997B401FE1B6250727F"

fetch_and_verify \
  "dav1d-1.5.5.tar.bz2" \
  "https://code.videolan.org/videolan/dav1d/-/archive/1.5.5/dav1d-1.5.5.tar.bz2" \
  "AFC5378DABA30EAFD11D7B4F0EC863270D7B175F38393A2E1E0FF76F3A45C8B9"

fetch_and_verify \
  "ffmpeg-9.1.tar.xz" \
  "https://ffmpeg.org/releases/ffmpeg-9.1.tar.xz" \
  "1A4D394AE63D190A526CD052EB4415C156B5C5E2DF37EFAB41A7DE0B8FDE2433"

echo "=== 2. Building zlib 1.4 (static) ==="
extract_clean "zlib-1.4.tar.xz" "zlib"
rm -rf "$BUILD_DIR/zlib"
cmake -S "$SRC_DIR/zlib" -B "$BUILD_DIR/zlib" -G Ninja \
  -DCMAKE_BUILD_TYPE=Release \
  -DCMAKE_INSTALL_PREFIX="$PREFIX" \
  -DCMAKE_C_FLAGS="$COMMON_CFLAGS" \
  -DZLIB_BUILD_SHARED=OFF \
  -DZLIB_BUILD_STATIC=ON \
  -DZLIB_BUILD_TESTING=OFF \
  -DZLIB_BUILD_MINIZIP=OFF \
  -DBUILD_SHARED_LIBS=OFF
cmake --build "$BUILD_DIR/zlib" -j"$JOBS"
cmake --install "$BUILD_DIR/zlib"
# Normalize static library name if CMake installed libzs.a instead of libz.a
if [ -f "$PREFIX/lib/libzs.a" ] && [ ! -f "$PREFIX/lib/libz.a" ]; then
  cp "$PREFIX/lib/libzs.a" "$PREFIX/lib/libz.a"
fi
echo "--- zlib.pc ---"
cat "$PREFIX/lib/pkgconfig/zlib.pc" || true

echo "=== 3. Building x264 (static, 8-bit, win32thread, GPLv2+) ==="
extract_clean "x264-b35605ace3ddf7c1a5d67a2eb553f034aef41d55.tar.bz2" "x264"
rm -rf "$BUILD_DIR/x264"
mkdir -p "$BUILD_DIR/x264"
(
  cd "$BUILD_DIR/x264"
  CFLAGS="$COMMON_CFLAGS" "$SRC_DIR/x264/configure" \
    --prefix="$PREFIX" \
    --enable-static \
    --disable-cli \
    --disable-opencl \
    --disable-avs \
    --disable-swscale \
    --disable-lavf \
    --disable-ffms \
    --disable-gpac \
    --disable-lsmash \
    --bit-depth=8 \
    --chroma-format=all
  make -j"$JOBS"
  make install-lib-static
)

echo "=== 4. Building FreeType 2.14.3 (static, zlib only) ==="
extract_clean "freetype-2.14.3.tar.xz" "freetype"
rm -rf "$BUILD_DIR/freetype"
meson setup "$BUILD_DIR/freetype" "$SRC_DIR/freetype" \
  --prefix="$PREFIX" \
  --libdir=lib \
  --default-library=static \
  --buildtype=release \
  -Dc_args="$COMMON_CFLAGS" \
  -Dzlib=enabled \
  -Dbzip2=disabled \
  -Dpng=disabled \
  -Dharfbuzz=disabled \
  -Dbrotli=disabled \
  -Dtests=disabled
ninja -C "$BUILD_DIR/freetype" -j"$JOBS"
ninja -C "$BUILD_DIR/freetype" install

echo "=== 5. Building HarfBuzz 15.2.0 (static, minimal for drawtext) ==="
extract_clean "harfbuzz-15.2.0.tar.xz" "harfbuzz"
rm -rf "$BUILD_DIR/harfbuzz"
meson setup "$BUILD_DIR/harfbuzz" "$SRC_DIR/harfbuzz" \
  --prefix="$PREFIX" \
  --libdir=lib \
  --default-library=static \
  --buildtype=release \
  -Dc_args="$COMMON_CFLAGS" \
  -Dcpp_args="$COMMON_CXXFLAGS" \
  -Dcpp_rtti=false \
  -Dcpp_eh=none \
  -Dfreetype=enabled \
  -Dglib=disabled \
  -Dgobject=disabled \
  -Dcairo=disabled \
  -Dchafa=disabled \
  -Dicu=disabled \
  -Dgraphite=disabled \
  -Dgraphite2=disabled \
  -Dgdi=disabled \
  -Ddirectwrite=disabled \
  -Dcoretext=disabled \
  -Dtests=disabled \
  -Ddocs=disabled \
  -Dbenchmark=disabled \
  -Dutilities=disabled
ninja -C "$BUILD_DIR/harfbuzz" -j"$JOBS"
ninja -C "$BUILD_DIR/harfbuzz" install

echo "=== 6. Building FriBidi 1.0.18 (static, for RTL caption shaping) ==="
extract_clean "fribidi-1.0.18.tar.xz" "fribidi"
rm -rf "$BUILD_DIR/fribidi"
meson setup "$BUILD_DIR/fribidi" "$SRC_DIR/fribidi" \
  --prefix="$PREFIX" \
  --libdir=lib \
  --default-library=static \
  --buildtype=release \
  -Dc_args="$COMMON_CFLAGS" \
  -Ddocs=false \
  -Dtests=false \
  -Dbin=false
ninja -C "$BUILD_DIR/fribidi" -j"$JOBS"
ninja -C "$BUILD_DIR/fribidi" install
# Ensure fribidi.pc defines FRIBIDI_LIB_STATIC for static linking on Windows
if ! grep -q "FRIBIDI_LIB_STATIC" "$PREFIX/lib/pkgconfig/fribidi.pc"; then
  sed -i 's|^Cflags:|Cflags: -DFRIBIDI_LIB_STATIC |' "$PREFIX/lib/pkgconfig/fribidi.pc"
fi

echo "=== 7. Building dav1d 1.5.5 (static, SIMD AV1 decoder) ==="
extract_clean "dav1d-1.5.5.tar.bz2" "dav1d"
rm -rf "$BUILD_DIR/dav1d"
meson setup "$BUILD_DIR/dav1d" "$SRC_DIR/dav1d" \
  --prefix="$PREFIX" \
  --libdir=lib \
  --default-library=static \
  --buildtype=release \
  -Dc_args="$COMMON_CFLAGS" \
  -Denable_tools=false \
  -Denable_tests=false \
  -Denable_examples=false \
  -Denable_docs=false
ninja -C "$BUILD_DIR/dav1d" -j"$JOBS"
ninja -C "$BUILD_DIR/dav1d" install

echo "=== 8. Building slim FFmpeg 9.1 (static Windows x64, GPLv2+) ==="
extract_clean "ffmpeg-9.1.tar.xz" "ffmpeg"
rm -rf "$BUILD_DIR/ffmpeg"
mkdir -p "$BUILD_DIR/ffmpeg"
(
  cd "$BUILD_DIR/ffmpeg"
  "$SRC_DIR/ffmpeg/configure" \
    --prefix="$PREFIX" \
    --arch=x86_64 \
    --target-os=mingw32 \
    --pkg-config-flags="--static" \
    --extra-cflags="-I$PREFIX/include $COMMON_CFLAGS" \
    --extra-ldflags="-L$PREFIX/lib -static -static-libgcc -static-libstdc++ $COMMON_LDFLAGS" \
    --enable-gpl \
    --enable-static \
    --disable-shared \
    --enable-w32threads \
    --disable-pthreads \
    --disable-debug \
    --disable-doc \
    --disable-network \
    --disable-autodetect \
    --disable-programs \
    --enable-ffmpeg \
    --disable-everything \
    --enable-zlib \
    --enable-libx264 \
    --enable-libfreetype \
    --enable-libharfbuzz \
    --enable-libfribidi \
    --enable-libdav1d \
    --enable-protocol=file,pipe \
    --enable-indev=lavfi \
    --enable-demuxer=mov,matroska,wav,flac,mp3,ogg \
    --enable-muxer=mp4,ipod,wav,flac,pcm_s16le,image2pipe,null \
    --enable-d3d11va \
    --enable-hwaccel=av1_d3d11va,av1_d3d11va2 \
    --enable-decoder=h264,hevc,libdav1d,av1,vp8,vp9,mpeg4,mjpeg,png,rawvideo,wrapped_avframe,aac,aac_latm,alac,flac,mp3,mp3float,opus,vorbis,ac3,eac3,adpcm_ms,adpcm_ima_wav,pcm_s16le,pcm_s16be,pcm_s24le,pcm_s24be,pcm_s32le,pcm_s32be,pcm_f32le,pcm_f32be,pcm_f64le,pcm_u8,pcm_s8,pcm_alaw,pcm_mulaw \
    --enable-mediafoundation \
    --enable-encoder=libx264,h264_mf,aac,flac,pcm_s16le,png,wrapped_avframe \
    --enable-parser=h264,hevc,av1,vp8,vp9,mpeg4video,mjpeg,png,aac,flac,mpegaudio,opus,vorbis,ac3 \
    --enable-bsf=aac_adtstoasc,h264_mp4toannexb,hevc_mp4toannexb,extract_extradata,null \
    --enable-filter=scale,pad,drawtext,drawbox,crop,gblur,overlay,split,trim,settb,setpts,concat,format,null,fps,copy,transpose,hflip,vflip,asplit,atrim,asetpts,atempo,apad,volume,afade,aformat,aresample,anull,acopy,testsrc2,sine
  make -j"$JOBS"
  strip --strip-all ffmpeg.exe
  cp ffmpeg.exe "$OUT_DIR/ffmpeg.exe"
)

echo "=== 9. Collecting license notices & build metadata ==="
cp "$SRC_DIR/ffmpeg/COPYING.GPLv2" "$OUT_DIR/FFmpeg-LICENSE.txt"
mkdir -p "$OUT_DIR/licenses"
cp "$SRC_DIR/ffmpeg/COPYING.GPLv2" "$OUT_DIR/licenses/ffmpeg-GPLv2.txt"
cp "$SRC_DIR/ffmpeg/COPYING.GPLv3" "$OUT_DIR/licenses/ffmpeg-GPLv3.txt"
cp "$SRC_DIR/x264/COPYING" "$OUT_DIR/licenses/x264-GPLv2.txt"
cp "$SRC_DIR/zlib/LICENSE" "$OUT_DIR/licenses/zlib-LICENSE.txt"
cp "$SRC_DIR/freetype/LICENSE.TXT" "$OUT_DIR/licenses/freetype-LICENSE.txt"
cp "$SRC_DIR/freetype/docs/GPLv2.TXT" "$OUT_DIR/licenses/freetype-GPLv2.txt"
cp "$SRC_DIR/harfbuzz/COPYING" "$OUT_DIR/licenses/harfbuzz-MIT.txt"
cp "$SRC_DIR/fribidi/COPYING" "$OUT_DIR/licenses/fribidi-LGPLv2.1.txt"
cp "$SRC_DIR/dav1d/COPYING" "$OUT_DIR/licenses/dav1d-BSD2.txt"

"$OUT_DIR/ffmpeg.exe" -version > "$OUT_DIR/ffmpeg-version.txt"
cat > "$OUT_DIR/FFmpeg-README.txt" <<EOF
Clip it! Slim Windows x64 Static FFmpeg Build

Version: 9.1 (custom slim build for Clip it!)
License: GNU General Public License v2 or later (GPLv2+)
Built with: $(gcc --version | head -n 1), static link, Windows native threads (w32threads)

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
$(cat "$OUT_DIR/ffmpeg-version.txt")
EOF
ls -lh "$OUT_DIR/ffmpeg.exe"
sha256sum "$OUT_DIR/ffmpeg.exe"
echo "=== BUILD COMPLETE ==="
