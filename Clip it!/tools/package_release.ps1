<#
.SYNOPSIS
    Packages the single-file Clip it! Windows installer.
.DESCRIPTION
    Builds (unless -SkipBuild is set), stages the Clip it! bundle under
    dist-rust\ClipIt, and builds the Inno Setup installer
    dist\ClipIt-Setup-<ver>.exe.
    With -Store it builds dist\ClipIt-Store-<ver>.msix for the Microsoft Store instead.
    That package is unsigned. Microsoft signs it after review.
#>
[CmdletBinding()]
param(
    [string]$Version = "",
    [string]$Repo = "",
    [string]$FeedUrl = "",
    [string]$TagName = "",
    [string]$SignerThumbprint = "",
    [switch]$Store,
    [switch]$PortableOnly,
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
        $features = if ($Store) { @("--features", "store-build") } else { @() }
        # Build the Microsoft C++ runtime into the app. A clean PC may not have it installed.
        $oldFlags = $env:RUSTFLAGS
        $env:RUSTFLAGS = "$oldFlags -C target-feature=+crt-static".Trim()
        try { & cargo build --locked --release @features } finally { $env:RUSTFLAGS = $oldFlags }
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

    if ([Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($exeSrc)) -match '(?i)vcruntime140\w*\.dll') {
        throw "clip-it.exe needs the Microsoft C++ runtime, which a clean PC may not have. Run again without -SkipBuild."
    }

    # Never put the self-updating build in the Store package, or the Store build in the installer.
    $isStoreBuild = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($exeSrc)).Contains("The Microsoft Store keeps Clip it! up to date.")
    if ($isStoreBuild -ne [bool]$Store) {
        throw "target\release holds the wrong build for this package. Run again without -SkipBuild."
    }

    $stageDir = Join-Path $Root $(if ($Store) { "dist-rust\ClipItStore" } else { "dist-rust\ClipIt" })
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
    if ($Store) {
        # Older notes talk about the installer and self-updates, which the Store version does not have.
        Copy-Item -LiteralPath (Join-Path $Root "release-notes\v$Version.md") -Destination (Join-Path $stageDir "release-notes") -ErrorAction Stop
    } elseif (Test-Path -LiteralPath (Join-Path $Root "release-notes")) {
        Copy-Item -Path (Join-Path $Root "release-notes\*") -Destination (Join-Path $stageDir "release-notes") -Force -ErrorAction SilentlyContinue
    }

    $probe = Start-Process -FilePath (Join-Path $stageDir "clip-it.exe") -WorkingDirectory $stageDir -ArgumentList "--check-package" -PassThru -Wait -ErrorAction Stop
    if ($probe.ExitCode -ne 0) { throw "Packaged AI runtime check failed: $($probe.ExitCode)" }

    if ($Store) {
        $sdk = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*\x64\makeappx.exe" -ErrorAction SilentlyContinue |
            Sort-Object { [version]$_.Directory.Parent.Name } | Select-Object -Last 1
        if (-not $sdk) { throw "makeappx.exe not found; install the Windows SDK to build the Store package." }
        $makepri = Join-Path $sdk.DirectoryName "makepri.exe"
        $storeSrc = Join-Path $Root "installer\store"

        $manifest = [IO.File]::ReadAllText((Join-Path $storeSrc "AppxManifest.xml")).Replace("{VERSION}", $Version)
        $manifestPath = Join-Path $stageDir "AppxManifest.xml"
        [IO.File]::WriteAllText($manifestPath, $manifest, [Text.UTF8Encoding]::new($false))

        # Index only the icons, so Windows can pick the right size for each place.
        $priRoot = Join-Path $Root "dist-rust\store-icons"
        if (Test-Path -LiteralPath $priRoot) { Remove-Item -LiteralPath $priRoot -Recurse -Force }
        New-Item -ItemType Directory -Path (Join-Path $priRoot "store") -Force | Out-Null
        Copy-Item -Path (Join-Path $storeSrc "images\*.png") -Destination (Join-Path $priRoot "store")
        Copy-Item -LiteralPath (Join-Path $priRoot "store") -Destination $stageDir -Recurse
        $priConfig = Join-Path $Root "dist-rust\store-priconfig.xml"
        & $makepri createconfig /cf $priConfig /dq en-US /o | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "makepri createconfig failed with exit code $LASTEXITCODE" }
        # Without this, larger icons go to a separate file that a single package never loads.
        $pri = [xml](Get-Content -LiteralPath $priConfig -Raw)
        $split = $pri.SelectSingleNode("/resources/packaging")
        if ($split) { [void]$split.ParentNode.RemoveChild($split); $pri.Save($priConfig) }
        & $makepri new /pr $priRoot /cf $priConfig /mn $manifestPath /of (Join-Path $stageDir "resources.pri") /o | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "makepri new failed with exit code $LASTEXITCODE" }

        $distDir = Join-Path $Root "dist"
        New-Item -ItemType Directory -Force -Path $distDir | Out-Null
        $msix = Join-Path $distDir "ClipIt-Store-$Version.msix"
        & $sdk.FullName pack /d $stageDir /p $msix /o | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "makeappx failed with exit code $LASTEXITCODE" }
        Write-Host "Packaged Clip it! v$Version for the Microsoft Store: $msix"
        return
    }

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

    # Always package the portable ZIP alongside the installer.
    $portableStage = Join-Path $Root "dist-rust\ClipItPortable"
    if (Test-Path -LiteralPath $portableStage) {
        Remove-Item -LiteralPath $portableStage -Recurse -Force
    }
    Copy-Item -LiteralPath $stageDir -Destination $portableStage -Recurse -Force
    New-Item -ItemType Directory -Force -Path (Join-Path $portableStage "data") | Out-Null
    $portableReadme = @(
        "Clip it! Portable Mode"
        ""
        "This file tells Clip it! to store all settings, clip history, logs, and"
        "downloaded models inside the 'data' folder right next to clip-it.exe."
        ""
        "To update later, download the new portable ZIP and extract it over this"
        "folder. Your 'data' folder and settings will stay intact."
        ""
        "Delete this file if you want Clip it! to use the standard Windows AppData folder."
    ) -join "`r`n"
    [System.IO.File]::WriteAllText(
        (Join-Path $portableStage "portable.txt"),
        $portableReadme + "`r`n",
        [System.Text.UTF8Encoding]::new($false)
    )

    $portableZipName = "ClipIt-Portable-$Version.zip"
    $portableZipPath = Join-Path $distDir $portableZipName
    if (Test-Path -LiteralPath $portableZipPath) {
        Remove-Item -LiteralPath $portableZipPath -Force
    }
    Write-Host "Building portable archive $portableZipName..."
    Compress-Archive -Path (Join-Path $portableStage "*") -DestinationPath $portableZipPath -CompressionLevel Optimal
    if (-not (Test-Path -LiteralPath $portableZipPath)) {
        throw "Failed to create portable archive at $portableZipPath."
    }

    if ($PortableOnly) {
        Write-Host "Packaged Clip it! v${Version} (portable only):"
        Write-Host "  Portable folder : $portableStage"
        Write-Host "  Portable ZIP    : $portableZipPath"
        return
    }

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
    Write-Host "  Staged app   : $stageDir"
    Write-Host "  Installer    : $installerPath"
    Write-Host "  Portable ZIP : $portableZipPath"
} finally {
    Pop-Location
}
