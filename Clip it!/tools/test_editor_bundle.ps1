param([Parameter(Mandatory)][string]$Bundle)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$Bundle = (Resolve-Path -LiteralPath $Bundle).Path
if (!(Test-Path -LiteralPath (Join-Path $Bundle 'clip-it.exe') -PathType Leaf)) {
    throw 'Missing clip-it.exe'
}
& (Join-Path $PSScriptRoot 'bundle_ffmpeg.ps1') -Destination $Bundle -VerifyOnly
Push-Location (Split-Path -Parent $PSScriptRoot)
try {
    $build = & cargo test --locked --test editor --no-run --message-format=json-render-diagnostics
    if ($LASTEXITCODE -ne 0) { throw 'Could not build editor export tests.' }
    $test = $build | ForEach-Object { ConvertFrom-Json $_ } |
        Where-Object { $_.reason -eq 'compiler-artifact' -and $_.target.name -eq 'editor' -and $_.executable } |
        Select-Object -Last 1
    if (!$test) { throw 'Editor test executable missing.' }
    $probe = Join-Path $Bundle ("editor-test-" + [guid]::NewGuid() + ".exe")
    Copy-Item -LiteralPath $test.executable -Destination $probe
    try {
        $listed = & $probe --ignored --list
        if ($LASTEXITCODE -ne 0) { throw 'Could not list the editor export tests.' }
        & $probe
        if ($LASTEXITCODE -ne 0) { throw 'Editor checks failed.' }
        foreach ($name in 'real_exports', 'long_cuts_keep_the_original_frames', 'fit_for_discord_stays_under_the_limit', 'editing_an_outside_file_saves_into_the_clips_folder') {
            if ($listed -notcontains "${name}: test") { throw "Required $name test was not found." }
            & $probe --ignored --exact $name --nocapture
            if ($LASTEXITCODE -ne 0) { throw "Installed editor check failed: $name" }
        }
    } finally { Remove-Item -LiteralPath $probe }
} finally { Pop-Location }
