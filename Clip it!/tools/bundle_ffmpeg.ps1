# Ship only the reviewed executable, build information and required notices.
param([Parameter(Mandatory)][string]$Destination, [switch]$VerifyOnly)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$source = Join-Path (Split-Path -Parent $PSScriptRoot) 'native\ffmpeg'
$expected = (Get-Content -LiteralPath (Join-Path $source 'ffmpeg.sha256') -Raw).Trim()
$files = @(
    'ffmpeg.exe', 'FFmpeg-LICENSE.txt', 'FFmpeg-README.txt',
    'licenses\ffmpeg-GPLv2.txt', 'licenses\ffmpeg-GPLv3.txt',
    'licenses\dav1d-BSD2.txt', 'licenses\freetype-GPLv2.txt',
    'licenses\freetype-LICENSE.txt', 'licenses\fribidi-LGPLv2.1.txt',
    'licenses\harfbuzz-MIT.txt', 'licenses\x264-GPLv2.txt', 'licenses\zlib-LICENSE.txt'
)
if (!$VerifyOnly) {
    New-Item -ItemType Directory -Path (Join-Path $Destination 'licenses') -Force | Out-Null
}
foreach ($file in $files) {
    $out = Join-Path $Destination $file
    if (!$VerifyOnly) { Copy-Item -LiteralPath (Join-Path $source $file) -Destination $out -Force }
    if (!(Test-Path -LiteralPath $out -PathType Leaf) -or !(Get-Item -LiteralPath $out).Length) {
        throw "Missing or empty required FFmpeg file: $file"
    }
}
if ($expected -notmatch '^[0-9A-Fa-f]{64}$' -or
    (Get-FileHash -LiteralPath (Join-Path $Destination 'ffmpeg.exe') -Algorithm SHA256).Hash -ne $expected) {
    throw 'Bundled FFmpeg does not match the reviewed slim build.'
}
