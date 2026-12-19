<#
Build the Windows release of HaCARs: a ZIP archive in dist/.

    powershell -ExecutionPolicy Bypass -File packaging/windows/build.ps1

Needs Rust with the MSVC toolchain (Visual Studio's C++ build tools and the Windows SDK,
which rustup offers to install) and Python 3. The C runtime is built into the programs,
so they run on any Windows 10 or 11 without installing anything.
#>
param()
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
Set-Location (Join-Path $PSScriptRoot '..\..')
$root = (Get-Location).Path

function Check([string]$what) {
    if ($LASTEXITCODE -ne 0) { throw "$what failed ($LASTEXITCODE)" }
}

# `python` may be Windows' placeholder that offers the Store instead: ask each in turn
# where the real one is.
$python = $null
foreach ($candidate in @('py', '-3'), @('python3'), @('python')) {
    $found = try { & $candidate[0] @($candidate | Select-Object -Skip 1) -c 'import sys; print(sys.executable)' 2>$null } catch { $null }
    if ($found -and $LASTEXITCODE -eq 0) { $python = "$found".Trim(); break }
}
if (-not $python) { throw 'Install Python 3 first (python.org, or winget install Python.Python.3)' }

$target = 'x86_64-pc-windows-msvc'
# Its own target folder, because the flags differ from those of a normal build.
$env:CARGO_TARGET_DIR = Join-Path $root 'target\windows-dist'
$env:RUSTFLAGS = '-C target-feature=+crt-static'
cargo build --locked --profile dist --target $target -p hacars -p hacars_server -p hacars_cli
Check 'cargo build'
Remove-Item Env:RUSTFLAGS
$built = Join-Path $env:CARGO_TARGET_DIR "$target\dist"
$programs = 'hacars.exe', 'hacars_server.exe', 'hacars-cli.exe'

$version = ((cargo pkgid -p hacars) -replace '.*[#@]', '').Trim()
$name = "hacars-$version-windows-x86_64"

# Nothing to install first: no program may ask for the C runtime's DLLs.
foreach ($program in $programs) {
    $text = [System.Text.Encoding]::ASCII.GetString([System.IO.File]::ReadAllBytes((Join-Path $built $program)))
    if ($text -match '(?i)(vcruntime|msvcp)\d+\.dll|api-ms-win-crt') {
        throw "$program needs $($Matches[0]), which a fresh Windows may not have"
    }
}

$stage = Join-Path $env:CARGO_TARGET_DIR 'stage'
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
$dir = Join-Path $stage $name
New-Item -ItemType Directory -Force $dir | Out-Null
foreach ($program in $programs) { Copy-Item (Join-Path $built $program) $dir }
& $python packaging/pack.py (Join-Path $dir 'hacars.pak')
Check 'pack.py'
# Licence texts aren't all ASCII: Python writes UTF-8, and PowerShell must read it as such.
$env:PYTHONIOENCODING = 'utf-8'
$encoding = [Console]::OutputEncoding
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
try {
    $licences = & $python packaging/third-party.py $target hacars hacars_server hacars_cli
    if ($LASTEXITCODE -ne 0) { throw 'third-party.py failed' }
} finally {
    [Console]::OutputEncoding = $encoding
}
$crlf = ($licences -join "`r`n") + "`r`n"
[System.IO.File]::WriteAllText((Join-Path $dir 'THIRD-PARTY.txt'), $crlf, [System.Text.UTF8Encoding]::new($false))
# Notepad understands either line ending, but older tools only Windows' own.
foreach ($file in 'crates/hacars/assets/CREDITS.md', 'LICENSE.md', 'NOTICE.md', 'packaging/windows/README.txt') {
    $text = [System.IO.File]::ReadAllText((Join-Path $root $file)) -replace "`r?`n", "`r`n"
    [System.IO.File]::WriteAllText((Join-Path $dir (Split-Path $file -Leaf)), $text, [System.Text.UTF8Encoding]::new($false))
}

# Files carry the time of the commit, so the same commit gives the same archive.
$epoch = [long](git log -1 --format=%ct)
$time = [DateTimeOffset]::FromUnixTimeSeconds($epoch).UtcDateTime
New-Item -ItemType Directory -Force 'dist' | Out-Null
$zip = Join-Path $root "dist\$name.zip"
if (Test-Path $zip) { Remove-Item $zip }
Add-Type -AssemblyName System.IO.Compression
$stream = [System.IO.File]::Open($zip, [System.IO.FileMode]::CreateNew)
$archive = New-Object System.IO.Compression.ZipArchive $stream, ([System.IO.Compression.ZipArchiveMode]::Create)
try {
    foreach ($file in Get-ChildItem -File $dir | Sort-Object Name) {
        # The pack is MP3 and JPEG already: squeezing it again only costs time.
        $level = if ($file.Extension -eq '.pak') { 'NoCompression' } else { 'Optimal' }
        $entry = $archive.CreateEntry("$name/$($file.Name)", [System.IO.Compression.CompressionLevel]$level)
        $entry.LastWriteTime = $time
        $out = $entry.Open()
        try {
            $in = [System.IO.File]::OpenRead($file.FullName)
            try { $in.CopyTo($out) } finally { $in.Dispose() }
        } finally {
            $out.Dispose()
        }
    }
} finally {
    $archive.Dispose()
    $stream.Dispose()
}

$hash = (Get-FileHash -Algorithm SHA256 $zip).Hash.ToLower()
[System.IO.File]::WriteAllText((Join-Path $root 'dist\SHA256SUMS-windows'), "$hash  $name.zip`n")
Get-Item $zip | Select-Object Name, @{ n = 'MiB'; e = { [math]::Round($_.Length / 1MB, 1) } } | Format-Table -AutoSize
