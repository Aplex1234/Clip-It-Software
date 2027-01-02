# Lists every Rust library inside the app with its license text.
# Runs at packaging time so the list always matches Cargo.lock.
param([Parameter(Mandatory)][string]$Out)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $HOME '.cargo' }
$Out = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Out)
Push-Location $root
try {
    $tree = & cargo tree --locked -e normal --target x86_64-pc-windows-msvc --prefix none --format '{p}|{l}|{r}'
    if ($LASTEXITCODE -ne 0) { throw 'cargo tree failed.' }
} finally { Pop-Location }
# Read after cargo tree, which unpacks any library that is not there yet.
$registries = @(Get-ChildItem -LiteralPath (Join-Path $cargoHome 'registry\src') -Directory -ErrorAction SilentlyContinue)
$gitCheckoutsRoot = Join-Path $cargoHome 'git\checkouts'
$gitCheckouts = if (Test-Path -LiteralPath $gitCheckoutsRoot) {
    @(Get-ChildItem -LiteralPath $gitCheckoutsRoot -Directory | Get-ChildItem -Directory)
} else { @() }

$crates = @{}
foreach ($line in $tree) {
    # Build-time macros never reach the finished app.
    if ($line -match '\(proc-macro\)' -or $line -match '^clip-it v') { continue }
    if ($line -notmatch '^(\S+) v([^ |]+)[^|]*\|([^|]*)\|(\S*)') { throw "Unexpected cargo output: $line" }
    $crates["$($Matches[1]) $($Matches[2])"] = @{ Name=$Matches[1]; Version=$Matches[2]; License=$Matches[3]; Url=$Matches[4] }
}
if ($crates.Count -lt 100) { throw "Only $($crates.Count) Rust libraries found." }

$texts = [ordered]@{}
$list = foreach ($key in ($crates.Keys | Sort-Object)) {
    $crate = $crates[$key]
    $folder = $registries | ForEach-Object { Join-Path $_.FullName "$($crate.Name)-$($crate.Version)" } |
        Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    if (!$folder) {
        $folder = $gitCheckouts | Where-Object {
            $parentName = Split-Path -Leaf (Split-Path -Parent $_.FullName)
            $manifest = Join-Path $_.FullName 'Cargo.toml'
            ($parentName -like "$($crate.Name)-*") -and (Test-Path -LiteralPath $manifest)
        } | Select-Object -First 1 -ExpandProperty FullName
    }
    if (!$folder) { throw "Source folder missing for $key." }
    $files = @(Get-ChildItem -LiteralPath $folder -File |
        Where-Object { $_.Name -match '^(licen[sc]e|copying|copyright|notice|unlicense)' -and $_.Extension -notin '.toml', '.html' })
    # Where a library offers a choice that includes MIT, use MIT.
    if ($crate.License -match 'MIT' -and $crate.License -match ' OR |/' -and $crate.License -notmatch ' AND ' -and @($files | Where-Object Name -match 'MIT').Count) {
        $files = @($files | Where-Object { $_.Name -notmatch 'APACHE|ZLIB|UNLICENSE|BSD|BSL|ISC|0BSD|CC0' })
    }
    if (!$files.Count) {
        # A few libraries publish no license file. Their project's text is kept in license-texts.
        $files = @(Get-ChildItem -LiteralPath (Join-Path $PSScriptRoot 'license-texts') -File |
            Where-Object { $crate.Name -like "$($_.BaseName)*" -or ($_.BaseName -eq 'egui' -and $crate.Name -in 'eframe', 'emath', 'epaint', 'ecolor') })
    }
    if (!$files.Count) { throw "No license text for $key. Add one to tools\license-texts." }
    # Some libraries carry other projects' code in subfolders, each with its own license.
    $files += @(Get-ChildItem -LiteralPath $folder -Directory | Get-ChildItem -File -Recurse |
        Where-Object { $_.Name -match '^(licen[sc]e|copying|copyright|notice|unlicense)' -and $_.Extension -notin '.toml', '.html', '.rs' })
    foreach ($file in $files) {
        $text = ([IO.File]::ReadAllText($file.FullName) -replace "`r", '').Trim()
        $id = $text -replace '\s+', ' '
        if (!$texts.Contains($id)) { $texts[$id] = @{ Text=$text; Users=[Collections.Generic.List[string]]::new() } }
        if (!$texts[$id].Users.Contains($key)) { $texts[$id].Users.Add($key) }
    }
    "$key | $($crate.License) | $($crate.Url)"
}
$rule = '=' * 78
$body = @('Rust libraries in Clip it!', '',
    'Source code for each library is at the link beside it and at https://crates.io.',
    'Clip it! uses them unmodified.', '') + $list
foreach ($entry in $texts.Values) { $body += @('', $rule, ($entry.Users -join ', '), $rule, '', $entry.Text) }
[IO.File]::WriteAllText($Out, (($body -join "`n") -replace "`n", "`r`n") + "`r`n", [Text.UTF8Encoding]::new($false))
Write-Host "Listed $($crates.Count) Rust libraries and $($texts.Count) license texts."
