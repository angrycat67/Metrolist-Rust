# Package an existing release build. No install, signing, upload or network calls.
[CmdletBinding()]
param(
    [ValidateSet('x86_64-pc-windows-gnu', 'x86_64-pc-windows-msvc')]
    [string]$Target,
    [string]$ReleaseDir
)
Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$workspace = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..')).Path
if (-not $Target) {
    $versionInfo = & rustc -vV
    $hostLine = $versionInfo | Where-Object { $_ -match '^host: ' }
    if ($LASTEXITCODE -ne 0 -or $hostLine -notmatch '^host: (x86_64-pc-windows-(?:gnu|msvc))$') {
        throw 'Specify the Windows x64 build triple with -Target.'
    }
    $Target = $Matches[1]
}
$manifest = Join-Path $workspace 'Cargo.toml'
$raw = & cargo metadata --manifest-path $manifest --format-version 1 --locked --offline --filter-platform $Target
if ($LASTEXITCODE -ne 0) { throw 'Cargo metadata failed. Build the locked workspace for this target first.' }
$metadata = $raw | ConvertFrom-Json
$app = $metadata.packages | Where-Object { $_.name -eq 'metrolist-rust' }
if (-not $app) { throw 'Could not identify the Metrolist Rust app in this workspace.' }
if (-not $ReleaseDir) {
    $ReleaseDir = Join-Path $metadata.target_directory 'release'
    $explicitTarget = Join-Path $metadata.target_directory "$Target\release"
    if (Test-Path -LiteralPath (Join-Path $explicitTarget 'metrolist-rust.exe') -PathType Leaf) {
        $ReleaseDir = $explicitTarget
    }
}
$ReleaseDir = (Resolve-Path -LiteralPath $ReleaseDir).Path

function Assert-Amd64Binary([string]$Path) {
    $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($Path))
    try {
        $reader.BaseStream.Position = 0x3c
        $reader.BaseStream.Position = $reader.ReadUInt32()
        if ($reader.ReadUInt32() -ne 0x4550 -or $reader.ReadUInt16() -ne 0x8664) {
            throw "Expected a Windows x64 binary at $Path"
        }
    } finally { $reader.Dispose() }
}

$abi = ($Target -split '-')[-1]
$name = "Metrolist-Rust-$($app.version)-windows-x64-$abi"
$dist = Join-Path $workspace 'dist'
$output = Join-Path $dist $name
$files = [ordered]@{
    'metrolist-rust.exe' = Join-Path $ReleaseDir 'metrolist-rust.exe'
    'README.md' = Join-Path $workspace 'README.md'
    'VERIFICATION.md' = Join-Path $workspace 'VERIFICATION.md'
    'CREDITS.md' = Join-Path $workspace 'CREDITS.md'
    'LICENSE' = Join-Path $workspace 'LICENSE'
    'LICENSE-Material-Symbols.txt' = Join-Path $workspace 'assets\material-symbols\LICENSE'
}
Assert-Amd64Binary $files['metrolist-rust.exe']

# webview2-com-sys links the loader statically under MSVC. GNU needs the
# DLL next to the executable. Cargo versions differ in how they nest OUT_DIR.
if ($abi -eq 'gnu') {
    $loaderPackage = $metadata.packages | Where-Object { $_.name -eq 'webview2-com-sys' }
    $loaderSource = Join-Path (Split-Path -Parent $loaderPackage.manifest_path) 'x64\WebView2Loader.dll'
    $pinnedHash = (Get-FileHash -Algorithm SHA256 -LiteralPath $loaderSource).Hash
    $loader = Get-ChildItem -LiteralPath (Join-Path $ReleaseDir 'build') -Filter 'webview2-com-sys*' -Directory |
        Get-ChildItem -Recurse -Filter 'WebView2Loader.dll' -File |
        Where-Object { $_.Directory.Name -eq 'x64' -and (Get-FileHash -Algorithm SHA256 -LiteralPath $_.FullName).Hash -eq $pinnedHash } |
        Select-Object -First 1
    if (-not $loader) { throw 'Missing matching WebView2Loader.dll in the GNU release build. Rebuild the locked workspace.' }
    Assert-Amd64Binary $loader.FullName
    $files['WebView2Loader.dll'] = $loader.FullName
}
[void][IO.Directory]::CreateDirectory($output)
foreach ($item in $files.GetEnumerator()) {
    Copy-Item -LiteralPath $item.Value -Destination (Join-Path $output $item.Key) -Force
}

$utf8 = [Text.UTF8Encoding]::new($false)
$packages = $metadata.packages | Sort-Object name, version
$dependencies = @(
    "Locked Cargo packages for $Target, including build dependencies"
    ''
    foreach ($package in $packages) {
        $license = if ($package.license) { $package.license } else { $package.license_file }
        "$($package.name) $($package.version)    $license"
    }
)
[IO.File]::WriteAllLines((Join-Path $output 'DEPENDENCIES.txt'), [string[]]$dependencies, $utf8)

# Include the notices and license texts shipped at the roots of cached crates.
$notices = [IO.StreamWriter]::new((Join-Path $output 'THIRD-PARTY-NOTICES.txt'), $false, $utf8)
try {
    foreach ($package in $packages) {
        if (-not $package.source) { continue }
        $dir = Split-Path -Parent $package.manifest_path
        $texts = Get-ChildItem -LiteralPath $dir -File |
            Where-Object { $_.Name -match '^(LICEN[CS]E|NOTICE|COPYING)([._-].*)?$' } |
            Sort-Object Name
        foreach ($file in $texts) {
            $notices.WriteLine("=== $($package.name) $($package.version) / $($file.Name) ===")
            $notices.WriteLine([IO.File]::ReadAllText($file.FullName))
            $notices.WriteLine()
        }
    }
} finally { $notices.Dispose() }

# Archive only this manifest, even when the listener has other files in dist.
$payload = @($files.Keys) + @('DEPENDENCIES.txt', 'THIRD-PARTY-NOTICES.txt')
$checksums = foreach ($file in $payload) {
    $digest = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $output $file)).Hash
    "$($digest.ToLowerInvariant())  $file"
}
[IO.File]::WriteAllLines((Join-Path $output 'SHA256SUMS.txt'), [string[]]$checksums, $utf8)
$zip = Join-Path $dist "$name.zip"
Add-Type -AssemblyName System.IO.Compression
$archive = [IO.Compression.ZipArchive]::new([IO.File]::Create($zip), [IO.Compression.ZipArchiveMode]::Create)
try {
    foreach ($file in ($payload + 'SHA256SUMS.txt')) {
        $entry = $archive.CreateEntry($file)
        $entry.LastWriteTime = [DateTimeOffset]::new(2000, 1, 1, 0, 0, 0, [TimeSpan]::Zero)
        $stream = $entry.Open()
        try {
            $source = [IO.File]::OpenRead((Join-Path $output $file))
            try { $source.CopyTo($stream) } finally { $source.Dispose() }
        } finally { $stream.Dispose() }
    }
} finally { $archive.Dispose() }
$hash = (Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash.ToLowerInvariant()
[IO.File]::WriteAllText("$zip.sha256", "$hash  $name.zip" + [Environment]::NewLine, $utf8)
Write-Output "Created $zip"
Write-Output "SHA-256 $hash"
