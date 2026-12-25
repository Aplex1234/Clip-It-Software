# KeepOpen is for a live design session. Stop it by creating target/design-preview/stop.flag.
param([switch]$KeepOpen)
$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..')
$dir = New-Item -ItemType Directory -Force target/design-preview
$log = Join-Path $dir 'build.log'
Add-Type -Name PreviewWindow -Namespace ClipIt -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("user32.dll", CharSet=System.Runtime.InteropServices.CharSet.Unicode)]
public static extern System.IntPtr FindWindow(System.IntPtr cls, string title);
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern uint GetWindowThreadProcessId(System.IntPtr h, out uint pid);
[System.Runtime.InteropServices.DllImport("user32.dll")]
public static extern bool PostMessage(System.IntPtr h, uint msg, System.IntPtr w, System.IntPtr l);
'@
function Close-DesignWindow($process) {
    $handle = [ClipIt.PreviewWindow]::FindWindow([IntPtr]::Zero, 'Clip it! | V2.21 Design Preview')
    [uint32]$owner = 0
    [void][ClipIt.PreviewWindow]::GetWindowThreadProcessId($handle, [ref]$owner)
    if ($owner -ne $process.Id) { return $false }
    return [ClipIt.PreviewWindow]::PostMessage($handle, 16, [IntPtr]::Zero, [IntPtr]::Zero)
}
$preview = $null
function Get-DesignRevision {
    (Get-ChildItem src -File -Recurse | ForEach-Object {
        "$($_.FullName) $($_.LastWriteTimeUtc.Ticks)"
    }) -join "`n"
}
function Build-DesignPreview {
    $build = Start-Process cargo.exe -ArgumentList 'build --locked --bin clip-it' -WindowStyle Hidden -PassThru -Wait -RedirectStandardError $log
    return $build.ExitCode -eq 0
}
$previous = ''
$stopFile = Join-Path $dir 'stop.flag'
$sessionLog = Join-Path $dir 'session.log'
$failures = 0
while ($true) {
    if (Test-Path -LiteralPath $stopFile) {
        Remove-Item -LiteralPath $stopFile
        if ($preview -and !$preview.HasExited) { [void](Close-DesignWindow $preview) }
        break
    }
    if ($preview -and $preview.HasExited) {
        if (!$KeepOpen) { break }
        $lifetime = ($preview.ExitTime - $preview.StartTime).TotalSeconds
        Add-Content $sessionLog "$(Get-Date -Format o) Preview exited $($preview.ExitCode) after $lifetime seconds"
        if ($lifetime -lt 8) { $failures++ } else { $failures = 0 }
        if ($failures -ge 3) { throw 'Repeated startup failure' }
        $preview = Start-Process $exe -ArgumentList '--design-preview' -WindowStyle Hidden -PassThru
        continue
    }
    Start-Sleep -Milliseconds 400
    $revision = Get-DesignRevision
    if ($revision -eq $previous) { continue }
    $previous = $revision
    if (!(Build-DesignPreview)) {
        if (!$preview) { throw (Get-Content $log -Raw) }
        continue
    }
    if ($preview) {
        if ($preview.HasExited) { $previous = ""; continue }
        $preview.Refresh()
        if (!(Close-DesignWindow $preview)) { Add-Content $sessionLog "Preview window unavailable"; continue }
        if (!$preview.WaitForExit(5000)) { throw 'Preview is still closing' }
    }
    $exe = Join-Path $dir "preview-$PID.exe"
    Copy-Item target/debug/clip-it.exe $exe -Force
    $preview = Start-Process $exe -ArgumentList '--design-preview' -WindowStyle Hidden -PassThru
}


