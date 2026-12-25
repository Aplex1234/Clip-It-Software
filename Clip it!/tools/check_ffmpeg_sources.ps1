# Downloads the exact FFmpeg source archives listed in FFmpeg-README.txt and checks each one.
# Also use it to keep a backup copy: .\tools\check_ffmpeg_sources.ps1 -Folder D:\ffmpeg-source
param([Parameter(Mandatory)][string]$Folder)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$readme = Get-Content -LiteralPath (Join-Path (Split-Path -Parent $PSScriptRoot) 'native\ffmpeg\FFmpeg-README.txt') -Raw
$sources = [regex]::Matches($readme, '(https://\S+\.tar\.(?:xz|bz2|gz))\s+SHA-256: ([0-9A-Fa-f]{64})')
if ($sources.Count -ne 7) { throw "Expected 7 FFmpeg sources, found $($sources.Count)." }
New-Item -ItemType Directory -Path $Folder -Force | Out-Null
foreach ($source in $sources) {
    $url = $source.Groups[1].Value
    $file = Join-Path $Folder ([IO.Path]::GetFileName($url))
    if (!(Test-Path -LiteralPath $file)) {
        & curl.exe --fail --silent --show-error --location --retry 5 --retry-all-errors --connect-timeout 30 --speed-limit 1000 --speed-time 60 --output "$file.part" $url
        if ($LASTEXITCODE -ne 0) { throw "Source download is not available: $url" }
        Move-Item -LiteralPath "$file.part" -Destination $file -Force
    }
    if ((Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash -ne $source.Groups[2].Value) { throw "Checksum does not match: $url" }
    Write-Host "OK $([IO.Path]::GetFileName($url))"
}
