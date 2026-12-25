<#
.SYNOPSIS
    Packages the single-file Clip it! Windows installer.
.DESCRIPTION
    Builds (unless -SkipBuild is set), stages the Clip it! bundle under
    dist-rust\ClipIt, and builds the Inno Setup installer
    dist\ClipIt-Setup-<ver>.exe.
#>
[CmdletBinding()]
param(
    [string]$Version = "",
    [string]$Repo = "",
    [string]$FeedUrl = "",
    [string]$TagName = "",
    [string]$SignerThumbprint = "",
    [switch]$SkipBuild
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$Root = Split-Path -Parent $PSScriptRoot
Push-Location $Root
try {
    if (-not $Version) {
        $cargoLine = Select-String -Path (Join-Path $Root "Cargo.toml") -Pattern '^version\s*=\s*"([^"]+)"' | Select-Object -First 1
        if (-not $cargoLine) {
            throw "Could not read package version from Cargo.toml"
        }
        $Version = $cargoLine.Matches[0].Groups[1].Value
    }
    $Version = $Version.Trim().TrimStart('v', 'V')

    if (-not $Repo -and $env:CLIP_IT_REPO) {
        $Repo = $env:CLIP_IT_REPO.Trim()
    }
    if (-not $FeedUrl -and $env:CLIP_IT_FEED_URL) {
        $FeedUrl = $env:CLIP_IT_FEED_URL.Trim()
    }
    if (-not $SignerThumbprint -and $env:CLIP_IT_SIGNER_THUMBPRINT) {
        $SignerThumbprint = $env:CLIP_IT_SIGNER_THUMBPRINT.Trim()
    }

    if ($Repo -and $Repo.Trim('/') -ieq "Bryson-he/laugh-clipper") {
        throw "Refusing to package against the legacy upstream repository (Bryson-he/laugh-clipper)."
    }
    if ($Repo -and ($Repo -notmatch '^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$')) {
        throw "Invalid GitHub repo '$Repo' (expected owner/repo)."
    }

    if (-not $TagName) {
        $TagName = "v$Version"
    }

    if (-not $SkipBuild) {
        $env:CLIP_IT_VERSION = $Version
        if ($Repo) { $env:CLIP_IT_REPO = $Repo }
        if ($FeedUrl) { $env:CLIP_IT_FEED_URL = $FeedUrl }
        if ($SignerThumbprint) { $env:CLIP_IT_SIGNER_THUMBPRINT = $SignerThumbprint }

        Write-Host "Building Clip it! v$Version (release)..."
        & cargo build --release
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release failed with exit code $LASTEXITCODE"
        }
    }

    $exeSrc = Join-Path $Root "target\release\clip-it.exe"
    if (-not (Test-Path -LiteralPath $exeSrc)) {
        throw "Expected release binary not found at $exeSrc"
    }
    if ((Get-Item -LiteralPath $exeSrc).VersionInfo.ProductVersion -ne $Version) {
        throw "The built binary does not match release version $Version."
    }

    $stageDir = Join-Path $Root "dist-rust\ClipIt"
    if (Test-Path -LiteralPath $stageDir) {
        $stage = Get-Item -LiteralPath $stageDir
        $stageParent = $stage.Parent
        if (($stage.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
            ($stageParent.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
            $stage.FullName -ne $stageDir) {
            throw "Unexpected staging directory at $stageDir."
        }
        Remove-Item -LiteralPath $stage.FullName -Recurse -Force
    }
    New-Item -ItemType Directory -Force -Path `
        (Join-Path $stageDir "assets"), `
        (Join-Path $stageDir "models\ced"), `
        (Join-Path $stageDir "models\kws"), `
        (Join-Path $stageDir "licenses\ffmpeg-build"), `
        (Join-Path $stageDir "release-notes") | Out-Null

    Copy-Item -LiteralPath $exeSrc -Destination (Join-Path $stageDir "clip-it.exe") -Force
    & (Join-Path $PSScriptRoot "bundle_ffmpeg.ps1") -Destination $stageDir
    if (-not (Test-Path -LiteralPath (Join-Path $stageDir "ffmpeg.exe") -PathType Leaf)) {
        throw "Required editor component ffmpeg.exe was not staged."
    }
    # Credits for everything we ship, plus the scripts that built ffmpeg.exe (required by its license).
    Copy-Item -Path (Join-Path $Root "licenses\*") -Destination (Join-Path $stageDir "licenses") -Force -ErrorAction Stop
    Copy-Item -Path (Join-Path $Root "tools\ffmpeg\*") -Destination (Join-Path $stageDir "licenses\ffmpeg-build") -Force -ErrorAction Stop
    & (Join-Path $PSScriptRoot "rust_licenses.ps1") -Out (Join-Path $stageDir "licenses\Rust-libraries.txt")
    # Every license file named in the notices must really be in the package.
    $notices = Get-Content -LiteralPath (Join-Path $stageDir "licenses\THIRD-PARTY-NOTICES.txt") -Raw
    foreach ($name in [regex]::Matches($notices, '(?<![\w\\.-])[\w.-]+\.txt') | ForEach-Object Value | Sort-Object -Unique) {
        if (-not (Test-Path -LiteralPath (Join-Path $stageDir "licenses\$name")) -and -not (Test-Path -LiteralPath (Join-Path $stageDir $name))) {
            throw "Missing license file: $name"
        }
    }
    foreach ($dll in @("sherpa-onnx-c-api.dll", "onnxruntime.dll")) {
        $dllSrc = Join-Path $Root "native\sherpa-onnx\$dll"
        Copy-Item -LiteralPath $dllSrc -Destination (Join-Path $stageDir $dll) -Force -ErrorAction Stop
    }
    foreach ($asset in @("icon.png")) {
        $assetSrc = Join-Path $Root "assets\$asset"
        if (Test-Path -LiteralPath $assetSrc) {
            Copy-Item -LiteralPath $assetSrc -Destination (Join-Path $stageDir "assets\$asset") -Force
        }
    }
    Copy-Item -Path (Join-Path $Root "models\ced\*") -Destination (Join-Path $stageDir "models\ced") -Force -ErrorAction Stop
    $vox = Join-Path $stageDir "models\voxnexus"
    New-Item -ItemType Directory -Path $vox -Force | Out-Null
    foreach ($name in @("encoder.onnx", "decoder.onnx", "joiner.onnx", "tokens.txt", "LICENSE", "NOTICE", "SHA256SUMS")) {
        Copy-Item -LiteralPath (Join-Path $Root "models\voxnexus\$name") -Destination $vox -ErrorAction Stop
    }
    foreach ($line in Get-Content -LiteralPath (Join-Path $vox "SHA256SUMS")) {
        if ($line -notmatch '^([a-f0-9]{64})  ((encoder|decoder|joiner)\.onnx|tokens\.txt)$') { throw "Invalid VoxNexus checksum entry" }
        if ((Get-FileHash -LiteralPath (Join-Path $vox $Matches[2])).Hash -ne $Matches[1]) { throw "VoxNexus checksum mismatch" }
    }
    # Light voice mode needs the keyword spotter model.
    Copy-Item -Path (Join-Path $Root "models\kws\*") -Destination (Join-Path $stageDir "models\kws") -Force
    if (-not (Test-Path -LiteralPath (Join-Path $stageDir "models\kws\tokens.txt") -PathType Leaf)) {
        throw "Required Light voice mode model (models\kws) was not staged."
    }
    if (Test-Path -LiteralPath (Join-Path $Root "release-notes")) {
        Copy-Item -Path (Join-Path $Root "release-notes\*") -Destination (Join-Path $stageDir "release-notes") -Force -ErrorAction SilentlyContinue
    }

    $probe = Start-Process -FilePath (Join-Path $stageDir "clip-it.exe") -WorkingDirectory $stageDir -ArgumentList "--check-package" -PassThru -Wait -ErrorAction Stop
    if ($probe.ExitCode -ne 0) { throw "Packaged AI runtime check failed: $($probe.ExitCode)" }

    if ($Repo -or $FeedUrl) {
        $feedObj = [ordered]@{
            channel = "clip-it"
        }
        if ($Repo) { $feedObj.repo = $Repo }
        if ($FeedUrl) { $feedObj.feed_url = $FeedUrl }
        if ($SignerThumbprint) { $feedObj.signer_thumbprint = $SignerThumbprint }
        $feedJson = $feedObj | ConvertTo-Json -Depth 4
        [System.IO.File]::WriteAllText((Join-Path $stageDir "update-feed.json"), $feedJson, [System.Text.UTF8Encoding]::new($false))
    }

    $distDir = Join-Path $Root "dist"
    New-Item -ItemType Directory -Force -Path $distDir | Out-Null

    $installerName = "ClipIt-Setup-$Version.exe"
    $installerPath = Join-Path $distDir $installerName
    if (Test-Path -LiteralPath $installerPath) {
        Remove-Item -LiteralPath $installerPath -Force
    }

    $isccCandidates = @(
        "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
        "${env:ProgramFiles}\Inno Setup 6\ISCC.exe",
        "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe"
    )
    $iscc = $isccCandidates | Where-Object { $_ -and (Test-Path -LiteralPath $_) } | Select-Object -First 1
    if (-not $iscc) {
        throw "Inno Setup (ISCC.exe) not found; install Inno Setup 6 to build $installerName."
    }

    Write-Host "Building Inno Setup installer $installerName..."
    & $iscc "/DAppVersion=$Version" "/DSourceDir=..\dist-rust\ClipIt" (Join-Path $Root "installer\ClipIt.iss")
    if ($LASTEXITCODE -ne 0) {
        throw "ISCC.exe failed with exit code $LASTEXITCODE"
    }

    Write-Host "Packaged Clip it! v${Version}:"
    Write-Host "  Staged app : $stageDir"
    Write-Host "  Installer  : $installerPath"
} finally {
    Pop-Location
}
