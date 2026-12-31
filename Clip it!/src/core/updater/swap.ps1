# Embedded in Clip it!. The updater passes every value through the environment, so no
# path or version is ever read as code.
$ErrorActionPreference = 'Stop'
$pidToWait = [int]$env:CLIP_SWAP_PID
$src = $env:CLIP_SWAP_SOURCE
$dst = $env:CLIP_SWAP_TARGET
$expectedSha = $env:CLIP_SWAP_SHA
$targetVersion = $env:CLIP_SWAP_VERSION
$statusFile = $env:CLIP_SWAP_STATUS
$relaunchArgs = @("$env:CLIP_SWAP_ARGS".Split("`n", [StringSplitOptions]::RemoveEmptyEntries))
# Clip it! starts from here, so do not hand these on to it.
Remove-Item Env:CLIP_SWAP_*
function Write-UpdateStatus([string]$status, [string]$message) {
    try {
        $dir = Split-Path -Parent $statusFile
        if ($dir -and -not (Test-Path -LiteralPath $dir)) {
            New-Item -ItemType Directory -Force -Path $dir | Out-Null
        }
        $payload = @{ status = $status; target_version = $targetVersion; message = $message } | ConvertTo-Json -Compress
        $utf8 = New-Object System.Text.UTF8Encoding($false)
        [System.IO.File]::WriteAllText($statusFile, $payload, $utf8)
    } catch {}
}
function Start-TargetApp([string]$exePath) {
    $workDir = Split-Path -Parent $exePath
    if ($relaunchArgs.Count -gt 0) {
        return Start-Process -FilePath $exePath -ArgumentList $relaunchArgs -WorkingDirectory $workDir -PassThru
    } else {
        return Start-Process -FilePath $exePath -WorkingDirectory $workDir -PassThru
    }
}
function Get-FileSha256Hex([string]$filePath) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    try {
        $fs = [System.IO.File]::Open($filePath, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, [System.IO.FileShare]::ReadWrite)
        try {
            $hashBytes = $sha.ComputeHash($fs)
            return ([System.BitConverter]::ToString($hashBytes) -replace '-', '').ToLowerInvariant()
        } finally {
            $fs.Dispose()
        }
    } finally {
        $sha.Dispose()
    }
}
$exited = $false
for ($i = 0; $i -lt 200; $i++) {
    if (-not (Get-Process -Id $pidToWait -ErrorAction SilentlyContinue)) {
        $exited = $true
        break
    }
    Start-Sleep -Milliseconds 150
}
if (-not $exited) {
    Write-UpdateStatus 'timeout' 'Timed out waiting for Clip it! to exit before updating.'
    Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue
    exit 1
}
try {
    if (-not (Test-Path -LiteralPath $src)) { throw 'Staged update file is missing.' }
    $actualHash = Get-FileSha256Hex $src
    if ($actualHash -ne $expectedSha) { throw "Staged update SHA-256 mismatch." }
} catch {
    Write-UpdateStatus 'verification_failed' $_.Exception.Message
    Remove-Item -LiteralPath $src -Force -ErrorAction SilentlyContinue
    try { Start-TargetApp $dst | Out-Null } catch {}
    Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue
    exit 1
}
$stage = "$dst.new.$pidToWait"
$backup = "$dst.bak.$pidToWait"
try {
    Copy-Item -LiteralPath $src -Destination $stage -Force -ErrorAction Stop
    $stageHash = Get-FileSha256Hex $stage
    if ($stageHash -ne $expectedSha) { throw 'Staged copy checksum mismatch after copy.' }
} catch {
    Remove-Item -LiteralPath $stage -Force -ErrorAction SilentlyContinue
    Write-UpdateStatus 'stage_failed' ('Could not stage update safely: ' + $_.Exception.Message)
    try { Start-TargetApp $dst | Out-Null } catch {}
    Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue
    exit 1
}
$swapped = $false
$lastErr = ''
for ($i = 0; $i -lt 40; $i++) {
    try {
        if (Test-Path -LiteralPath $backup) { throw 'A previous backup is already present.' }
        [System.IO.File]::Replace($stage, $dst, $backup, $true)
        $swapped = $true
        break
    } catch {
        $lastErr = $_.Exception.Message
        if (Test-Path -LiteralPath $backup) {
            if (-not (Test-Path -LiteralPath $dst)) {
                try { Move-Item -LiteralPath $backup -Destination $dst -ErrorAction Stop } catch {}
            }
            break
        }
        Start-Sleep -Milliseconds 250
    }
}
if (-not $swapped) {
    Remove-Item -LiteralPath $stage -Force -ErrorAction SilentlyContinue
    Write-UpdateStatus 'swap_failed' ('Could not replace executable; previous version preserved. ' + $lastErr)
    try { Start-TargetApp $dst | Out-Null } catch {}
    Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue
    exit 1
}
$launchFailed = $false
$launchErr = ''
try {
    $proc = Start-TargetApp $dst
    Start-Sleep -Milliseconds 1000
    $proc.Refresh()
    if ($proc.HasExited) {
        $launchFailed = $true
        $launchErr = "Updated app exited immediately with code $($proc.ExitCode)."
    }
} catch {
    $launchFailed = $true
    $launchErr = 'Updated app failed to start: ' + $_.Exception.Message
}
if ($launchFailed) {
    $failedPath = "$dst.failed.$pidToWait"
    try {
        if (Test-Path -LiteralPath $dst) { Move-Item -LiteralPath $dst -Destination $failedPath -Force -ErrorAction SilentlyContinue }
        if (Test-Path -LiteralPath $backup) { Move-Item -LiteralPath $backup -Destination $dst -Force -ErrorAction Stop }
        Remove-Item -LiteralPath $failedPath -Force -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath $src -Force -ErrorAction SilentlyContinue
        Write-UpdateStatus 'rolled_back' ("Update v$targetVersion failed on startup and was rolled back to the previous version. " + $launchErr)
        try { Start-TargetApp $dst | Out-Null } catch {}
    } catch {
        Write-UpdateStatus 'rollback_failed' ("Update v$targetVersion failed ($launchErr) and rollback hit an error: " + $_.Exception.Message)
    }
    Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue
    exit 1
}
Remove-Item -LiteralPath $backup -Force -ErrorAction SilentlyContinue
Remove-Item -LiteralPath $src -Force -ErrorAction SilentlyContinue
Write-UpdateStatus 'applied' "Updated Clip it! cleanly to v$targetVersion."
Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue
exit 0
