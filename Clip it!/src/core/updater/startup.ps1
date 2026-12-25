# Embedded in Clip it!. Only the updater supplies these values, never a script on disk.
$ErrorActionPreference = 'Stop'
$parent = [System.Diagnostics.Process]::GetProcessById([int]$env:CLIP_PARENT)
$guard = [IO.File]::Open($env:CLIP_LOCK, 'OpenOrCreate', 'ReadWrite', 'None')
$folder = [IO.Path]::GetDirectoryName($env:CLIP_TARGET)
$launch = @{ FilePath=$env:CLIP_TARGET; WorkingDirectory=$folder }
if ($env:CLIP_MINIMIZED -eq '1') { $launch.ArgumentList = '--minimized' }
$backup = Join-Path ([IO.Path]::GetDirectoryName($env:CLIP_RESULT)) ('recovery-' + [guid]::NewGuid().ToString('N'))
$health = Join-Path ([IO.Path]::GetDirectoryName($env:CLIP_RESULT)) ('startup-health-' + [guid]::NewGuid().ToString('N') + '.ok')
$healthTimeoutMs = 30000
if ($env:CLIP_HEALTH_TIMEOUT_MS) { [void][int]::TryParse($env:CLIP_HEALTH_TIMEOUT_MS, [ref]$healthTimeoutMs) }
$stableMs = 3000
if ($env:CLIP_STABLE_MS) { [void][int]::TryParse($env:CLIP_STABLE_MS, [ref]$stableMs) }
$changed = $false
$running = $false
$app = $null
$probe = $null
function Save-Result {
    $result = @{status=$status; target_version=$env:CLIP_VERSION; message=$message} | ConvertTo-Json -Compress
    [IO.File]::WriteAllText($env:CLIP_RESULT, $result, [Text.UTF8Encoding]::new($false))
}
try {
    if (-not $parent.WaitForExit(30000)) { exit 1 }
    $status = 'install_failed'
    try {
        # Pin the file against writes and replacement until Setup exits.
        $file = [IO.File]::Open($env:CLIP_SETUP, 'Open', 'Read', 'Read')
        try {
            $sha = [Security.Cryptography.SHA256]::Create()
            try {
                $digest = [BitConverter]::ToString($sha.ComputeHash($file)).Replace('-', '')
            } finally { $sha.Dispose() }
            if ($digest -ne $env:CLIP_SHA) { throw 'Installer checksum changed after verification.' }
            # Only copy app payloads. Never snapshot or replace the user's profile or recordings.
            [void][IO.Directory]::CreateDirectory($backup)
            $payload = @('models','assets','licenses','release-notes','ffmpeg.exe','FFmpeg-LICENSE.txt','FFmpeg-README.txt','onnxruntime.dll','sherpa-onnx-c-api.dll','update-feed.json',[IO.Path]::GetFileName($env:CLIP_TARGET))
            foreach ($name in $payload) {
                $source = Join-Path $folder $name
                if (Test-Path -LiteralPath $source) {
                    Copy-Item -LiteralPath $source -Destination $backup -Recurse -Force
                }
            }
            if (-not [IO.File]::Exists((Join-Path $backup ([IO.Path]::GetFileName($env:CLIP_TARGET))))) { throw 'Could not back up Clip it!' }
            $changed = $true
            $options = '/SP- /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /NOCLOSEAPPLICATIONS /CLIPSTARTUP=1 /DIR=' + [char]34 + $folder + [char]34
            $setup = Start-Process -FilePath $env:CLIP_SETUP -ArgumentList $options -PassThru
            # Wait on Setup itself. -Wait also tracks its child processes and can hang after Setup exits.
            # Reading the handle keeps the exit code available.
            [void]$setup.Handle
            $setup.WaitForExit()
            if ($setup.ExitCode -ne 0) { throw ('Setup exited with code ' + $setup.ExitCode) }
        } finally { $file.Dispose() }
        $installed = [Diagnostics.FileVersionInfo]::GetVersionInfo($env:CLIP_TARGET)
        $actual = '{0}.{1}.{2}' -f $installed.FileMajorPart,$installed.FileMinorPart,$installed.FileBuildPart
        if ($actual -ne $env:CLIP_VERSION) { throw ('Setup left version ' + $actual + ' installed.') }
        $probe = Start-Process -FilePath $env:CLIP_TARGET -WorkingDirectory $folder -PassThru -ArgumentList '--check-package'
        if (-not $probe.WaitForExit(60000)) {
            try { $probe.Kill(); [void]$probe.WaitForExit(5000) } catch {}
            throw 'The new version did not finish checking its files.'
        }
        if ($probe.ExitCode -ne 0) { throw 'The new version could not load its files.' }
        $guard.Dispose()
        $guard = $null
        try { if ([IO.File]::Exists($health)) { [IO.File]::Delete($health) } } catch {}
        $env:CLIP_STARTUP_HEALTH = $health
        try {
            $app = Start-Process @launch -PassThru
        } finally {
            Remove-Item Env:CLIP_STARTUP_HEALTH -ErrorAction SilentlyContinue
        }
        $confirmed = $false
        $sw = [Diagnostics.Stopwatch]::StartNew()
        while ($sw.ElapsedMilliseconds -lt $healthTimeoutMs) {
            if ([IO.File]::Exists($health)) {
                $reported = ''
                try { $reported = [IO.File]::ReadAllText($health).Trim() } catch {}
                if ($reported -eq $env:CLIP_VERSION) {
                    $confirmed = $true
                    break
                }
            }
            if ($app.HasExited) {
                throw ('The new version exited before confirming startup (code ' + $app.ExitCode + ').')
            }
            Start-Sleep -Milliseconds 150
        }
        if (-not $confirmed) {
            try { if (-not $app.HasExited) { $app.Kill(); [void]$app.WaitForExit(5000) } } catch {}
            throw 'The new version did not finish starting up.'
        }
        if ($stableMs -gt 0 -and $app.WaitForExit($stableMs) -and $app.ExitCode -ne 0) {
            throw 'The new version crashed shortly after startup.'
        }
        $running = $true
        $status = 'applied'
        $message = 'Update installed.'
        try { [IO.File]::Delete($env:CLIP_SETUP) } catch {}
    } catch {
        $message = $_.Exception.Message
        if ($changed) {
            try {
                if (-not $guard) {
                    $guard = [IO.File]::Open($env:CLIP_LOCK, 'OpenOrCreate', 'ReadWrite', 'None')
                }
                if ($app -and -not $app.HasExited) {
                    try { $app.Kill(); [void]$app.WaitForExit(5000) } catch {}
                    if (-not $app.HasExited) { throw 'The new version is still running.' }
                }
                if ($probe -and -not $probe.HasExited) {
                    try { $probe.Kill(); [void]$probe.WaitForExit(5000) } catch {}
                    if (-not $probe.HasExited) { throw 'The file check is still running.' }
                }
                foreach ($name in $payload) {
                    $source = Join-Path $backup $name
                    $dest = Join-Path $folder $name
                    if (Test-Path -LiteralPath $source -PathType Container) {
                        if (Test-Path -LiteralPath $dest) { Remove-Item -LiteralPath $dest -Recurse -Force }
                        Copy-Item -LiteralPath $source -Destination $folder -Recurse -Force
                    } elseif (Test-Path -LiteralPath $source) {
                        Copy-Item -LiteralPath $source -Destination $folder -Force
                    } elseif (Test-Path -LiteralPath $dest) {
                        Remove-Item -LiteralPath $dest -Recurse -Force
                    }
                }
                $status = 'rolled_back'
                $message = 'Update failed. Restored your previous version. ' + $message
            } catch {
                $status = 'rollback_failed'
                $message = 'Update recovery failed. Backup: ' + $backup + '. ' + $_.Exception.Message
            }
        }
    }
    if (-not $running) { try { Save-Result } catch {} }
} finally {
    if ($guard) { $guard.Dispose() }
    try { if ([IO.File]::Exists($health)) { [IO.File]::Delete($health) } } catch {}
}
if ($status -ne 'rollback_failed') {
    if (-not $running) { Start-Process @launch }
    if ([IO.Directory]::Exists($backup)) { [IO.Directory]::Delete($backup, $true) }
}
