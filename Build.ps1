# Run directly from the local Windows checkout. Leave the calling shell unchanged.
[CmdletBinding()]
param([switch]$Offline, [switch]$Check)
$ErrorActionPreference = 'Stop'
$localTools = Join-Path $PSScriptRoot '.tools'
$original = @($env:Path, $env:RUSTUP_HOME, $env:CARGO_HOME, $env:CARGO_NET_OFFLINE)
Push-Location -LiteralPath $PSScriptRoot
try {
    if ((Test-Path -LiteralPath (Join-Path $localTools 'cargo\bin\cargo.exe')) -and
        (Test-Path -LiteralPath (Join-Path $localTools 'rustup\toolchains'))) {
        $env:RUSTUP_HOME = Join-Path $localTools 'rustup'
        $env:CARGO_HOME = Join-Path $localTools 'cargo'
        $env:Path = "$env:CARGO_HOME\bin;$env:Path"
    }
    if ($Offline) { $env:CARGO_NET_OFFLINE = 'true' }
    if ($Check) {
        cargo fmt --all --check
        if ($LASTEXITCODE) { throw 'Check formatting with cargo fmt.' }
        cargo clippy --locked --workspace --release --all-targets -- -D warnings
        if ($LASTEXITCODE) { throw 'Clippy failed.' }
        cargo test --locked --workspace --release
        if ($LASTEXITCODE) { throw 'One or more tests failed.' }
    }
    cargo build --locked --workspace --release
    if ($LASTEXITCODE) { throw 'Windows release build failed.' }
    & (Join-Path $PSScriptRoot 'packaging\windows\Package.ps1')
} finally {
    $env:Path, $env:RUSTUP_HOME, $env:CARGO_HOME, $env:CARGO_NET_OFFLINE = $original
    Pop-Location
}
