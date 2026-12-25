# Reproducible zero-system-install runner for the slim Clip it! FFmpeg 9.1 build.
# Bootstraps a portable MSYS2 UCRT64 toolchain inside $WorkDir\msys64 (no registry, PATH,
# or C:\msys64 changes) and executes build_slim_ffmpeg.sh.
param(
    [string]$WorkDir = $PSScriptRoot
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$WorkDir = (Resolve-Path -LiteralPath $WorkDir).Path
if ($WorkDir -notmatch '^[a-zA-Z]:\\[a-zA-Z0-9_-]+$') {
    throw "Use a dedicated, neutral build folder at the root of a drive, e.g. C:\clipit-ffmpeg-build"
}
foreach ($dir in 'src','build','prefix','out','msys64') {
    if (Test-Path -LiteralPath (Join-Path $WorkDir $dir)) { throw "Use a fresh build folder. Found $dir." }
}
New-Item -ItemType Directory -Force -Path (Join-Path $WorkDir "downloads") | Out-Null

$msysTar = Join-Path $WorkDir "downloads\msys2-base-x86_64-20261120.tar.xz"
if (-not (Test-Path -LiteralPath $msysTar)) {
    & curl.exe --fail --silent --show-error --location --retry 3 -o $msysTar "https://github.com/msys2/msys2-installer/releases/download/2026-11-20/msys2-base-x86_64-20261120.tar.xz"
    if ($LASTEXITCODE -ne 0) { throw "Failed to download portable MSYS2 base archive" }
}
if ((Get-FileHash -LiteralPath $msysTar -Algorithm SHA256).Hash -ne 'BD267F65E3656706D5E3B27D4F7D6C498E8EE3A54FCC3BE200B7079BFC01F74A') {
    throw "Unexpected MSYS2 base archive checksum"
}
$msysDir = Join-Path $WorkDir "msys64"
$bash = Join-Path $msysDir "usr\bin\bash.exe"
if (-not (Test-Path -LiteralPath $bash)) {
    & tar.exe -xf $msysTar -C $WorkDir
    if ($LASTEXITCODE -ne 0) { throw "Failed to extract portable MSYS2" }
    & $bash -lc "true"
    if ($LASTEXITCODE -ne 0) { throw "MSYS2 first-run init failed" }
}

$pkgs = "make diffutils patch mingw-w64-ucrt-x86_64-gcc mingw-w64-ucrt-x86_64-nasm mingw-w64-ucrt-x86_64-meson mingw-w64-ucrt-x86_64-ninja mingw-w64-ucrt-x86_64-pkgconf mingw-w64-ucrt-x86_64-cmake"
& $bash -lc "pacman -Sy --noconfirm --needed $pkgs"
if ($LASTEXITCODE -ne 0) { throw "pacman build-tool install failed" }

$scriptPath = Join-Path $WorkDir "build_slim_ffmpeg.sh"
$raw = [IO.File]::ReadAllText($scriptPath) -replace "`r`n", "`n"
[IO.File]::WriteAllText($scriptPath, $raw, [Text.UTF8Encoding]::new($false))

$workUnix = "/" + (($WorkDir -replace '\\','/' -replace '^([A-Za-z]):','$1').ToLower())
& $bash -lc "WORK_DIR='$workUnix' bash '$workUnix/build_slim_ffmpeg.sh'"
if ($LASTEXITCODE -ne 0) { throw "Slim FFmpeg build failed" }
